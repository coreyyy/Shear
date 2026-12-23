use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use shear_domain::{JobGen, PictureArea};

use crate::MediaError;
use crate::crop_overlay::CropOverlay;

#[derive(Clone, Debug)]
pub enum PlaybackCommand {
    Load {
        job_gen: JobGen,
        path: PathBuf,
    },
    Play,
    Pause,
    TogglePause,
    SeekFastPts {
        job_gen: JobGen,
        seq: u64,
        pts_sec: f64,
    },
    SeekExactPts {
        job_gen: JobGen,
        seq: u64,
        pts_sec: f64,
    },
    SetAudioTrack(i64),
    SetVideoRotate(i32),
    SetCropOverlay(Option<CropOverlay>),
    SetVolume(f64),
    SetPlaybackSpeed(f64),
    SetShuttle(f64),
    SaveSnapshot {
        path: PathBuf,
    },
    Unload {
        ack: Sender<()>,
    },
    Shutdown,
}

#[derive(Clone, Debug)]
pub enum PlaybackEvent {
    FileLoaded {
        job_gen: JobGen,
        duration_sec: f64,
        vo: String,
        hwdec: String,
    },
    LoadFailed {
        job_gen: JobGen,
        reason: String,
    },
    TimePos {
        job_gen: JobGen,
        pos_sec: f64,
    },
    Paused(bool),
    SeekLanded {
        job_gen: JobGen,
        seq: u64,
        pos_sec: f64,
        vo: String,
        hwdec: String,
    },
    HwdecUpdated {
        job_gen: JobGen,
        vo: String,
        hwdec: String,
    },
    PictureArea(PictureArea),
    SnapshotSaved {
        path: PathBuf,
    },
    SnapshotFailed(String),
    Eof,
    Error(String),
}

#[cfg(windows)]
mod win_actor {
    use super::*;
    use std::ffi::c_void;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    use shear_media_sys::mpv::{
        LoadedMpv, MPV_END_FILE_REASON_ERROR, MPV_EVENT_END_FILE, MPV_EVENT_FILE_LOADED,
        MPV_EVENT_NONE, MPV_EVENT_PLAYBACK_RESTART, MPV_EVENT_PROPERTY_CHANGE, MPV_EVENT_SEEK,
        MPV_EVENT_SHUTDOWN, MPV_EVENT_START_FILE, MPV_FORMAT_DOUBLE, MPV_FORMAT_FLAG,
        MPV_FORMAT_NONE, MpvEventEndFile, MpvEventProperty, MpvEventStartFile,
    };

    const OBS_TIME_POS: u64 = 1;
    const OBS_PAUSE: u64 = 2;
    const OBS_PICTURE_AREA: u64 = 3;

    const CROP_OVERLAY_ID: &str = "1";

    fn read_picture_area(api: &LoadedMpv, ctx: *mut c_void) -> ((f64, f64), PictureArea) {
        let dim = |name: &str| {
            api.get_f64(ctx, &format!("osd-dimensions/{name}"))
                .unwrap_or(0.0)
        };
        let (w, h) = (dim("w"), dim("h"));
        let (left, top) = (dim("ml"), dim("mt"));
        let area = PictureArea {
            left,
            top,
            width: (w - left - dim("mr")).max(0.0),
            height: (h - top - dim("mb")).max(0.0),
        };
        ((w, h), area)
    }

    fn draw_crop_overlay(
        api: &LoadedMpv,
        ctx: *mut c_void,
        overlay: Option<CropOverlay>,
        window: (f64, f64),
        area: PictureArea,
    ) -> Result<(), String> {
        let events = overlay.map_or_else(String::new, |o| o.ass_events(area));
        let format = if events.is_empty() {
            "none"
        } else {
            "ass-events"
        };
        let (w, h) = (format!("{:.0}", window.0), format!("{:.0}", window.1));
        api.command_strs(
            ctx,
            &["osd-overlay", CROP_OVERLAY_ID, format, &events, &w, &h],
        )
    }

    /// Single-owner OS thread wrapping `*mut mpv_handle` with Mode A latest-wins exact-PTS seeking.
    /// Zero idle CPU when paused: sleeps inside `mpv_wait_event(..., -1.0)` until `mpv_wakeup`.
    pub struct PlaybackActor {
        cmd_tx: Sender<PlaybackCommand>,
        api: Arc<LoadedMpv>,
        handle_addr: Arc<AtomicUsize>,
        thread: Option<JoinHandle<()>>,
    }

