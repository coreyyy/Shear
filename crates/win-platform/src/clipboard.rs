use std::path::PathBuf;

use crate::PlatformError;
use crate::dialogs::strip_verbatim_prefix;

const DROPFILES_HEADER_BYTES: u32 = 20;

fn collect_clipboard_files(paths: &[PathBuf]) -> Result<Vec<PathBuf>, PlatformError> {
    let mut unique = Vec::new();
    for path in paths {
        if !path.is_file() {
            continue;
        }
        let norm =
            strip_verbatim_prefix(std::fs::canonicalize(path).unwrap_or_else(|_| path.clone()));
        if !unique.contains(&norm) {
            unique.push(norm);
        }
    }
    if unique.is_empty() {
        return Err(PlatformError::Io(
            "no existing files to copy to clipboard".to_owned(),
        ));
    }
    Ok(unique)
}

fn encode_hdrop_files(files: &[PathBuf]) -> Vec<u8> {
    let mut out = Vec::with_capacity(DROPFILES_HEADER_BYTES as usize + files.len() * 64 + 2);
    // Win32 DROPFILES header: pFiles (u32), pt.x (i32), pt.y (i32), fNC (u32), fWide (u32).
    out.extend_from_slice(&DROPFILES_HEADER_BYTES.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());

    for file in files {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            for unit in file.as_os_str().encode_wide() {
                out.extend_from_slice(&unit.to_le_bytes());
            }
        }
        #[cfg(not(windows))]
        {
            for unit in file.to_string_lossy().encode_utf16() {
                out.extend_from_slice(&unit.to_le_bytes());
            }
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// Builds a standard Win32 `CF_HDROP` (`DROPFILES` + double-NUL UTF-16LE path list) payload
/// for the existing files in `paths`, stripping `\\?\` verbatim prefixes and deduplicating
/// while preserving input order.
pub fn build_hdrop_payload(paths: &[PathBuf]) -> Result<Vec<u8>, PlatformError> {
    let files = collect_clipboard_files(paths)?;
    Ok(encode_hdrop_files(&files))
}

#[cfg(windows)]
mod win_impl {
    use std::path::PathBuf;
    use std::thread;
    use std::time::Duration;

    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::CF_HDROP;

    use super::{collect_clipboard_files, encode_hdrop_files};
    use crate::PlatformError;

    struct OwnedHGlobal(Option<HGLOBAL>);

    impl OwnedHGlobal {
        fn alloc(size: usize) -> Result<Self, PlatformError> {
            // SAFETY: Allocates movable global memory of `size` bytes for Win32 clipboard transfer.
            let h = unsafe { GlobalAlloc(GMEM_MOVEABLE, size) }
                .map_err(|e| PlatformError::Win32(format!("GlobalAlloc: {e}")))?;
            Ok(Self(Some(h)))
        }

        fn handle(&self) -> HGLOBAL {
            self.0.expect("OwnedHGlobal handle already transferred")
        }

        fn transfer_ownership(&mut self) {
            self.0 = None;
        }
    }

    impl Drop for OwnedHGlobal {
        fn drop(&mut self) {
            if let Some(h) = self.0.take() {
                // SAFETY: Frees `HGLOBAL` only on error paths prior to successful `SetClipboardData`.
                let _ = unsafe { GlobalFree(Some(h)) };
            }
        }
    }

    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open() -> Result<Self, PlatformError> {
            let mut last_err = None;
            for attempt in 0..5 {
                // SAFETY: Acquires system clipboard without associating a window handle.
                match unsafe { OpenClipboard(None) } {
                    Ok(()) => return Ok(Self),
                    Err(e) => {
                        last_err = Some(e);
                        if attempt + 1 < 5 {
                            thread::sleep(Duration::from_millis(10));
                        }
                    }
                }
            }
            Err(PlatformError::Win32(format!(
                "OpenClipboard failed after 5 attempts: {}",
                last_err.map_or_else(|| "unknown error".to_owned(), |e| e.to_string())
            )))
        }
    }

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: Matches successful `OpenClipboard` on this thread.
            let _ = unsafe { CloseClipboard() };
        }
    }

    pub fn copy_files_to_clipboard(paths: &[PathBuf]) -> Result<usize, PlatformError> {
        let files = collect_clipboard_files(paths)?;
        let payload = encode_hdrop_files(&files);

        let mut mem = OwnedHGlobal::alloc(payload.len())?;
        let h = mem.handle();
        // SAFETY: `h` is a valid movable `HGLOBAL` of `payload.len()` bytes.
        let dst = unsafe { GlobalLock(h) };
        if dst.is_null() {
            return Err(PlatformError::Win32("GlobalLock returned NULL".to_owned()));
        }
        // SAFETY: `dst` points to `payload.len()` writable bytes locked via `GlobalLock`.
        unsafe {
            std::ptr::copy_nonoverlapping(payload.as_ptr(), dst.cast::<u8>(), payload.len());
            let _ = GlobalUnlock(h);
        }

        let _clipboard = ClipboardGuard::open()?;
        // SAFETY: Clipboard is open on the current thread.
        unsafe { EmptyClipboard() }
            .map_err(|e| PlatformError::Win32(format!("EmptyClipboard: {e}")))?;
        // SAFETY: Clipboard is open and `h` holds a valid unlocked `CF_HDROP` `HGLOBAL`.
        // Ownership transfers to Windows upon `Ok`; on `Err`, `OwnedHGlobal::drop` frees `h`.
        unsafe { SetClipboardData(u32::from(CF_HDROP.0), Some(HANDLE(h.0))) }
            .map_err(|e| PlatformError::Win32(format!("SetClipboardData(CF_HDROP): {e}")))?;
        mem.transfer_ownership();
        Ok(files.len())
    }
}

