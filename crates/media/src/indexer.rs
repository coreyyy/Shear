use std::ffi::c_char;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use shear_domain::{
    ChapterInfo, GopKind, JobGen, MediaIndex, Pts, RawFrameInput, StreamIndex, StreamInfo,
    StreamKind, Timebase, VideoPicture,
};
use shear_media_sys::{
    SHEAR_COVER_ART_BMP, SHEAR_COVER_ART_JPEG, SHEAR_COVER_ART_PNG, SHEAR_COVER_ART_WEBP,
    SHEAR_ERR_CANCELLED, SHEAR_ERR_NO_SDK, SHEAR_GOP_CLOSED, SHEAR_GOP_OPEN, SHEAR_OK,
    SHEAR_STREAM_AUDIO, SHEAR_STREAM_DATA, SHEAR_STREAM_SUBTITLE, SHEAR_STREAM_VIDEO,
    ShearIndexResult, shear_index_media, shear_index_result_free,
};

use crate::{MediaError, cbuf_to_string, path_to_cstring};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverArtFormat {
    Png,
    Jpeg,
    Webp,
    Bmp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverArt {
    pub format: CoverArtFormat,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct IndexedMedia {
    pub path: PathBuf,
    pub index: MediaIndex,
    pub video_width: u32,
    pub video_height: u32,
    pub rotation_deg: i32,
    pub is_hdr: bool,
    pub is_full_scan: bool,
    pub cover_art: Option<CoverArt>,
}

impl IndexedMedia {
    #[must_use]
    pub const fn has_video(&self) -> bool {
        self.video_width > 0 && self.video_height > 0
    }
}

fn index_media_impl(
    path: &Path,
    fast_index_only: bool,
    cancel_i32: &AtomicI32,
) -> Result<IndexedMedia, MediaError> {
    let c_path = path_to_cstring(path)?;
    let mut raw = ShearIndexResult::default();
    let mut err_buf = [0 as c_char; 512];

    // SAFETY: `c_path` is valid UTF-8 CString, `cancel_i32` has same layout as volatile `int32_t`,
    // and `raw` / `err_buf` are valid writable buffers owned by this call.
    let rc = unsafe {
        shear_index_media(
            c_path.as_ptr(),
            i32::from(fast_index_only),
            cancel_i32.as_ptr(),
            &mut raw,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };

    if rc == SHEAR_ERR_CANCELLED {
        // SAFETY: Releases any partial buffers allocated by `shear_index_media`.
        unsafe { shear_index_result_free(&mut raw) };
        return Err(MediaError::Cancelled);
    }
    if rc == SHEAR_ERR_NO_SDK {
        return Err(MediaError::NoSdk);
    }
    if rc != SHEAR_OK {
        // SAFETY: Releases any partial buffers allocated by `shear_index_media`.
        unsafe { shear_index_result_free(&mut raw) };
        return Err(MediaError::Ffi {
            code: rc,
            message: cbuf_to_string(&err_buf),
        });
    }

    let built = (|| -> Result<IndexedMedia, MediaError> {
        let video_tb = Timebase::new(raw.video_tb_num, raw.video_tb_den)?;
        let primary_video = StreamIndex(raw.primary_video_stream.max(0) as u32);
        let start_time = Pts::new(raw.start_time_ticks, video_tb);
        let duration = Pts::new(raw.duration_ticks.max(0), video_tb);

        let mut video_width = 0u32;
        let mut video_height = 0u32;
        let mut rotation_deg = 0i32;
        let mut is_hdr = false;

        let streams_slice = if raw.streams.is_null() || raw.stream_count == 0 {
            &[]
        } else {
            // SAFETY: `raw.streams` points to `raw.stream_count` initialized `ShearStreamMeta` items.
            unsafe { std::slice::from_raw_parts(raw.streams, raw.stream_count) }
        };

        let mut streams = Vec::with_capacity(streams_slice.len());
        for s in streams_slice {
            if s.index == primary_video.0 && s.kind == SHEAR_STREAM_VIDEO {
                video_width = s.width.max(0) as u32;
                video_height = s.height.max(0) as u32;
                rotation_deg = s.rotation_deg;
                is_hdr = s.is_hdr != 0;
            }
            let kind = match s.kind {
                SHEAR_STREAM_VIDEO => StreamKind::Video,
                SHEAR_STREAM_AUDIO => StreamKind::Audio,
                SHEAR_STREAM_SUBTITLE => StreamKind::Subtitle,
                SHEAR_STREAM_DATA => StreamKind::Data,
                _ => StreamKind::Data,
            };
            let tb = Timebase::new(s.tb_num.max(1), s.tb_den.max(1))?;
            let codec_name = cbuf_to_string(&s.codec_name);
            let lang = cbuf_to_string(&s.language);
            let title = cbuf_to_string(&s.title);
            let named = |name: String| (!name.is_empty()).then_some(name);
            let picture = (kind == StreamKind::Video).then(|| VideoPicture {
                width: s.width.max(0) as u32,
                height: s.height.max(0) as u32,
                pixel_format: named(cbuf_to_string(&s.pixel_format)),
                rotation_deg: s.rotation_deg,
            });
            streams.push(StreamInfo {
                index: StreamIndex(s.index),
                kind,
                codec_name,
                timebase: tb,
                sample_rate: u32::try_from(s.sample_rate).ok().filter(|&r| r > 0),
                channels: u16::try_from(s.channels).ok().filter(|&c| c > 0),
                bits_per_sample: u16::try_from(s.bits_per_sample).ok().filter(|&b| b > 0),
                sample_format: named(cbuf_to_string(&s.sample_format)),
                picture,
                language: if lang.is_empty() { None } else { Some(lang) },
                title: if title.is_empty() { None } else { Some(title) },
                default_enabled: s.default_enabled != 0,
                is_telemetry: s.is_telemetry != 0,
            });
        }

        let frames_slice = if raw.frames.is_null() || raw.frame_count == 0 {
            &[]
        } else {
            // SAFETY: `raw.frames` points to `raw.frame_count` initialized `ShearRawFrame` items.
            unsafe { std::slice::from_raw_parts(raw.frames, raw.frame_count) }
        };

        let raw_frames: Vec<RawFrameInput> = frames_slice
            .iter()
            .map(|f| RawFrameInput {
                pts_ticks: f.pts_ticks,
                duration_ticks: f.duration_ticks,
                is_keyframe: f.is_keyframe != 0,
                gop_kind: match f.gop_kind {
                    SHEAR_GOP_CLOSED => GopKind::ClosedRandomAccess,
                    SHEAR_GOP_OPEN => GopKind::OpenGopWithLeadingFrames,
                    _ => GopKind::Unknown,
                },
            })
            .collect();

        let chapters_slice = if raw.chapters.is_null() || raw.chapter_count == 0 {
            &[]
        } else {
            // SAFETY: `raw.chapters` points to `raw.chapter_count` initialized `ShearChapterMeta` items.
            unsafe { std::slice::from_raw_parts(raw.chapters, raw.chapter_count) }
        };

        let chapters: Vec<ChapterInfo> = chapters_slice
            .iter()
            .map(|c| {
                let title_raw = cbuf_to_string(&c.title);
                let title = title_raw.trim();
                ChapterInfo {
                    start_us: c.start_us,
                    end_us: c.end_us,
                    title: (!title.is_empty()).then(|| title.to_owned()),
                }
            })
            .collect();

        let cover_art = if raw.cover_art_data.is_null() || raw.cover_art_size == 0 {
            None
        } else {
            let format = match raw.cover_art_format {
                SHEAR_COVER_ART_PNG => Some(CoverArtFormat::Png),
                SHEAR_COVER_ART_JPEG => Some(CoverArtFormat::Jpeg),
                SHEAR_COVER_ART_WEBP => Some(CoverArtFormat::Webp),
                SHEAR_COVER_ART_BMP => Some(CoverArtFormat::Bmp),
                _ => None,
            };
            format.map(|format| {
                // SAFETY: `raw.cover_art_data` points to `raw.cover_art_size` initialized bytes
                // allocated by `shear_index_media` and freed below by `shear_index_result_free`.
                let bytes =
                    unsafe { std::slice::from_raw_parts(raw.cover_art_data, raw.cover_art_size) }
                        .to_vec();
                CoverArt { format, bytes }
            })
        };

        let index = MediaIndex::from_raw(
            primary_video,
            video_tb,
            start_time,
            duration,
            streams,
            raw_frames,
        )?
        .with_chapters(chapters);

        Ok(IndexedMedia {
            path: path.to_path_buf(),
            index,
            video_width,
            video_height,
            rotation_deg,
            is_hdr,
            is_full_scan: !fast_index_only,
            cover_art,
        })
    })();

    // SAFETY: Always free C heap allocations owned by `ShearIndexResult`.
    unsafe { shear_index_result_free(&mut raw) };
    built
}

/// Fast `< 10 ms` container header/Cues index (MP4/MKV).
pub fn index_media_fast(path: &Path, cancel: &AtomicBool) -> Result<IndexedMedia, MediaError> {
    let flag = AtomicI32::new(i32::from(cancel.load(Ordering::Relaxed)));
    index_media_impl(path, true, &flag)
}

/// Full video-packet index extracting presentation-order VFR/B-frame PTS and Open-GOP NAL flags.
pub fn index_media_full(path: &Path, cancel: &AtomicBool) -> Result<IndexedMedia, MediaError> {
    let flag = AtomicI32::new(i32::from(cancel.load(Ordering::Relaxed)));
    index_media_impl(path, false, &flag)
}

#[derive(Debug)]
pub enum IndexEvent {
    FastHeader {
        job_gen: JobGen,
        media: Arc<IndexedMedia>,
    },
    FullReady {
        job_gen: JobGen,
        media: Arc<IndexedMedia>,
    },
    Error {
        job_gen: JobGen,
        message: String,
    },
}

struct IndexJob {
    job_gen: JobGen,
    path: PathBuf,
    cancel: Arc<AtomicI32>,
}

enum IndexMsg {
    Job(IndexJob),
    Release(Sender<()>),
    Shutdown,
}

/// Single-owner background indexing actor that emits a fast header index first and upgrades
/// to a full Open-GOP / VFR frame index, cancelling any older generation immediately.
pub struct IndexerActor {
    tx: Sender<IndexMsg>,
    active_cancel: Arc<AtomicI32>,
    handle: Option<JoinHandle<()>>,
}

impl IndexerActor {
    pub fn spawn() -> (Self, Receiver<IndexEvent>) {
        let (job_tx, job_rx) = mpsc::channel::<IndexMsg>();
        let (ev_tx, ev_rx) = mpsc::channel::<IndexEvent>();

        let handle = thread::Builder::new()
            .name("shear-indexer".to_owned())
            .spawn(move || {
                while let Ok(msg) = job_rx.recv() {
                    let mut job = match msg {
                        IndexMsg::Job(j) => j,
                        IndexMsg::Release(ack) => {
                            let _ = ack.send(());
                            continue;
                        }
                        IndexMsg::Shutdown => break,
                    };

                    let mut release_acks: Vec<Sender<()>> = Vec::new();
                    let mut released_after_job = false;
                    while let Ok(next) = job_rx.try_recv() {
                        match next {
                            IndexMsg::Job(newer) => {
                                for ack in release_acks.drain(..) {
                                    let _ = ack.send(());
                                }
                                job = newer;
                                released_after_job = false;
                            }
                            IndexMsg::Release(ack) => {
                                released_after_job = true;
                                release_acks.push(ack);
                            }
                            IndexMsg::Shutdown => {
                                for ack in release_acks {
                                    let _ = ack.send(());
                                }
                                return;
                            }
                        }
                    }

                    if released_after_job {
                        for ack in release_acks {
                            let _ = ack.send(());
                        }
                        continue;
                    }

                    if job.cancel.load(Ordering::Relaxed) != 0 {
                        continue;
                    }

                    if let Ok(fast) = index_media_impl(&job.path, true, &job.cancel)
                        && job.cancel.load(Ordering::Relaxed) == 0
                    {
                        let _ = ev_tx.send(IndexEvent::FastHeader {
                            job_gen: job.job_gen,
                            media: Arc::new(fast),
                        });
                    }

                    if job.cancel.load(Ordering::Relaxed) != 0 {
                        continue;
                    }

                    match index_media_impl(&job.path, false, &job.cancel) {
                        Ok(full) => {
                            let _ = ev_tx.send(IndexEvent::FullReady {
                                job_gen: job.job_gen,
                                media: Arc::new(full),
                            });
                        }
                        Err(MediaError::Cancelled) => {}
                        Err(e) => {
                            let _ = ev_tx.send(IndexEvent::Error {
                                job_gen: job.job_gen,
                                message: e.to_string(),
                            });
                        }
                    }
                }
            })
            .ok();

        (
            Self {
                tx: job_tx,
                active_cancel: Arc::new(AtomicI32::new(0)),
                handle,
            },
            ev_rx,
        )
    }

    pub fn request_index(&mut self, job_gen: JobGen, path: PathBuf) {
        self.active_cancel.store(1, Ordering::Relaxed);
        let next_cancel = Arc::new(AtomicI32::new(0));
        self.active_cancel = Arc::clone(&next_cancel);
        let _ = self.tx.send(IndexMsg::Job(IndexJob {
            job_gen,
            path,
            cancel: next_cancel,
        }));
    }

    pub fn release_file_sync(&mut self, timeout: Duration) -> bool {
        self.active_cancel.store(1, Ordering::Relaxed);
        if self.handle.is_none() {
            return true;
        }
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.tx.send(IndexMsg::Release(ack_tx)).is_err() {
            return false;
        }
        ack_rx.recv_timeout(timeout).is_ok()
    }
}

impl Drop for IndexerActor {
    fn drop(&mut self) {
        self.active_cancel.store(1, Ordering::Relaxed);
        let _ = self.tx.send(IndexMsg::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
