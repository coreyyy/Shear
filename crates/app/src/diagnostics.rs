use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use shear_win_platform::diagnostics::{
    SystemDiagnostics, capture_module_rva_frames, collect_system_diagnostics,
    install_unhandled_exception_filter,
};

pub const MAX_CRASH_LOG_BYTES: usize = 128 * 1024;
pub const MAX_SESSION_LOG_BYTES: usize = 64 * 1024;
const SESSION_RING_CAPACITY: usize = 128;

static SYSTEM_INFO: OnceLock<SystemDiagnostics> = OnceLock::new();
static SESSION_EVENTS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

#[derive(Clone, Debug, Default)]
pub struct RuntimeDiagnosticsContext {
    pub media_bin_dir: Option<PathBuf>,
    pub active_vo: String,
    pub active_hwdec: String,
    pub dpi_scale_pct: Option<u32>,
    pub window_size: Option<(f32, f32)>,
    pub prefs_summary: Option<String>,
    pub encoders_summary: Option<String>,
}

pub fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub fn git_sha() -> &'static str {
    option_env!("SHEAR_GIT_SHA").unwrap_or("unknown")
}

pub fn build_profile() -> &'static str {
    if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    }
}

pub fn system_diagnostics() -> &'static SystemDiagnostics {
    SYSTEM_INFO.get_or_init(collect_system_diagnostics)
}

pub fn format_utc_timestamp(now: SystemTime) -> String {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let hh = sod / 3600;
    let mm = (sod % 3600) / 60;
    let ss = sod % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

pub fn format_compact_utc_stamp(now: SystemTime) -> String {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let hh = sod / 3600;
    let mm = (sod % 3600) / 60;
    let ss = sod % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}{month:02}{day:02}-{hh:02}{mm:02}{ss:02}Z")
}

fn civil_from_days(days_since_unix_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_unix_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

pub fn app_data_dir_from(local_appdata: Option<&OsStr>, temp_dir: &Path) -> PathBuf {
    local_appdata
        .filter(|v| !v.is_empty())
        .map(|base| PathBuf::from(base).join("Shear"))
        .unwrap_or_else(|| temp_dir.join("Shear"))
}

pub fn crash_log_path_from(local_appdata: Option<&OsStr>, temp_dir: &Path) -> PathBuf {
    local_appdata
        .filter(|v| !v.is_empty())
        .map(|base| PathBuf::from(base).join("Shear").join("last-crash.log"))
        .unwrap_or_else(|| temp_dir.join("shear-crash.log"))
}

pub fn session_log_path_from(local_appdata: Option<&OsStr>, temp_dir: &Path) -> PathBuf {
    local_appdata
        .filter(|v| !v.is_empty())
        .map(|base| PathBuf::from(base).join("Shear").join("session.log"))
        .unwrap_or_else(|| temp_dir.join("shear-session.log"))
}

pub fn crash_log_path() -> PathBuf {
    let local_appdata = std::env::var_os("LOCALAPPDATA");
    crash_log_path_from(local_appdata.as_deref(), &std::env::temp_dir())
}

pub fn session_log_path() -> PathBuf {
    let local_appdata = std::env::var_os("LOCALAPPDATA");
    session_log_path_from(local_appdata.as_deref(), &std::env::temp_dir())
}

pub fn default_diagnostics_report_path() -> PathBuf {
    let local_appdata = std::env::var_os("LOCALAPPDATA");
    let dir = app_data_dir_from(local_appdata.as_deref(), &std::env::temp_dir());
    dir.join(format!(
        "shear-diagnostics-{}.txt",
        format_compact_utc_stamp(SystemTime::now())
    ))
}

fn replace_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_owned();
    }
    let lower_h = haystack.to_ascii_lowercase();
    let lower_n = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(haystack.len());
    let mut i = 0usize;
    while let Some(rel) = lower_h[i..].find(&lower_n) {
        let pos = i + rel;
        out.push_str(&haystack[i..pos]);
        out.push_str(replacement);
        i = pos + lower_n.len();
    }
    out.push_str(&haystack[i..]);
    out
}

