#![cfg(windows)]

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use shear_domain::OutputPolicy;
use shear_win_platform::PlatformError;
use shear_win_platform::commit::{
    CommitFaultPoint, StageHandle, read_journal, reconcile_orphaned_parts,
};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};
use windows::Win32::System::Threading::TerminateProcess;

const REPEATS: usize = 5;
const HARD_KILL_EXIT_CODE: u32 = 137;
const WORKER_TIMEOUT: Duration = Duration::from_secs(20);
static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

fn sha256_hex(data: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(out, "{word:08x}");
    }
    out
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    Ok(sha256_hex(&bytes))
}

fn deterministic_payload(tag: &str, repeat: usize, len: usize) -> Vec<u8> {
    let mut state: u64 =
        0xcbf2_9ce4_8422_2325 ^ (repeat as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    for b in tag.bytes() {
        state ^= u64::from(b);
        state = state.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut out = Vec::with_capacity(len);
    for idx in 0..len {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407 ^ (idx as u64));
        out.push((state >> 32) as u8);
    }
    out
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("shear_fi_{tag}_{}_{seq}", std::process::id()));
        let _ = clear_readonly_recursive(&dir);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

#[allow(clippy::permissions_set_readonly_false)]
fn clear_readonly_recursive(dir: &Path) -> std::io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            clear_readonly_recursive(&path)?;
        } else if let Ok(meta) = fs::metadata(&path) {
            let mut perms = meta.permissions();
            if perms.readonly() {
                perms.set_readonly(false);
                let _ = fs::set_permissions(&path, perms);
            }
        }
    }
    Ok(())
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = clear_readonly_recursive(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn take_stdin(&mut self) -> Option<std::process::ChildStdin> {
        self.child.as_mut().and_then(|c| c.stdin.take())
    }

    fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
        self.child.as_mut().and_then(|c| c.stdout.take())
    }

    fn terminate_hard(&mut self) -> Result<u32, String> {
        let mut child = self
            .child
            .take()
            .ok_or_else(|| "child already waited/terminated".to_owned())?;
        let raw = child.as_raw_handle();
        // SAFETY: `raw` is a live Win32 process HANDLE owned by `child` with PROCESS_TERMINATE rights.
        unsafe { TerminateProcess(HANDLE(raw), HARD_KILL_EXIT_CODE) }
            .map_err(|e| format!("TerminateProcess failed: {e}"))?;
        let status = child
            .wait()
            .map_err(|e| format!("wait after TerminateProcess failed: {e}"))?;
        let code = status
            .code()
            .ok_or_else(|| "terminated child had no exit code".to_owned())?
            as u32;
        Ok(code)
    }

    fn wait_clean(&mut self, timeout: Duration) -> Result<u32, String> {
        let mut child = self
            .child
            .take()
            .ok_or_else(|| "child already waited".to_owned())?;
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return Ok(status.code().unwrap_or(-1) as u32);
                }
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        let raw = child.as_raw_handle();
                        // SAFETY: `raw` is a valid Win32 process HANDLE owned by `child`.
                        let _ = unsafe { TerminateProcess(HANDLE(raw), 98) };
                        let _ = child.wait();
                        return Err(format!("child timed out after {}ms", timeout.as_millis()));
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => return Err(format!("try_wait failed: {e}")),
            }
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let raw = child.as_raw_handle();
            // SAFETY: Best-effort cleanup of a still-owned child process HANDLE on panic/early return.
            let _ = unsafe { TerminateProcess(HANDLE(raw), 99) };
            let _ = child.wait();
        }
    }
}

fn spawn_worker(mode: &str, envs: &[(&str, String)]) -> Result<ChildGuard, String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut cmd = Command::new(exe);
    cmd.args([
        "--exact",
        "fault_injection_worker_entrypoint",
        "--ignored",
        "--nocapture",
    ])
    .env("SHEAR_FI_MODE", mode)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("spawn worker ({mode}): {e}"))?;
    Ok(ChildGuard::new(child))
}

struct LineReader {
    rx: mpsc::Receiver<Option<String>>,
}

impl LineReader {
    fn spawn(stdout: std::process::ChildStdout) -> Self {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => {
                        let _ = tx.send(None);
                        break;
                    }
                    Ok(_) => {
                        let trimmed = line.trim_end_matches(['\r', '\n']).to_owned();
                        if tx.send(Some(trimmed)).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Self { rx }
    }

    fn wait_for_prefix(&self, prefix: &str, timeout: Duration) -> Result<String, String> {
        let deadline = Instant::now() + timeout;
        let mut seen = Vec::new();
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(format!(
                    "timed out waiting for '{prefix}'; seen lines: {seen:?}"
                ));
            }
            match self.rx.recv_timeout(rem) {
                Ok(Some(line)) => {
                    if let Some(rest) = line.strip_prefix(prefix) {
                        return Ok(rest.to_owned());
                    }
                    seen.push(line);
                }
                Ok(None) => {
                    return Err(format!(
                        "worker stdout EOF before '{prefix}'; seen lines: {seen:?}"
                    ));
                }
                Err(_) => {
                    return Err(format!(
                        "timed out waiting for '{prefix}'; seen lines: {seen:?}"
                    ));
                }
            }
        }
    }
}

fn count_part_files(dir: &Path) -> usize {
    fs::read_dir(dir)
        .ok()
        .map(|rd| {
            rd.filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().contains(".lossless.part."))
                .count()
        })
        .unwrap_or(0)
}

fn sanitize_field(s: &str) -> String {
    s.replace(['\t', '\r', '\n'], " ")
}

fn signal_ready_and_park(payload: &str) -> ! {
    println!("SHEAR_FI_READY\t{}", sanitize_field(payload));
    let _ = std::io::stdout().flush();
    thread::sleep(Duration::from_secs(15));
    std::process::exit(99);
}