    impl PlaybackActor {
        pub fn spawn(
            mpv_dll_path: &Path,
            wid_hwnd: isize,
        ) -> Result<(Self, Receiver<PlaybackEvent>), MediaError> {
            let api = Arc::new(LoadedMpv::load(mpv_dll_path).map_err(MediaError::Playback)?);
            let (cmd_tx, cmd_rx) = mpsc::channel::<PlaybackCommand>();
            let (ev_tx, ev_rx) = mpsc::channel::<PlaybackEvent>();
            let (ready_tx, ready_rx) = mpsc::channel::<Result<usize, String>>();

            let api_bg = Arc::clone(&api);
            let handle_addr = Arc::new(AtomicUsize::new(0));
            let handle_addr_bg = Arc::clone(&handle_addr);

            let thread = thread::Builder::new()
                .name("shear-mpv-playback".to_owned())
                .spawn(move || {
                    let ctx = (api_bg.create)();
                    if ctx.is_null() {
                        let _ = ready_tx.send(Err("mpv_create returned NULL".to_owned()));
                        return;
                    }

                    let wid_str = wid_hwnd.to_string();
                    let init_res = (|| -> Result<(), String> {
                        api_bg.set_option(ctx, "wid", &wid_str)?;
                        api_bg.set_option(ctx, "vo", "gpu-next")?;
                        api_bg.set_option(ctx, "gpu-api", "d3d11")?;
                        if let Ok(adapter) = std::env::var("SHEAR_D3D11_ADAPTER") {
                            let trimmed = adapter.trim();
                            if !trimmed.is_empty() {
                                api_bg.set_option(ctx, "d3d11-adapter", trimmed)?;
                            }
                        }
                        api_bg.set_option(ctx, "hwdec", "d3d11va")?;
                        api_bg.set_option(ctx, "hr-seek", "yes")?;
                        api_bg.set_option(ctx, "hr-seek-framedrop", "no")?;
                        api_bg.set_option(ctx, "keep-open", "yes")?;
                        api_bg.set_option(ctx, "audio-pitch-correction", "yes")?;
                        api_bg.set_option(ctx, "pause", "yes")?;
                        api_bg.set_option(ctx, "config", "no")?;
                        api_bg.set_option(ctx, "terminal", "no")?;
                        api_bg.set_option(ctx, "screenshot-format", "png")?;
                        api_bg.set_option(ctx, "screenshot-png-compression", "6")?;
                        let rc = (api_bg.initialize)(ctx);
                        if rc < 0 {
                            return Err(format!("mpv_initialize failed: {rc}"));
                        }
                        api_bg.observe(ctx, OBS_TIME_POS, "time-pos", MPV_FORMAT_DOUBLE)?;
                        api_bg.observe(ctx, OBS_PAUSE, "pause", MPV_FORMAT_FLAG)?;
                        api_bg.observe(ctx, OBS_PICTURE_AREA, "osd-dimensions", MPV_FORMAT_NONE)?;
                        Ok(())
                    })();

                    if let Err(e) = init_res {
                        (api_bg.terminate_destroy)(ctx);
                        let _ = ready_tx.send(Err(e));
                        return;
                    }

                    handle_addr_bg.store(ctx as usize, Ordering::Release);
                    let _ = ready_tx.send(Ok(ctx as usize));

                    let mut current_gen = JobGen(0);
                    // Events from a replaced file can arrive after the next `Load`, so only a
                    // matching id says that the requested file is the open one.
                    let mut requested_entry_id: Option<i64> = None;
                    let mut started_entry_id: Option<i64> = None;
                    let mut loaded_entry_id: Option<i64> = None;
                    // Waits here until the requested file is loaded, since mpv refuses it before.
                    let mut latest_seek: Option<(u64, f64, bool)> = None;
                    // A file's first frame also raises PLAYBACK_RESTART, so a sent seek is only
                    // pending once mpv says that it started.
                    let mut sent_seek_seq: Option<u64> = None;
                    let mut pending_seek_seq: Option<u64> = None;
                    let mut pending_unload_ack: Option<(Sender<()>, Instant)> = None;
                    let mut base_speed: f64 = 1.0;
                    let mut shuttle_modified = false;
                    let mut last_fast_seek_pts: Option<f64> = None;
                    let mut crop_overlay: Option<CropOverlay> = None;
                    let mut window_px = (0.0, 0.0);
                    let mut picture_area = PictureArea::default();
                    let mut redraw_crop = false;
                    let mut running = true;

                    let apply_base_speed = |ctx: *mut c_void, speed: f64| {
                        let s = format!("{speed:.4}");
                        let _ = api_bg.set_string(ctx, "speed", &s);
                    };

                    let restore_from_shuttle =
                        |ctx: *mut c_void, speed: f64, shuttle_flag: &mut bool| {
                            if *shuttle_flag {
                                let _ = api_bg.set_string(ctx, "play-direction", "forward");
                                apply_base_speed(ctx, speed);
                                *shuttle_flag = false;
                            }
                        };

                    while running {
                        // Drain all queued commands, coalescing SeekFastPts/SeekExactPts to latest-wins.
                        while let Ok(cmd) = cmd_rx.try_recv() {
                            match cmd {
                                PlaybackCommand::Load { job_gen, path } => {
                                    current_gen = job_gen;
                                    latest_seek = None;
                                    sent_seek_seq = None;
                                    pending_seek_seq = None;
                                    pending_unload_ack = None;
                                    last_fast_seek_pts = None;
                                    let p = path.to_string_lossy();
                                    let _ = api_bg.set_flag(ctx, "pause", true);
                                    let _ = api_bg.set_string(ctx, "aid", "auto");
                                    let _ = api_bg.set_string(ctx, "video-rotate", "0");
                                    if shuttle_modified {
                                        let _ = api_bg.set_string(ctx, "play-direction", "forward");
                                        shuttle_modified = false;
                                    }
                                    apply_base_speed(ctx, base_speed);
                                    if let Err(e) =
                                        api_bg.command_strs(ctx, &["loadfile", &p, "replace"])
                                    {
                                        let _ = ev_tx.send(PlaybackEvent::Error(e));
                                    }
                                    requested_entry_id = api_bg
                                        .get_string(ctx, "playlist/0/id")
                                        .and_then(|id| id.parse().ok());
                                }
                                PlaybackCommand::Play => {
                                    last_fast_seek_pts = None;
                                    restore_from_shuttle(ctx, base_speed, &mut shuttle_modified);
                                    let _ = api_bg.set_flag(ctx, "pause", false);
                                }
                                PlaybackCommand::Pause => {
                                    let _ = api_bg.set_flag(ctx, "pause", true);
                                    restore_from_shuttle(ctx, base_speed, &mut shuttle_modified);
                                }
                                PlaybackCommand::TogglePause => {
                                    last_fast_seek_pts = None;
                                    restore_from_shuttle(ctx, base_speed, &mut shuttle_modified);
                                    let _ = api_bg.command_strs(ctx, &["cycle", "pause"]);
                                }
                                PlaybackCommand::SeekFastPts {
                                    job_gen,
                                    seq,
                                    pts_sec,
                                } => {
                                    if job_gen == current_gen {
                                        restore_from_shuttle(
                                            ctx,
                                            base_speed,
                                            &mut shuttle_modified,
                                        );
                                        latest_seek = Some((seq, pts_sec, false));
                                    }
                                }
                                PlaybackCommand::SeekExactPts {
                                    job_gen,
                                    seq,
                                    pts_sec,
                                } => {
                                    if job_gen == current_gen {
                                        restore_from_shuttle(
                                            ctx,
                                            base_speed,
                                            &mut shuttle_modified,
                                        );
                                        latest_seek = Some((seq, pts_sec, true));
                                    }
                                }
                                PlaybackCommand::SetAudioTrack(aid) => {
                                    let s = if aid < 0 {
                                        "no".to_owned()
                                    } else {
                                        aid.to_string()
                                    };
                                    let _ = api_bg.set_string(ctx, "aid", &s);
                                }
                                PlaybackCommand::SetVideoRotate(deg) => {
                                    let norm = match deg.rem_euclid(360) {
                                        0 => "0",
                                        90 => "90",
                                        180 => "180",
                                        270 => "270",
                                        other => match ((other + 45) / 90 * 90) % 360 {
                                            90 => "90",
                                            180 => "180",
                                            270 => "270",
                                            _ => "0",
                                        },
                                    };
                                    let _ = api_bg.set_string(ctx, "video-rotate", norm);
                                }
                                PlaybackCommand::SetCropOverlay(next) => {
                                    redraw_crop |= next != crop_overlay;
                                    crop_overlay = next;
                                }
                                PlaybackCommand::SetVolume(vol) => {
                                    let v = format!("{:.1}", vol.clamp(0.0, 150.0));
                                    let _ = api_bg.set_string(ctx, "volume", &v);
                                }
                                PlaybackCommand::SetPlaybackSpeed(speed) => {
                                    let clamped = if speed.is_finite() {
                                        speed.clamp(0.25, 8.0)
                                    } else {
                                        1.0
                                    };
                                    base_speed = clamped;
                                    if shuttle_modified {
                                        let _ = api_bg.set_string(ctx, "play-direction", "forward");
                                        shuttle_modified = false;
                                    }
                                    apply_base_speed(ctx, base_speed);
                                }
                                PlaybackCommand::SetShuttle(rate) => {
                                    last_fast_seek_pts = None;
                                    if !rate.is_finite() || rate.abs() < 1e-4 {
                                        let _ = api_bg.set_string(ctx, "play-direction", "forward");
                                        apply_base_speed(ctx, base_speed);
                                        let _ = api_bg.set_flag(ctx, "pause", true);
                                        shuttle_modified = false;
                                    } else {
                                        let dir = if rate < 0.0 { "backward" } else { "forward" };
                                        let clamped_rate = rate.abs().clamp(0.25, 8.0);
                                        let speed = format!("{clamped_rate:.2}");
                                        let _ = api_bg.set_string(ctx, "play-direction", dir);
                                        let _ = api_bg.set_string(ctx, "speed", &speed);
                                        let _ = api_bg.set_flag(ctx, "pause", false);
                                        shuttle_modified =
                                            rate < 0.0 || (clamped_rate - base_speed).abs() > 1e-4;
                                    }
                                }
                                PlaybackCommand::SaveSnapshot { path } => {
                                    if let Some(parent) = path.parent()
                                        && !parent.as_os_str().is_empty()
                                        && let Err(e) = std::fs::create_dir_all(parent)
                                    {
                                        let _ = ev_tx.send(PlaybackEvent::SnapshotFailed(format!(
                                            "create snapshot directory: {e}"
                                        )));
                                        continue;
                                    }
                                    let path_str = path.to_string_lossy();
                                    match api_bg.command_strs(
                                        ctx,
                                        &["screenshot-to-file", &path_str, "video"],
                                    ) {
                                        Ok(()) => {
                                            let non_empty = std::fs::metadata(&path)
                                                .is_ok_and(|m| m.is_file() && m.len() > 0);
                                            if non_empty {
                                                let _ = ev_tx
                                                    .send(PlaybackEvent::SnapshotSaved { path });
                                            } else {
                                                let _ = ev_tx.send(PlaybackEvent::SnapshotFailed(
                                                    format!(
                                                        "snapshot file missing or empty: {}",
                                                        path.display()
                                                    ),
                                                ));
                                            }
                                        }
                                        Err(e) => {
                                            let _ = ev_tx.send(PlaybackEvent::SnapshotFailed(e));
                                        }
                                    }
                                }
                                PlaybackCommand::Unload { ack } => {
                                    requested_entry_id = None;
                                    latest_seek = None;
                                    sent_seek_seq = None;
                                    pending_seek_seq = None;
                                    last_fast_seek_pts = None;
                                    restore_from_shuttle(ctx, base_speed, &mut shuttle_modified);
                                    if api_bg.get_string(ctx, "idle-active").as_deref()
                                        == Some("yes")
                                    {
                                        if let Some((prev_ack, _)) = pending_unload_ack.take() {
                                            let _ = prev_ack.send(());
                                        }
                                        let _ = ack.send(());
                                    } else {
                                        let _ = api_bg.command_strs(ctx, &["stop"]);
                                        pending_unload_ack =
                                            Some((ack, Instant::now() + Duration::from_secs(2)));
                                    }
                                }
                                PlaybackCommand::Shutdown => {
                                    pending_unload_ack = None;
                                    running = false;
                                    break;
                                }
                            }
                        }

                        if !running {
                            break;
                        }

                        if loaded_entry_id.is_some()
                            && loaded_entry_id == requested_entry_id
                            && let Some((seq, pts_sec, exact)) = latest_seek.take()
                        {
                            let skip_dup = !exact
                                && last_fast_seek_pts
                                    .is_some_and(|prev| (prev - pts_sec).abs() < 0.005);
                            if !skip_dup {
                                let ts = format!("{pts_sec:.6}");
                                let mode = if exact {
                                    last_fast_seek_pts = None;
                                    "absolute+exact"
                                } else {
                                    last_fast_seek_pts = Some(pts_sec);
                                    "absolute+keyframes"
                                };
                                sent_seek_seq = Some(seq);
                                if let Err(e) = api_bg.command_strs(ctx, &["seek", &ts, mode]) {
                                    let _ = ev_tx.send(PlaybackEvent::Error(e));
                                }
                            }
                        }

                        if std::mem::take(&mut redraw_crop)
                            && let Err(e) = draw_crop_overlay(
                                &api_bg,
                                ctx,
                                crop_overlay,
                                window_px,
                                picture_area,
                            )
                        {
                            let _ = ev_tx.send(PlaybackEvent::Error(e));
                        }

                        let wait_timeout = if pending_unload_ack.is_some() {
                            0.02
                        } else {
                            -1.0
                        };
                        let ev_ptr = (api_bg.wait_event)(ctx, wait_timeout);
                        if !ev_ptr.is_null() {
                            // SAFETY: `mpv_wait_event` returns a valid pointer until the next call.
                            let ev = unsafe { &*ev_ptr };
                            match ev.event_id {
                                MPV_EVENT_NONE => {}
                                MPV_EVENT_SHUTDOWN => break,
                                MPV_EVENT_START_FILE if !ev.data.is_null() => {
                                    // SAFETY: `ev.data` is `mpv_event_start_file` for START_FILE.
                                    let start = unsafe { &*(ev.data.cast::<MpvEventStartFile>()) };
                                    started_entry_id = Some(start.playlist_entry_id);
                                }
                                MPV_EVENT_FILE_LOADED if started_entry_id == requested_entry_id => {
                                    loaded_entry_id = started_entry_id;
                                    if !shuttle_modified {
                                        apply_base_speed(ctx, base_speed);
                                    }
                                    let dur = api_bg.get_f64(ctx, "duration").unwrap_or(0.0);
                                    let vo =
                                        api_bg.get_string(ctx, "current-vo").unwrap_or_default();
                                    let hwdec =
                                        api_bg.get_string(ctx, "hwdec-current").unwrap_or_default();
                                    let _ = ev_tx.send(PlaybackEvent::FileLoaded {
                                        job_gen: current_gen,
                                        duration_sec: dur,
                                        vo,
                                        hwdec,
                                    });
                                }
                                MPV_EVENT_SEEK => {
                                    pending_seek_seq = sent_seek_seq.take().or(pending_seek_seq);
                                }
                                MPV_EVENT_PLAYBACK_RESTART => {
                                    let vo =
                                        api_bg.get_string(ctx, "current-vo").unwrap_or_default();
                                    let hwdec =
                                        api_bg.get_string(ctx, "hwdec-current").unwrap_or_default();
                                    if let Some(seq) = pending_seek_seq.take() {
                                        let pos = api_bg.get_f64(ctx, "time-pos").unwrap_or(0.0);
                                        let _ = ev_tx.send(PlaybackEvent::SeekLanded {
                                            job_gen: current_gen,
                                            seq,
                                            pos_sec: pos,
                                            vo,
                                            hwdec,
                                        });
                                    } else if !vo.is_empty() || !hwdec.is_empty() {
                                        let _ = ev_tx.send(PlaybackEvent::HwdecUpdated {
                                            job_gen: current_gen,
                                            vo,
                                            hwdec,
                                        });
                                    }
                                }
                                MPV_EVENT_END_FILE if !ev.data.is_null() => {
                                    loaded_entry_id = None;
                                    if pending_unload_ack.is_none() {
                                        let _ = ev_tx.send(PlaybackEvent::Eof);
                                    }
                                    // SAFETY: `ev.data` is `mpv_event_end_file` for END_FILE.
                                    let end = unsafe { &*(ev.data.cast::<MpvEventEndFile>()) };
                                    if end.reason == MPV_END_FILE_REASON_ERROR
                                        && requested_entry_id == Some(end.playlist_entry_id)
                                    {
                                        let _ = ev_tx.send(PlaybackEvent::LoadFailed {
                                            job_gen: current_gen,
                                            reason: api_bg.error_text(end.error),
                                        });
                                    }
                                }
                                MPV_EVENT_PROPERTY_CHANGE if !ev.data.is_null() => {
                                    // SAFETY: `ev.data` points to `mpv_event_property` for PROPERTY_CHANGE.
                                    let prop = unsafe { &*(ev.data.cast::<MpvEventProperty>()) };
                                    if ev.reply_userdata == OBS_PICTURE_AREA {
                                        let (window, area) = read_picture_area(&api_bg, ctx);
                                        if (window, area) != (window_px, picture_area) {
                                            (window_px, picture_area) = (window, area);
                                            let _ = ev_tx.send(PlaybackEvent::PictureArea(area));
                                            redraw_crop = crop_overlay.is_some();
                                        }
                                    } else if !prop.data.is_null() {
                                        match ev.reply_userdata {
                                            OBS_TIME_POS if prop.format == MPV_FORMAT_DOUBLE => {
                                                // SAFETY: Format is confirmed `MPV_FORMAT_DOUBLE`.
                                                let val = unsafe { *(prop.data.cast::<f64>()) };
                                                let _ = ev_tx.send(PlaybackEvent::TimePos {
                                                    job_gen: current_gen,
                                                    pos_sec: val,
                                                });
                                            }
                                            OBS_PAUSE if prop.format == MPV_FORMAT_FLAG => {
                                                // SAFETY: Format is confirmed `MPV_FORMAT_FLAG` (c_int).
                                                let val =
                                                    unsafe { *(prop.data.cast::<i32>()) } != 0;
                                                let _ = ev_tx.send(PlaybackEvent::Paused(val));
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }

                        if let Some((_, deadline)) = &pending_unload_ack {
                            let is_idle =
                                api_bg.get_string(ctx, "idle-active").as_deref() == Some("yes");
                            if is_idle {
                                loop {
                                    let drain_ptr = (api_bg.wait_event)(ctx, 0.0);
                                    if drain_ptr.is_null() {
                                        break;
                                    }
                                    // SAFETY: `mpv_wait_event` returns a valid pointer until the next call.
                                    let drained = unsafe { &*drain_ptr };
                                    if drained.event_id == MPV_EVENT_NONE {
                                        break;
                                    }
                                    if drained.event_id == MPV_EVENT_SHUTDOWN {
                                        running = false;
                                        break;
                                    }
                                }
                                if let Some((ack, _)) = pending_unload_ack.take() {
                                    let _ = ack.send(());
                                }
                            } else if Instant::now() >= *deadline {
                                pending_unload_ack = None;
                            }
                        }
                    }

                    handle_addr_bg.store(0, Ordering::Release);
                    (api_bg.terminate_destroy)(ctx);
                })
                .map_err(|e| MediaError::Playback(format!("spawn mpv actor: {e}")))?;

            match ready_rx.recv() {
                Ok(Ok(_)) => Ok((
                    Self {
                        cmd_tx,
                        api,
                        handle_addr,
                        thread: Some(thread),
                    },
                    ev_rx,
                )),
                Ok(Err(e)) => Err(MediaError::Playback(e)),
                Err(_) => Err(MediaError::Playback(
                    "mpv actor exited during startup".to_owned(),
                )),
            }
        }

        pub fn send(&self, cmd: PlaybackCommand) {
            let _ = self.cmd_tx.send(cmd);
            let addr = self.handle_addr.load(Ordering::Acquire);
            if addr != 0 {
                (self.api.wakeup)(addr as *mut c_void);
            }
        }

        pub fn unload_sync(&self, timeout: Duration) -> bool {
            let (ack_tx, ack_rx) = mpsc::channel();
            self.send(PlaybackCommand::Unload { ack: ack_tx });
            ack_rx.recv_timeout(timeout).is_ok()
        }
    }

    impl Drop for PlaybackActor {
        fn drop(&mut self) {
            self.send(PlaybackCommand::Shutdown);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }
}

#[cfg(windows)]
pub use win_actor::PlaybackActor;

#[cfg(not(windows))]
pub struct PlaybackActor;

#[cfg(not(windows))]
impl PlaybackActor {
    pub fn spawn(
        _mpv_dll_path: &Path,
        _wid_hwnd: isize,
    ) -> Result<(Self, Receiver<PlaybackEvent>), MediaError> {
        Err(MediaError::Playback(
            "mpv playback is only supported on Windows".to_owned(),
        ))
    }

    pub fn send(&self, _cmd: PlaybackCommand) {}

    pub fn unload_sync(&self, _timeout: Duration) -> bool {
        true
    }
}
