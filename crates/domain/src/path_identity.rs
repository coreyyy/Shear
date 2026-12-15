//! Whether two paths name the same file, however each is spelled.

use std::io::{self, ErrorKind::NotFound};
use std::path::{Path, PathBuf};

/// True when `a` and `b` name the same file. Two paths that exist compare by the file they open,
/// so relative paths, `..`, 8.3 short names, links, junctions, subst drives, `\\?\` prefixes, case
/// and hardlinks all match. A missing path never names an existing file. Two missing paths are
/// each resolved through their deepest existing folder and compared by name.
#[must_use]
pub fn paths_collide(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if a.as_os_str().is_empty() || b.as_os_str().is_empty() {
        return false;
    }
    let missing = |id: &io::Result<FileId>| id.as_ref().is_err_and(|e| e.kind() == NotFound);
    match (file_identity(a), file_identity(b)) {
        (Ok(x), Ok(y)) => x == y,
        (Ok(_), y) if missing(&y) => false,
        (x, Ok(_)) if missing(&x) => false,
        _ => names_collide(&resolve_path_identity(a), &resolve_path_identity(b)),
    }
}

/// True when both paths exist and open the same file.
#[must_use]
pub fn same_physical_file(a: &Path, b: &Path) -> bool {
    matches!((file_identity(a), file_identity(b)), (Ok(x), Ok(y)) if x == y)
}

/// Resolves `path` as far as the disk allows: made absolute, its deepest existing ancestor
/// canonicalized (expanding 8.3 names and following links), and the missing rest rejoined.
#[must_use]
pub fn resolve_path_identity(path: &Path) -> PathBuf {
    let Ok(absolute) = std::path::absolute(path) else {
        return path.to_path_buf();
    };
    let mut missing = Vec::new();
    let mut ancestor = absolute.as_path();
    loop {
        if let Ok(mut resolved) = std::fs::canonicalize(ancestor) {
            resolved.extend(missing.iter().rev());
            return resolved;
        }
        match (ancestor.parent(), ancestor.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name);
                ancestor = parent;
            }
            _ => return absolute,
        }
    }
}

/// `path` made absolute, with 8.3 short names expanded when it exists. Unlike canonicalizing, it
/// keeps the drive letter, any links and the plain `C:\` form a person would type.
#[must_use]
pub fn absolute_long_path(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    if let Some(long) = windows_impl::long_path(&absolute) {
        return long;
    }
    absolute
}

/// The volume and file index of an existing file.
type FileId = (u64, u64);

#[cfg(windows)]
fn file_identity(path: &Path) -> io::Result<FileId> {
    windows_impl::file_identity(path)
}

#[cfg(unix)]
fn file_identity(path: &Path) -> io::Result<FileId> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path)?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(not(any(windows, unix)))]
fn file_identity(_: &Path) -> io::Result<FileId> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(windows)]
mod windows_impl {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};

    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, GetFileInformationByHandle, GetLongPathNameW,
    };
    use windows::core::PCWSTR;

    use super::FileId;

    /// Opens `path` with no access rights, so sharing modes never refuse it even while another
    /// process holds the file open exclusively, and reads its volume serial and file index.
    pub(super) fn file_identity(path: &Path) -> std::io::Result<FileId> {
        let file = std::fs::OpenOptions::new()
            .access_mode(0)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(path)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: `file` keeps the handle open for the whole call, and `info` is a valid,
        // writable BY_HANDLE_FILE_INFORMATION.
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &raw mut info) }?;
        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        Ok((u64::from(info.dwVolumeSerialNumber), index))
    }

    pub(super) fn long_path(path: &Path) -> Option<PathBuf> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `wide` is NUL-terminated and outlives the call; no buffer asks only for its size.
        let needed = unsafe { GetLongPathNameW(PCWSTR(wide.as_ptr()), None) };
        let mut long = vec![0u16; usize::try_from(needed).ok()?];
        // SAFETY: as above, and `long` is a writable buffer whose length is passed with it.
        let written = unsafe { GetLongPathNameW(PCWSTR(wide.as_ptr()), Some(&mut long)) };
        let written = usize::try_from(written).ok()?;
        (written > 0 && written < long.len())
            .then(|| PathBuf::from(OsString::from_wide(&long[..written])))
    }
}

