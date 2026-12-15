use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use shear_domain::OutputPolicy;

use crate::PlatformError;

const MIN_RESERVE_BYTES: u64 = 256 * 1024 * 1024; // 256 MiB
const MAX_PART_NAME_UTF16: usize = 240;
const TRANSIENT_IO_RETRY_DELAYS_MS: [u64; 6] = [5, 10, 20, 40, 80, 160];
static UNIQUE_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalEntry {
    pub part_path: PathBuf,
    pub creator_pid: u32,
    pub creation_time_100ns: u64,
}

/// Default staging journal path under `%LocalAppData%\Shear\staging-journal.tsv`,
/// falling back cleanly to `%TEMP%\Shear\staging-journal.tsv` if LocalAppData is read-only.
#[must_use]
pub fn default_journal_path() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let dir = PathBuf::from(local).join("Shear");
        if fs::create_dir_all(fs_path(&dir)).is_ok() {
            let probe = dir.join(".write-probe");
            if fs::write(fs_path(&probe), b"").is_ok() {
                let _ = fs::remove_file(fs_path(&probe));
                return dir.join("staging-journal.tsv");
            }
        }
    }
    std::env::temp_dir()
        .join("Shear")
        .join("staging-journal.tsv")
}

fn is_transient_sharing_error(err: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};
        matches!(
            err.raw_os_error(),
            Some(code)
                if code == ERROR_SHARING_VIOLATION.0 as i32
                    || code == ERROR_LOCK_VIOLATION.0 as i32
        )
    }
    #[cfg(not(windows))]
    {
        let _ = err;
        false
    }
}

fn parse_journal_bytes(bytes: &[u8]) -> (Vec<JournalEntry>, bool) {
    let mut entries = Vec::new();
    let mut had_malformed = false;
    for raw_line in bytes.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let Ok(text) = std::str::from_utf8(line) else {
            had_malformed = true;
            continue;
        };
        if text.contains('\0') {
            had_malformed = true;
            continue;
        }
        let mut parts = text.splitn(3, '\t');
        let Some(pid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            had_malformed = true;
            continue;
        };
        let Some(ctime) = parts.next().and_then(|s| s.parse::<u64>().ok()) else {
            had_malformed = true;
            continue;
        };
        let Some(path_str) = parts.next() else {
            had_malformed = true;
            continue;
        };
        if path_str.is_empty() || path_str.chars().any(char::is_control) {
            had_malformed = true;
            continue;
        }
        entries.push(JournalEntry {
            part_path: PathBuf::from(path_str),
            creator_pid: pid,
            creation_time_100ns: ctime,
        });
    }
    (entries, had_malformed)
}

fn read_journal_bytes_unlocked(journal_path: &Path) -> Option<Vec<u8>> {
    let ext = fs_path(journal_path);
    for delay in TRANSIENT_IO_RETRY_DELAYS_MS
        .iter()
        .copied()
        .chain(std::iter::once(0))
    {
        match fs::read(&ext) {
            Ok(bytes) => return Some(bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
            Err(err) if is_transient_sharing_error(&err) && delay > 0 => {
                thread::sleep(Duration::from_millis(delay));
            }
            Err(_) => return None,
        }
    }
    None
}

/// Reads all recorded staging entries from `journal_path`, tolerating corrupt or truncated lines.
pub fn read_journal(journal_path: &Path) -> Vec<JournalEntry> {
    read_journal_bytes_unlocked(journal_path)
        .map(|bytes| parse_journal_bytes(&bytes).0)
        .unwrap_or_default()
}

#[cfg(windows)]
fn journal_mutex_name(journal_path: &Path) -> String {
    use std::os::windows::ffi::OsStrExt;

    const FNV64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV64_ALT_SEED: u64 = 0x8422_2325_cbf2_9ce4;
    const FNV64_PRIME: u64 = 0x0000_0100_0000_01b3;

    let canonical = to_extended_win_path(journal_path);
    let mut h1: u64 = FNV64_OFFSET_BASIS;
    let mut h2: u64 = FNV64_ALT_SEED;
    for unit in canonical.as_os_str().encode_wide() {
        let folded = if (b'A' as u16..=b'Z' as u16).contains(&unit) {
            unit + 32
        } else {
            unit
        };
        let lo = (folded & 0x00ff) as u8;
        let hi = (folded >> 8) as u8;
        for b in [lo, hi] {
            h1 ^= u64::from(b);
            h1 = h1.wrapping_mul(FNV64_PRIME);
            h2 = h2.wrapping_mul(FNV64_PRIME);
            h2 ^= u64::from(b) ^ 0x5a;
        }
    }
    format!("Local\\ShearJournal-{h1:016x}{h2:016x}")
}

#[cfg(windows)]
fn with_journal_lock<T, F>(journal_path: &Path, op: F) -> Result<T, PlatformError>
where
    F: FnOnce() -> Result<T, PlatformError>,
{
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
    use windows::core::PCWSTR;

    struct MutexGuard(HANDLE);
    impl Drop for MutexGuard {
        fn drop(&mut self) {
            // SAFETY: This guard owns the named mutex until drop; release then close the handle.
            unsafe {
                let _ = ReleaseMutex(self.0);
                let _ = CloseHandle(self.0);
            }
        }
    }

    let name = journal_mutex_name(journal_path);
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is NUL-terminated UTF-16; creates or opens the session-local named mutex.
    let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }
        .map_err(|e| PlatformError::Win32(format!("CreateMutexW({name}): {e}")))?;

    // SAFETY: `handle` is a valid mutex handle owned by this call until closed or transferred to `MutexGuard`.
    let wait = unsafe { WaitForSingleObject(handle, 10_000) };
    if wait != WAIT_OBJECT_0 && wait != WAIT_ABANDONED {
        // SAFETY: Failed to acquire ownership; close handle before returning error.
        unsafe {
            let _ = CloseHandle(handle);
        }
        return Err(PlatformError::Win32(format!(
            "WaitForSingleObject({name}) failed with status 0x{:08x}",
            wait.0
        )));
    }
    let _guard = MutexGuard(handle);
    op()
}

#[cfg(not(windows))]
fn with_journal_lock<T, F>(_journal_path: &Path, op: F) -> Result<T, PlatformError>
where
    F: FnOnce() -> Result<T, PlatformError>,
{
    static JOURNAL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = JOURNAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    op()
}