#[test]
#[ignore = "internal child worker entrypoint spawned by commit_fault_injection tests"]
fn fault_injection_worker_entrypoint() {
    let Ok(mode) = std::env::var("SHEAR_FI_MODE") else {
        return;
    };

    match mode.as_str() {
        "kill_a" => {
            let dest = PathBuf::from(std::env::var("SHEAR_FI_DEST").unwrap());
            let journal = PathBuf::from(std::env::var("SHEAR_FI_JOURNAL").unwrap());
            let _ = StageHandle::prepare_with_hook(&dest, journal, |pt, part| {
                if pt == CommitFaultPoint::AfterWriteJournalBeforePartCreate {
                    signal_ready_and_park(&part.display().to_string());
                }
            });
            std::process::exit(91);
        }
        "kill_b" => {
            let dest = PathBuf::from(std::env::var("SHEAR_FI_DEST").unwrap());
            let journal = PathBuf::from(std::env::var("SHEAR_FI_JOURNAL").unwrap());
            let payload_file = PathBuf::from(std::env::var("SHEAR_FI_PAYLOAD_FILE").unwrap());
            let payload = fs::read(&payload_file).unwrap();

            let stage = StageHandle::prepare(&dest, journal).unwrap();
            let part = stage.part_path().to_path_buf();
            let mut f = OpenOptions::new().write(true).open(&part).unwrap();
            f.write_all(&payload[..payload.len() / 2]).unwrap();
            let _keep_open = f;
            signal_ready_and_park(&part.display().to_string());
        }
        "kill_c" => {
            let dest = PathBuf::from(std::env::var("SHEAR_FI_DEST").unwrap());
            let journal = PathBuf::from(std::env::var("SHEAR_FI_JOURNAL").unwrap());
            let payload_file = PathBuf::from(std::env::var("SHEAR_FI_PAYLOAD_FILE").unwrap());
            let payload = fs::read(&payload_file).unwrap();

            let stage = StageHandle::prepare(&dest, journal).unwrap();
            fs::write(stage.part_path(), &payload).unwrap();
            let _ = stage.commit_with_hook(&OutputPolicy::ReplaceExisting(dest), |pt, part| {
                if pt == CommitFaultPoint::AfterFlushBeforeRename {
                    signal_ready_and_park(&part.display().to_string());
                }
            });
            std::process::exit(92);
        }
        "kill_d" => {
            let dest = PathBuf::from(std::env::var("SHEAR_FI_DEST").unwrap());
            let journal = PathBuf::from(std::env::var("SHEAR_FI_JOURNAL").unwrap());
            let payload_file = PathBuf::from(std::env::var("SHEAR_FI_PAYLOAD_FILE").unwrap());
            let payload = fs::read(&payload_file).unwrap();

            let stage = StageHandle::prepare(&dest, journal).unwrap();
            fs::write(stage.part_path(), &payload).unwrap();
            let _ = stage.commit_with_hook(&OutputPolicy::ReplaceExisting(dest), |pt, part| {
                if pt == CommitFaultPoint::DuringReplaceLockedRetry {
                    signal_ready_and_park(&part.display().to_string());
                }
            });
            std::process::exit(93);
        }
        "kill_e" => {
            let dest = PathBuf::from(std::env::var("SHEAR_FI_DEST").unwrap());
            let journal = PathBuf::from(std::env::var("SHEAR_FI_JOURNAL").unwrap());
            let payload_file = PathBuf::from(std::env::var("SHEAR_FI_PAYLOAD_FILE").unwrap());
            let payload = fs::read(&payload_file).unwrap();

            let stage = StageHandle::prepare(&dest, journal).unwrap();
            fs::write(stage.part_path(), &payload).unwrap();
            let _ = stage.commit_with_hook(&OutputPolicy::ReplaceExisting(dest), |pt, part| {
                if pt == CommitFaultPoint::AfterRenameBeforeJournalRemove {
                    signal_ready_and_park(&part.display().to_string());
                }
            });
            std::process::exit(94);
        }
        "share_delete_f" => {
            let dest = PathBuf::from(std::env::var("SHEAR_FI_DEST").unwrap());
            let journal = PathBuf::from(std::env::var("SHEAR_FI_JOURNAL").unwrap());
            let payload_file = PathBuf::from(std::env::var("SHEAR_FI_PAYLOAD_FILE").unwrap());
            let payload = fs::read(&payload_file).unwrap();

            let stage = StageHandle::prepare(&dest, journal).unwrap();
            fs::write(stage.part_path(), &payload).unwrap();
            stage.sync_to_disk().unwrap();
            match stage.commit(&OutputPolicy::ReplaceExisting(dest)) {
                Ok(path) => {
                    println!(
                        "SHEAR_FI_RESULT\tOK\t{}",
                        sanitize_field(&path.display().to_string())
                    );
                }
                Err(e) => {
                    println!("SHEAR_FI_RESULT\tERR\t{}", sanitize_field(&e.to_string()));
                }
            }
            let _ = std::io::stdout().flush();
        }
        "locked_g" => {
            let dest = PathBuf::from(std::env::var("SHEAR_FI_DEST").unwrap());
            let journal = PathBuf::from(std::env::var("SHEAR_FI_JOURNAL").unwrap());
            let payload_file = PathBuf::from(std::env::var("SHEAR_FI_PAYLOAD_FILE").unwrap());
            let payload = fs::read(&payload_file).unwrap();

            let stage = StageHandle::prepare(&dest, journal).unwrap();
            fs::write(stage.part_path(), &payload).unwrap();
            stage.sync_to_disk().unwrap();
            match stage.commit(&OutputPolicy::ReplaceExisting(dest)) {
                Ok(path) => {
                    println!(
                        "SHEAR_FI_RESULT\tUNEXPECTED_OK\t{}",
                        sanitize_field(&path.display().to_string())
                    );
                }
                Err(PlatformError::ReplaceLocked {
                    verified_part,
                    dest: err_dest,
                    reason,
                }) => {
                    println!(
                        "SHEAR_FI_RESULT\tREPLACE_LOCKED\t{}\t{}\t{}",
                        sanitize_field(&verified_part.display().to_string()),
                        sanitize_field(&err_dest.display().to_string()),
                        sanitize_field(&reason),
                    );
                }
                Err(other) => {
                    println!(
                        "SHEAR_FI_RESULT\tUNEXPECTED_ERR\t{}",
                        sanitize_field(&other.to_string())
                    );
                }
            }
            let _ = std::io::stdout().flush();
        }
        "av_lock_h1" => {
            let dest = PathBuf::from(std::env::var("SHEAR_FI_DEST").unwrap());
            let journal = PathBuf::from(std::env::var("SHEAR_FI_JOURNAL").unwrap());
            let payload_file = PathBuf::from(std::env::var("SHEAR_FI_PAYLOAD_FILE").unwrap());
            let payload = fs::read(&payload_file).unwrap();

            let stage = StageHandle::prepare(&dest, journal).unwrap();
            let part_path = stage.part_path().to_path_buf();
            fs::write(&part_path, &payload).unwrap();

            println!(
                "SHEAR_FI_PART\t{}",
                sanitize_field(&part_path.display().to_string())
            );
            let _ = std::io::stdout().flush();

            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);

            match stage.commit(&OutputPolicy::ReplaceExisting(dest)) {
                Ok(path) => {
                    println!(
                        "SHEAR_FI_RESULT\tOK\t{}",
                        sanitize_field(&path.display().to_string())
                    );
                }
                Err(e) => {
                    println!("SHEAR_FI_RESULT\tERR\t{}", sanitize_field(&e.to_string()));
                }
            }
            let _ = std::io::stdout().flush();
        }
        "concurrent_h4_worker" => {
            let dir = PathBuf::from(std::env::var("SHEAR_FI_DIR").unwrap());
            let journal = PathBuf::from(std::env::var("SHEAR_FI_JOURNAL").unwrap());
            let worker_id: usize = std::env::var("SHEAR_FI_WORKER_ID")
                .unwrap()
                .parse()
                .unwrap();
            let count: usize = std::env::var("SHEAR_FI_COUNT").unwrap().parse().unwrap();
            let barrier = PathBuf::from(std::env::var("SHEAR_FI_BARRIER_FILE").unwrap());

            println!("SHEAR_FI_ARMED\t{worker_id}");
            let _ = std::io::stdout().flush();

            let deadline = Instant::now() + Duration::from_secs(10);
            while !barrier.exists() {
                if Instant::now() >= deadline {
                    println!("SHEAR_FI_RESULT\tERR\tbarrier timeout");
                    let _ = std::io::stdout().flush();
                    return;
                }
                thread::sleep(Duration::from_millis(1));
            }

            let mut stages = Vec::with_capacity(count);
            for i in 0..count {
                let dest = dir.join(format!("proc_{worker_id}_item_{i}.mp4"));
                match StageHandle::prepare(&dest, journal.clone()) {
                    Ok(stage) => {
                        let payload =
                            deterministic_payload(&format!("h4_p{worker_id}_{i}"), i, 4096);
                        if let Err(e) = fs::write(stage.part_path(), &payload) {
                            println!(
                                "SHEAR_FI_PREPARED\tERR\twrite item {i}: {}",
                                sanitize_field(&e.to_string())
                            );
                            let _ = std::io::stdout().flush();
                            return;
                        }
                        stages.push((stage, dest));
                    }
                    Err(e) => {
                        println!(
                            "SHEAR_FI_PREPARED\tERR\tprepare item {i}: {}",
                            sanitize_field(&e.to_string())
                        );
                        let _ = std::io::stdout().flush();
                        return;
                    }
                }
            }

            println!("SHEAR_FI_PREPARED\tOK\t{}", stages.len());
            let _ = std::io::stdout().flush();

            let mut cmd = String::new();
            let _ = std::io::stdin().read_line(&mut cmd);

            let mut committed = 0usize;
            for (stage, dest) in stages {
                match stage.commit(&OutputPolicy::NewFile(dest)) {
                    Ok(_) => committed += 1,
                    Err(e) => {
                        println!(
                            "SHEAR_FI_RESULT\tERR\tcommit failed after {committed}: {}",
                            sanitize_field(&e.to_string())
                        );
                        let _ = std::io::stdout().flush();
                        return;
                    }
                }
            }
            println!("SHEAR_FI_RESULT\tOK\t{committed}");
            let _ = std::io::stdout().flush();
        }
        other => panic!("unknown SHEAR_FI_MODE: {other}"),
    }
}