fn redact_users_segments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let rest = &input[i..];
        let lower = rest.to_ascii_lowercase();
        let prefix_len =
            if i > 0 && (lower.starts_with(":\\users\\") || lower.starts_with(":/users/")) {
                Some(8usize)
            } else {
                None
            };
        if let Some(plen) = prefix_len {
            out.push_str(&rest[..plen]);
            let after_users = &rest[plen..];
            let seg_end = after_users
                .find(['\\', '/', ' ', '\t', '\r', '\n', '"', '\'', ')', ',', ';'])
                .unwrap_or(after_users.len());
            if seg_end > 0 {
                out.push_str("<USER>");
                i += plen + seg_end;
                continue;
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_unc_paths(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < input.len() {
        let rest = &input[i..];
        if rest.starts_with(r"\\") && !rest.starts_with(r"\\?\") && !rest.starts_with(r"\\.\") {
            let tail = &rest[2..];
            let end = tail
                .find([' ', '\t', '\r', '\n', '"', '\'', ')', ',', ';'])
                .unwrap_or(tail.len());
            if end > 2 && tail[..end].contains('\\') {
                out.push_str("<UNC_PATH>");
                i += 2 + end;
                continue;
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn replace_case_insensitive_word(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_owned();
    }
    let lower_h = haystack.to_ascii_lowercase();
    let lower_n = needle.to_ascii_lowercase();
    let bytes = haystack.as_bytes();
    let mut out = String::with_capacity(haystack.len());
    let mut i = 0usize;
    while let Some(rel) = lower_h[i..].find(&lower_n) {
        let pos = i + rel;
        let end = pos + lower_n.len();
        let left_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            out.push_str(&haystack[i..pos]);
            out.push_str(replacement);
        } else {
            out.push_str(&haystack[i..end]);
        }
        i = end;
    }
    out.push_str(&haystack[i..]);
    out
}

pub fn redact_drive_paths(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 2 < bytes.len()
            && bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && (bytes[i + 2] == b'\\' || bytes[i + 2] == b'/')
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
        {
            let rest = &input[i..];
            let delim_end = rest[3..]
                .find(['\r', '\n', '"', '\'', ')', ']', '}', ',', ';', '|', ':'])
                .map_or(rest.len(), |off| 3 + off);
            let candidate = &rest[..delim_end];
            let last_sep = candidate.rfind(['\\', '/']).unwrap_or(2);
            let leaf = &candidate[last_sep + 1..];
            let token_end = if let Some(dot) = leaf.rfind('.') {
                let ext = &leaf[dot + 1..];
                let ext_len = ext
                    .find(|c: char| !c.is_ascii_alphanumeric())
                    .unwrap_or(ext.len());
                if (1..=6).contains(&ext_len) {
                    last_sep + 1 + dot + 1 + ext_len
                } else {
                    delim_end
                }
            } else {
                delim_end
            };
            out.push_str("<PATH>");
            i += token_end.max(3);
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn redact_pii_with_env(
    text: &str,
    userprofile: Option<&str>,
    local_appdata: Option<&str>,
    appdata: Option<&str>,
    temp_dir: Option<&str>,
    username: Option<&str>,
) -> String {
    let mut out = text.to_owned();
    let mut path_pairs: Vec<(&str, &str)> = Vec::new();
    if let Some(p) = local_appdata.filter(|s| !s.is_empty()) {
        path_pairs.push((p, "<LOCALAPPDATA>"));
    }
    if let Some(p) = appdata.filter(|s| !s.is_empty()) {
        path_pairs.push((p, "<APPDATA>"));
    }
    if let Some(p) = temp_dir.filter(|s| !s.is_empty()) {
        path_pairs.push((p, "<TEMP>"));
    }
    if let Some(p) = userprofile.filter(|s| !s.is_empty()) {
        path_pairs.push((p, "<USER_HOME>"));
    }
    path_pairs.sort_by_key(|(path, _)| std::cmp::Reverse(path.len()));

    for (raw, tag) in path_pairs {
        let norm_back = raw.trim_end_matches(['\\', '/']);
        let norm_fwd = norm_back.replace('\\', "/");
        out = replace_case_insensitive(&out, norm_back, tag);
        if norm_fwd != norm_back {
            out = replace_case_insensitive(&out, &norm_fwd, tag);
        }
    }

    out = redact_users_segments(&out);
    out = redact_unc_paths(&out);
    out = redact_drive_paths(&out);

    if let Some(user) = username.filter(|s| s.len() >= 3) {
        out = replace_case_insensitive_word(&out, user, "<USER>");
    }
    out
}

pub fn redact_pii(text: &str) -> String {
    let up = std::env::var("USERPROFILE").ok();
    let local = std::env::var("LOCALAPPDATA").ok();
    let app = std::env::var("APPDATA").ok();
    let temp = std::env::var("TEMP").ok();
    let user = std::env::var("USERNAME").ok();
    redact_pii_with_env(
        text,
        up.as_deref(),
        local.as_deref(),
        app.as_deref(),
        temp.as_deref(),
        user.as_deref(),
    )
}

pub fn format_crash_header() -> String {
    let sys = system_diagnostics();
    let mut out = String::new();
    out.push_str(&format!(
        "version: {} (git={}, profile={})\n",
        app_version(),
        git_sha(),
        build_profile()
    ));
    out.push_str(&format!("os: {} ({})\n", sys.os_display, sys.arch));
    if let Some(m) = &sys.primary_module {
        out.push_str(&format!(
            "module: {} base=0x{:x} timestamp=0x{:08x} image_size=0x{:x}\n",
            m.module_name, m.base_addr, m.time_date_stamp, m.size_of_image
        ));
    }
    if sys.adapters.is_empty() {
        out.push_str("gpu_adapters: none\n");
    } else {
        let list: Vec<String> = sys
            .adapters
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let kind = if a.is_software_warp { "WARP" } else { "HW" };
                format!(
                    "[{i}] {} ({kind}, vid=0x{:04x}, did=0x{:04x}, vram={} MiB)",
                    a.description, a.vendor_id, a.device_id, a.dedicated_vram_mib
                )
            })
            .collect();
        out.push_str(&format!("gpu_adapters: {}\n", list.join("; ")));
    }
    redact_pii(&out)
}

pub fn append_bounded_log(path: &Path, entry: &str, max_bytes: usize) {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = fs::create_dir_all(parent);
    }
    let clean = redact_pii(entry);
    let existing = fs::read_to_string(path).unwrap_or_default();
    let mut combined = String::with_capacity((existing.len() + clean.len()).min(max_bytes + 1024));
    combined.push_str(&existing);
    combined.push_str(&clean);

    if combined.len() <= max_bytes {
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = file.write_all(clean.as_bytes());
        }
        return;
    }

    let target_start = combined.len().saturating_sub(max_bytes);
    let mut cut = target_start;
    while cut < combined.len() && !combined.is_char_boundary(cut) {
        cut += 1;
    }
    if let Some(nl) = combined[cut..].find('\n') {
        cut += nl + 1;
    }
    let trimmed = &combined[cut.min(combined.len())..];
    let _ = fs::write(path, trimmed);
}

pub fn record_session_event(category: &str, detail: &str) {
    let ts = format_utc_timestamp(SystemTime::now());
    let scrubbed = redact_pii(detail);
    let line = format!("{ts} [{category}] {scrubbed}\n");
    let ring = SESSION_EVENTS.get_or_init(|| Mutex::new(Vec::with_capacity(SESSION_RING_CAPACITY)));
    if let Ok(mut guard) = ring.lock() {
        if guard.len() >= SESSION_RING_CAPACITY {
            guard.remove(0);
        }
        guard.push(line.clone());
    }
    append_bounded_log(&session_log_path(), &line, MAX_SESSION_LOG_BYTES);
}

pub fn install_crash_handlers() {
    let header = format_crash_header();
    install_unhandled_exception_filter(&crash_log_path(), header.clone());

    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            *s
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.as_str()
        } else {
            "<non-string panic payload>"
        };
        let location = info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| "<unknown location>".to_owned());
        let current_thread = std::thread::current();
        let thread_name = current_thread.name().unwrap_or("<unnamed>");
        let ts = format_utc_timestamp(SystemTime::now());
        let rva_frames = capture_module_rva_frames(1, 32);
        let backtrace = std::backtrace::Backtrace::force_capture();

        let mut entry = String::new();
        entry.push_str(&format!(
            "=== Shear panic (ts={ts}, thread={thread_name}) ===\n"
        ));
        entry.push_str(&header);
        entry.push_str(&format!("location: {location}\npayload: {payload}\n"));
        if !rva_frames.is_empty() {
            entry.push_str("native_rva_frames:\n");
            for (i, f) in rva_frames.iter().enumerate() {
                entry.push_str(&format!("  #{i} {f}\n"));
            }
        }
        entry.push_str(&format!("backtrace:\n{backtrace}\n"));
        append_bounded_log(&crash_log_path(), &entry, MAX_CRASH_LOG_BYTES);
        prev(info);
    }));
}