fn write_journal_unlocked(
    journal_path: &Path,
    entries: &[JournalEntry],
) -> Result<(), PlatformError> {
    if let Some(parent) = journal_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(fs_path(parent)).map_err(|e| PlatformError::Io(e.to_string()))?;
    }
    let mut buf = String::new();
    for e in entries {
        buf.push_str(&format!(
            "{}\t{}\t{}\n",
            e.creator_pid,
            e.creation_time_100ns,
            e.part_path.display()
        ));
    }
    let pid = std::process::id();
    let seq = UNIQUE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut tmp_os = journal_path.as_os_str().to_os_string();
    tmp_os.push(format!(".{pid}-{seq}.tmp"));
    let tmp = PathBuf::from(tmp_os);
    let tmp_fs = fs_path(&tmp);

    let write_res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_fs)?;
        f.write_all(buf.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_fs);
        return Err(PlatformError::Io(format!(
            "write staging journal temp: {e}"
        )));
    }

    if let Err(err) = replace_with_retries(&tmp, journal_path, &mut |_, _| {}) {
        let _ = fs::remove_file(&tmp_fs);
        return Err(PlatformError::Io(format!(
            "replace staging journal {}: {err}",
            journal_path.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
fn write_journal(journal_path: &Path, entries: &[JournalEntry]) -> Result<(), PlatformError> {
    with_journal_lock(journal_path, || {
        write_journal_unlocked(journal_path, entries)
    })
}

/// Reconciles orphaned `.part` files left by crashed Shear processes.
/// Only deletes entries whose recorded `(pid, creation_time)` is no longer running,
/// retaining dead-PID entries whose `.part` file still exists and could not yet be unlinked.
pub fn reconcile_orphaned_parts(journal_path: &Path) -> Vec<PathBuf> {
    if !fs_path(journal_path).exists() {
        return Vec::new();
    }
    let Ok(cleaned) = with_journal_lock(journal_path, || {
        let Some(raw) = read_journal_bytes_unlocked(journal_path) else {
            return Ok(Vec::new());
        };
        let (entries, had_malformed) = parse_journal_bytes(&raw);
        if entries.is_empty() {
            if had_malformed {
                let _ = write_journal_unlocked(journal_path, &[]);
            }
            return Ok(Vec::new());
        }

        let mut retained = Vec::with_capacity(entries.len());
        let mut cleaned = Vec::new();

        for entry in &entries {
            if is_process_instance_alive(entry.creator_pid, entry.creation_time_100ns) {
                retained.push(entry.clone());
            } else {
                let part_fs = fs_path(&entry.part_path);
                match fs::remove_file(&part_fs) {
                    Ok(()) => cleaned.push(entry.part_path.clone()),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => {
                        let still_exists = match fs::metadata(&part_fs) {
                            Ok(_) => true,
                            Err(meta_err) => meta_err.kind() != std::io::ErrorKind::NotFound,
                        };
                        if still_exists {
                            retained.push(entry.clone());
                        }
                    }
                }
            }
        }

        if had_malformed || retained != entries {
            let _ = write_journal_unlocked(journal_path, &retained);
        }
        Ok(cleaned)
    }) else {
        return Vec::new();
    };
    cleaned
}

/// Checks available disk space on the destination volume against `estimated_bytes + max(5%, 256 MiB)`.
pub fn preflight_disk_space(dest_dir: &Path, estimated_bytes: u64) -> Result<u64, PlatformError> {
    let five_pct = estimated_bytes / 20;
    let reserve = five_pct.max(MIN_RESERVE_BYTES);
    let required = estimated_bytes.saturating_add(reserve);
    preflight_disk_space_with_required(dest_dir, required)
}

pub fn preflight_disk_space_with_required(
    dest_dir: &Path,
    required_bytes: u64,
) -> Result<u64, PlatformError> {
    let available = available_disk_bytes(dest_dir)?;
    if available < required_bytes {
        return Err(PlatformError::InsufficientDiskSpace {
            required_bytes,
            available_bytes: available,
        });
    }
    Ok(available)
}

#[must_use]
pub fn read_file_modified_time(path: &Path) -> Option<SystemTime> {
    fs::metadata(fs_path(path))
        .ok()
        .and_then(|m| m.modified().ok())
}

fn truncate_to_utf16_units(s: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    let mut end = 0usize;
    for (idx, ch) in s.char_indices() {
        let ch_units = ch.len_utf16();
        if units + ch_units > max_units {
            break;
        }
        units += ch_units;
        end = idx + ch.len_utf8();
    }
    &s[..end]
}

fn build_part_filename(stem: &str, pid: u32, ts: u128, seq: u64, ext: &str) -> String {
    let suffix = format!(".{pid}-{ts:x}-{seq}.lossless.part.{ext}");
    let fixed_utf16 = 1 + suffix.encode_utf16().count();
    let stem_budget = MAX_PART_NAME_UTF16.saturating_sub(fixed_utf16);
    let bounded_stem = if stem_budget < 3 {
        "out"
    } else {
        let trimmed = truncate_to_utf16_units(stem, stem_budget);
        if trimmed.is_empty() { "out" } else { trimmed }
    };
    format!(".{bounded_stem}{suffix}")
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitFaultPoint {
    AfterWriteJournalBeforePartCreate,
    AfterFlushBeforeRename,
    DuringReplaceLockedRetry,
    AfterRenameBeforeJournalRemove,
}

/// Handle to a journaled, same-volume `.part` staging file awaiting verification and atomic commit.
pub struct StageHandle {
    part_path: PathBuf,
    journal_path: PathBuf,
    preserve_modified: Option<SystemTime>,
    committed: bool,
}

impl StageHandle {
    /// Creates a same-volume staging file next to `dest_path` and journals `(part_path, pid, creation_time)`.
    pub fn prepare(dest_path: &Path, journal_path: PathBuf) -> Result<Self, PlatformError> {
        Self::prepare_with_hook(dest_path, journal_path, |_, _| {})
    }

    #[doc(hidden)]
    pub fn prepare_with_hook<F>(
        dest_path: &Path,
        journal_path: PathBuf,
        mut hook: F,
    ) -> Result<Self, PlatformError>
    where
        F: FnMut(CommitFaultPoint, &Path),
    {
        let dest_dir = dest_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(fs_path(dest_dir)).map_err(|e| PlatformError::Io(e.to_string()))?;

        let stem = dest_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("output");
        let ext = dest_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("mp4");
        let seq = UNIQUE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = std::process::id();
        // Keep the original container extension at the end so both `.lossless.part`
        // identification and FFmpeg extension-based muxer detection work seamlessly,
        // while keeping the filename component <= 240 UTF-16 code units (below NTFS's 255 limit).
        let part_name = build_part_filename(stem, pid, ts, seq, ext);
        let part_path = dest_dir.join(part_name);

        let entry = JournalEntry {
            part_path: part_path.clone(),
            creator_pid: pid,
            creation_time_100ns: current_process_creation_time(),
        };
        with_journal_lock(&journal_path, || {
            let mut entries = read_journal_bytes_unlocked(&journal_path)
                .map(|bytes| parse_journal_bytes(&bytes).0)
                .unwrap_or_default();
            entries.push(entry);
            write_journal_unlocked(&journal_path, &entries)
        })?;

        hook(
            CommitFaultPoint::AfterWriteJournalBeforePartCreate,
            &part_path,
        );

        // Pre-create with permissive Windows sharing flags so Defender/Explorer do not block us.
        if let Err(err) = create_shared_empty_file(&part_path) {
            remove_journal_entry(&journal_path, &part_path);
            return Err(err);
        }

        Ok(Self {
            part_path,
            journal_path,
            preserve_modified: None,
            committed: false,
        })
    }

    pub fn set_preserve_modified(&mut self, modified: Option<SystemTime>) {
        self.preserve_modified = modified;
    }

    #[must_use]
    pub fn part_path(&self) -> &Path {
        &self.part_path
    }

    /// Flushes OS buffers for the written `.part` file before verification and rename.
    pub fn sync_to_disk(&self) -> Result<(), PlatformError> {
        // Windows `FlushFileBuffers` requires GENERIC_WRITE access (read-only handles fail with ERROR_ACCESS_DENIED).
        let f = open_part_for_write_with_retries(&self.part_path)?;
        f.sync_all()
            .map_err(|e| PlatformError::Io(format!("FlushFileBuffers failed: {e}")))
    }

    fn sync_and_stamp_modified(&self) -> Result<(), PlatformError> {
        let f = open_part_for_write_with_retries(&self.part_path)?;
        f.sync_all()
            .map_err(|e| PlatformError::Io(format!("FlushFileBuffers failed: {e}")))?;
        if let Some(ts) = self.preserve_modified {
            let _ = f.set_modified(ts);
        }
        Ok(())
    }

    /// Atomically commits the verified `.part` file according to `policy`.
    pub fn commit(self, policy: &OutputPolicy) -> Result<PathBuf, PlatformError> {
        self.commit_with_hook(policy, |_, _| {})
    }

    #[doc(hidden)]
    pub fn commit_with_hook<F>(
        mut self,
        policy: &OutputPolicy,
        mut hook: F,
    ) -> Result<PathBuf, PlatformError>
    where
        F: FnMut(CommitFaultPoint, &Path),
    {
        if let Err(err) = self.sync_and_stamp_modified() {
            self.abort_and_delete();
            return Err(err);
        }

        hook(CommitFaultPoint::AfterFlushBeforeRename, &self.part_path);

        let dest = match policy {
            OutputPolicy::NewFile(dest) => {
                if fs_path(dest).exists() {
                    self.abort_and_delete();
                    return Err(PlatformError::DestinationExists(dest.clone()));
                }
                if let Err(err) = rename_no_overwrite(&self.part_path, dest) {
                    self.abort_and_delete();
                    return Err(err);
                }
                dest.clone()
            }
            OutputPolicy::ReplaceExisting(dest) => {
                match replace_with_retries(&self.part_path, dest, &mut hook) {
                    Ok(()) => dest.clone(),
                    Err(err @ PlatformError::ReplaceLocked { .. }) => {
                        remove_journal_entry(&self.journal_path, &self.part_path);
                        self.committed = true;
                        return Err(err);
                    }
                    Err(err) => {
                        self.abort_and_delete();
                        return Err(err);
                    }
                }
            }
        };

        self.committed = true;
        hook(
            CommitFaultPoint::AfterRenameBeforeJournalRemove,
            &self.part_path,
        );
        remove_journal_entry(&self.journal_path, &self.part_path);
        Ok(dest)
    }

    /// Aborts staging, deleting the `.part` file and clearing its journal entry.
    pub fn abort_and_delete(mut self) {
        let part_fs = fs_path(&self.part_path);
        let removed = match fs::remove_file(&part_fs) {
            Ok(()) => true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
            Err(_) => matches!(
                fs::metadata(&part_fs),
                Err(meta_err) if meta_err.kind() == std::io::ErrorKind::NotFound
            ),
        };
        if removed {
            remove_journal_entry(&self.journal_path, &self.part_path);
        }
        self.committed = true;
    }
}

impl Drop for StageHandle {
    fn drop(&mut self) {
        if !self.committed && !fs_path(&self.part_path).exists() {
            remove_journal_entry(&self.journal_path, &self.part_path);
        }
    }
}

fn open_part_for_write_with_retries(path: &Path) -> Result<fs::File, PlatformError> {
    let ext = fs_path(path);
    for delay in TRANSIENT_IO_RETRY_DELAYS_MS
        .iter()
        .copied()
        .chain(std::iter::once(0))
    {
        let mut opts = OpenOptions::new();
        opts.write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows::Win32::Storage::FileSystem::{
                FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            };
            opts.share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0);
        }
        match opts.open(&ext) {
            Ok(f) => return Ok(f),
            Err(e) if is_transient_sharing_error(&e) && delay > 0 => {
                thread::sleep(Duration::from_millis(delay));
            }
            Err(e) => {
                return Err(PlatformError::Io(format!("open staged part for sync: {e}")));
            }
        }
    }
    unreachable!("chain always terminates with delay == 0")
}

fn remove_journal_entry(journal_path: &Path, part_path: &Path) {
    let _ = with_journal_lock(journal_path, || {
        let Some(raw) = read_journal_bytes_unlocked(journal_path) else {
            return Ok(());
        };
        let (mut entries, had_malformed) = parse_journal_bytes(&raw);
        let before = entries.len();
        entries.retain(|e| e.part_path != part_path);
        if had_malformed || entries.len() != before {
            write_journal_unlocked(journal_path, &entries)?;
        }
        Ok(())
    });
}

#[cfg(windows)]
fn push_path_component<'a>(
    comp: std::path::Component<'a>,
    prefix_kind: &mut Option<std::path::Prefix<'a>>,
    has_root: &mut bool,
    segments: &mut Vec<&'a std::ffi::OsStr>,
) {
    use std::ffi::OsStr;
    use std::path::Component;

    match comp {
        Component::Prefix(pr) => *prefix_kind = Some(pr.kind()),
        Component::RootDir => *has_root = true,
        Component::CurDir => {}
        Component::ParentDir => {
            if !segments.is_empty() {
                segments.pop();
            } else if !*has_root {
                segments.push(OsStr::new(".."));
            }
        }
        Component::Normal(seg) => segments.push(seg),
    }
}

#[cfg(windows)]
fn to_extended_win_path(p: &Path) -> PathBuf {
    use std::ffi::{OsStr, OsString};
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Prefix};

    const EXTENDED_PATH_THRESHOLD: usize = 240;

    if let Some(Component::Prefix(pr)) = p.components().next() {
        match pr.kind() {
            Prefix::Verbatim(_)
            | Prefix::VerbatimUNC(..)
            | Prefix::VerbatimDisk(_)
            | Prefix::DeviceNS(_) => return p.to_path_buf(),
            _ => {}
        }
    }

    let cwd_buf = if p.is_absolute() {
        None
    } else {
        std::env::current_dir().ok()
    };

    let mut prefix_kind: Option<Prefix<'_>> = None;
    let mut has_root = false;
    let mut segments: Vec<&OsStr> = Vec::new();

    if p.is_absolute() {
        for comp in p.components() {
            push_path_component(comp, &mut prefix_kind, &mut has_root, &mut segments);
        }
    } else if let Some(ref cwd) = cwd_buf {
        let mut p_comps = p.components();
        match p_comps.next() {
            Some(Component::RootDir) => {
                if let Some(Component::Prefix(cpr)) = cwd.components().next() {
                    prefix_kind = Some(cpr.kind());
                }
                has_root = true;
                for comp in p_comps {
                    push_path_component(comp, &mut prefix_kind, &mut has_root, &mut segments);
                }
            }
            Some(Component::Prefix(pr)) => {
                if let Prefix::Disk(drive) = pr.kind() {
                    let same_drive = matches!(
                        cwd.components().next(),
                        Some(Component::Prefix(cpr))
                            if matches!(
                                cpr.kind(),
                                Prefix::Disk(cd) | Prefix::VerbatimDisk(cd)
                                    if cd.eq_ignore_ascii_case(&drive)
                            )
                    );
                    if same_drive {
                        for comp in cwd.components() {
                            push_path_component(
                                comp,
                                &mut prefix_kind,
                                &mut has_root,
                                &mut segments,
                            );
                        }
                        for comp in p_comps {
                            push_path_component(
                                comp,
                                &mut prefix_kind,
                                &mut has_root,
                                &mut segments,
                            );
                        }
                    } else {
                        return p.to_path_buf();
                    }
                } else {
                    return p.to_path_buf();
                }
            }
            first => {
                for comp in cwd.components() {
                    push_path_component(comp, &mut prefix_kind, &mut has_root, &mut segments);
                }
                if let Some(comp) = first {
                    push_path_component(comp, &mut prefix_kind, &mut has_root, &mut segments);
                }
                for comp in p_comps {
                    push_path_component(comp, &mut prefix_kind, &mut has_root, &mut segments);
                }
            }
        }
    } else {
        return p.to_path_buf();
    }

    let mut normalized = OsString::new();
    let extended = match (prefix_kind, has_root) {
        (Some(Prefix::Disk(d) | Prefix::VerbatimDisk(d)), true) => {
            let drive = char::from(d);
            normalized.push(format!("{drive}:\\"));
            let mut ext = OsString::from(format!("\\\\?\\{drive}:\\"));
            for (i, seg) in segments.iter().enumerate() {
                if i > 0 {
                    normalized.push("\\");
                    ext.push("\\");
                }
                normalized.push(seg);
                ext.push(seg);
            }
            ext
        }
        (Some(Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share)), _) => {
            normalized.push("\\\\");
            normalized.push(server);
            normalized.push("\\");
            normalized.push(share);
            normalized.push("\\");
            let mut ext = OsString::from("\\\\?\\UNC\\");
            ext.push(server);
            ext.push("\\");
            ext.push(share);
            ext.push("\\");
            for (i, seg) in segments.iter().enumerate() {
                if i > 0 {
                    normalized.push("\\");
                    ext.push("\\");
                }
                normalized.push(seg);
                ext.push(seg);
            }
            ext
        }
        _ => return p.to_path_buf(),
    };

    if normalized.encode_wide().count() >= EXTENDED_PATH_THRESHOLD {
        PathBuf::from(extended)
    } else {
        PathBuf::from(normalized)
    }
}