#[derive(Clone, Debug)]
struct TrialRecord {
    fault_point: String,
    repeat: usize,
    passed: bool,
    expected_sha256: String,
    actual_sha256: String,
    sha256_match: bool,
    child_exit_code: Option<u32>,
    journal_entries_after_reconcile: usize,
    orphan_parts_remaining: usize,
    detail: String,
}

impl TrialRecord {
    fn fail(fault_point: &str, repeat: usize, detail: impl Into<String>) -> Self {
        Self {
            fault_point: fault_point.to_owned(),
            repeat,
            passed: false,
            expected_sha256: String::new(),
            actual_sha256: String::new(),
            sha256_match: false,
            child_exit_code: None,
            journal_entries_after_reconcile: 0,
            orphan_parts_remaining: 0,
            detail: detail.into(),
        }
    }
}

fn run_kill_trial(
    fault_point: &str,
    mode: &str,
    repeat: usize,
    hold_non_share_delete_lock: bool,
    expect_new_payload: bool,
    expect_part_cleaned: bool,
) -> TrialRecord {
    let dir = TempDirGuard::new(mode);
    let journal = dir.0.join("staging-journal.tsv");
    let dest = dir.0.join("target.mp4");
    let payload_file = dir.0.join("payload.bin");

    let orig_bytes = deterministic_payload(&format!("{mode}_orig"), repeat, 64 * 1024);
    let new_bytes = deterministic_payload(&format!("{mode}_new"), repeat, 96 * 1024);
    let orig_sha = sha256_hex(&orig_bytes);
    let new_sha = sha256_hex(&new_bytes);
    let expected_sha = if expect_new_payload {
        new_sha.clone()
    } else {
        orig_sha.clone()
    };

    if let Err(e) = fs::write(&dest, &orig_bytes) {
        return TrialRecord::fail(fault_point, repeat, format!("write orig: {e}"));
    }
    if let Err(e) = fs::write(&payload_file, &new_bytes) {
        return TrialRecord::fail(fault_point, repeat, format!("write payload: {e}"));
    }

    let lock_handle = if hold_non_share_delete_lock {
        match OpenOptions::new()
            .read(true)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
            .open(&dest)
        {
            Ok(f) => Some(f),
            Err(e) => return TrialRecord::fail(fault_point, repeat, format!("lock dest: {e}")),
        }
    } else {
        None
    };

    let mut worker = match spawn_worker(
        mode,
        &[
            ("SHEAR_FI_DEST", dest.display().to_string()),
            ("SHEAR_FI_JOURNAL", journal.display().to_string()),
            ("SHEAR_FI_PAYLOAD_FILE", payload_file.display().to_string()),
        ],
    ) {
        Ok(w) => w,
        Err(e) => return TrialRecord::fail(fault_point, repeat, e),
    };

    let stdout = worker.take_stdout().unwrap();
    let reader = LineReader::spawn(stdout);
    let ready_part = match reader.wait_for_prefix("SHEAR_FI_READY\t", WORKER_TIMEOUT) {
        Ok(p) => PathBuf::from(p),
        Err(e) => return TrialRecord::fail(fault_point, repeat, e),
    };

    let exit_code = match worker.terminate_hard() {
        Ok(c) => c,
        Err(e) => return TrialRecord::fail(fault_point, repeat, e),
    };
    drop(lock_handle);

    if exit_code != HARD_KILL_EXIT_CODE {
        return TrialRecord::fail(
            fault_point,
            repeat,
            format!("expected TerminateProcess exit {HARD_KILL_EXIT_CODE}, got {exit_code}"),
        );
    }

    let pre_reconcile_sha = match sha256_file(&dest) {
        Ok(s) => s,
        Err(e) => return TrialRecord::fail(fault_point, repeat, e),
    };
    let pre_journal = read_journal(&journal);
    let pre_part_exists = ready_part.exists();

    if pre_reconcile_sha != expected_sha {
        return TrialRecord {
            fault_point: fault_point.to_owned(),
            repeat,
            passed: false,
            expected_sha256: expected_sha,
            actual_sha256: pre_reconcile_sha,
            sha256_match: false,
            child_exit_code: Some(exit_code),
            journal_entries_after_reconcile: pre_journal.len(),
            orphan_parts_remaining: count_part_files(&dir.0),
            detail: "post-kill target SHA-256 mismatch before reconcile".to_owned(),
        };
    }

    if pre_journal.len() != 1 || pre_journal[0].part_path != ready_part {
        return TrialRecord::fail(
            fault_point,
            repeat,
            format!(
                "expected 1 journal entry for {} pre-reconcile, got {:?}",
                ready_part.display(),
                pre_journal
            ),
        );
    }

    if mode == "kill_a" && pre_part_exists {
        return TrialRecord::fail(
            fault_point,
            repeat,
            "part file should not exist yet at kill_a",
        );
    }
    if matches!(mode, "kill_b" | "kill_c" | "kill_d") && !pre_part_exists {
        return TrialRecord::fail(
            fault_point,
            repeat,
            format!("part file should exist pre-reconcile at {mode}"),
        );
    }
    if mode == "kill_c" {
        match sha256_file(&ready_part) {
            Ok(part_sha) if part_sha == new_sha => {}
            other => {
                return TrialRecord::fail(
                    fault_point,
                    repeat,
                    format!("flushed .part SHA-256 mismatch at kill_c: {other:?}"),
                );
            }
        }
    }
    if mode == "kill_e" && pre_part_exists {
        return TrialRecord::fail(
            fault_point,
            repeat,
            "part file should already be renamed to dest at kill_e",
        );
    }

    let cleaned = reconcile_orphaned_parts(&journal);
    let post_journal = read_journal(&journal);
    let post_sha = match sha256_file(&dest) {
        Ok(s) => s,
        Err(e) => return TrialRecord::fail(fault_point, repeat, e),
    };
    let orphans = count_part_files(&dir.0);

    let mut errors = Vec::new();
    if post_sha != expected_sha {
        errors.push(format!(
            "post-reconcile SHA-256 mismatch: expected {expected_sha}, got {post_sha}"
        ));
    }
    if expect_part_cleaned && cleaned != vec![ready_part.clone()] {
        errors.push(format!(
            "expected cleaned=[{}], got {:?}",
            ready_part.display(),
            cleaned
        ));
    }
    if !expect_part_cleaned && !cleaned.is_empty() {
        errors.push(format!("expected empty cleaned, got {cleaned:?}"));
    }
    if !post_journal.is_empty() {
        errors.push(format!(
            "journal must be empty after reconcile, got {post_journal:?}"
        ));
    }
    if orphans != 0 {
        errors.push(format!("expected 0 orphan .part files, found {orphans}"));
    }

    TrialRecord {
        fault_point: fault_point.to_owned(),
        repeat,
        passed: errors.is_empty(),
        expected_sha256: expected_sha.clone(),
        actual_sha256: post_sha.clone(),
        sha256_match: post_sha == expected_sha,
        child_exit_code: Some(exit_code),
        journal_entries_after_reconcile: post_journal.len(),
        orphan_parts_remaining: orphans,
        detail: if errors.is_empty() {
            format!(
                "killed with {exit_code}; reconciled cleanly (cleaned={})",
                cleaned.len()
            )
        } else {
            errors.join("; ")
        },
    }
}

fn trial_a(repeat: usize) -> TrialRecord {
    run_kill_trial(
        "a_kill_after_write_journal_before_part_create",
        "kill_a",
        repeat,
        false,
        false,
        false,
    )
}