/// Compares two resolved paths by name, as Windows would: ignoring case, separators, `.` and
/// `..`, and the `\\?\` and `\\.\` prefixes.
fn names_collide(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        normalize_windows_path(a) == normalize_windows_path(b)
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

#[cfg(windows)]
#[derive(Debug, PartialEq, Eq)]
enum WindowsPrefix {
    None,
    Disk(char),
    Unc(String, String),
    Device(String),
}

#[cfg(windows)]
#[derive(Debug, PartialEq, Eq)]
struct NormalizedWindowsPath {
    prefix: WindowsPrefix,
    has_root: bool,
    segments: Vec<String>,
}

#[cfg(windows)]
fn parse_windows_drive_prefix(s: &str) -> Option<(char, &str)> {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        Some((bytes[0].to_ascii_uppercase() as char, &s[2..]))
    } else {
        None
    }
}

#[cfg(windows)]
fn parse_windows_unc(rest: &str) -> (WindowsPrefix, &str) {
    let trimmed = rest.trim_start_matches('\\');
    let (server, after_server) = match trimmed.find('\\') {
        Some(idx) => (&trimmed[..idx], trimmed[idx + 1..].trim_start_matches('\\')),
        None => (trimmed, ""),
    };
    let (share, tail) = match after_server.find('\\') {
        Some(idx) => (&after_server[..idx], &after_server[idx + 1..]),
        None => (after_server, ""),
    };
    (
        WindowsPrefix::Unc(server.to_uppercase(), share.to_uppercase()),
        tail,
    )
}

