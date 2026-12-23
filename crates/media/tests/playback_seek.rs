#![cfg(windows)]

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;
use std::sync::OnceLock;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use shear_domain::JobGen;
use shear_media::init_media_runtime;
use shear_media::playback::{PlaybackActor, PlaybackCommand, PlaybackEvent};

#[repr(C)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: [i32; 2],
    l_private: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: *mut c_void,
        menu: *mut c_void,
        instance: *mut c_void,
        param: *mut c_void,
    ) -> *mut c_void;
    fn DestroyWindow(hwnd: *mut c_void) -> i32;
    fn PeekMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32, remove: u32) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
}

struct Player {
    actor: Option<PlaybackActor>,
    events: Receiver<PlaybackEvent>,
    hwnd: *mut c_void,
}

impl Player {
    fn open() -> Option<Self> {
        let bin = media_dir().join("bin");
        let dll = bin.join("libmpv-2.dll");
        if !dll.is_file() || clips().is_none() {
            assert!(
                std::env::var("SHEAR_REQUIRE_GOLDEN_FIXTURES").as_deref() != Ok("1"),
                "SHEAR_REQUIRE_GOLDEN_FIXTURES=1 but libmpv or the ffmpeg CLI is missing"
            );
            return None;
        }
        init_media_runtime(&bin).expect("init_media_runtime(.local-media/bin)");
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: `class` is a NUL-terminated name of a window class that Windows registers.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                640,
                360,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        assert!(!hwnd.is_null(), "CreateWindowExW returned NULL");
        let (actor, events) = PlaybackActor::spawn(&dll, hwnd as isize).expect("spawn mpv");
        actor.send(PlaybackCommand::SetVolume(0.0));
        Some(Self {
            actor: Some(actor),
            events,
            hwnd,
        })
    }

    fn load(&self, job_gen: u64, path: &Path) {
        self.send(PlaybackCommand::Load {
            job_gen: JobGen(job_gen),
            path: path.to_path_buf(),
        });
    }

    fn seek(&self, job_gen: u64, seq: u64, pts_sec: f64) {
        self.send(PlaybackCommand::SeekExactPts {
            job_gen: JobGen(job_gen),
            seq,
            pts_sec,
        });
    }

    fn send(&self, cmd: PlaybackCommand) {
        self.actor.as_ref().unwrap().send(cmd);
    }

    fn events_until(
        &self,
        timeout: Duration,
        done: impl Fn(&PlaybackEvent) -> bool,
    ) -> Vec<PlaybackEvent> {
        let deadline = Instant::now() + timeout;
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            self.pump_messages();
            if let Ok(ev) = self.events.recv_timeout(Duration::from_millis(5)) {
                let last = done(&ev);
                seen.push(ev);
                if last {
                    break;
                }
            }
        }
        seen
    }

    fn pump_messages(&self) {
        // SAFETY: `Msg` matches the Win32 `MSG` layout, and an all-zero value is valid.
        unsafe {
            let mut msg: Msg = std::mem::zeroed();
            while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, 1) != 0 {
                DispatchMessageW(&msg);
            }
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let actor = self.actor.take();
        let closing = std::thread::spawn(move || drop(actor));
        while !closing.is_finished() {
            self.pump_messages();
            std::thread::sleep(Duration::from_millis(1));
        }
        // SAFETY: This thread created `hwnd`, and mpv has let go of it.
        unsafe { DestroyWindow(self.hwnd) };
    }
}

fn media_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local-media")
}

/// Two short clips, made once. Another test run may be playing them, so they are never rewritten.
fn clips() -> Option<&'static [PathBuf; 2]> {
    static CLIPS: OnceLock<Option<[PathBuf; 2]>> = OnceLock::new();
    CLIPS
        .get_or_init(|| {
            let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
            let names = ["seek_320x180_8s.mp4", "seek_320x180_8s.mkv"];
            for name in names.iter().filter(|name| !dir.join(name).is_file()) {
                let unfinished = dir.join(format!("{}_{name}", std::process::id()));
                let made = Command::new("ffmpeg")
                    .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i"])
                    .arg("testsrc2=size=320x180:rate=30:duration=8")
                    .args(["-c:v", "libx264", "-pix_fmt", "yuv420p"])
                    .arg(&unfinished)
                    .status()
                    .ok()?;
                assert!(made.success(), "ffmpeg could not make {name}");
                let _ = std::fs::rename(&unfinished, dir.join(name));
            }
            Some(names.map(|name| dir.join(name)))
        })
        .as_ref()
}

fn errors(events: &[PlaybackEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|ev| match ev {
            PlaybackEvent::Error(msg) => Some(msg.as_str()),
            _ => None,
        })
        .collect()
}

#[track_caller]
fn assert_seek_lands(player: &Player, job: u64, target: f64) {
    let events = player.events_until(Duration::from_secs(30), |ev| {
        matches!(ev, PlaybackEvent::SeekLanded { .. })
    });
    assert_eq!(errors(&events), Vec::<&str>::new());
    let Some(PlaybackEvent::SeekLanded {
        job_gen, pos_sec, ..
    }) = events.last()
    else {
        panic!("the seek never landed: {events:?}");
    };
    assert_eq!(*job_gen, JobGen(job));
    assert!(
        (pos_sec - target).abs() < 0.1,
        "sought {target} but landed at {pos_sec}"
    );
}

#[test]
fn seek_sent_while_the_first_file_opens_lands() {
    let Some(player) = Player::open() else { return };
    player.load(1, &clips().unwrap()[0]);
    player.seek(1, 1, 6.0);
    assert_seek_lands(&player, 1, 6.0);
}

#[test]
fn seek_sent_around_the_first_frame_lands() {
    let Some(player) = Player::open() else { return };
    for wait_ms in 0..80 {
        let job = wait_ms + 1;
        player.load(job, &clips().unwrap()[0]);
        std::thread::sleep(Duration::from_millis(wait_ms));
        player.seek(job, job, 6.0);
        assert_seek_lands(&player, job, 6.0);
    }
}

#[test]
fn seek_sent_while_another_file_replaces_the_open_one_lands() {
    let Some(player) = Player::open() else { return };
    let clips = clips().unwrap();
    for round in 0..40 {
        let (replaced, wanted) = (2 * round + 1, 2 * round + 2);
        player.load(replaced, &clips[0]);
        std::thread::sleep(Duration::from_millis(3 * round));
        player.load(wanted, &clips[1]);
        player.seek(wanted, wanted, 6.0);
        assert_seek_lands(&player, wanted, 6.0);
    }
}

#[test]
fn a_file_mpv_cannot_open_reports_why_and_ignores_seeks() {
    let Some(player) = Player::open() else { return };
    let path = std::env::temp_dir().join(format!("shear_unplayable_{}.mp4", std::process::id()));
    std::fs::write(&path, b"this is not a video").unwrap();
    player.load(1, &path);
    player.seek(1, 1, 6.0);
    let mut events = player.events_until(Duration::from_secs(2), |ev| {
        matches!(ev, PlaybackEvent::LoadFailed { .. })
    });
    player.seek(1, 2, 6.0);
    events.extend(player.events_until(Duration::from_millis(500), |_| false));
    std::fs::remove_file(&path).unwrap();
    assert_eq!(errors(&events), Vec::<&str>::new());
    let failures: Vec<_> = events
        .iter()
        .filter_map(|ev| match ev {
            PlaybackEvent::LoadFailed { job_gen, reason } => Some((*job_gen, reason.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(failures, [(JobGen(1), "unrecognized file format")]);
}
