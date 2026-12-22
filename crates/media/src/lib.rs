pub mod crop_overlay;
pub mod indexer;
pub mod playback;
pub mod remuxer;
pub mod thumb_worker;
pub mod verify;
pub mod waveform_worker;

use std::ffi::{CStr, CString, c_char};
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub enum MediaError {
    Cancelled,
    NoSdk,
    Ffi {
        code: i32,
        message: String,
    },
    Domain(shear_domain::DomainError),
    InvalidPath(String),
    Playback(String),
    TargetSizeExceeded {
        actual_bytes: u64,
        target_max_bytes: u64,
    },
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => write!(f, "media operation cancelled"),
            Self::NoSdk => write!(f, "FFmpeg SDK not linked (run scripts/build-media-lgpl.sh)"),
            Self::Ffi { code, message } => write!(f, "{message} (code {code})"),
            Self::Domain(e) => write!(f, "{e}"),
            Self::InvalidPath(msg) | Self::Playback(msg) => write!(f, "{msg}"),
            Self::TargetSizeExceeded {
                actual_bytes,
                target_max_bytes,
            } => write!(
                f,
                "Output was {:.1} MB, over the {:.0} MB limit",
                *actual_bytes as f64 / 1_000_000.0,
                *target_max_bytes as f64 / 1_000_000.0,
            ),
        }
    }
}

impl std::error::Error for MediaError {}

impl From<shear_domain::DomainError> for MediaError {
    fn from(value: shear_domain::DomainError) -> Self {
        Self::Domain(value)
    }
}

pub use shear_media_sys::has_ffmpeg_sdk;

pub fn init_media_runtime(bin_dir: &Path) -> Result<PathBuf, MediaError> {
    let norm = shear_media_sys::init_dll_search_dir(bin_dir).map_err(MediaError::InvalidPath)?;
    shear_media_sys::preflight_media_dlls(&norm).map_err(MediaError::InvalidPath)?;
    Ok(norm)
}

pub(crate) fn path_to_cstring(p: &Path) -> Result<CString, MediaError> {
    let norm = shear_media_sys::normalize_win_path(p);
    let utf8 = norm
        .to_str()
        .ok_or_else(|| MediaError::InvalidPath(format!("non-UTF-8 path: {}", p.display())))?;
    CString::new(utf8).map_err(|_| MediaError::InvalidPath("path contains NUL byte".to_owned()))
}

pub(crate) fn cbuf_to_string(buf: &[c_char]) -> String {
    // SAFETY: Caller passes a NUL-terminated buffer initialized to zero bytes.
    let cstr = unsafe { CStr::from_ptr(buf.as_ptr()) };
    cstr.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_media_runtime_rejects_incomplete_bin_dir_missing_ffmpeg_dlls() {
        let dir =
            std::env::temp_dir().join(format!("shear_preflight_incomplete_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp bin dir");

        for &dll in shear_media_sys::REQUIRED_MEDIA_DLLS {
            if dll == "avformat-63.dll" || dll == "avcodec-63.dll" {
                continue;
            }
            std::fs::write(dir.join(dll), b"stub").expect("write placeholder dll");
        }

        let res = init_media_runtime(&dir);
        let _ = std::fs::remove_dir_all(&dir);

        if shear_media_sys::has_ffmpeg_sdk() {
            match res {
                Err(MediaError::InvalidPath(msg)) => {
                    assert!(
                        msg.contains("avformat-63.dll"),
                        "expected missing avformat-63.dll in error, got: {msg}"
                    );
                    assert!(
                        msg.contains("avcodec-63.dll"),
                        "expected missing avcodec-63.dll in error, got: {msg}"
                    );
                }
                other => panic!(
                    "expected Err(MediaError::InvalidPath) for incomplete bin dir, got: {other:?}"
                ),
            }
        } else {
            assert!(
                res.is_ok(),
                "stub build must succeed without checking DLLs, got: {res:?}"
            );
        }
    }

    #[test]
    fn init_media_runtime_rejects_unloadable_corrupt_dlls() {
        let dir =
            std::env::temp_dir().join(format!("shear_preflight_corrupt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp bin dir");

        for &dll in shear_media_sys::REQUIRED_MEDIA_DLLS {
            std::fs::write(dir.join(dll), b"not a valid PE DLL").expect("write corrupt dll");
        }

        let res = init_media_runtime(&dir);
        let _ = std::fs::remove_dir_all(&dir);

        if shear_media_sys::has_ffmpeg_sdk() {
            match res {
                Err(MediaError::InvalidPath(msg)) => {
                    assert!(
                        msg.contains("avutil-61.dll") && msg.contains("avformat-63.dll"),
                        "expected corrupt DLL names in error, got: {msg}"
                    );
                }
                other => panic!(
                    "expected Err(MediaError::InvalidPath) for corrupt DLL dir, got: {other:?}"
                ),
            }
        } else {
            assert!(
                res.is_ok(),
                "stub build must succeed without loading DLLs, got: {res:?}"
            );
        }
    }
}