#[cfg(windows)]
fn normalize_windows_path(path: &Path) -> NormalizedWindowsPath {
    let raw = path.to_string_lossy();
    let owned;
    let s: &str = if raw.contains('/') {
        owned = raw.replace('/', "\\");
        &owned
    } else {
        &raw
    };

    let (prefix, has_root, tail) =
        if let Some(after_ns) = s.strip_prefix(r"\\?\").or_else(|| s.strip_prefix(r"\\.\")) {
            if after_ns.len() >= 4 && after_ns[..4].eq_ignore_ascii_case(r"UNC\") {
                let (p, t) = parse_windows_unc(&after_ns[4..]);
                (p, true, t)
            } else if after_ns.eq_ignore_ascii_case("UNC") {
                (WindowsPrefix::Unc(String::new(), String::new()), true, "")
            } else if let Some((drive, rest)) = parse_windows_drive_prefix(after_ns) {
                if let Some(after_root) = rest.strip_prefix('\\') {
                    (WindowsPrefix::Disk(drive), true, after_root)
                } else {
                    (WindowsPrefix::Disk(drive), false, rest)
                }
            } else {
                let trimmed = after_ns.trim_start_matches('\\');
                let (dev, tail) = match trimmed.find('\\') {
                    Some(idx) => (&trimmed[..idx], &trimmed[idx + 1..]),
                    None => (trimmed, ""),
                };
                (WindowsPrefix::Device(dev.to_uppercase()), true, tail)
            }
        } else if let Some(after_unc) = s.strip_prefix(r"\\") {
            let (p, t) = parse_windows_unc(after_unc);
            (p, true, t)
        } else if let Some((drive, rest)) = parse_windows_drive_prefix(s) {
            if let Some(after_root) = rest.strip_prefix('\\') {
                (WindowsPrefix::Disk(drive), true, after_root)
            } else {
                (WindowsPrefix::Disk(drive), false, rest)
            }
        } else if let Some(after_root) = s.strip_prefix('\\') {
            (WindowsPrefix::None, true, after_root)
        } else {
            (WindowsPrefix::None, false, s)
        };

    let mut segments: Vec<String> = Vec::new();
    for seg in tail.split('\\').filter(|part| !part.is_empty()) {
        match seg {
            "." => {}
            ".." => {
                if segments.last().is_some_and(|last| last != "..") {
                    segments.pop();
                } else if !has_root {
                    segments.push("..".to_owned());
                }
            }
            other => segments.push(other.to_uppercase()),
        }
    }

    NormalizedWindowsPath {
        prefix,
        has_root,
        segments,
    }
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    use super::test_support::short_path;
    use super::test_support::{long_folder, relative_to_cwd};
    use super::*;

    #[cfg(windows)]
    #[test]
    fn names_collide_handles_unicode_case_verbatim_unc_and_dot_segments_on_windows() {
        assert!(names_collide(
            Path::new(r"C:\clips\été-02.mp4"),
            Path::new(r"C:\clips\ÉTÉ-02.mp4"),
        ));
        assert!(names_collide(Path::new("café.mp4"), Path::new("CAFÉ.mp4"),));
        assert!(!names_collide(
            Path::new(r"C:\clips\été-01.mp4"),
            Path::new(r"C:\clips\ÉTÉ-02.mp4"),
        ));

        assert!(names_collide(
            Path::new(r"\\?\C:\clips\a.mp4"),
            Path::new(r"C:\clips\a.mp4"),
        ));
        assert!(names_collide(
            Path::new(r"\\.\c:\Clips\A.mp4"),
            Path::new("C:/clips/a.mp4"),
        ));
        assert!(!names_collide(
            Path::new(r"\\?\C:\clips\a.mp4"),
            Path::new(r"D:\clips\a.mp4"),
        ));

        assert!(names_collide(
            Path::new(r"\\?\UNC\srv\share\a.mp4"),
            Path::new(r"\\srv\share\a.mp4"),
        ));
        assert!(names_collide(
            Path::new(r"\\?\unc\SRV\Share\café.mp4"),
            Path::new("//srv/share/sub/../CAFÉ.mp4"),
        ));
        assert!(names_collide(
            Path::new(r"\\.\UNC\srv\share\a.mp4"),
            Path::new(r"\\srv\share\a.mp4"),
        ));
        assert!(!names_collide(
            Path::new(r"\\?\UNC\srv\share\a.mp4"),
            Path::new(r"\\other\share\a.mp4"),
        ));

        assert!(names_collide(
            Path::new(r"C:\clips\sub\..\a.mp4"),
            Path::new(r"C:\clips\a.mp4"),
        ));
        assert!(names_collide(
            Path::new(r"C:\clips\.\sub\..\a.mp4"),
            Path::new("c:/CLIPS/a.mp4"),
        ));
        assert!(names_collide(
            Path::new(r"C:\..\a.mp4"),
            Path::new(r"C:\a.mp4"),
        ));
        assert!(names_collide(
            Path::new(r"..\sub\..\a.mp4"),
            Path::new(r"..\a.mp4"),
        ));
        assert!(!names_collide(Path::new(r"..\a.mp4"), Path::new("a.mp4"),));
    }

    fn assert_same(a: &Path, b: &Path) {
        assert!(paths_collide(a, b), "{} vs {}", a.display(), b.display());
        assert!(paths_collide(b, a), "{} vs {}", b.display(), a.display());
    }

    fn assert_distinct(a: &Path, b: &Path) {
        assert!(!paths_collide(a, b), "{} vs {}", a.display(), b.display());
        assert!(!paths_collide(b, a), "{} vs {}", b.display(), a.display());
    }

    #[test]
    fn existing_file_matches_every_alias_and_no_copy() {
        let (_root, folder) = long_folder();
        let source = folder.join("source.mp4");
        std::fs::write(&source, b"source bytes").unwrap();
        let copy = folder.join("copy.mp4");
        std::fs::copy(&source, &copy).unwrap();
        let hardlink = folder.join("hardlink.mp4");
        std::fs::hard_link(&source, &hardlink).unwrap();

        let mut aliases = vec![
            ("relative", relative_to_cwd(&source)),
            (
                "dot segments",
                folder.join("missing").join("..").join("source.mp4"),
            ),
            ("hardlink", hardlink.clone()),
            ("canonical", std::fs::canonicalize(&source).unwrap()),
        ];
        #[cfg(windows)]
        {
            aliases.push(("case", folder.join("SOURCE.MP4")));
            aliases.push((
                "forward slashes",
                PathBuf::from(source.to_string_lossy().replace('\\', "/")),
            ));
            match short_path(&folder) {
                Some(short) => {
                    println!(
                        "8.3 alias exercised: {} -> {}",
                        folder.display(),
                        short.display()
                    );
                    aliases.push(("8.3 folder", short.join("source.mp4")));
                    aliases.push((
                        "relative 8.3 folder",
                        relative_to_cwd(&short.join("source.mp4")),
                    ));
                }
                None => println!("8.3 alias skipped: this volume makes no short names"),
            }
            let junction = folder.with_file_name("junction");
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&junction)
                .arg(&folder)
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
            aliases.push(("junction", junction.join("source.mp4")));
            let symlink = folder.join("symlink.mp4");
            if std::os::windows::fs::symlink_file(&source, &symlink).is_ok() {
                aliases.push(("symlink", symlink));
            }
        }
        for (kind, alias) in &aliases {
            assert_same(&source, alias);
            assert!(same_physical_file(&source, alias), "{kind}");
        }
        for (_, alias) in &aliases {
            assert_distinct(&copy, alias);
        }
        assert!(!same_physical_file(&source, &copy));
        assert!(!same_physical_file(&source, &folder.join("missing.mp4")));
        println!(
            "{} aliases of one file: {:?}",
            aliases.len(),
            aliases.iter().map(|a| a.0).collect::<Vec<_>>()
        );
    }

    #[test]
    fn missing_files_match_through_aliased_folders() {
        let (_root, folder) = long_folder();
        let planned = folder.join("new.mp4");
        assert!(!planned.exists());
        assert_same(&planned, &relative_to_cwd(&planned));
        assert_same(
            &planned,
            &std::fs::canonicalize(&folder).unwrap().join("new.mp4"),
        );
        assert_same(&planned, &folder.join("sub").join("..").join("new.mp4"));
        assert_distinct(&planned, &folder.join("new-01.mp4"));
        #[cfg(windows)]
        {
            assert_same(&planned, &folder.join("NEW.MP4"));
            if let Some(short) = short_path(&folder) {
                println!(
                    "8.3 alias exercised for a missing file: {}",
                    short.display()
                );
                assert_same(&planned, &short.join("new.mp4"));
                assert_same(&planned, &relative_to_cwd(&short).join("NEW.mp4"));
                assert_distinct(&short.join("new.mp4"), &short.join("other.mp4"));
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn exclusively_open_file_still_matches_its_aliases() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_root, folder) = long_folder();
        let source = folder.join("locked.mp4");
        std::fs::write(&source, b"locked bytes").unwrap();
        let hardlink = folder.join("locked-link.mp4");
        std::fs::hard_link(&source, &hardlink).unwrap();
        let _exclusive = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&source)
            .unwrap();
        assert!(std::fs::read(&source).is_err(), "the file is not locked");
        assert_same(&source, &hardlink);
        assert_same(&source, &relative_to_cwd(&source));
        if let Some(short) = short_path(&folder) {
            assert_same(&source, &short.join("locked.mp4"));
        }
    }

    #[test]
    fn absolute_long_path_spells_relative_and_short_paths_in_full() {
        let (_root, folder) = long_folder();
        let source = folder.join("clip.mp4");
        std::fs::write(&source, b"clip").unwrap();
        assert_eq!(absolute_long_path(&relative_to_cwd(&source)), source);
        assert_eq!(
            absolute_long_path(Path::new("not-here.mp4")),
            std::env::current_dir().unwrap().join("not-here.mp4")
        );
        #[cfg(windows)]
        if let Some(short) = short_path(&folder) {
            assert_eq!(absolute_long_path(&short.join("clip.mp4")), source);
        }
    }

    #[test]
    fn empty_paths_never_collide() {
        assert!(!paths_collide(Path::new(""), Path::new(".")));
    }

    #[cfg(windows)]
    #[test]
    fn long_folder_shares_root_with_cwd_and_distinguishes_cross_drive_roots() {
        assert!(!super::test_support::paths_share_root(
            Path::new(r"D:\a\Shear\Shear\crates\domain"),
            Path::new(r"C:\Users\RUNNER~1\AppData\Local\Temp"),
        ));
        assert!(super::test_support::paths_share_root(
            Path::new(r"D:\a\Shear\Shear\crates\domain"),
            Path::new(r"d:\a\Shear\Shear\target\debug\deps"),
        ));
        let (_root, folder) = long_folder();
        assert!(super::test_support::paths_share_root(
            &std::env::current_dir().unwrap(),
            &folder,
        ));
    }
}