#[cfg(windows)]
pub use win_impl::copy_files_to_clipboard;

#[cfg(not(windows))]
pub fn copy_files_to_clipboard(_paths: &[PathBuf]) -> Result<usize, PlatformError> {
    Err(PlatformError::Win32(
        "clipboard unsupported on non-Windows".to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_hdrop_paths(payload: &[u8]) -> Vec<String> {
        assert!(payload.len() >= 22, "payload too short: {}", payload.len());
        let p_files = u32::from_le_bytes(payload[0..4].try_into().unwrap());
        let pt_x = i32::from_le_bytes(payload[4..8].try_into().unwrap());
        let pt_y = i32::from_le_bytes(payload[8..12].try_into().unwrap());
        let f_nc = u32::from_le_bytes(payload[12..16].try_into().unwrap());
        let f_wide = u32::from_le_bytes(payload[16..20].try_into().unwrap());
        assert_eq!(p_files, 20);
        assert_eq!(pt_x, 0);
        assert_eq!(pt_y, 0);
        assert_eq!(f_nc, 0);
        assert_eq!(f_wide, 1);

        let body = &payload[p_files as usize..];
        let (chunks, rem) = body.as_chunks::<2>();
        assert!(rem.is_empty(), "UTF-16LE body must have even byte length");
        let units: Vec<u16> = chunks.iter().map(|&c| u16::from_le_bytes(c)).collect();
        assert!(
            units.len() >= 2 && units[units.len() - 2] == 0 && units[units.len() - 1] == 0,
            "CF_HDROP must end with double-NUL UTF-16LE terminator"
        );

        let mut paths = Vec::new();
        for slice in units[..units.len() - 1].split(|&u| u == 0) {
            if !slice.is_empty() {
                paths.push(String::from_utf16(slice).expect("valid UTF-16 path"));
            }
        }
        paths
    }

    #[test]
    fn build_hdrop_payload_errors_on_empty_or_missing_files() {
        assert!(matches!(
            build_hdrop_payload(&[]),
            Err(PlatformError::Io(_))
        ));
        let missing = vec![
            std::env::temp_dir().join("shear_hdrop_missing_a.mp4"),
            std::env::temp_dir().join("shear_hdrop_missing_b.mp4"),
        ];
        assert!(matches!(
            build_hdrop_payload(&missing),
            Err(PlatformError::Io(_))
        ));
    }

    #[test]
    fn build_hdrop_payload_encodes_dropfiles_header_multi_file_utf16_and_strips_verbatim() {
        #[cfg(windows)]
        assert_eq!(
            std::mem::size_of::<windows::Win32::UI::Shell::DROPFILES>(),
            20
        );

        let root = std::env::temp_dir().join(format!("shear_hdrop_test_{}", std::process::id()));
        let sub_dir = root.join("nested_dir");
        std::fs::create_dir_all(&sub_dir).unwrap();

        let file1 = root.join("clip-01.mp4");
        let file2 = root.join("clip-02.mp4");
        let missing = root.join("missing.mp4");
        std::fs::write(&file1, b"video1").unwrap();
        std::fs::write(&file2, b"video2").unwrap();

        // Feed a mix of missing file, directory, verbatim-prefixed file1, file2, and duplicate file1.
        let canon1 = std::fs::canonicalize(&file1).unwrap();
        let payload = build_hdrop_payload(&[
            missing,
            sub_dir.clone(),
            canon1,
            file2.clone(),
            file1.clone(),
        ])
        .expect("should build valid CF_HDROP payload");

        let decoded = decode_hdrop_paths(&payload);
        let expected1 = strip_verbatim_prefix(std::fs::canonicalize(&file1).unwrap())
            .to_string_lossy()
            .into_owned();
        let expected2 = strip_verbatim_prefix(std::fs::canonicalize(&file2).unwrap())
            .to_string_lossy()
            .into_owned();
        assert_eq!(decoded, vec![expected1, expected2]);
        for p in &decoded {
            assert!(!p.starts_with(r"\\?\"), "verbatim prefix leaked: {p}");
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
