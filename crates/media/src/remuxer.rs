use std::ffi::{CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};

use shear_domain::{
    AvailableEncoders, CropRect, ExportPlan, ExportSpeed, MediaIndex, RequestedRange,
    ResolvedAudioPlan, ResolvedRateControl, SafeCutRange, SpeedAudioPolicy, StreamIndex,
    TranscodePlan, VideoCodecChoice, encodable_height,
};
use shear_media_sys::{
    SHEAR_AUDIO_AAC, SHEAR_AUDIO_MUTE, SHEAR_AUDIO_PASSTHRU, SHEAR_ERR_CANCELLED,
    SHEAR_ERR_INVALID_ARG, SHEAR_ERR_NO_SDK, SHEAR_OK, SHEAR_RC_QUALITY, SHEAR_RC_TARGET_BITRATE,
    SHEAR_VCODEC_AV1, SHEAR_VCODEC_H264, SHEAR_VCODEC_HEVC, ShearCutSegment, ShearEncoderCaps,
    ShearTranscodeOptions, shear_concat_files, shear_probe_encoders, shear_probe_hidden_frames,
    shear_remux_segments_ex, shear_transcode_segments,
};

use crate::{MediaError, cbuf_to_string, path_to_cstring};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemuxOptions {
    pub rotation_cw_deg: i32,
    pub strip_metadata: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpeedRemuxOptions {
    pub rotation_cw_deg: i32,
    pub strip_metadata: bool,
    pub speed: ExportSpeed,
    pub audio_policy: SpeedAudioPolicy,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConcatOptions {
    pub strip_metadata: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TranscodeExportOptions {
    pub plan: TranscodePlan,
    pub speed: ExportSpeed,
    pub rotation_cw_deg: i32,
    pub crop: Option<CropRect>,
    pub strip_metadata: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TranscodeProgress {
    pub fraction: f64,
    pub retrying_size: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TranscodeExportReport {
    pub join_points_sec: Vec<f64>,
    pub used_mpeg4_fallback: bool,
}

struct ProgressBridge<'a, F: FnMut(f64)> {
    callback: &'a mut F,
    cancel_bool: &'a AtomicBool,
    cancel_i32: &'a AtomicI32,
}

extern "C" fn progress_trampoline<F: FnMut(f64)>(fraction: f64, user_data: *mut c_void) {
    if user_data.is_null() {
        return;
    }
    // SAFETY: `user_data` points to the live stack-pinned `ProgressBridge` for the duration of the FFI call.
    let bridge = unsafe { &mut *(user_data.cast::<ProgressBridge<'_, F>>()) };
    if bridge.cancel_bool.load(Ordering::Relaxed) {
        bridge.cancel_i32.store(1, Ordering::Relaxed);
    }
    (bridge.callback)(fraction);
}

fn build_cut_segments_and_joins(
    index: &MediaIndex,
    segments: &[SafeCutRange],
    speed: ExportSpeed,
) -> (Vec<ShearCutSegment>, Vec<f64>) {
    let mut cut_segments = Vec::with_capacity(segments.len());
    let mut join_times_sec = Vec::new();
    let mut elapsed_sec = 0.0f64;

    for (i, seg) in segments.iter().enumerate() {
        let start_pts = index.boundary_pts(seg.effective_start);
        let end_pts = index.boundary_pts(seg.effective_end);
        cut_segments.push(ShearCutSegment {
            start_pts: start_pts.ticks,
            end_pts: end_pts.ticks,
        });
        if i > 0 {
            join_times_sec.push(speed.scaled_duration(elapsed_sec));
        }
        elapsed_sec += (end_pts.to_seconds() - start_pts.to_seconds()).max(0.0);
    }

    (cut_segments, join_times_sec)
}

fn build_requested_cut_segments_and_joins(
    index: &MediaIndex,
    segments: &[RequestedRange],
    speed: ExportSpeed,
) -> (Vec<ShearCutSegment>, Vec<f64>) {
    let mut cut_segments = Vec::with_capacity(segments.len());
    let mut join_times_sec = Vec::new();
    let mut elapsed_sec = 0.0f64;

    for (i, seg) in segments.iter().enumerate() {
        let start_pts = index.boundary_pts(seg.start());
        let end_pts = index.boundary_pts(seg.end());
        cut_segments.push(ShearCutSegment {
            start_pts: start_pts.ticks,
            end_pts: end_pts.ticks,
        });
        if i > 0 {
            join_times_sec.push(speed.scaled_duration(elapsed_sec));
        }
        elapsed_sec += (end_pts.to_seconds() - start_pts.to_seconds()).max(0.0);
    }

    (cut_segments, join_times_sec)
}

fn transcode_options_to_raw(
    index: &MediaIndex,
    options: TranscodeExportOptions,
) -> ShearTranscodeOptions {
    let plan = options.plan;
    let video_codec = match plan.codec {
        VideoCodecChoice::H264 => SHEAR_VCODEC_H264,
        VideoCodecChoice::Hevc => SHEAR_VCODEC_HEVC,
        VideoCodecChoice::Av1 => SHEAR_VCODEC_AV1,
    };
    let (rate_control, video_bitrate_kbps, max_video_bitrate_kbps, mf_quality) =
        match plan.rate_control {
            ResolvedRateControl::TargetBitrate {
                video_kbps,
                max_video_kbps,
                ..
            } => (
                SHEAR_RC_TARGET_BITRATE,
                i32::try_from(video_kbps).unwrap_or(i32::MAX),
                i32::try_from(max_video_kbps).unwrap_or(i32::MAX),
                0,
            ),
            ResolvedRateControl::Quality {
                mf_quality,
                fallback_kbps,
            } => (
                SHEAR_RC_QUALITY,
                i32::try_from(fallback_kbps).unwrap_or(i32::MAX),
                0,
                i32::from(mf_quality),
            ),
        };
    let (audio_mode, audio_bitrate_kbps) = match plan.audio {
        ResolvedAudioPlan::Mute => (SHEAR_AUDIO_MUTE, 0),
        ResolvedAudioPlan::Passthru => (SHEAR_AUDIO_PASSTHRU, 0),
        ResolvedAudioPlan::EncodeAac { kbps } => {
            (SHEAR_AUDIO_AAC, i32::try_from(kbps).unwrap_or(i32::MAX))
        }
    };
    let (speed_num, speed_den) = options.speed.rational();
    let crop = options.crop.map_or([0; 4], |crop| {
        [crop.x, crop.y, crop.width, crop.height].map(|v| i32::try_from(v).unwrap_or(i32::MAX))
    });

    ShearTranscodeOptions {
        video_codec,
        rate_control,
        video_bitrate_kbps,
        max_video_bitrate_kbps,
        mf_quality,
        max_height: i32::try_from(plan.max_height).unwrap_or(i32::MAX),
        target_fps: plan.target_fps(index, options.speed) as i32,
        audio_mode,
        audio_bitrate_kbps,
        speed_num,
        speed_den,
        rotation_cw_deg: options.rotation_cw_deg,
        strip_metadata: i32::from(options.strip_metadata),
        gif_fps: 0,
        gif_max_width: 0,
        crop_x: crop[0],
        crop_y: crop[1],
        crop_w: crop[2],
        crop_h: crop[3],
    }
}

const SIZE_RETRY_PASSES: u32 = 2;
const SIZE_RETRY_HEIGHT_TIERS: [u32; 4] = [720, 480, 360, 240];
const CONTAINER_BYTES_PER_SEC: f64 = 2_048.0;
/// The rate `plan_transcode` budgets for audio it passes through.
const PASSTHRU_AUDIO_KBPS: u32 = 192;

/// What a size-capped export spends outside its video stream.
fn non_video_bytes(audio: ResolvedAudioPlan, output_sec: f64) -> f64 {
    let audio_kbps = match audio {
        ResolvedAudioPlan::Mute => 0,
        ResolvedAudioPlan::Passthru => PASSTHRU_AUDIO_KBPS,
        ResolvedAudioPlan::EncodeAac { kbps } => kbps,
    };
    (f64::from(audio_kbps) * 125.0 + CONTAINER_BYTES_PER_SEC) * output_sec
}

/// The video bitrate for a pass after one at `kbps` came out `actual_bytes` long: scaled by the
/// overshoot, and no more than the bytes left for video can hold.
fn size_retry_kbps(
    kbps: u32,
    actual_bytes: u64,
    target_max_bytes: u64,
    non_video_bytes: f64,
    output_sec: f64,
) -> u32 {
    let scaled = f64::from(kbps) * (target_max_bytes as f64 / actual_bytes as f64) * 0.88;
    let video_bytes = (target_max_bytes as f64 - non_video_bytes).max(0.0);
    let budget = if output_sec > 0.0 {
        video_bytes * 8.0 / (output_sec * 1_000.0) * 0.85
    } else {
        scaled
    };
    scaled.min(budget).round().max(120.0) as u32
}

fn lower_height_tier(height: u32, picture: (u32, u32)) -> u32 {
    let uncapped = |height: u32| if height > 0 { height } else { u32::MAX };
    let height = uncapped(height).min(uncapped(picture.1));
    let tier = SIZE_RETRY_HEIGHT_TIERS
        .into_iter()
        .find(|&tier| tier < height)
        .unwrap_or(height);
    encodable_height(tier, picture.0, picture.1)
}

fn encoded_picture(index: &MediaIndex, options: &TranscodeExportOptions) -> (u32, u32) {
    if let Some(crop) = options.crop {
        return (crop.width, crop.height);
    }
    let Some(picture) = index
        .streams
        .iter()
        .find(|s| s.index == index.primary_video_stream)
        .and_then(|s| s.picture.as_ref())
    else {
        return (0, 0);
    };
    if (picture.rotation_deg + options.rotation_cw_deg).rem_euclid(180) == 90 {
        (picture.height, picture.width)
    } else {
        (picture.width, picture.height)
    }
}

// Windows MFStartup/MFShutdown inside FFmpeg's mfenc.c deadlocks under concurrent session teardown.
static MF_SESSION_LOCK: Mutex<()> = Mutex::new(());
static PROBED_ENCODERS: OnceLock<AvailableEncoders> = OnceLock::new();

fn invoke_rc_transcode<F>(
    c_src: &CString,
    c_dst: &CString,
    cut_segments: &[ShearCutSegment],
    enabled_u32: &[u32],
    raw_opts: &ShearTranscodeOptions,
    cancel: &AtomicBool,
    on_progress: &mut F,
) -> Result<bool, MediaError>
where
    F: FnMut(f64),
{
    let _mf_guard = MF_SESSION_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let cancel_i32 = AtomicI32::new(i32::from(cancel.load(Ordering::Relaxed)));
    let mut bridge = ProgressBridge {
        callback: on_progress,
        cancel_bool: cancel,
        cancel_i32: &cancel_i32,
    };
    let mut used_mpeg4_fallback: i32 = 0;
    let mut err_buf = [0 as c_char; 512];

    // SAFETY: All slices, CStrings, options, out-flags, and callback bridge stay live for the synchronous call.
    let rc = unsafe {
        shear_transcode_segments(
            c_src.as_ptr(),
            c_dst.as_ptr(),
            cut_segments.as_ptr(),
            cut_segments.len(),
            enabled_u32.as_ptr(),
            enabled_u32.len(),
            raw_opts,
            cancel_i32.as_ptr(),
            Some(progress_trampoline::<F>),
            std::ptr::addr_of_mut!(bridge).cast(),
            &mut used_mpeg4_fallback,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };

    map_ffi_status(rc, &err_buf)?;
    Ok(used_mpeg4_fallback != 0)
}

/// Cached once in a process-wide `OnceLock` on `SHEAR_OK`; returns `AvailableEncoders::default()`
/// without caching when the FFmpeg SDK is absent or probing fails.
#[must_use]
pub fn probe_available_encoders() -> AvailableEncoders {
    if let Some(&cached) = PROBED_ENCODERS.get() {
        return cached;
    }
    let _mf_guard = MF_SESSION_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&cached) = PROBED_ENCODERS.get() {
        return cached;
    }
    let mut caps = ShearEncoderCaps::default();
    // SAFETY: `caps` is a valid writable `ShearEncoderCaps` out-parameter.
    let rc = unsafe { shear_probe_encoders(&mut caps) };
    if rc == SHEAR_OK {
        let result = AvailableEncoders {
            h264_mf: caps.h264_mf != 0,
            hevc_mf: caps.hevc_mf != 0,
            av1_mf: caps.av1_mf != 0,
        };
        let _ = PROBED_ENCODERS.set(result);
        result
    } else {
        AvailableEncoders::default()
    }
}

fn map_ffi_status(rc: i32, err_buf: &[c_char]) -> Result<(), MediaError> {
    if rc == SHEAR_ERR_CANCELLED {
        return Err(MediaError::Cancelled);
    }
    if rc == SHEAR_ERR_NO_SDK {
        return Err(MediaError::NoSdk);
    }
    if rc != SHEAR_OK {
        return Err(MediaError::Ffi {
            code: rc,
            message: cbuf_to_string(err_buf),
        });
    }
    Ok(())
}

/// Executes a single-pass lossless remux of `segments` from `source_path` into `staged_dst`.
/// Callers stage into a same-volume `.part` file, run `verify_staged_file`, and commit atomically.
#[allow(clippy::too_many_arguments)]
pub fn remux_segments_to_path<F>(
    index: &MediaIndex,
    source_path: &Path,
    segments: &[SafeCutRange],
    enabled_streams: &[StreamIndex],
    options: RemuxOptions,
    staged_dst: &Path,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<Vec<f64>, MediaError>
where
    F: FnMut(f64),
{
    remux_segments_with_speed(
        index,
        source_path,
        segments,
        enabled_streams,
        SpeedRemuxOptions {
            rotation_cw_deg: options.rotation_cw_deg,
            strip_metadata: options.strip_metadata,
            speed: ExportSpeed::Normal,
            audio_policy: SpeedAudioPolicy::PitchPreserved,
        },
        staged_dst,
        cancel,
        on_progress,
    )
}

/// Executes a single-pass remux of `segments` with optional speed scaling and audio mute or
/// pitch-preserved LGPL audio re-encode. Video and subtitle streams stay packet-copied.
#[allow(clippy::too_many_arguments)]
pub fn remux_segments_with_speed<F>(
    index: &MediaIndex,
    source_path: &Path,
    segments: &[SafeCutRange],
    enabled_streams: &[StreamIndex],
    options: SpeedRemuxOptions,
    staged_dst: &Path,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<Vec<f64>, MediaError>
where
    F: FnMut(f64),
{
    let c_src = path_to_cstring(source_path)?;
    let c_dst = path_to_cstring(staged_dst)?;

    let (cut_segments, join_times_sec) =
        build_cut_segments_and_joins(index, segments, options.speed);
    let enabled_u32: Vec<u32> = enabled_streams.iter().map(|s| s.0).collect();
    let (speed_num, speed_den) = options.speed.rational();
    let mute_audio = i32::from(options.audio_policy == SpeedAudioPolicy::Mute);

    let cancel_i32 = AtomicI32::new(i32::from(cancel.load(Ordering::Relaxed)));
    let mut bridge = ProgressBridge {
        callback: &mut on_progress,
        cancel_bool: cancel,
        cancel_i32: &cancel_i32,
    };
    let mut err_buf = [0 as c_char; 512];

    // SAFETY: All slices, CStrings, and callback bridge remain live for the synchronous call.
    let rc = unsafe {
        shear_remux_segments_ex(
            c_src.as_ptr(),
            c_dst.as_ptr(),
            cut_segments.as_ptr(),
            cut_segments.len(),
            enabled_u32.as_ptr(),
            enabled_u32.len(),
            options.rotation_cw_deg,
            i32::from(options.strip_metadata),
            speed_num,
            speed_den,
            mute_audio,
            cancel_i32.as_ptr(),
            Some(progress_trampoline::<F>),
            std::ptr::addr_of_mut!(bridge).cast(),
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };

    map_ffi_status(rc, &err_buf)?;
    Ok(join_times_sec)
}

/// Executes a single-pass lossless remux of all validated segments in `plan` into `staged_dst`.
/// Callers stage into a same-volume `.part` file, run `verify_staged_file`, and commit atomically.
pub fn remux_plan_to_path<F>(
    index: &MediaIndex,
    plan: &ExportPlan,
    options: RemuxOptions,
    staged_dst: &Path,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<Vec<f64>, MediaError>
where
    F: FnMut(f64),
{
    remux_segments_to_path(
        index,
        &plan.source_path,
        &plan.segments,
        &plan.enabled_streams,
        options,
        staged_dst,
        cancel,
        on_progress,
    )
}

/// Video frames an MP4 edit list hides around a file's presented frames, as a lossless trim
/// between keyframes leaves for the decoder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HiddenFrames {
    /// Before the first presented frame. A merge can hide these only in its first clip.
    pub lead_in: u32,
    /// After the last presented frame. No merge position hides these.
    pub trailing: u32,
}

pub fn hidden_frames(path: &Path) -> Result<HiddenFrames, MediaError> {
    let c_path = path_to_cstring(path)?;
    let mut hidden = HiddenFrames::default();
    let mut err_buf = [0 as c_char; 512];
    // SAFETY: `c_path`, `hidden`, and `err_buf` stay live across the call.
    let rc = unsafe {
        shear_probe_hidden_frames(
            c_path.as_ptr(),
            &raw mut hidden.lead_in,
            &raw mut hidden.trailing,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    map_ffi_status(rc, &err_buf)?;
    Ok(hidden)
}

/// Concatenates two or more compatible media files losslessly via packet stream copy into
/// `staged_dst`, returning the output timeline timestamps (in seconds) of each join boundary.
pub fn concat_files_to_path<F>(
    source_paths: &[PathBuf],
    options: ConcatOptions,
    staged_dst: &Path,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<Vec<f64>, MediaError>
where
    F: FnMut(f64),
{
    if source_paths.len() < 2 {
        return Err(MediaError::Ffi {
            code: SHEAR_ERR_INVALID_ARG,
            message: "at least 2 source files are required for merge".to_owned(),
        });
    }

    let c_sources: Vec<CString> = source_paths
        .iter()
        .map(|p| path_to_cstring(p))
        .collect::<Result<_, _>>()?;
    let c_src_ptrs: Vec<*const c_char> = c_sources.iter().map(|s| s.as_ptr()).collect();
    let c_dst = path_to_cstring(staged_dst)?;
    let mut join_times_sec = vec![0.0f64; source_paths.len() - 1];

    let cancel_i32 = AtomicI32::new(i32::from(cancel.load(Ordering::Relaxed)));
    let mut bridge = ProgressBridge {
        callback: &mut on_progress,
        cancel_bool: cancel,
        cancel_i32: &cancel_i32,
    };
    let mut err_buf = [0 as c_char; 512];

    // SAFETY: `c_sources`, `c_src_ptrs`, `c_dst`, `join_times_sec`, and `bridge` stay live across the call.
    let rc = unsafe {
        shear_concat_files(
            c_src_ptrs.as_ptr(),
            c_src_ptrs.len(),
            c_dst.as_ptr(),
            i32::from(options.strip_metadata),
            cancel_i32.as_ptr(),
            Some(progress_trampoline::<F>),
            std::ptr::addr_of_mut!(bridge).cast(),
            join_times_sec.as_mut_ptr(),
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };

    map_ffi_status(rc, &err_buf)?;
    Ok(join_times_sec)
}

/// Executes a frame-accurate LGPL Media Foundation multi-codec transcode of `segments` into
/// `staged_dst`, reporting join points and whether the runtime fell back from H.264 to software
/// MPEG-4. An output over its target-size ceiling is retried at a lower bitrate, then once more
/// at a lower resolution too.
#[allow(clippy::too_many_arguments)]
pub fn export_transcode_to_path_with_report<F>(
    index: &MediaIndex,
    source_path: &Path,
    segments: &[RequestedRange],
    enabled_streams: &[StreamIndex],
    options: TranscodeExportOptions,
    staged_dst: &Path,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<TranscodeExportReport, MediaError>
where
    F: FnMut(TranscodeProgress),
{
    let c_src = path_to_cstring(source_path)?;
    let c_dst = path_to_cstring(staged_dst)?;

    let (cut_segments, join_points_sec) =
        build_requested_cut_segments_and_joins(index, segments, options.speed);
    let enabled_u32: Vec<u32> = enabled_streams.iter().map(|s| s.0).collect();
    let mut raw_opts = transcode_options_to_raw(index, options);

    let mut used_mpeg4_fallback = invoke_rc_transcode(
        &c_src,
        &c_dst,
        &cut_segments,
        &enabled_u32,
        &raw_opts,
        cancel,
        &mut |fraction| {
            on_progress(TranscodeProgress {
                fraction,
                retrying_size: false,
            });
        },
    )?;

    if let ResolvedRateControl::TargetBitrate {
        video_kbps,
        target_max_bytes,
        ..
    } = options.plan.rate_control
        && target_max_bytes > 0
    {
        let staged_bytes = || {
            std::fs::metadata(staged_dst)
                .map(|meta| meta.len())
                .map_err(|e| {
                    MediaError::InvalidPath(format!(
                        "failed to stat transcoded output {}: {e}",
                        staged_dst.display()
                    ))
                })
        };
        let output_sec = options.speed.scaled_duration(
            segments
                .iter()
                .map(|seg| {
                    let start = index.boundary_pts(seg.start()).to_seconds();
                    (index.boundary_pts(seg.end()).to_seconds() - start).max(0.0)
                })
                .sum(),
        );
        let non_video = non_video_bytes(options.plan.audio, output_sec);
        let mut kbps = video_kbps;
        let mut actual_bytes = staged_bytes()?;
        for pass in 0..SIZE_RETRY_PASSES {
            if actual_bytes <= target_max_bytes {
                break;
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(MediaError::Cancelled);
            }
            // An encoder at its quality floor ignores a lower bitrate, so a pass after the
            // first also shrinks the picture.
            if pass > 0 {
                let height = lower_height_tier(
                    raw_opts.max_height.unsigned_abs(),
                    encoded_picture(index, &options),
                );
                raw_opts.max_height = i32::try_from(height).unwrap_or(i32::MAX);
            }
            kbps = size_retry_kbps(kbps, actual_bytes, target_max_bytes, non_video, output_sec);
            let max_kbps = (kbps.saturating_mul(115) / 100).max(kbps);
            raw_opts.video_bitrate_kbps = i32::try_from(kbps).unwrap_or(i32::MAX);
            raw_opts.max_video_bitrate_kbps = i32::try_from(max_kbps).unwrap_or(i32::MAX);
            on_progress(TranscodeProgress {
                fraction: 0.0,
                retrying_size: true,
            });
            used_mpeg4_fallback = invoke_rc_transcode(
                &c_src,
                &c_dst,
                &cut_segments,
                &enabled_u32,
                &raw_opts,
                cancel,
                &mut |fraction| {
                    on_progress(TranscodeProgress {
                        fraction,
                        retrying_size: true,
                    });
                },
            )?;
            actual_bytes = staged_bytes()?;
        }
        if actual_bytes > target_max_bytes {
            let _ = std::fs::remove_file(staged_dst);
            return Err(MediaError::TargetSizeExceeded {
                actual_bytes,
                target_max_bytes,
            });
        }
    }

    Ok(TranscodeExportReport {
        join_points_sec,
        used_mpeg4_fallback,
    })
}

/// Executes a frame-accurate LGPL Media Foundation multi-codec transcode of `segments` into
/// `staged_dst`, retrying an output over its target-size ceiling as
/// [`export_transcode_to_path_with_report`] does.
#[allow(clippy::too_many_arguments)]
pub fn export_transcode_to_path<F>(
    index: &MediaIndex,
    source_path: &Path,
    segments: &[RequestedRange],
    enabled_streams: &[StreamIndex],
    options: TranscodeExportOptions,
    staged_dst: &Path,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<Vec<f64>, MediaError>
where
    F: FnMut(TranscodeProgress),
{
    export_transcode_to_path_with_report(
        index,
        source_path,
        segments,
        enabled_streams,
        options,
        staged_dst,
        cancel,
        on_progress,
    )
    .map(|report| report.join_points_sec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_retry_steps_down_one_height_tier_and_never_up() {
        for (height, lower) in [
            (0, 720),
            (1080, 720),
            (721, 720),
            (720, 480),
            (480, 360),
            (360, 240),
            (300, 240),
            (240, 240),
            (144, 144),
        ] {
            assert_eq!(lower_height_tier(height, (0, 0)), lower, "{height}");
        }
        assert_eq!(lower_height_tier(0, (1920, 1080)), 720);
        assert_eq!(lower_height_tier(0, (640, 480)), 360);
        assert_eq!(lower_height_tier(720, (640, 360)), 240);
        assert_eq!(lower_height_tier(0, (256, 144)), 144);
    }

    #[test]
    fn size_retry_keeps_a_thin_picture_wide_enough_to_encode() {
        assert_eq!(lower_height_tier(1080, (270, 1080)), 720);
        assert_eq!(lower_height_tier(720, (270, 1080)), 640);
        assert_eq!(lower_height_tier(640, (270, 1080)), 640);
        assert_eq!(lower_height_tier(1080, (160, 1080)), 1080);
    }

    #[test]
    fn size_retry_bitrate_scales_by_the_overshoot_within_the_bytes_left_for_video() {
        let non_video = non_video_bytes(ResolvedAudioPlan::EncodeAac { kbps: 160 }, 12.0);
        let retry = |kbps, actual, target| size_retry_kbps(kbps, actual, target, non_video, 12.0);
        assert_eq!(retry(3_000, 5_083_079, 2_000_000), 983);
        assert_eq!(retry(983, 2_067_600, 2_000_000), 837);
        assert_eq!(retry(200, 9_000_000, 300_000), 120);
    }
}