/// Real alternate spellings of files, for tests across the crate.
#[cfg(test)]
pub(crate) mod test_support {
    use std::path::{Path, PathBuf};

    pub(crate) fn paths_share_root(a: &Path, b: &Path) -> bool {
        let (Ok(a), Ok(b)) = (std::path::absolute(a), std::path::absolute(b)) else {
            return false;
        };
        match (a.components().next(), b.components().next()) {
            (Some(ca), Some(cb)) => ca
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&cb.as_os_str().to_string_lossy()),
            _ => false,
        }
    }

    fn tempdir_on_cwd_drive() -> tempfile::TempDir {
        let cwd = std::env::current_dir().unwrap();
        if paths_share_root(&cwd, &std::env::temp_dir()) {
            return tempfile::tempdir().unwrap();
        }
        if let Some(exe_dir) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            && paths_share_root(&cwd, &exe_dir)
        {
            return tempfile::tempdir_in(&exe_dir).unwrap();
        }
        tempfile::tempdir().unwrap()
    }

    /// `path` spelled relative to the working directory, climbing out with `..` where needed.
    pub(crate) fn relative_to_cwd(path: &Path) -> PathBuf {
        let cwd = std::env::current_dir().unwrap();
        let path = std::path::absolute(path).unwrap();
        let shared = cwd
            .components()
            .zip(path.components())
            .take_while(|(a, b)| {
                a.as_os_str()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
            })
            .count();
        assert!(
            shared > 0,
            "{} and {} share no root",
            cwd.display(),
            path.display()
        );
        let mut relative: PathBuf = cwd.components().skip(shared).map(|_| "..").collect();
        relative.extend(path.components().skip(shared));
        assert!(relative.is_relative());
        relative
    }

    #[cfg(windows)]
    pub(crate) fn short_path(path: &Path) -> Option<PathBuf> {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows::Win32::Storage::FileSystem::GetShortPathNameW;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut short = vec![0u16; 1024];
        // SAFETY: `wide` is NUL-terminated and `short` is a writable buffer passed with its length.
        let len =
            unsafe { GetShortPathNameW(windows::core::PCWSTR(wide.as_ptr()), Some(&mut short)) }
                as usize;
        (len > 0 && len < short.len())
            .then(|| PathBuf::from(std::ffi::OsString::from_wide(&short[..len])))
            .filter(|short| short != path)
    }

    /// A folder whose long name has spaces, so NTFS gives it an 8.3 alias where those are enabled.
    pub(crate) fn long_folder() -> (tempfile::TempDir, PathBuf) {
        let root = tempdir_on_cwd_drive();
        let folder = root.path().join("Lossless Test Dir");
        std::fs::create_dir(&folder).unwrap();
        let folder = std::path::absolute(&folder).unwrap();
        (root, folder)
    }
}
