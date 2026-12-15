use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use shear_domain::{JobGen, PeakPyramid, PeakSample, StreamIndex};
use shear_media_sys::{
    SHEAR_ERR_CANCELLED, SHEAR_ERR_NO_AUDIO, SHEAR_ERR_NO_SDK, SHEAR_OK, ShearPeak,
    shear_extract_audio_peaks,
};

use crate::{MediaError, cbuf_to_string, path_to_cstring};

#[derive(Debug)]
pub struct WaveformChunk {
    pub job_gen: JobGen,
    pub stream_index: StreamIndex,
    pub peaks: Vec<PeakSample>,
    pub finished: bool,
}

struct ChunkBridge<'a, F: FnMut(&[PeakSample])> {
    callback: &'a mut F,
    cancel_bool: Option<&'a AtomicBool>,
    cancel_i32: &'a AtomicI32,
}

extern "C" fn peak_chunk_trampoline<F: FnMut(&[PeakSample])>(
    peaks: *const ShearPeak,
    count: usize,
    user_data: *mut c_void,
) {
    if peaks.is_null() || count == 0 || user_data.is_null() {
        return;
    }
    // SAFETY: `peaks` points to `count` valid `ShearPeak` entries and `user_data` is our stack bridge.
    let (raw, bridge) = unsafe {
        (
            std::slice::from_raw_parts(peaks, count),
            &mut *(user_data.cast::<ChunkBridge<'_, F>>()),
        )
    };
    if let Some(flag) = bridge.cancel_bool
        && flag.load(Ordering::Relaxed)
    {
        bridge.cancel_i32.store(1, Ordering::Relaxed);
        return;
    }
    let converted: Vec<PeakSample> = raw
        .iter()
        .map(|p| PeakSample {
            min: p.min_val,
            max: p.max_val,
            rms: p.rms_val,
        })
        .collect();
    (bridge.callback)(&converted);
}

fn call_extract_audio_peaks<F: FnMut(&[PeakSample])>(
    path: &Path,
    stream_arg: i32,
    samples_per_bin: i32,
    cancel_bool: Option<&AtomicBool>,
    cancel_i32: &AtomicI32,
    on_chunk: &mut F,
    err_buf: &mut [c_char],
) -> Result<i32, MediaError> {
    let c_path = path_to_cstring(path)?;
    let mut bridge = ChunkBridge {
        callback: on_chunk,
        cancel_bool,
        cancel_i32,
    };
    // SAFETY: `c_path`, `cancel_i32`, `bridge`, and `err_buf` remain live across the FFI call.
    let rc = unsafe {
        shear_extract_audio_peaks(
            c_path.as_ptr(),
            stream_arg,
            samples_per_bin,
            cancel_i32.as_ptr(),
            Some(peak_chunk_trampoline::<F>),
            std::ptr::addr_of_mut!(bridge).cast(),
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    Ok(rc)
}

/// Synchronously extracts audio waveform peaks into a capped `PeakPyramid` (`AVDISCARD_ALL` on video).
pub fn extract_waveform_pyramid(
    path: &Path,
    audio_stream_index: Option<StreamIndex>,
    samples_per_bin: i32,
    cap_bytes: usize,
    cancel: &AtomicBool,
) -> Result<PeakPyramid, MediaError> {
    let mut pyramid = PeakPyramid::with_cap_bytes(cap_bytes)?;
    let cancel_i32 = AtomicI32::new(i32::from(cancel.load(Ordering::Relaxed)));
    let mut err_buf = [0 as c_char; 512];

    let mut on_chunk = |samples: &[PeakSample]| {
        let accepted = pyramid.push_base_peaks(samples);
        if accepted < samples.len() {
            cancel_i32.store(1, Ordering::Relaxed);
        }
    };

    let stream_arg = audio_stream_index.map_or(-1, |s| s.0 as i32);
    let rc = call_extract_audio_peaks(
        path,
        stream_arg,
        samples_per_bin,
        Some(cancel),
        &cancel_i32,
        &mut on_chunk,
        &mut err_buf,
    )?;

    if rc == SHEAR_ERR_NO_SDK {
        return Err(MediaError::NoSdk);
    }
    if rc == SHEAR_ERR_NO_AUDIO {
        return Ok(pyramid);
    }
    if rc == SHEAR_ERR_CANCELLED && !cancel.load(Ordering::Relaxed) {
        return Ok(pyramid);
    }
    if rc == SHEAR_ERR_CANCELLED {
        return Err(MediaError::Cancelled);
    }
    if rc != SHEAR_OK {
        return Err(MediaError::Ffi {
            code: rc,
            message: cbuf_to_string(&err_buf),
        });
    }

    Ok(pyramid)
}

struct WaveformJob {
    job_gen: JobGen,
    path: PathBuf,
    stream: Option<StreamIndex>,
    samples_per_bin: i32,
    cancel: Arc<AtomicI32>,
}

enum WaveformMsg {
    Job(WaveformJob),
    Release(Sender<()>),
    Shutdown,
}

/// Single-owner background audio waveform actor streaming peak tiles back to the UI thread.
pub struct WaveformWorker {
    tx: Sender<WaveformMsg>,
    active_cancel: Arc<AtomicI32>,
    handle: Option<JoinHandle<()>>,
}

impl WaveformWorker {
    pub fn spawn() -> (Self, Receiver<WaveformChunk>) {
        let (job_tx, job_rx) = mpsc::channel::<WaveformMsg>();
        let (chunk_tx, chunk_rx) = mpsc::channel::<WaveformChunk>();

        let handle = thread::Builder::new()
            .name("shear-waveform".to_owned())
            .spawn(move || {
                while let Ok(msg) = job_rx.recv() {
                    let mut job = match msg {
                        WaveformMsg::Job(j) => j,
                        WaveformMsg::Release(ack) => {
                            let _ = ack.send(());
                            continue;
                        }
                        WaveformMsg::Shutdown => break,
                    };

                    let mut release_acks: Vec<Sender<()>> = Vec::new();
                    let mut released_after_job = false;
                    while let Ok(next) = job_rx.try_recv() {
                        match next {
                            WaveformMsg::Job(newer) => {
                                for ack in release_acks.drain(..) {
                                    let _ = ack.send(());
                                }
                                job = newer;
                                released_after_job = false;
                            }
                            WaveformMsg::Release(ack) => {
                                released_after_job = true;
                                release_acks.push(ack);
                            }
                            WaveformMsg::Shutdown => {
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

                    let mut err_buf = [0 as c_char; 512];
                    let job_gen = job.job_gen;
                    let stream_idx = job.stream.unwrap_or(StreamIndex(0));

                    let mut emit = |samples: &[PeakSample]| {
                        let _ = chunk_tx.send(WaveformChunk {
                            job_gen,
                            stream_index: stream_idx,
                            peaks: samples.to_vec(),
                            finished: false,
                        });
                    };

                    let stream_arg = job.stream.map_or(-1, |s| s.0 as i32);
                    let _ = call_extract_audio_peaks(
                        &job.path,
                        stream_arg,
                        job.samples_per_bin,
                        None,
                        &job.cancel,
                        &mut emit,
                        &mut err_buf,
                    );
                    if job.cancel.load(Ordering::Relaxed) == 0 {
                        let _ = chunk_tx.send(WaveformChunk {
                            job_gen,
                            stream_index: stream_idx,
                            peaks: Vec::new(),
                            finished: true,
                        });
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
            chunk_rx,
        )
    }

    pub fn request_waveform(
        &mut self,
        job_gen: JobGen,
        path: PathBuf,
        stream: Option<StreamIndex>,
        samples_per_bin: i32,
    ) {
        self.active_cancel.store(1, Ordering::Relaxed);
        let next_cancel = Arc::new(AtomicI32::new(0));
        self.active_cancel = Arc::clone(&next_cancel);
        let _ = self.tx.send(WaveformMsg::Job(WaveformJob {
            job_gen,
            path,
            stream,
            samples_per_bin: samples_per_bin.max(64),
            cancel: next_cancel,
        }));
    }

    pub fn release_file_sync(&mut self, timeout: Duration) -> bool {
        self.active_cancel.store(1, Ordering::Relaxed);
        if self.handle.is_none() {
            return true;
        }
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.tx.send(WaveformMsg::Release(ack_tx)).is_err() {
            return false;
        }
        ack_rx.recv_timeout(timeout).is_ok()
    }
}

impl Drop for WaveformWorker {
    fn drop(&mut self) {
        self.active_cancel.store(1, Ordering::Relaxed);
        let _ = self.tx.send(WaveformMsg::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