#[cfg(windows)]
fn fs_path(p: &Path) -> PathBuf {
    to_extended_win_path(p)
}

#[cfg(not(windows))]
fn fs_path(p: &Path) -> PathBuf {
    p.to_path_buf()
}

pub fn ensure_dir_exists(dir: &Path) -> Result<(), PlatformError> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    let ext = fs_path(dir);
    std::fs::create_dir_all(&ext)
        .map_err(|e| PlatformError::Io(format!("create directory {}: {e}", dir.display())))
}

pub fn path_exists_extended(path: &Path) -> bool {
    std::fs::metadata(fs_path(path)).is_ok()
}

pub fn file_len_extended(path: &Path) -> u64 {
    std::fs::metadata(fs_path(path))
        .map(|m| m.len())
        .unwrap_or(0)
}

pub fn preflight_destination_writable(path: &Path) -> Result<(), PlatformError> {
    let ext = fs_path(path);
    match std::fs::metadata(&ext) {
        Ok(meta) => {
            if meta.is_dir() {
                return Err(PlatformError::Io(format!(
                    "destination is a directory: {}",
                    path.display()
                )));
            }
            if meta.permissions().readonly() {
                return Err(PlatformError::Io(format!(
                    "destination is read-only: {}",
                    path.display()
                )));
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(PlatformError::Io(format!(
            "inspect destination {}: {err}",
            path.display()
        ))),
    }
}

#[cfg(windows)]
fn to_wide_path(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let ext = to_extended_win_path(p);
    ext.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn current_process_creation_time() -> u64 {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: `GetCurrentProcess` returns a valid pseudo-handle and all FILETIME pointers are valid.
    let ok = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    };
    if ok.is_ok() {
        (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime)
    } else {
        0
    }
}

#[cfg(windows)]
fn is_process_instance_alive(pid: u32, expected_creation_100ns: u64) -> bool {
    use windows::Win32::Foundation::{CloseHandle, FILETIME, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` only queries lifetime/timestamps.
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };

    let mut exit_code: u32 = 0;
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();

    // SAFETY: `handle` is a valid process handle owned by this scope until `CloseHandle`.
    unsafe {
        let still_running = GetExitCodeProcess(handle, &mut exit_code).is_ok()
            && exit_code == STILL_ACTIVE.0 as u32;
        let same_instance = if still_running && expected_creation_100ns != 0 {
            if GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user).is_ok() {
                let actual =
                    (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
                actual == expected_creation_100ns
            } else {
                false
            }
        } else {
            still_running
        };
        let _ = CloseHandle(handle);
        same_instance
    }
}

#[cfg(windows)]
fn available_disk_bytes(dir: &Path) -> Result<u64, PlatformError> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::PCWSTR;

    let wide = to_wide_path(dir);
    let mut free_for_caller: u64 = 0;
    // SAFETY: `wide` is NUL-terminated UTF-16 and `free_for_caller` is a valid out-pointer.
    unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free_for_caller),
            None,
            None,
        )
    }
    .map_err(|e| PlatformError::Win32(format!("GetDiskFreeSpaceExW({}): {e}", dir.display())))?;
    Ok(free_for_caller)
}

#[cfg(windows)]
fn create_shared_empty_file(path: &Path) -> Result<(), PlatformError> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let ext = to_extended_win_path(path);
    OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
        .open(&ext)
        .map_err(|e| PlatformError::Io(format!("create staging file {}: {e}", path.display())))?;
    Ok(())
}

#[cfg(windows)]
fn rename_no_overwrite(src: &Path, dst: &Path) -> Result<(), PlatformError> {
    use windows::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
    use windows::core::PCWSTR;

    let ext_dst = to_extended_win_path(dst);
    let w_src = to_wide_path(src);
    let w_dst = to_wide_path(&ext_dst);
    // SAFETY: Both paths are NUL-terminated UTF-16; omitting MOVEFILE_REPLACE_EXISTING fails if `dst` exists.
    unsafe {
        MoveFileExW(
            PCWSTR(w_src.as_ptr()),
            PCWSTR(w_dst.as_ptr()),
            MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|e| {
        if ext_dst.exists() {
            PlatformError::DestinationExists(dst.to_path_buf())
        } else {
            PlatformError::Win32(format!("MoveFileExW failed: {e}"))
        }
    })
}

#[cfg(windows)]
fn try_ntfs_posix_rename(src: &Path, dst: &Path) -> Result<(), u32> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{CloseHandle, GetLastError};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, DELETE, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileRenameInfoEx, OPEN_EXISTING, SetFileInformationByHandle,
    };
    use windows::core::PCWSTR;

    const FILE_RENAME_FLAG_REPLACE_IF_EXISTS: u32 = 0x0000_0001;
    const FILE_RENAME_FLAG_POSIX_SEMANTICS: u32 = 0x0000_0002;

    let w_src = to_wide_path(src);
    // SAFETY: Opens existing staging file with DELETE permission and full sharing.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(w_src.as_ptr()),
            DELETE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(|e| (e.code().0 & 0xFFFF) as u32)?;

    let ext_dst = to_extended_win_path(dst);
    let dst_utf16: Vec<u16> = ext_dst.as_os_str().encode_wide().collect();
    let name_bytes = dst_utf16.len() * 2;
    // FILE_RENAME_INFO layout on 64-bit Windows:
    // +0: Flags (u32, padded to 8 bytes)
    // +8: RootDirectory (HANDLE / usize)
    // +16: FileNameLength (u32, bytes without NUL)
    // +20: FileName ([u16], followed by trailing NUL)
    let total_size = 20 + name_bytes + 2;
    let mut buf = vec![0u8; total_size];
    let flags: u32 = FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS;
    buf[0..4].copy_from_slice(&flags.to_le_bytes());
    buf[16..20].copy_from_slice(&(name_bytes as u32).to_le_bytes());
    for (i, unit) in dst_utf16.iter().enumerate() {
        let off = 20 + i * 2;
        buf[off..off + 2].copy_from_slice(&unit.to_le_bytes());
    }

    // SAFETY: `handle` is live and `buf` encodes a valid `FILE_RENAME_INFO` with exact `total_size`.
    let res = unsafe {
        SetFileInformationByHandle(
            handle,
            FileRenameInfoEx,
            buf.as_ptr().cast::<c_void>(),
            total_size as u32,
        )
    };
    let err_code = match res {
        Ok(()) => None,
        Err(e) => {
            // SAFETY: Capture Win32 error immediately after the failing call before CloseHandle can clobber it.
            let raw = unsafe { GetLastError().0 };
            let code = if raw != 0 {
                raw
            } else {
                (e.code().0 & 0xFFFF) as u32
            };
            Some(code)
        }
    };
    // SAFETY: Close file handle before returning.
    unsafe {
        let _ = CloseHandle(handle);
    }

    match err_code {
        None => Ok(()),
        Some(code) => Err(code),
    }
}

#[cfg(windows)]
fn replace_with_retries<F>(part: &Path, dest: &Path, hook: &mut F) -> Result<(), PlatformError>
where
    F: FnMut(CommitFaultPoint, &Path),
{
    use windows::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    use windows::core::PCWSTR;

    let mut last_err = String::new();

    for (attempt, &delay) in TRANSIENT_IO_RETRY_DELAYS_MS.iter().enumerate() {
        match try_ntfs_posix_rename(part, dest) {
            Ok(()) => return Ok(()),
            Err(code) => {
                // ERROR_INVALID_PARAMETER (87) or ERROR_NOT_SUPPORTED (50): exFAT / FAT32 / SMB fallback.
                if code == 87 || code == 50 {
                    let w_src = to_wide_path(part);
                    let w_dst = to_wide_path(dest);
                    // SAFETY: Both paths are valid NUL-terminated UTF-16.
                    match unsafe {
                        MoveFileExW(
                            PCWSTR(w_src.as_ptr()),
                            PCWSTR(w_dst.as_ptr()),
                            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                        )
                    } {
                        Ok(()) => return Ok(()),
                        Err(e) => last_err = format!("MoveFileExW fallback failed: {e}"),
                    }
                } else {
                    last_err =
                        format!("SetFileInformationByHandle(FileRenameInfoEx) Win32 error {code}");
                }
            }
        }
        if attempt == 0 {
            hook(CommitFaultPoint::DuringReplaceLockedRetry, part);
        }
        if attempt + 1 < TRANSIENT_IO_RETRY_DELAYS_MS.len() {
            thread::sleep(Duration::from_millis(delay));
        }
    }

    Err(PlatformError::ReplaceLocked {
        verified_part: part.to_path_buf(),
        dest: dest.to_path_buf(),
        reason: last_err,
    })
}

#[cfg(not(windows))]
fn current_process_creation_time() -> u64 {
    0
}
#[cfg(not(windows))]
fn is_process_instance_alive(_pid: u32, _ctime: u64) -> bool {
    false
}
#[cfg(not(windows))]
fn available_disk_bytes(_dir: &Path) -> Result<u64, PlatformError> {
    Ok(u64::MAX)
}
#[cfg(not(windows))]
fn create_shared_empty_file(path: &Path) -> Result<(), PlatformError> {
    fs::write(path, []).map_err(|e| PlatformError::Io(e.to_string()))
}
#[cfg(not(windows))]
fn rename_no_overwrite(src: &Path, dst: &Path) -> Result<(), PlatformError> {
    if dst.exists() {
        return Err(PlatformError::DestinationExists(dst.to_path_buf()));
    }
    fs::rename(src, dst).map_err(|e| PlatformError::Io(e.to_string()))
}
#[cfg(not(windows))]
fn replace_with_retries<F>(part: &Path, dest: &Path, _hook: &mut F) -> Result<(), PlatformError>
where
    F: FnMut(CommitFaultPoint, &Path),
{
    fs::rename(part, dest).map_err(|e| PlatformError::Io(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_test_dir(tag: &str) -> PathBuf {
        let seq = UNIQUE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shear_commit_{tag}_{}_{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn atomic_new_file_commit_and_clobber_protection() {
        let dir = unique_test_dir("newfile");
        let journal = dir.join("journal.tsv");
        let dest = dir.join("clip-cut.mp4");

        let stage = StageHandle::prepare(&dest, journal.clone()).unwrap();
        fs::write(stage.part_path(), b"cut-video-bytes").unwrap();
        let final_path = stage.commit(&OutputPolicy::NewFile(dest.clone())).unwrap();
        assert_eq!(final_path, dest);
        assert_eq!(fs::read(&dest).unwrap(), b"cut-video-bytes");
        assert!(read_journal(&journal).is_empty());

        let stage2 = StageHandle::prepare(&dest, journal.clone()).unwrap();
        fs::write(stage2.part_path(), b"second-attempt").unwrap();
        let part2 = stage2.part_path().to_path_buf();
        let err = stage2
            .commit(&OutputPolicy::NewFile(dest.clone()))
            .unwrap_err();
        assert!(matches!(err, PlatformError::DestinationExists(_)));
        assert_eq!(fs::read(&dest).unwrap(), b"cut-video-bytes");
        assert!(!part2.exists());
        assert!(read_journal(&journal).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_replace_existing_overwrites_cleanly_on_ntfs() {
        let dir = unique_test_dir("replace");
        let journal = dir.join("journal.tsv");
        let dest = dir.join("original.mp4");
        fs::write(&dest, b"original-payload").unwrap();

        let stage = StageHandle::prepare(&dest, journal.clone()).unwrap();
        fs::write(stage.part_path(), b"new-verified-payload").unwrap();
        stage
            .commit(&OutputPolicy::ReplaceExisting(dest.clone()))
            .unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"new-verified-payload");
        assert!(read_journal(&journal).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconciles_dead_pid_orphans_while_preserving_live_process_staging() {
        let dir = unique_test_dir("orphan");
        let journal = dir.join("journal.tsv");
        let dead_part = dir.join(".dead.lossless.part.mp4");
        let live_part = dir.join(".live.lossless.part.mp4");
        fs::write(&dead_part, b"orphan").unwrap();
        fs::write(&live_part, b"in-flight").unwrap();

        write_journal(
            &journal,
            &[
                JournalEntry {
                    part_path: dead_part.clone(),
                    creator_pid: 999_999,
                    creation_time_100ns: 12345,
                },
                JournalEntry {
                    part_path: live_part.clone(),
                    creator_pid: std::process::id(),
                    creation_time_100ns: current_process_creation_time(),
                },
            ],
        )
        .unwrap();

        let cleaned = reconcile_orphaned_parts(&journal);
        assert_eq!(cleaned, vec![dead_part.clone()]);
        assert!(!dead_part.exists());
        assert!(live_part.exists());
        assert_eq!(read_journal(&journal).len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preflight_rejects_impossibly_large_output() {
        let dir = unique_test_dir("space");
        let err = preflight_disk_space(&dir, u64::MAX / 2).unwrap_err();
        assert!(matches!(err, PlatformError::InsufficientDiskSpace { .. }));
        assert!(preflight_disk_space_with_required(&dir, 1024).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn commit_preserves_modified_time_on_new_file() {
        let dir = unique_test_dir("mtime_new");
        let journal = dir.join("journal.tsv");
        let src = dir.join("old-clip.mp4");
        let dest = dir.join("old-clip-cut.mp4");
        let old_ts = SystemTime::now() - Duration::from_secs(90 * 86_400);

        let f = fs::File::create(&src).unwrap();
        f.set_modified(old_ts).unwrap();
        drop(f);
        let expected = read_file_modified_time(&src).unwrap();

        let mut stage = StageHandle::prepare(&dest, journal).unwrap();
        fs::write(stage.part_path(), b"trimmed-payload").unwrap();
        stage.sync_to_disk().unwrap();
        stage.set_preserve_modified(Some(expected));
        stage.commit(&OutputPolicy::NewFile(dest.clone())).unwrap();

        let actual = fs::metadata(&dest).unwrap().modified().unwrap();
        assert_eq!(actual, expected);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn commit_preserves_modified_time_on_replace_existing() {
        let dir = unique_test_dir("mtime_replace");
        let journal = dir.join("journal.tsv");
        let dest = dir.join("original.mp4");
        let old_ts = SystemTime::now() - Duration::from_secs(90 * 86_400);

        fs::write(&dest, b"original-payload").unwrap();
        let f = OpenOptions::new().write(true).open(&dest).unwrap();
        f.set_modified(old_ts).unwrap();
        drop(f);
        let expected = read_file_modified_time(&dest).unwrap();

        let mut stage = StageHandle::prepare(&dest, journal).unwrap();
        fs::write(stage.part_path(), b"replaced-payload").unwrap();
        stage.sync_to_disk().unwrap();
        stage.set_preserve_modified(Some(expected));
        stage
            .commit(&OutputPolicy::ReplaceExisting(dest.clone()))
            .unwrap();

        assert_eq!(fs::read(&dest).unwrap(), b"replaced-payload");
        let actual = fs::metadata(&dest).unwrap().modified().unwrap();
        assert_eq!(actual, expected);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn commit_without_preserve_modified_keeps_fresh_timestamp() {
        let dir = unique_test_dir("mtime_fresh");
        let journal = dir.join("journal.tsv");
        let dest = dir.join("stripped-cut.mp4");
        let threshold = SystemTime::now() - Duration::from_secs(60);

        let stage = StageHandle::prepare(&dest, journal).unwrap();
        fs::write(stage.part_path(), b"stripped-payload").unwrap();
        stage.commit(&OutputPolicy::NewFile(dest.clone())).unwrap();

        let actual = fs::metadata(&dest).unwrap().modified().unwrap();
        assert!(actual >= threshold);
        let _ = fs::remove_dir_all(&dir);
    }

    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(fs_path(&self.0));
        }
    }

    #[test]
    fn new_file_collision_deletes_staged_part_and_clears_journal() {
        let dir = TempDirGuard(unique_test_dir("newfile_collision"));
        let journal = dir.0.join("journal.tsv");
        let existing = dir.0.join("existing.mp4");
        fs::write(&existing, b"original-bytes").unwrap();

        let stage = StageHandle::prepare(&existing, journal.clone()).unwrap();
        let part_path = stage.part_path().to_path_buf();
        fs::write(&part_path, b"staged-duplicate").unwrap();
        assert!(part_path.exists());
        assert_eq!(read_journal(&journal).len(), 1);

        let err = stage
            .commit(&OutputPolicy::NewFile(existing.clone()))
            .unwrap_err();
        assert!(
            matches!(err, PlatformError::DestinationExists(ref p) if p == &existing),
            "expected DestinationExists, got {err:?}"
        );
        assert!(
            !part_path.exists(),
            "colliding NewFile commit must delete staged part file"
        );
        assert!(
            read_journal(&journal).is_empty(),
            "colliding NewFile commit must remove journal entry"
        );
        assert_eq!(fs::read(&existing).unwrap(), b"original-bytes");
    }

    #[test]
    fn commit_clears_journal_when_sync_fails() {
        let dir = TempDirGuard(unique_test_dir("sync_fail"));
        let journal = dir.0.join("journal.tsv");
        let dest = dir.0.join("clip.mp4");

        let stage = StageHandle::prepare(&dest, journal.clone()).unwrap();
        let part_path = stage.part_path().to_path_buf();
        assert_eq!(read_journal(&journal).len(), 1);
        fs::remove_file(&part_path).unwrap();

        let err = stage
            .commit(&OutputPolicy::NewFile(dest.clone()))
            .unwrap_err();
        assert!(matches!(err, PlatformError::Io(_)));
        assert!(read_journal(&journal).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn replace_locked_preserves_verified_part_across_reconcile() {
        struct RestorePermsGuard {
            path: PathBuf,
            perms: fs::Permissions,
        }
        impl Drop for RestorePermsGuard {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.path, self.perms.clone());
            }
        }

        let dir = TempDirGuard(unique_test_dir("replace_locked"));
        let journal = dir.0.join("journal.tsv");
        let readonly_dest = dir.0.join("locked.mp4");
        fs::write(&readonly_dest, b"original-locked").unwrap();

        let orig_perms = fs::metadata(&readonly_dest).unwrap().permissions();
        let mut ro_perms = orig_perms.clone();
        ro_perms.set_readonly(true);
        fs::set_permissions(&readonly_dest, ro_perms).unwrap();
        let _restore = RestorePermsGuard {
            path: readonly_dest.clone(),
            perms: orig_perms,
        };

        let stage = StageHandle::prepare(&readonly_dest, journal.clone()).unwrap();
        fs::write(stage.part_path(), b"verified-cut-bytes").unwrap();
        let expected_part = stage.part_path().to_path_buf();

        let err = stage
            .commit(&OutputPolicy::ReplaceExisting(readonly_dest.clone()))
            .unwrap_err();
        let (verified_part, reason) = match err {
            PlatformError::ReplaceLocked {
                verified_part,
                dest,
                reason,
            } => {
                assert_eq!(dest, readonly_dest);
                (verified_part, reason)
            }
            other => panic!("expected ReplaceLocked, got {other:?}"),
        };

        assert_eq!(verified_part, expected_part);
        assert!(
            !reason.contains("error 0"),
            "Win32 error code must not be clobbered to 0: {reason}"
        );
        assert!(
            verified_part.exists(),
            "verified staged part must remain on disk after ReplaceLocked"
        );
        assert_eq!(fs::read(&verified_part).unwrap(), b"verified-cut-bytes");
        assert_eq!(fs::read(&readonly_dest).unwrap(), b"original-locked");
        assert!(
            read_journal(&journal)
                .iter()
                .all(|e| e.part_path != verified_part),
            "verified part must be removed from staging journal after ReplaceLocked"
        );

        let cleaned = reconcile_orphaned_parts(&journal);
        assert!(cleaned.is_empty());
        assert!(verified_part.exists());
    }

    #[cfg(windows)]
    #[test]
    fn long_directory_path_over_350_chars_succeeds_end_to_end() {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };

        let root = TempDirGuard(unique_test_dir("long_dir"));
        let mut deep_dir = root.0.clone();
        for idx in 0..8 {
            deep_dir.push(format!(
                "level_{idx:02}_nested_directory_segment_for_long_path_test"
            ));
        }
        assert!(
            deep_dir.as_os_str().encode_wide().count() >= 350,
            "test dir must exceed 350 chars, got {}",
            deep_dir.as_os_str().encode_wide().count()
        );

        fs::create_dir_all(to_extended_win_path(&deep_dir)).unwrap();
        let avail = preflight_disk_space(&deep_dir, 1024).unwrap();
        assert!(avail >= 1024);

        let journal = root.0.join("journal.tsv");
        let dest = deep_dir.join("created_by_prepare").join("deep-clip.mp4");

        let stage = StageHandle::prepare(&dest, journal.clone()).unwrap();
        fs::write(to_extended_win_path(stage.part_path()), b"deep-new-bytes").unwrap();
        stage.sync_to_disk().unwrap();
        let committed = stage.commit(&OutputPolicy::NewFile(dest.clone())).unwrap();
        assert_eq!(committed, dest);
        assert_eq!(
            fs::read(to_extended_win_path(&dest)).unwrap(),
            b"deep-new-bytes"
        );
        assert!(read_journal(&journal).is_empty());

        let stage_dup = StageHandle::prepare(&dest, journal.clone()).unwrap();
        let dup_part = stage_dup.part_path().to_path_buf();
        fs::write(to_extended_win_path(&dup_part), b"dup-bytes").unwrap();
        let err = stage_dup
            .commit(&OutputPolicy::NewFile(dest.clone()))
            .unwrap_err();
        assert!(matches!(err, PlatformError::DestinationExists(_)));
        assert!(!to_extended_win_path(&dup_part).exists());
        assert!(read_journal(&journal).is_empty());

        let _reader = OpenOptions::new()
            .read(true)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
            .open(to_extended_win_path(&dest))
            .unwrap();
        let stage2 = StageHandle::prepare(&dest, journal.clone()).unwrap();
        fs::write(
            to_extended_win_path(stage2.part_path()),
            b"deep-replaced-bytes",
        )
        .unwrap();
        stage2.sync_to_disk().unwrap();
        let committed2 = stage2
            .commit(&OutputPolicy::ReplaceExisting(dest.clone()))
            .unwrap();
        assert_eq!(committed2, dest);
        assert_eq!(
            fs::read(to_extended_win_path(&dest)).unwrap(),
            b"deep-replaced-bytes"
        );
        assert!(read_journal(&journal).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn long_ascii_and_unicode_filenames_prepare_and_commit() {
        use std::os::windows::ffi::OsStrExt;

        let dir = TempDirGuard(unique_test_dir("long_names"));
        let journal = dir.0.join("journal.tsv");

        let ascii_219 = format!("{}.mp4", "n".repeat(215));
        assert_eq!(ascii_219.chars().count(), 219);
        let dest_ascii = dir.0.join(&ascii_219);
        let stage = StageHandle::prepare(&dest_ascii, journal.clone()).unwrap();
        let part_units = stage.part_path().file_name().unwrap().encode_wide().count();
        assert!(
            part_units <= MAX_PART_NAME_UTF16,
            "staged filename must stay <= {MAX_PART_NAME_UTF16} UTF-16 units, got {part_units}"
        );
        fs::write(to_extended_win_path(stage.part_path()), b"ascii-219").unwrap();
        stage.sync_to_disk().unwrap();
        let committed = stage
            .commit(&OutputPolicy::NewFile(dest_ascii.clone()))
            .unwrap();
        assert_eq!(committed, dest_ascii);
        assert_eq!(
            fs::read(to_extended_win_path(&dest_ascii)).unwrap(),
            b"ascii-219"
        );
        assert!(read_journal(&journal).is_empty());

        let unicode_250 = format!("{}.mp4", "あ".repeat(246));
        assert_eq!(unicode_250.chars().count(), 250);
        let dest_unicode = dir.0.join(&unicode_250);
        let stage_u = StageHandle::prepare(&dest_unicode, journal.clone()).unwrap();
        let part_units_u = stage_u
            .part_path()
            .file_name()
            .unwrap()
            .encode_wide()
            .count();
        assert!(
            part_units_u <= MAX_PART_NAME_UTF16,
            "unicode staged filename must stay <= {MAX_PART_NAME_UTF16} UTF-16 units, got {part_units_u}"
        );
        fs::write(to_extended_win_path(stage_u.part_path()), b"unicode-250").unwrap();
        stage_u.sync_to_disk().unwrap();
        let committed_u = stage_u
            .commit(&OutputPolicy::NewFile(dest_unicode.clone()))
            .unwrap();
        assert_eq!(committed_u, dest_unicode);
        assert_eq!(
            fs::read(to_extended_win_path(&dest_unicode)).unwrap(),
            b"unicode-250"
        );
        assert!(read_journal(&journal).is_empty());

        let emoji_244 = format!("{}.mp4", "🎬".repeat(120));
        let dest_emoji = dir.0.join(&emoji_244);
        let stage_e = StageHandle::prepare(&dest_emoji, journal.clone()).unwrap();
        let part_units_e = stage_e
            .part_path()
            .file_name()
            .unwrap()
            .encode_wide()
            .count();
        assert!(part_units_e <= MAX_PART_NAME_UTF16);
        fs::write(to_extended_win_path(stage_e.part_path()), b"emoji-244").unwrap();
        stage_e.sync_to_disk().unwrap();
        stage_e
            .commit(&OutputPolicy::NewFile(dest_emoji.clone()))
            .unwrap();
        assert_eq!(
            fs::read(to_extended_win_path(&dest_emoji)).unwrap(),
            b"emoji-244"
        );
        assert!(read_journal(&journal).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn extended_win_path_normalizes_drive_and_unc_paths() {
        let long_tail = "a".repeat(250);
        let drive_long = PathBuf::from(format!("C:/dir/sub/../{long_tail}/clip.mp4"));
        assert_eq!(
            to_extended_win_path(&drive_long),
            PathBuf::from(format!(r"\\?\C:\dir\{long_tail}\clip.mp4"))
        );

        let unc_long = PathBuf::from(format!("//fileserver/media/sub/../{long_tail}/clip.mp4"));
        assert_eq!(
            to_extended_win_path(&unc_long),
            PathBuf::from(format!(r"\\?\UNC\fileserver\media\{long_tail}\clip.mp4"))
        );

        let already_verbatim = PathBuf::from(format!(r"\\?\C:\dir\{long_tail}\clip.mp4"));
        assert_eq!(to_extended_win_path(&already_verbatim), already_verbatim);

        let relative = PathBuf::from("alpha/beta/../gamma.mp4");
        let resolved = to_extended_win_path(&relative);
        assert!(resolved.is_absolute());
        assert!(resolved.ends_with(Path::new("alpha").join("gamma.mp4")));
    }

    #[cfg(windows)]
    #[test]
    fn prepare_and_commit_fall_back_to_out_when_stem_budget_is_tiny() {
        let dir = TempDirGuard(unique_test_dir("tiny_stem_budget"));
        let journal = dir.0.join("journal.tsv");
        let long_ext = "x".repeat(198);
        let dest = dir.0.join(format!("very_long_stem_name.{long_ext}"));

        let stage = StageHandle::prepare(&dest, journal.clone()).unwrap();
        let part_name = stage
            .part_path()
            .file_name()
            .unwrap()
            .to_str()
            .expect("ascii part filename");
        assert!(
            part_name.starts_with(".out."),
            "expected .out. fallback for tiny stem budget, got {part_name}"
        );
        assert!(part_name.ends_with(&format!(".lossless.part.{long_ext}")));

        fs::write(to_extended_win_path(stage.part_path()), b"tiny-budget").unwrap();
        stage.sync_to_disk().unwrap();
        stage.commit(&OutputPolicy::NewFile(dest.clone())).unwrap();
        assert_eq!(
            fs::read(to_extended_win_path(&dest)).unwrap(),
            b"tiny-budget"
        );
        assert!(read_journal(&journal).is_empty());
    }

    #[cfg(windows)]
    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn preflight_destination_writable_rejects_readonly_and_directories() {
        let dir = TempDirGuard(unique_test_dir("preflight_writable"));
        let missing = dir.0.join("fresh.mp4");
        assert!(preflight_destination_writable(&missing).is_ok());

        let subdir = dir.0.join("folder.mp4");
        ensure_dir_exists(&subdir).unwrap();
        assert!(preflight_destination_writable(&subdir).is_err());

        let readonly_file = dir.0.join("locked.mp4");
        fs::write(&readonly_file, b"sentinel").unwrap();
        let mut perms = fs::metadata(&readonly_file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&readonly_file, perms).unwrap();

        let err = preflight_destination_writable(&readonly_file)
            .expect_err("read-only destination must be rejected upfront");
        assert!(err.to_string().contains("read-only"), "got: {err}");

        let mut writable = fs::metadata(&readonly_file).unwrap().permissions();
        writable.set_readonly(false);
        fs::set_permissions(&readonly_file, writable).unwrap();
        assert!(preflight_destination_writable(&readonly_file).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn extended_length_journal_path_leaves_no_stray_lock_or_tmp_files() {
        use std::os::windows::ffi::OsStrExt;

        let root = TempDirGuard(unique_test_dir("long_journal"));
        let mut deep_dir = root.0.clone();
        for idx in 0..7 {
            deep_dir.push(format!("journal_nested_segment_{idx:02}_for_extended_path"));
        }
        assert!(deep_dir.as_os_str().encode_wide().count() >= 300);

        let journal = deep_dir.join("staging-journal.tsv");
        let dest = deep_dir.join("clip.mp4");
        let stage = StageHandle::prepare(&dest, journal.clone()).unwrap();
        fs::write(to_extended_win_path(stage.part_path()), b"extended-journal").unwrap();
        stage.sync_to_disk().unwrap();
        stage.commit(&OutputPolicy::NewFile(dest.clone())).unwrap();

        assert_eq!(
            fs::read(to_extended_win_path(&dest)).unwrap(),
            b"extended-journal"
        );
        assert!(read_journal(&journal).is_empty());
        assert!(reconcile_orphaned_parts(&journal).is_empty());

        let mut names: Vec<_> = fs::read_dir(to_extended_win_path(&deep_dir))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["clip.mp4", "staging-journal.tsv"]);
    }
}