fn trial_b(repeat: usize) -> TrialRecord {
    run_kill_trial(
        "b_kill_after_part_create_mid_write_before_flush",
        "kill_b",
        repeat,
        false,
        false,
        true,
    )
}

fn trial_c(repeat: usize) -> TrialRecord {
    run_kill_trial(
        "c_kill_after_flush_before_rename",
        "kill_c",
        repeat,
        false,
        false,
        true,
    )
}

fn trial_d(repeat: usize) -> TrialRecord {
    run_kill_trial(
        "d_kill_during_locked_destination_retry_loop",
        "kill_d",
        repeat,
        true,
        false,
        true,
    )
}

fn trial_e(repeat: usize) -> TrialRecord {
    run_kill_trial(
        "e_kill_after_rename_before_remove_journal",
        "kill_e",
        repeat,
        false,
        true,
        false,
    )
}

fn trial_f(repeat: usize) -> TrialRecord {
    const FP: &str = "f_external_reader_with_file_share_delete_posix_replace";
    let dir = TempDirGuard::new("share_delete_f");
    let journal = dir.0.join("staging-journal.tsv");
    let dest = dir.0.join("target.mp4");
    let payload_file = dir.0.join("payload.bin");

    let orig_bytes = deterministic_payload("f_orig", repeat, 64 * 1024);
    let new_bytes = deterministic_payload("f_new", repeat, 80 * 1024);
    let orig_sha = sha256_hex(&orig_bytes);
    let new_sha = sha256_hex(&new_bytes);

    if let Err(e) = fs::write(&dest, &orig_bytes) {
        return TrialRecord::fail(FP, repeat, format!("write orig: {e}"));
    }
    if let Err(e) = fs::write(&payload_file, &new_bytes) {
        return TrialRecord::fail(FP, repeat, format!("write payload: {e}"));
    }

    let mut reader_handle = match OpenOptions::new()
        .read(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
        .open(&dest)
    {
        Ok(f) => f,
        Err(e) => return TrialRecord::fail(FP, repeat, format!("open reader: {e}")),
    };

    let mut worker = match spawn_worker(
        "share_delete_f",
        &[
            ("SHEAR_FI_DEST", dest.display().to_string()),
            ("SHEAR_FI_JOURNAL", journal.display().to_string()),
            ("SHEAR_FI_PAYLOAD_FILE", payload_file.display().to_string()),
        ],
    ) {
        Ok(w) => w,
        Err(e) => return TrialRecord::fail(FP, repeat, e),
    };

    let stdout = worker.take_stdout().unwrap();
    let reader = LineReader::spawn(stdout);
    let result_line = match reader.wait_for_prefix("SHEAR_FI_RESULT\t", WORKER_TIMEOUT) {
        Ok(l) => l,
        Err(e) => return TrialRecord::fail(FP, repeat, e),
    };
    let exit_code = match worker.wait_clean(WORKER_TIMEOUT) {
        Ok(c) => c,
        Err(e) => return TrialRecord::fail(FP, repeat, e),
    };

    if !result_line.starts_with("OK\t") {
        return TrialRecord::fail(FP, repeat, format!("worker commit failed: {result_line}"));
    }

    let mut old_buf = Vec::new();
    if let Err(e) = reader_handle
        .seek(SeekFrom::Start(0))
        .and_then(|_| reader_handle.read_to_end(&mut old_buf))
    {
        return TrialRecord::fail(FP, repeat, format!("read open handle: {e}"));
    }
    let handle_sha = sha256_hex(&old_buf);
    drop(reader_handle);

    let dest_sha = match sha256_file(&dest) {
        Ok(s) => s,
        Err(e) => return TrialRecord::fail(FP, repeat, e),
    };
    let post_journal = read_journal(&journal);
    let orphans = count_part_files(&dir.0);

    let mut errors = Vec::new();
    if dest_sha != new_sha {
        errors.push(format!(
            "dest SHA mismatch: expected {new_sha}, got {dest_sha}"
        ));
    }
    if handle_sha != orig_sha {
        errors.push(format!(
            "open reader handle SHA mismatch: expected {orig_sha}, got {handle_sha}"
        ));
    }
    if !post_journal.is_empty() {
        errors.push(format!("journal not empty: {post_journal:?}"));
    }
    if orphans != 0 {
        errors.push(format!("found {orphans} orphan part files"));
    }

    TrialRecord {
        fault_point: FP.to_owned(),
        repeat,
        passed: errors.is_empty(),
        expected_sha256: new_sha.clone(),
        actual_sha256: dest_sha.clone(),
        sha256_match: dest_sha == new_sha,
        child_exit_code: Some(exit_code),
        journal_entries_after_reconcile: post_journal.len(),
        orphan_parts_remaining: orphans,
        detail: if errors.is_empty() {
            "POSIX replace succeeded while reader held FILE_SHARE_DELETE; open handle preserved old bytes"
                .to_owned()
        } else {
            errors.join("; ")
        },
    }
}

fn trial_g_subcase(repeat: usize, readonly_mode: bool) -> TrialRecord {
    let fp = if readonly_mode {
        "g2_readonly_target_replace_locked_preserves_part"
    } else {
        "g1_external_reader_without_share_delete_replace_locked_preserves_part"
    };
    let dir = TempDirGuard::new(if readonly_mode {
        "locked_g2"
    } else {
        "locked_g1"
    });
    let journal = dir.0.join("staging-journal.tsv");
    let dest = dir.0.join("target.mp4");
    let payload_file = dir.0.join("payload.bin");

    let orig_bytes = deterministic_payload(fp, repeat, 48 * 1024);
    let new_bytes = deterministic_payload(&format!("{fp}_new"), repeat, 72 * 1024);
    let orig_sha = sha256_hex(&orig_bytes);
    let new_sha = sha256_hex(&new_bytes);

    if let Err(e) = fs::write(&dest, &orig_bytes) {
        return TrialRecord::fail(fp, repeat, format!("write orig: {e}"));
    }
    if let Err(e) = fs::write(&payload_file, &new_bytes) {
        return TrialRecord::fail(fp, repeat, format!("write payload: {e}"));
    }

    let lock_handle: Option<File> = if readonly_mode {
        let mut perms = match fs::metadata(&dest) {
            Ok(m) => m.permissions(),
            Err(e) => return TrialRecord::fail(fp, repeat, format!("metadata: {e}")),
        };
        perms.set_readonly(true);
        if let Err(e) = fs::set_permissions(&dest, perms) {
            return TrialRecord::fail(fp, repeat, format!("set_readonly: {e}"));
        }
        None
    } else {
        match OpenOptions::new()
            .read(true)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
            .open(&dest)
        {
            Ok(f) => Some(f),
            Err(e) => {
                return TrialRecord::fail(fp, repeat, format!("open non-share-delete lock: {e}"));
            }
        }
    };

    let mut worker = match spawn_worker(
        "locked_g",
        &[
            ("SHEAR_FI_DEST", dest.display().to_string()),
            ("SHEAR_FI_JOURNAL", journal.display().to_string()),
            ("SHEAR_FI_PAYLOAD_FILE", payload_file.display().to_string()),
        ],
    ) {
        Ok(w) => w,
        Err(e) => return TrialRecord::fail(fp, repeat, e),
    };

    let stdout = worker.take_stdout().unwrap();
    let reader = LineReader::spawn(stdout);
    let result_line = match reader.wait_for_prefix("SHEAR_FI_RESULT\t", WORKER_TIMEOUT) {
        Ok(l) => l,
        Err(e) => return TrialRecord::fail(fp, repeat, e),
    };
    let exit_code = match worker.wait_clean(WORKER_TIMEOUT) {
        Ok(c) => c,
        Err(e) => return TrialRecord::fail(fp, repeat, e),
    };
    drop(lock_handle);

    let parts: Vec<&str> = result_line.splitn(4, '\t').collect();
    if parts.len() < 4 || parts[0] != "REPLACE_LOCKED" {
        return TrialRecord::fail(
            fp,
            repeat,
            format!("expected REPLACE_LOCKED result, got: {result_line}"),
        );
    }
    let verified_part = PathBuf::from(parts[1]);
    let reason = parts[3];

    let dest_sha = match sha256_file(&dest) {
        Ok(s) => s,
        Err(e) => return TrialRecord::fail(fp, repeat, e),
    };
    let part_sha = match sha256_file(&verified_part) {
        Ok(s) => s,
        Err(e) => return TrialRecord::fail(fp, repeat, format!("verified part missing: {e}")),
    };

    let cleaned = reconcile_orphaned_parts(&journal);
    let post_journal = read_journal(&journal);
    let part_still_exists = verified_part.exists();
    let part_sha_after = sha256_file(&verified_part).unwrap_or_default();

    let mut errors = Vec::new();
    if reason.contains("error 0") {
        errors.push(format!("Win32 error clobbered to 0: {reason}"));
    }
    if dest_sha != orig_sha {
        errors.push(format!(
            "target SHA corrupted: expected {orig_sha}, got {dest_sha}"
        ));
    }
    if part_sha != new_sha || !part_still_exists || part_sha_after != new_sha {
        errors.push(format!(
            "verified .part not preserved across reconcile: pre={part_sha}, post={part_sha_after}, exists={part_still_exists}"
        ));
    }
    if !cleaned.is_empty() {
        errors.push(format!(
            "reconcile_orphaned_parts must NOT delete ReplaceLocked verified part, cleaned={cleaned:?}"
        ));
    }
    if !post_journal.is_empty() {
        errors.push(format!(
            "journal must not retain verified part: {post_journal:?}"
        ));
    }

    TrialRecord {
        fault_point: fp.to_owned(),
        repeat,
        passed: errors.is_empty(),
        expected_sha256: orig_sha.clone(),
        actual_sha256: dest_sha.clone(),
        sha256_match: dest_sha == orig_sha && part_sha_after == new_sha,
        child_exit_code: Some(exit_code),
        journal_entries_after_reconcile: post_journal.len(),
        orphan_parts_remaining: usize::from(part_still_exists),
        detail: if errors.is_empty() {
            format!(
                "ReplaceLocked ({reason}); original intact and verified .part preserved across reconcile"
            )
        } else {
            errors.join("; ")
        },
    }
}

fn trial_h1_av_transient_lock(repeat: usize) -> TrialRecord {
    const FP: &str = "h1_transient_av_sharing_lock_during_sync_and_stamp";
    let dir = TempDirGuard::new("av_lock_h1");
    let journal = dir.0.join("staging-journal.tsv");
    let dest = dir.0.join("target.mp4");
    let payload_file = dir.0.join("payload.bin");

    let orig_bytes = deterministic_payload("h1_orig", repeat, 32 * 1024);
    let new_bytes = deterministic_payload("h1_new", repeat, 64 * 1024);
    let new_sha = sha256_hex(&new_bytes);

    if let Err(e) = fs::write(&dest, &orig_bytes) {
        return TrialRecord::fail(FP, repeat, format!("write orig: {e}"));
    }
    if let Err(e) = fs::write(&payload_file, &new_bytes) {
        return TrialRecord::fail(FP, repeat, format!("write payload: {e}"));
    }

    let mut worker = match spawn_worker(
        "av_lock_h1",
        &[
            ("SHEAR_FI_DEST", dest.display().to_string()),
            ("SHEAR_FI_JOURNAL", journal.display().to_string()),
            ("SHEAR_FI_PAYLOAD_FILE", payload_file.display().to_string()),
        ],
    ) {
        Ok(w) => w,
        Err(e) => return TrialRecord::fail(FP, repeat, e),
    };

    let mut stdin = worker.take_stdin().unwrap();
    let stdout = worker.take_stdout().unwrap();
    let reader = LineReader::spawn(stdout);

    let part_path = match reader.wait_for_prefix("SHEAR_FI_PART\t", WORKER_TIMEOUT) {
        Ok(p) => PathBuf::from(p),
        Err(e) => return TrialRecord::fail(FP, repeat, e),
    };

    let av_handle = match OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(&part_path)
    {
        Ok(f) => f,
        Err(e) => return TrialRecord::fail(FP, repeat, format!("open AV lock on part: {e}")),
    };

    let releaser = thread::spawn(move || {
        thread::sleep(Duration::from_millis(25));
        drop(av_handle);
    });

    if let Err(e) = writeln!(stdin, "GO").and_then(|()| stdin.flush()) {
        let _ = releaser.join();
        return TrialRecord::fail(FP, repeat, format!("write GO to worker stdin: {e}"));
    }

    let result_line = match reader.wait_for_prefix("SHEAR_FI_RESULT\t", WORKER_TIMEOUT) {
        Ok(l) => l,
        Err(e) => {
            let _ = releaser.join();
            return TrialRecord::fail(FP, repeat, e);
        }
    };
    let _ = releaser.join();
    let exit_code = match worker.wait_clean(WORKER_TIMEOUT) {
        Ok(c) => c,
        Err(e) => return TrialRecord::fail(FP, repeat, e),
    };

    let dest_sha = sha256_file(&dest).unwrap_or_default();
    let post_journal = read_journal(&journal);
    let orphans = count_part_files(&dir.0);

    let mut errors = Vec::new();
    if !result_line.starts_with("OK\t") {
        errors.push(format!(
            "commit failed under 25ms AV sharing lock on .part: {result_line}"
        ));
    }
    if dest_sha != new_sha {
        errors.push(format!(
            "dest SHA mismatch: expected {new_sha}, got {dest_sha}"
        ));
    }
    if !post_journal.is_empty() {
        errors.push(format!("journal not empty: {post_journal:?}"));
    }
    if orphans != 0 {
        errors.push(format!("orphans left behind: {orphans}"));
    }

    TrialRecord {
        fault_point: FP.to_owned(),
        repeat,
        passed: errors.is_empty(),
        expected_sha256: new_sha.clone(),
        actual_sha256: dest_sha.clone(),
        sha256_match: dest_sha == new_sha,
        child_exit_code: Some(exit_code),
        journal_entries_after_reconcile: post_journal.len(),
        orphan_parts_remaining: orphans,
        detail: if errors.is_empty() {
            "recovered from 25ms AV sharing lock during sync_and_stamp_modified and committed cleanly"
                .to_owned()
        } else {
            errors.join("; ")
        },
    }
}

fn trial_h2_locked_orphan_reconcile(repeat: usize) -> TrialRecord {
    const FP: &str = "h2_locked_orphan_part_retained_then_deleted_on_next_reconcile";
    let dir = TempDirGuard::new("orphan_h2");
    let journal = dir.0.join("staging-journal.tsv");
    let dest = dir.0.join("target.mp4");
    let payload_file = dir.0.join("payload.bin");

    let orig_bytes = deterministic_payload("h2_orig", repeat, 32 * 1024);
    let new_bytes = deterministic_payload("h2_new", repeat, 64 * 1024);
    let orig_sha = sha256_hex(&orig_bytes);

    if let Err(e) = fs::write(&dest, &orig_bytes) {
        return TrialRecord::fail(FP, repeat, format!("write orig: {e}"));
    }
    if let Err(e) = fs::write(&payload_file, &new_bytes) {
        return TrialRecord::fail(FP, repeat, format!("write payload: {e}"));
    }

    let mut worker = match spawn_worker(
        "kill_b",
        &[
            ("SHEAR_FI_DEST", dest.display().to_string()),
            ("SHEAR_FI_JOURNAL", journal.display().to_string()),
            ("SHEAR_FI_PAYLOAD_FILE", payload_file.display().to_string()),
        ],
    ) {
        Ok(w) => w,
        Err(e) => return TrialRecord::fail(FP, repeat, e),
    };
    let stdout = worker.take_stdout().unwrap();
    let reader = LineReader::spawn(stdout);
    let orphan_part = match reader.wait_for_prefix("SHEAR_FI_READY\t", WORKER_TIMEOUT) {
        Ok(p) => PathBuf::from(p),
        Err(e) => return TrialRecord::fail(FP, repeat, e),
    };
    let exit_code = match worker.terminate_hard() {
        Ok(c) => c,
        Err(e) => return TrialRecord::fail(FP, repeat, e),
    };

    let lock_handle = match OpenOptions::new()
        .read(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
        .open(&orphan_part)
    {
        Ok(f) => f,
        Err(e) => return TrialRecord::fail(FP, repeat, format!("lock orphan part: {e}")),
    };

    let cleaned_first = reconcile_orphaned_parts(&journal);
    let journal_after_first = read_journal(&journal);
    let exists_after_first = orphan_part.exists();

    drop(lock_handle);
    let cleaned_second = reconcile_orphaned_parts(&journal);
    let journal_after_second = read_journal(&journal);
    let exists_after_second = orphan_part.exists();
    let dest_sha = sha256_file(&dest).unwrap_or_default();

    let mut errors = Vec::new();
    if !cleaned_first.is_empty() {
        errors.push(format!(
            "locked orphan should not be cleaned on pass 1: {cleaned_first:?}"
        ));
    }
    if !exists_after_first {
        errors.push("locked orphan disappeared on pass 1".to_owned());
    }
    if journal_after_first.len() != 1 || journal_after_first[0].part_path != orphan_part {
        errors.push(format!(
            "locked dead-PID orphan was dropped from journal on pass 1 (permanent leak!): {journal_after_first:?}"
        ));
    }
    if cleaned_second != vec![orphan_part.clone()] {
        errors.push(format!(
            "pass 2 failed to delete unlocked orphan: expected [{}], got {:?}",
            orphan_part.display(),
            cleaned_second
        ));
    }
    if exists_after_second {
        errors.push("orphan .part still on disk after pass 2".to_owned());
    }
    if !journal_after_second.is_empty() {
        errors.push(format!(
            "journal not empty after pass 2: {journal_after_second:?}"
        ));
    }
    if dest_sha != orig_sha {
        errors.push(format!(
            "target SHA changed: expected {orig_sha}, got {dest_sha}"
        ));
    }

    TrialRecord {
        fault_point: FP.to_owned(),
        repeat,
        passed: errors.is_empty(),
        expected_sha256: orig_sha.clone(),
        actual_sha256: dest_sha.clone(),
        sha256_match: dest_sha == orig_sha,
        child_exit_code: Some(exit_code),
        journal_entries_after_reconcile: journal_after_second.len(),
        orphan_parts_remaining: count_part_files(&dir.0),
        detail: if errors.is_empty() {
            "locked orphan retained in journal on pass 1 and deleted cleanly on pass 2".to_owned()
        } else {
            errors.join("; ")
        },
    }
}

fn trial_h3_corrupt_truncated_journal(repeat: usize) -> TrialRecord {
    const FP: &str = "h3_truncated_and_corrupt_journal_tolerated";
    let dir = TempDirGuard::new("corrupt_h3");
    let journal = dir.0.join("staging-journal.tsv");

    let live_dest = dir.0.join("live_target.mp4");
    let live_stage = match StageHandle::prepare(&live_dest, journal.clone()) {
        Ok(s) => s,
        Err(e) => return TrialRecord::fail(FP, repeat, format!("prepare live stage: {e}")),
    };
    let live_entry = match read_journal(&journal).into_iter().next() {
        Some(e) => e,
        None => return TrialRecord::fail(FP, repeat, "missing live journal entry"),
    };
    let live_payload = deterministic_payload("h3_live", repeat, 16 * 1024);
    let live_sha = sha256_hex(&live_payload);
    if let Err(e) = fs::write(live_stage.part_path(), &live_payload) {
        return TrialRecord::fail(FP, repeat, format!("write live part: {e}"));
    }

    let dead1 = dir.0.join(format!(".dead1.{repeat}.lossless.part.mp4"));
    let dead2 = dir.0.join(format!(".dead2.{repeat}.lossless.part.mp4"));
    if let Err(e) = fs::write(&dead1, b"orphan-one").and_then(|()| fs::write(&dead2, b"orphan-two"))
    {
        return TrialRecord::fail(FP, repeat, format!("write dead parts: {e}"));
    }

    let mut raw = Vec::new();
    raw.extend_from_slice(b"\xff\xfe\x80corrupt_utf8_header\n");
    raw.extend_from_slice(b"garbage_without_tabs\n");
    raw.extend_from_slice(b"999999\t12345\n");
    raw.extend_from_slice(format!("999991\t12345\t{}\n", dead1.display()).as_bytes());
    raw.extend_from_slice(b"999992\t12345\tC:\\bad\0nul_path.mp4\n");
    raw.extend_from_slice(
        format!(
            "{}\t{}\t{}\r\n",
            live_entry.creator_pid,
            live_entry.creation_time_100ns,
            live_entry.part_path.display()
        )
        .as_bytes(),
    );
    raw.extend_from_slice(b"not_a_pid\t999\tC:\\fake.part.mp4\n");
    raw.extend_from_slice(format!("999993\t67890\t{}\n", dead2.display()).as_bytes());
    raw.extend_from_slice(b"424242\t54321");

    if let Err(e) = fs::write(&journal, &raw) {
        return TrialRecord::fail(FP, repeat, format!("write corrupt journal: {e}"));
    }

    let parsed = read_journal(&journal);
    let cleaned = reconcile_orphaned_parts(&journal);
    let after_reconcile = read_journal(&journal);
    let live_part_sha = sha256_file(live_stage.part_path()).unwrap_or_default();

    let mut errors = Vec::new();
    if parsed.len() != 3 {
        errors.push(format!(
            "read_journal dropped valid entries on corrupt/invalid-UTF8 file: expected 3, got {} ({parsed:?})",
            parsed.len()
        ));
    }
    if !cleaned.contains(&dead1) || !cleaned.contains(&dead2) || cleaned.len() != 2 {
        errors.push(format!(
            "reconcile failed to clean both dead orphans from corrupt journal: cleaned={cleaned:?}"
        ));
    }
    if dead1.exists() || dead2.exists() {
        errors.push("dead orphans still exist on disk".to_owned());
    }
    if !live_stage.part_path().exists() || live_part_sha != live_sha {
        errors.push("live staging .part was damaged or deleted".to_owned());
    }
    if after_reconcile.len() != 1 || after_reconcile[0].part_path != live_stage.part_path() {
        errors.push(format!(
            "post-reconcile journal should retain only live entry, got {after_reconcile:?}"
        ));
    }

    if let Err(e) = live_stage.commit(&OutputPolicy::NewFile(live_dest.clone())) {
        errors.push(format!("live stage commit failed: {e}"));
    }
    let committed_sha = sha256_file(&live_dest).unwrap_or_default();
    let final_journal = read_journal(&journal);
    if committed_sha != live_sha {
        errors.push(format!(
            "committed live SHA mismatch: expected {live_sha}, got {committed_sha}"
        ));
    }
    if !final_journal.is_empty() {
        errors.push(format!(
            "final journal should be empty after commit, got {final_journal:?}"
        ));
    }

    TrialRecord {
        fault_point: FP.to_owned(),
        repeat,
        passed: errors.is_empty(),
        expected_sha256: live_sha.clone(),
        actual_sha256: committed_sha.clone(),
        sha256_match: committed_sha == live_sha,
        child_exit_code: None,
        journal_entries_after_reconcile: final_journal.len(),
        orphan_parts_remaining: count_part_files(&dir.0),
        detail: if errors.is_empty() {
            "corrupt/invalid-UTF8/truncated lines skipped; dead orphans cleaned and live entry preserved"
                .to_owned()
        } else {
            errors.join("; ")
        },
    }
}

fn trial_h4_concurrent_journal_updates(repeat: usize) -> TrialRecord {
    const FP: &str = "h4_concurrent_journal_updates_two_processes_and_threads";
    const PER_WORKER: usize = 12;

    let dir = TempDirGuard::new("concurrent_h4");
    let journal = dir.0.join("staging-journal.tsv");
    let barrier_file = dir.0.join("go.barrier");

    let mut w0 = match spawn_worker(
        "concurrent_h4_worker",
        &[
            ("SHEAR_FI_DIR", dir.0.display().to_string()),
            ("SHEAR_FI_JOURNAL", journal.display().to_string()),
            ("SHEAR_FI_WORKER_ID", "0".to_owned()),
            ("SHEAR_FI_COUNT", PER_WORKER.to_string()),
            ("SHEAR_FI_BARRIER_FILE", barrier_file.display().to_string()),
        ],
    ) {
        Ok(w) => w,
        Err(e) => return TrialRecord::fail(FP, repeat, e),
    };
    let mut w1 = match spawn_worker(
        "concurrent_h4_worker",
        &[
            ("SHEAR_FI_DIR", dir.0.display().to_string()),
            ("SHEAR_FI_JOURNAL", journal.display().to_string()),
            ("SHEAR_FI_WORKER_ID", "1".to_owned()),
            ("SHEAR_FI_COUNT", PER_WORKER.to_string()),
            ("SHEAR_FI_BARRIER_FILE", barrier_file.display().to_string()),
        ],
    ) {
        Ok(w) => w,
        Err(e) => return TrialRecord::fail(FP, repeat, e),
    };

    let mut in0 = w0.take_stdin().unwrap();
    let mut in1 = w1.take_stdin().unwrap();
    let r0 = LineReader::spawn(w0.take_stdout().unwrap());
    let r1 = LineReader::spawn(w1.take_stdout().unwrap());

    if let Err(e) = r0
        .wait_for_prefix("SHEAR_FI_ARMED\t", WORKER_TIMEOUT)
        .and_then(|_| r1.wait_for_prefix("SHEAR_FI_ARMED\t", WORKER_TIMEOUT))
    {
        return TrialRecord::fail(FP, repeat, format!("arm workers: {e}"));
    }

    if let Err(e) = fs::write(&barrier_file, b"go") {
        return TrialRecord::fail(FP, repeat, format!("write barrier: {e}"));
    }

    let p0 = match r0.wait_for_prefix("SHEAR_FI_PREPARED\t", WORKER_TIMEOUT) {
        Ok(s) => s,
        Err(e) => return TrialRecord::fail(FP, repeat, format!("worker0 prepare: {e}")),
    };
    let p1 = match r1.wait_for_prefix("SHEAR_FI_PREPARED\t", WORKER_TIMEOUT) {
        Ok(s) => s,
        Err(e) => return TrialRecord::fail(FP, repeat, format!("worker1 prepare: {e}")),
    };

    let mut errors = Vec::new();
    if !p0.starts_with("OK\t") {
        errors.push(format!("worker0 prepare error: {p0}"));
    }
    if !p1.starts_with("OK\t") {
        errors.push(format!("worker1 prepare error: {p1}"));
    }

    let expected_entries = PER_WORKER * 2;
    let mid_entries = read_journal(&journal);
    if mid_entries.len() != expected_entries {
        errors.push(format!(
            "cross-process lost journal updates: expected {expected_entries} entries, found {}",
            mid_entries.len()
        ));
    }

    let _ = writeln!(in0, "COMMIT").and_then(|()| in0.flush());
    let _ = writeln!(in1, "COMMIT").and_then(|()| in1.flush());

    match r0.wait_for_prefix("SHEAR_FI_RESULT\t", WORKER_TIMEOUT) {
        Ok(s) if s.starts_with("OK\t") => {}
        other => errors.push(format!("worker0 commit error: {other:?}")),
    }
    match r1.wait_for_prefix("SHEAR_FI_RESULT\t", WORKER_TIMEOUT) {
        Ok(s) if s.starts_with("OK\t") => {}
        other => errors.push(format!("worker1 commit error: {other:?}")),
    }

    let c0 = w0.wait_clean(WORKER_TIMEOUT);
    let c1 = w1.wait_clean(WORKER_TIMEOUT);
    if !matches!(c0, Ok(0)) || !matches!(c1, Ok(0)) {
        errors.push(format!("worker exit codes not 0: w0={c0:?}, w1={c1:?}"));
    }

    let mut sha_accumulator = Vec::new();
    let mut expected_accumulator = Vec::new();
    for worker_id in 0..2 {
        for i in 0..PER_WORKER {
            let dest = dir.0.join(format!("proc_{worker_id}_item_{i}.mp4"));
            let exp_bytes = deterministic_payload(&format!("h4_p{worker_id}_{i}"), i, 4096);
            let exp_sha = sha256_hex(&exp_bytes);
            expected_accumulator.extend_from_slice(exp_sha.as_bytes());
            match sha256_file(&dest) {
                Ok(act_sha) => {
                    sha_accumulator.extend_from_slice(act_sha.as_bytes());
                    if act_sha != exp_sha {
                        errors.push(format!(
                            "proc_{worker_id}_item_{i} SHA mismatch: expected {exp_sha}, got {act_sha}"
                        ));
                    }
                }
                Err(e) => errors.push(format!("missing proc_{worker_id}_item_{i}: {e}")),
            }
        }
    }

    let after_proc_journal = read_journal(&journal);
    if !after_proc_journal.is_empty() {
        errors.push(format!(
            "journal not empty after concurrent processes finished: {} entries left",
            after_proc_journal.len()
        ));
    }

    const PER_THREAD: usize = 10;
    let thread_barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for tid in 0..2usize {
        let dir_t = dir.0.clone();
        let journal_t = journal.clone();
        let bar = Arc::clone(&thread_barrier);
        handles.push(thread::spawn(
            move || -> Result<Vec<StageHandle>, String> {
                bar.wait();
                let mut out = Vec::with_capacity(PER_THREAD);
                for i in 0..PER_THREAD {
                    let dest = dir_t.join(format!("thread_{tid}_item_{i}.mp4"));
                    let stage = StageHandle::prepare(&dest, journal_t.clone())
                        .map_err(|e| format!("thread {tid} prepare {i}: {e}"))?;
                    fs::write(stage.part_path(), b"thread-payload")
                        .map_err(|e| format!("thread {tid} write {i}: {e}"))?;
                    out.push(stage);
                }
                Ok(out)
            },
        ));
    }

    let mut thread_stages = Vec::new();
    for h in handles {
        match h.join() {
            Ok(Ok(v)) => thread_stages.extend(v),
            Ok(Err(e)) => errors.push(e),
            Err(_) => errors.push("concurrent journal thread panicked".to_owned()),
        }
    }
    let mid_thread_entries = read_journal(&journal);
    if mid_thread_entries.len() != PER_THREAD * 2 {
        errors.push(format!(
            "in-process thread lost journal updates: expected {}, found {}",
            PER_THREAD * 2,
            mid_thread_entries.len()
        ));
    }
    for (idx, stage) in thread_stages.into_iter().enumerate() {
        let dest = dir.0.join(format!("thread_commit_{idx}.mp4"));
        if let Err(e) = stage.commit(&OutputPolicy::NewFile(dest)) {
            errors.push(format!("thread commit {idx}: {e}"));
        }
    }

    let final_journal = read_journal(&journal);
    if !final_journal.is_empty() {
        errors.push(format!(
            "final journal not empty after thread commits: {} entries left",
            final_journal.len()
        ));
    }

    let expected_agg = sha256_hex(&expected_accumulator);
    let actual_agg = sha256_hex(&sha_accumulator);

    TrialRecord {
        fault_point: FP.to_owned(),
        repeat,
        passed: errors.is_empty(),
        expected_sha256: expected_agg.clone(),
        actual_sha256: actual_agg.clone(),
        sha256_match: expected_agg == actual_agg,
        child_exit_code: Some(0),
        journal_entries_after_reconcile: final_journal.len(),
        orphan_parts_remaining: count_part_files(&dir.0),
        detail: if errors.is_empty() {
            format!(
                "2 processes x {PER_WORKER} + 2 threads x {PER_THREAD} concurrent journal updates: 0 lost entries"
            )
        } else {
            errors.join("; ")
        },
    }
}

fn run_all_trials() -> Vec<TrialRecord> {
    let mut records = Vec::with_capacity(60);
    for r in 1..=REPEATS {
        records.push(trial_a(r));
    }
    for r in 1..=REPEATS {
        records.push(trial_b(r));
    }
    for r in 1..=REPEATS {
        records.push(trial_c(r));
    }
    for r in 1..=REPEATS {
        records.push(trial_d(r));
    }
    for r in 1..=REPEATS {
        records.push(trial_e(r));
    }
    for r in 1..=REPEATS {
        records.push(trial_f(r));
    }
    for r in 1..=REPEATS {
        records.push(trial_g_subcase(r, false));
    }
    for r in 1..=REPEATS {
        records.push(trial_g_subcase(r, true));
    }
    for r in 1..=REPEATS {
        records.push(trial_h1_av_transient_lock(r));
    }
    for r in 1..=REPEATS {
        records.push(trial_h2_locked_orphan_reconcile(r));
    }
    for r in 1..=REPEATS {
        records.push(trial_h3_corrupt_truncated_journal(r));
    }
    for r in 1..=REPEATS {
        records.push(trial_h4_concurrent_journal_updates(r));
    }
    records
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn format_report_json(mode: &str, trials: &[TrialRecord]) -> String {
    let total = trials.len();
    let passed = trials.iter().filter(|t| t.passed).count();
    let failed = total - passed;

    let mut by_fp: BTreeMap<&str, (usize, usize, usize)> = BTreeMap::new();
    for t in trials {
        let entry = by_fp.entry(t.fault_point.as_str()).or_insert((0, 0, 0));
        entry.0 += 1;
        if t.passed {
            entry.1 += 1;
        } else {
            entry.2 += 1;
        }
    }

    let mut out = String::new();
    out.push_str("{\n");
    out.push_str("  \"phase\": \"phase1_gate2_commit_fault_injection\",\n");
    out.push_str(&format!("  \"mode\": {},\n", json_escape(mode)));
    out.push_str(&format!("  \"repeats_per_fault_point\": {REPEATS},\n"));
    out.push_str("  \"summary\": {\n");
    out.push_str(&format!("    \"total_trials\": {total},\n"));
    out.push_str(&format!("    \"passed\": {passed},\n"));
    out.push_str(&format!("    \"failed\": {failed},\n"));
    out.push_str("    \"by_fault_point\": {\n");
    let fp_len = by_fp.len();
    for (idx, (fp, (tot, pass, fail))) in by_fp.into_iter().enumerate() {
        let comma = if idx + 1 < fp_len { "," } else { "" };
        out.push_str(&format!(
            "      {}: {{\"total\": {tot}, \"passed\": {pass}, \"failed\": {fail}}}{comma}\n",
            json_escape(fp)
        ));
    }
    out.push_str("    }\n");
    out.push_str("  },\n");
    out.push_str("  \"trials\": [\n");
    for (idx, t) in trials.iter().enumerate() {
        let comma = if idx + 1 < trials.len() { "," } else { "" };
        let exit_str = match t.child_exit_code {
            Some(c) => c.to_string(),
            None => "null".to_owned(),
        };
        out.push_str("    {\n");
        out.push_str(&format!(
            "      \"fault_point\": {},\n",
            json_escape(&t.fault_point)
        ));
        out.push_str(&format!("      \"repeat\": {},\n", t.repeat));
        out.push_str(&format!("      \"passed\": {},\n", t.passed));
        out.push_str(&format!(
            "      \"expected_sha256\": {},\n",
            json_escape(&t.expected_sha256)
        ));
        out.push_str(&format!(
            "      \"actual_sha256\": {},\n",
            json_escape(&t.actual_sha256)
        ));
        out.push_str(&format!("      \"sha256_match\": {},\n", t.sha256_match));
        out.push_str(&format!("      \"child_exit_code\": {exit_str},\n"));
        out.push_str(&format!(
            "      \"journal_entries_after_reconcile\": {},\n",
            t.journal_entries_after_reconcile
        ));
        out.push_str(&format!(
            "      \"orphan_parts_remaining\": {},\n",
            t.orphan_parts_remaining
        ));
        out.push_str(&format!("      \"detail\": {}\n", json_escape(&t.detail)));
        out.push_str(&format!("    }}{comma}\n"));
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

fn assert_repeats_pass(name: &str, f: impl Fn(usize) -> TrialRecord) {
    for r in 1..=REPEATS {
        let rec = f(r);
        assert!(
            rec.passed,
            "{name} repeat {r}/{REPEATS} failed: {}",
            rec.detail
        );
    }
}

#[test]
fn sha256_matches_nist_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

#[test]
fn fault_a_kill_after_write_journal_before_part_create() {
    assert_repeats_pass("fault_a", trial_a);
}

#[test]
fn fault_b_kill_after_part_create_mid_write_before_flush() {
    assert_repeats_pass("fault_b", trial_b);
}

#[test]
fn fault_c_kill_after_flush_before_rename() {
    assert_repeats_pass("fault_c", trial_c);
}

#[test]
fn fault_d_kill_during_locked_destination_retry_loop() {
    assert_repeats_pass("fault_d", trial_d);
}

#[test]
fn fault_e_kill_after_rename_before_remove_journal() {
    assert_repeats_pass("fault_e", trial_e);
}

#[test]
fn fault_f_external_reader_with_file_share_delete_posix_replace() {
    assert_repeats_pass("fault_f", trial_f);
}

#[test]
fn fault_g_locked_without_share_delete_and_readonly_replace_locked() {
    assert_repeats_pass("fault_g1_no_share_delete", |r| trial_g_subcase(r, false));
    assert_repeats_pass("fault_g2_readonly", |r| trial_g_subcase(r, true));
}

#[test]
fn fault_h1_transient_av_lock_on_part_during_sync() {
    assert_repeats_pass("fault_h1", trial_h1_av_transient_lock);
}

#[test]
fn fault_h2_locked_orphan_part_retained_then_cleaned() {
    assert_repeats_pass("fault_h2", trial_h2_locked_orphan_reconcile);
}

#[test]
fn fault_h3_truncated_and_corrupt_journal_tolerated() {
    assert_repeats_pass("fault_h3", trial_h3_corrupt_truncated_journal);
}

#[test]
fn fault_h4_concurrent_journal_updates_two_processes_and_threads() {
    assert_repeats_pass("fault_h4", trial_h4_concurrent_journal_updates);
}

#[test]
#[ignore = "matrix report generator; invoke with SHEAR_FI_REPORT_PATH=..."]
fn emit_fault_injection_matrix_report() {
    let mode = std::env::var("SHEAR_FI_REPORT_MODE").unwrap_or_else(|_| "post_fix".to_owned());
    let allow_failures = std::env::var("SHEAR_FI_ALLOW_FAILURES").as_deref() == Ok("1");
    let trials = run_all_trials();
    let json = format_report_json(&mode, &trials);

    if let Ok(path_str) = std::env::var("SHEAR_FI_REPORT_PATH") {
        let path = PathBuf::from(path_str);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).expect("create report parent dir");
        }
        fs::write(&path, &json).expect("write report json");
    }

    let passed = trials.iter().filter(|t| t.passed).count();
    let failed = trials.len() - passed;
    println!(
        "Fault-injection matrix ({mode}): {passed}/{} passed, {failed} failed",
        trials.len()
    );
    if !allow_failures {
        assert_eq!(failed, 0, "expected 0 failures in {mode} matrix");
    }
}