fn summarize_media_dlls(bin_dir: Option<&Path>) -> String {
    let Some(dir) = bin_dir else {
        return "unresolved".to_owned();
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return "unreadable".to_owned();
    };
    let mut dlls: Vec<(String, u64)> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.to_ascii_lowercase().ends_with(".dll") {
                let len = e.metadata().ok().map_or(0, |m| m.len());
                Some((name, len))
            } else {
                None
            }
        })
        .collect();
    dlls.sort_by(|a, b| a.0.cmp(&b.0));
    if dlls.is_empty() {
        return "none".to_owned();
    }
    dlls.into_iter()
        .map(|(n, len)| format!("{n} ({len} B)"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn build_diagnostics_report(ctx: &RuntimeDiagnosticsContext) -> String {
    let ts = format_utc_timestamp(SystemTime::now());
    let mut out = String::new();
    out.push_str("=== Shear Diagnostics Report ===\n");
    out.push_str(&format!("generated_utc: {ts}\n"));
    out.push_str("telemetry: none\n");
    out.push_str(
        "network: only to ask GitHub for the latest version, when clicked or turned on in Settings\n",
    );
    out.push_str(&format_crash_header());
    if let Some(dpi) = ctx.dpi_scale_pct {
        out.push_str(&format!("dpi_scale_pct: {dpi}%\n"));
    }
    if let Some((w, h)) = ctx.window_size {
        out.push_str(&format!("window_logical_px: {w:.0}x{h:.0}\n"));
    }
    let vo = if ctx.active_vo.is_empty() {
        "idle"
    } else {
        ctx.active_vo.as_str()
    };
    let hwdec = if ctx.active_hwdec.is_empty() || ctx.active_hwdec.eq_ignore_ascii_case("no") {
        "Software"
    } else {
        ctx.active_hwdec.as_str()
    };
    out.push_str(&format!("playback_vo: {vo}\n"));
    out.push_str(&format!("playback_decoder: {hwdec}\n"));
    out.push_str(&format!(
        "media_dlls: {}\n",
        summarize_media_dlls(ctx.media_bin_dir.as_deref())
    ));
    if let Some(enc) = &ctx.encoders_summary {
        out.push_str(&format!("hardware_encoders: {enc}\n"));
    }
    if let Some(prefs) = &ctx.prefs_summary {
        out.push_str(&format!("prefs: {prefs}\n"));
    }

    out.push_str("\n--- Session Events (Redacted) ---\n");
    let session_disk = fs::read_to_string(session_log_path()).unwrap_or_default();
    if session_disk.trim().is_empty() {
        if let Some(ring) = SESSION_EVENTS.get()
            && let Ok(guard) = ring.lock()
            && !guard.is_empty()
        {
            for line in guard.iter() {
                out.push_str(line);
            }
        } else {
            out.push_str("(no session events recorded)\n");
        }
    } else {
        out.push_str(&session_disk);
        if !session_disk.ends_with('\n') {
            out.push('\n');
        }
    }

    out.push_str("\n--- Last Crash Log (Redacted) ---\n");
    let crash_disk = fs::read_to_string(crash_log_path()).unwrap_or_default();
    if crash_disk.trim().is_empty() {
        out.push_str("(no crash log present)\n");
    } else {
        out.push_str(&crash_disk);
        if !crash_disk.ends_with('\n') {
            out.push('\n');
        }
    }

    redact_pii(&out)
}

pub fn write_diagnostics_report(
    out_path: &Path,
    ctx: &RuntimeDiagnosticsContext,
) -> Result<PathBuf, String> {
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("create diagnostics directory: {e}"))?;
    }
    let body = build_diagnostics_report(ctx);
    fs::write(out_path, body).map_err(|e| format!("write diagnostics report: {e}"))?;
    Ok(out_path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_pii_scrubs_home_appdata_username_and_unc_paths() {
        let raw = r"Failed opening C:\Users\AliceSmith\Videos\secret_clip.mp4 (user AliceSmith) at C:\Users\AliceSmith\AppData\Local\Shear\last-crash.log and \\corp-nas\private\shoot.mov";
        let scrubbed = redact_pii_with_env(
            raw,
            Some(r"C:\Users\AliceSmith"),
            Some(r"C:\Users\AliceSmith\AppData\Local"),
            Some(r"C:\Users\AliceSmith\AppData\Roaming"),
            Some(r"C:\Users\AliceSmith\AppData\Local\Temp"),
            Some("AliceSmith"),
        );
        assert!(
            !scrubbed.contains("AliceSmith"),
            "username leaked: {scrubbed}"
        );
        assert!(
            !scrubbed.contains("corp-nas"),
            "UNC server leaked: {scrubbed}"
        );
        assert!(
            scrubbed.contains("<USER_HOME>"),
            "expected <USER_HOME>: {scrubbed}"
        );
        assert!(
            scrubbed.contains("<LOCALAPPDATA>"),
            "expected <LOCALAPPDATA>: {scrubbed}"
        );
        assert!(
            scrubbed.contains("<UNC_PATH>"),
            "expected <UNC_PATH>: {scrubbed}"
        );
    }

    #[test]
    fn redact_pii_uses_word_boundaries_for_short_usernames_and_scrubs_drive_paths() {
        let raw = r"root user opened C:\Users\root\clip.mp4 inside chroot directory";
        let scrubbed =
            redact_pii_with_env(raw, Some(r"C:\Users\root"), None, None, None, Some("root"));
        assert!(scrubbed.starts_with("<USER> user opened <USER_HOME>\\clip.mp4"));
        assert!(
            scrubbed.contains("chroot"),
            "word boundary broken: {scrubbed}"
        );

        let err = r"Failed opening D:\Private Client\2026 Shoot\secret_clip.mp4: Invalid data";
        let path_scrubbed = redact_drive_paths(err);
        assert!(
            !path_scrubbed.contains("Private Client"),
            "drive path leaked: {path_scrubbed}"
        );
        assert!(
            !path_scrubbed.contains("secret_clip"),
            "filename leaked: {path_scrubbed}"
        );
        assert!(
            path_scrubbed.contains("<PATH>: Invalid data"),
            "unexpected format: {path_scrubbed}"
        );

        let dotted_dir = r"Panic on D:\v1.2\Secret Client\clip: Access denied";
        let dotted_scrubbed = redact_pii_with_env(dotted_dir, None, None, None, None, None);
        assert!(
            !dotted_scrubbed.contains("Secret Client") && !dotted_scrubbed.contains("clip"),
            "dotted-parent drive path leaked: {dotted_scrubbed}"
        );
        assert_eq!(dotted_scrubbed, "Panic on <PATH>: Access denied");
    }

    #[test]
    fn append_bounded_log_enforces_size_cap_and_keeps_newest_entries() {
        let dir = std::env::temp_dir().join(format!("shear_diag_cap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bounded.log");

        for i in 0..20 {
            let chunk = format!("entry-{i:02}: {}\n", "a".repeat(100));
            append_bounded_log(&path, &chunk, 512);
        }

        let content = fs::read_to_string(&path).unwrap();
        assert!(
            content.len() <= 512,
            "bounded log exceeded 512 bytes: {}",
            content.len()
        );
        assert!(
            content.contains("entry-19:"),
            "newest entry missing: {content}"
        );
        assert!(
            !content.contains("entry-00:"),
            "oldest entry not rotated out: {content}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn utc_timestamp_formats_known_epoch_and_modern_date() {
        assert_eq!(format_utc_timestamp(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        let y2026 = UNIX_EPOCH + std::time::Duration::from_secs(1_767_225_600);
        assert_eq!(format_utc_timestamp(y2026), "2026-01-01T00:00:00Z");
    }

    #[test]
    fn diagnostics_report_contains_required_sections_and_no_pii() {
        let ctx = RuntimeDiagnosticsContext {
            media_bin_dir: None,
            active_vo: "gpu-next".to_owned(),
            active_hwdec: "no".to_owned(),
            dpi_scale_pct: Some(125),
            window_size: Some((1280.0, 820.0)),
            prefs_summary: Some("volume=0.75 muted=false".to_owned()),
            encoders_summary: Some("h264_mf=true hevc_mf=true av1_mf=false".to_owned()),
        };
        let report = build_diagnostics_report(&ctx);
        assert!(report.contains("=== Shear Diagnostics Report ==="));
        assert!(report.contains("telemetry: none"));
        assert!(report.contains("network: only to ask GitHub for the latest version"));
        assert!(report.contains("version: "));
        assert!(report.contains("os: "));
        assert!(report.contains("playback_decoder: Software"));
        if let Ok(user) = std::env::var("USERNAME")
            && user.len() >= 2
        {
            assert!(
                !report
                    .to_ascii_lowercase()
                    .contains(&user.to_ascii_lowercase()),
                "USERNAME leaked into diagnostics report"
            );
        }
    }

    #[test]
    fn panic_child_helper() {
        if std::env::var_os("SHEAR_TEST_PANIC_CHILD").is_none() {
            return;
        }
        install_crash_handlers();
        panic!(
            r"synthetic panic on C:\Users\AliceSmith\Videos\secret_clip.mp4, D:\v1.2\Secret Client\raw_clip, and \\corp-nas\private\clip.mov"
        );
    }

    #[test]
    fn panic_hook_writes_bounded_scrubbed_crash_log_in_child_process() {
        let dir = std::env::temp_dir().join(format!("shear_panic_hook_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let shear_dir = dir.join("Shear");
        fs::create_dir_all(&shear_dir).unwrap();
        let crash_log = shear_dir.join("last-crash.log");
        fs::write(&crash_log, "stale-old-line\n".repeat(10_000)).unwrap();

        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "diagnostics::tests::panic_child_helper",
                "--nocapture",
            ])
            .env("SHEAR_TEST_PANIC_CHILD", "1")
            .env("LOCALAPPDATA", &dir)
            .env("USERPROFILE", r"C:\Users\AliceSmith")
            .env("USERNAME", "AliceSmith")
            .output()
            .unwrap();

        assert!(
            !out.status.success(),
            "expected panic child to exit non-zero"
        );
        let content = fs::read_to_string(&crash_log).expect("panic log must exist");
        assert!(
            content.len() <= MAX_CRASH_LOG_BYTES,
            "panic log exceeded {} bytes: {}",
            MAX_CRASH_LOG_BYTES,
            content.len()
        );
        assert!(
            content.contains("=== Shear panic"),
            "missing panic banner: {content}"
        );
        assert!(content.contains("version: "), "missing version: {content}");
        assert!(content.contains("os: "), "missing os: {content}");
        assert!(
            content.contains("module: "),
            "missing module metadata: {content}"
        );
        assert!(
            content.contains("native_rva_frames:"),
            "missing native_rva_frames: {content}"
        );
        assert!(
            !content.contains("AliceSmith"),
            "username PII leaked into panic log: {content}"
        );
        assert!(
            !content.contains("corp-nas"),
            "UNC server leaked into panic log: {content}"
        );
        assert!(
            !content.contains("Secret Client") && !content.contains("raw_clip"),
            "non-profile drive path leaked into panic log: {content}"
        );
        assert!(
            content.contains("<USER_HOME>")
                && content.contains("<UNC_PATH>")
                && content.contains("<PATH>"),
            "expected redaction markers: {content}"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
