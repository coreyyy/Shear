use std::ffi::c_char;
use std::path::Path;

use shear_media_sys::{SHEAR_ERR_NO_SDK, SHEAR_OK, ShearVerifyResult, shear_verify_cold_seek};

use crate::{MediaError, cbuf_to_string, path_to_cstring};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColdSeekReport {
    pub stream_count: i32,
    pub video_stream_index: i32,
    pub decoded_probe_frames: i32,
    pub rotation_deg: i32,
    pub duration_us: i64,
}

/// Reopens a staged output file with a fresh `AVFormatContext` and decodes frames at
/// start (`0.0s`), every merged segment join timestamp, and near the end of the file.
pub fn verify_staged_file(
    staged_path: &Path,
    join_times_sec: &[f64],
) -> Result<ColdSeekReport, MediaError> {
    let c_path = path_to_cstring(staged_path)?;

    let mut probes = Vec::new();
    if !join_times_sec.is_empty() {
        probes.push(0.0);
        probes.extend_from_slice(join_times_sec);
    }

    let mut raw = ShearVerifyResult::default();
    let mut err_buf = [0 as c_char; 512];

    // SAFETY: `c_path`, `probes`, `raw`, and `err_buf` are valid for the synchronous FFI call.
    let rc = unsafe {
        shear_verify_cold_seek(
            c_path.as_ptr(),
            if probes.is_empty() {
                std::ptr::null()
            } else {
                probes.as_ptr()
            },
            probes.len(),
            &mut raw,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };

    if rc == SHEAR_ERR_NO_SDK {
        return Err(MediaError::NoSdk);
    }
    if rc != SHEAR_OK {
        return Err(MediaError::Ffi {
            code: rc,
            message: cbuf_to_string(&err_buf),
        });
    }

    Ok(ColdSeekReport {
        stream_count: raw.stream_count,
        video_stream_index: raw.video_stream_index,
        decoded_probe_frames: raw.decoded_probe_frames,
        rotation_deg: raw.rotation_deg,
        duration_us: raw.duration_us,
    })
}
