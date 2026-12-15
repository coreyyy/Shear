use std::ffi::c_char;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use shear_domain::{JobGen, ThumbKey};
use shear_media_sys::{
    SHEAR_OK, ShearThumbDecoder, shear_thumb_decoder_close, shear_thumb_decoder_decode_at,
    shear_thumb_decoder_open,
};

use crate::{MediaError, cbuf_to_string, path_to_cstring};

#[derive(Clone, Debug)]
pub struct ThumbFrame {
    pub job_gen: JobGen,
    pub key: ThumbKey,
    pub time_sec: f64,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Synchronously decodes one thumbnail (HDR->SDR tone-mapped when needed) to BGRA bytes.
pub fn decode_single_thumbnail(
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, MediaError> {
    if !shear_media_sys::has_ffmpeg_sdk() {
        return Err(MediaError::NoSdk);
    }
    let c_path = path_to_cstring(path)?;
    let mut err_buf = [0 as c_char; 512];

    // SAFETY: `c_path` and `err_buf` are valid C buffers.
    let dec = unsafe {
        shear_thumb_decoder_open(
            c_path.as_ptr(),
            width as i32,
            height as i32,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if dec.is_null() {
        return Err(MediaError::Ffi {
            code: -1,
            message: cbuf_to_string(&err_buf),
        });
    }

    let mut bgra = vec![0u8; (width as usize) * (height as usize) * 4];
    // SAFETY: `dec` is a live decoder handle and `bgra` has exact `width * height * 4` capacity.
    let rc = unsafe {
        shear_thumb_decoder_decode_at(
            dec,
            time_sec,
            0,
            bgra.as_mut_ptr(),
            bgra.len(),
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    // SAFETY: Close owned thumbnail decoder handle.
    unsafe { shear_thumb_decoder_close(dec) };

    if rc != SHEAR_OK {
        return Err(MediaError::Ffi {
            code: rc,
            message: cbuf_to_string(&err_buf),
        });
    }
    Ok(bgra)
}

struct ThumbBatchRequest {
    job_gen: JobGen,
    path: PathBuf,
    width: u32,
    height: u32,
    exact_frame: bool,
    tiles: Vec<(ThumbKey, f64)>,
}

enum ThumbMsg {
    Batch(ThumbBatchRequest),
    Release(Sender<()>),
    Shutdown,
}

/// Dedicated CPU thumbnail worker owning its own `AVFormatContext` + `AVCodecContext`.
/// Uses latest-wins coalescing without dropping incoming zoom/pan batches, and sorts exact-frame
/// batches in ascending timestamp order to hit the sequential zero-seek C decoder fast path.
pub struct ThumbWorker {
    tx: Sender<ThumbMsg>,
    handle: Option<JoinHandle<()>>,
}

impl ThumbWorker {
    pub fn spawn() -> (Self, Receiver<ThumbFrame>) {
        let (req_tx, req_rx) = mpsc::channel::<ThumbMsg>();
        let (out_tx, out_rx) = mpsc::channel::<ThumbFrame>();

        let handle = thread::Builder::new()
            .name("shear-thumbs".to_owned())
            .spawn(move || {
                let mut open_path: Option<(PathBuf, u32, u32)> = None;
                let mut decoder: *mut ShearThumbDecoder = std::ptr::null_mut();
                let mut pending: Option<ThumbMsg> = None;

                let close_decoder =
                    |decoder: &mut *mut ShearThumbDecoder,
                     open_path: &mut Option<(PathBuf, u32, u32)>| {
                        if !decoder.is_null() {
                            // SAFETY: Closes worker-owned decoder handle and clears pointer before reuse.
                            unsafe { shear_thumb_decoder_close(*decoder) };
                            *decoder = std::ptr::null_mut();
                        }
                        *open_path = None;
                    };

                loop {
                    let first = if let Some(p) = pending.take() {
                        p
                    } else {
                        match req_rx.recv() {
                            Ok(msg) => msg,
                            Err(_) => break,
                        }
                    };

                    let mut req: Option<ThumbBatchRequest> = None;
                    let mut release_acks: Vec<Sender<()>> = Vec::new();
                    let mut shutdown = false;

                    let handle_msg =
                        |msg: ThumbMsg,
                         req: &mut Option<ThumbBatchRequest>,
                         release_acks: &mut Vec<Sender<()>>,
                         shutdown: &mut bool,
                         decoder: &mut *mut ShearThumbDecoder,
                         open_path: &mut Option<(PathBuf, u32, u32)>| {
                            match msg {
                                ThumbMsg::Batch(newer) => {
                                    if !release_acks.is_empty() {
                                        close_decoder(decoder, open_path);
                                        for ack in release_acks.drain(..) {
                                            let _ = ack.send(());
                                        }
                                    }
                                    *req = Some(newer);
                                }
                                ThumbMsg::Release(ack) => {
                                    *req = None;
                                    release_acks.push(ack);
                                }
                                ThumbMsg::Shutdown => {
                                    *req = None;
                                    *shutdown = true;
                                }
                            }
                        };

                    handle_msg(
                        first,
                        &mut req,
                        &mut release_acks,
                        &mut shutdown,
                        &mut decoder,
                        &mut open_path,
                    );
                    while !shutdown {
                        match req_rx.try_recv() {
                            Ok(next) => handle_msg(
                                next,
                                &mut req,
                                &mut release_acks,
                                &mut shutdown,
                                &mut decoder,
                                &mut open_path,
                            ),
                            Err(_) => break,
                        }
                    }

                    if shutdown {
                        close_decoder(&mut decoder, &mut open_path);
                        for ack in release_acks {
                            let _ = ack.send(());
                        }
                        break;
                    }

                    if !release_acks.is_empty() {
                        close_decoder(&mut decoder, &mut open_path);
                        for ack in release_acks {
                            let _ = ack.send(());
                        }
                    }

                    let Some(req) = req else {
                        continue;
                    };

                    let desired = (req.path.clone(), req.width, req.height);
                    if open_path.as_ref() != Some(&desired) {
                        close_decoder(&mut decoder, &mut open_path);
                        if let Ok(c_path) = path_to_cstring(&req.path) {
                            let mut err_buf = [0 as c_char; 512];
                            // SAFETY: Opens a fresh worker-private decoder handle.
                            decoder = unsafe {
                                shear_thumb_decoder_open(
                                    c_path.as_ptr(),
                                    req.width as i32,
                                    req.height as i32,
                                    err_buf.as_mut_ptr(),
                                    err_buf.len(),
                                )
                            };
                            open_path = if decoder.is_null() {
                                None
                            } else {
                                Some(desired)
                            };
                        }
                    }

                    if decoder.is_null() {
                        continue;
                    }

                    let mut tiles = req.tiles;
                    if req.exact_frame {
                        tiles.sort_by(|a, b| a.1.total_cmp(&b.1));
                    }

                    let frame_bytes = (req.width as usize) * (req.height as usize) * 4;
                    let mut err_buf = [0 as c_char; 512];
                    let exact_flag = i32::from(req.exact_frame);

                    for (key, time_sec) in tiles {
                        if let Ok(next) = req_rx.try_recv() {
                            match next {
                                ThumbMsg::Shutdown => {
                                    shutdown = true;
                                    break;
                                }
                                other => {
                                    pending = Some(other);
                                    break;
                                }
                            }
                        }
                        let mut bgra = vec![0u8; frame_bytes];
                        // SAFETY: `decoder` is owned exclusively by this thread and `bgra` matches exact dimensions.
                        let rc = unsafe {
                            shear_thumb_decoder_decode_at(
                                decoder,
                                time_sec,
                                exact_flag,
                                bgra.as_mut_ptr(),
                                bgra.len(),
                                err_buf.as_mut_ptr(),
                                err_buf.len(),
                            )
                        };
                        if rc == SHEAR_OK {
                            let _ = out_tx.send(ThumbFrame {
                                job_gen: req.job_gen,
                                key,
                                time_sec,
                                width: req.width,
                                height: req.height,
                                bgra,
                            });
                        }
                    }
                    if shutdown {
                        break;
                    }
                }

                close_decoder(&mut decoder, &mut open_path);
            })
            .ok();

        (Self { tx: req_tx, handle }, out_rx)
    }

    pub fn request_tiles(
        &self,
        job_gen: JobGen,
        path: PathBuf,
        width: u32,
        height: u32,
        exact_frame: bool,
        tiles: Vec<(ThumbKey, f64)>,
    ) {
        if tiles.is_empty() {
            return;
        }
        let _ = self.tx.send(ThumbMsg::Batch(ThumbBatchRequest {
            job_gen,
            path,
            width,
            height,
            exact_frame,
            tiles,
        }));
    }

    pub fn release_file_sync(&self, timeout: Duration) -> bool {
        if self.handle.is_none() {
            return true;
        }
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.tx.send(ThumbMsg::Release(ack_tx)).is_err() {
            return false;
        }
        ack_rx.recv_timeout(timeout).is_ok()
    }
}

impl Drop for ThumbWorker {
    fn drop(&mut self) {
        let _ = self.tx.send(ThumbMsg::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
