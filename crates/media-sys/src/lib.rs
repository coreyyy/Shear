pub mod mpv;

use std::ffi::{c_char, c_int, c_void};
use std::path::{Path, PathBuf};

pub const SHEAR_OK: c_int = 0;
pub const SHEAR_ERR_CANCELLED: c_int = -1001;
pub const SHEAR_ERR_INVALID_ARG: c_int = -1002;
pub const SHEAR_ERR_NO_VIDEO: c_int = -1003;
pub const SHEAR_ERR_NO_AUDIO: c_int = -1004;
pub const SHEAR_ERR_NO_SDK: c_int = -1099;

pub const SHEAR_STREAM_VIDEO: i32 = 0;
pub const SHEAR_STREAM_AUDIO: i32 = 1;
pub const SHEAR_STREAM_SUBTITLE: i32 = 2;
pub const SHEAR_STREAM_DATA: i32 = 3;
pub const SHEAR_STREAM_OTHER: i32 = 4;

pub const SHEAR_GOP_UNKNOWN: i32 = 0;
pub const SHEAR_GOP_CLOSED: i32 = 1;
pub const SHEAR_GOP_OPEN: i32 = 2;

pub const SHEAR_COVER_ART_NONE: i32 = 0;
pub const SHEAR_COVER_ART_PNG: i32 = 1;
pub const SHEAR_COVER_ART_JPEG: i32 = 2;
pub const SHEAR_COVER_ART_WEBP: i32 = 3;
pub const SHEAR_COVER_ART_BMP: i32 = 4;

pub const SHEAR_VCODEC_H264: i32 = 1;
pub const SHEAR_VCODEC_HEVC: i32 = 2;
pub const SHEAR_VCODEC_AV1: i32 = 3;
pub const SHEAR_VCODEC_GIF: i32 = 4;

pub const SHEAR_RC_TARGET_BITRATE: i32 = 1;
pub const SHEAR_RC_QUALITY: i32 = 2;

pub const SHEAR_AUDIO_MUTE: i32 = 0;
pub const SHEAR_AUDIO_PASSTHRU: i32 = 1;
pub const SHEAR_AUDIO_AAC: i32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ShearStreamMeta {
    pub index: u32,
    pub kind: i32,
    pub tb_num: i32,
    pub tb_den: i32,
    pub width: i32,
    pub height: i32,
    pub sample_rate: i32,
    pub channels: i32,
    pub bits_per_sample: i32,
    pub rotation_deg: i32,
    pub is_hdr: i32,
    pub default_enabled: i32,
    pub is_telemetry: i32,
    pub codec_name: [c_char; 64],
    pub language: [c_char; 32],
    pub title: [c_char; 128],
    pub pixel_format: [c_char; 32],
    pub sample_format: [c_char; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ShearChapterMeta {
    pub start_us: i64,
    pub end_us: i64,
    pub title: [c_char; 128],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ShearRawFrame {
    pub pts_ticks: i64,
    pub duration_ticks: i64,
    pub is_keyframe: i32,
    pub gop_kind: i32,
}

#[repr(C)]
pub struct ShearIndexResult {
    pub primary_video_stream: i32,
    pub video_tb_num: i32,
    pub video_tb_den: i32,
    pub start_time_ticks: i64,
    pub duration_ticks: i64,
    pub streams: *mut ShearStreamMeta,
    pub stream_count: usize,
    pub chapters: *mut ShearChapterMeta,
    pub chapter_count: usize,
    pub frames: *mut ShearRawFrame,
    pub frame_count: usize,
    pub cover_art_data: *mut u8,
    pub cover_art_size: usize,
    pub cover_art_format: i32,
}

impl Default for ShearIndexResult {
    fn default() -> Self {
        Self {
            primary_video_stream: -1,
            video_tb_num: 1,
            video_tb_den: 1000,
            start_time_ticks: 0,
            duration_ticks: 0,
            streams: std::ptr::null_mut(),
            stream_count: 0,
            chapters: std::ptr::null_mut(),
            chapter_count: 0,
            frames: std::ptr::null_mut(),
            frame_count: 0,
            cover_art_data: std::ptr::null_mut(),
            cover_art_size: 0,
            cover_art_format: SHEAR_COVER_ART_NONE,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ShearCutSegment {
    pub start_pts: i64,
    pub end_pts: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShearEncoderCaps {
    pub h264_mf: i32,
    pub hevc_mf: i32,
    pub av1_mf: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ShearTranscodeOptions {
    pub video_codec: i32,
    pub rate_control: i32,
    pub video_bitrate_kbps: i32,
    pub max_video_bitrate_kbps: i32,
    pub mf_quality: i32,
    pub max_height: i32,
    pub target_fps: i32,
    pub audio_mode: i32,
    pub audio_bitrate_kbps: i32,
    pub speed_num: i32,
    pub speed_den: i32,
    pub rotation_cw_deg: i32,
    pub strip_metadata: i32,
    pub gif_fps: i32,
    pub gif_max_width: i32,
    pub crop_x: i32,
    pub crop_y: i32,
    pub crop_w: i32,
    pub crop_h: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ShearVerifyResult {
    pub stream_count: i32,
    pub video_stream_index: i32,
    pub decoded_probe_frames: i32,
    pub rotation_deg: i32,
    pub duration_us: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ShearPeak {
    pub min_val: i16,
    pub max_val: i16,
    pub rms_val: u16,
}

#[repr(C)]
pub struct ShearThumbDecoder {
    _opaque: [u8; 0],
}

pub type ShearProgressCb = Option<extern "C" fn(f64, *mut c_void)>;
pub type ShearPeakChunkCb = Option<extern "C" fn(*const ShearPeak, usize, *mut c_void)>;

pub const fn has_ffmpeg_sdk() -> bool {
    cfg!(has_ffmpeg_sdk)
}

/// Required Windows media runtime DLLs in load-dependency order.
pub const REQUIRED_MEDIA_DLLS: &[&str] = &[
    "avutil-61.dll",
    "swresample-7.dll",
    "swscale-10.dll",
    "avcodec-63.dll",
    "avformat-63.dll",
    "avfilter-12.dll",
    "libmpv-2.dll",
];

fn normalize_win_path_str(raw: &str) -> PathBuf {
    let normalized = raw.replace('/', "\\");
    if let Some(rest) = normalized.strip_prefix(r"\\?\") {
        if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case(r"UNC\") {
            return PathBuf::from(format!(r"\\{}", &rest[4..]));
        }
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return PathBuf::from(rest);
        }
    }
    PathBuf::from(normalized)
}

pub fn normalize_win_path(p: &Path) -> PathBuf {
    let raw = p.to_string_lossy();
    if raw.starts_with(r"\\?\") || raw.starts_with("//?/") {
        return normalize_win_path_str(&raw);
    }
    let abs = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    normalize_win_path_str(&abs.to_string_lossy())
}

/// Verifies every required media runtime DLL exists in `bin_dir` and can be loaded by the
/// Windows loader before any delay-loaded FFmpeg symbol is invoked.
#[cfg(all(windows, has_ffmpeg_sdk))]
pub fn preflight_media_dlls(bin_dir: &Path) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    type Hmodule = *mut c_void;
    const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
    const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x0000_1000;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(path: *const u16, file: *mut c_void, flags: u32) -> Hmodule;
        fn FreeLibrary(module: Hmodule) -> c_int;
        fn GetLastError() -> u32;
    }

    let norm_dir = normalize_win_path(bin_dir);
    if !norm_dir.is_dir() {
        return Err(format!(
            "media DLL directory does not exist: {}",
            norm_dir.display()
        ));
    }

    let mut missing = Vec::new();
    for &dll in REQUIRED_MEDIA_DLLS {
        if !norm_dir.join(dll).is_file() {
            missing.push(dll);
        }
    }
    if !missing.is_empty() {
        return Err(format!(
            "Missing required media runtime DLL(s) in {}: {}. Reinstall Shear or restore these files from antivirus quarantine.",
            norm_dir.display(),
            missing.join(", ")
        ));
    }

    let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
    let mut loaded_ff_handles: Vec<Hmodule> = Vec::new();
    let mut unloadable = Vec::new();

    for &dll in REQUIRED_MEDIA_DLLS {
        let dll_path = norm_dir.join(dll);
        let wide: Vec<u16> = OsStr::new(&dll_path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 absolute DLL path and `file` is null.
        let handle = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), flags) };
        if handle.is_null() {
            // SAFETY: Reads thread-local Win32 error code immediately after failed `LoadLibraryExW`.
            let err = unsafe { GetLastError() };
            unloadable.push(format!("{dll} (Win32 error {err})"));
        } else if dll != "libmpv-2.dll" {
            // Never unmap `libmpv-2.dll`; its DXGI/C++ teardown handlers fault on early unload.
            loaded_ff_handles.push(handle);
        }
    }

    if !unloadable.is_empty() {
        for handle in loaded_ff_handles.into_iter().rev() {
            // SAFETY: Releases FFmpeg handles opened during a failed preflight so temp dirs unlock.
            unsafe {
                FreeLibrary(handle);
            }
        }
        return Err(format!(
            "Failed to load required media runtime DLL(s) from {}: {}. Reinstall Shear or check antivirus quarantine.",
            norm_dir.display(),
            unloadable.join(", ")
        ));
    }

    Ok(())
}

#[cfg(not(all(windows, has_ffmpeg_sdk)))]
pub fn preflight_media_dlls(_bin_dir: &Path) -> Result<(), String> {
    Ok(())
}

/// Pins the Windows DLL search directory to `bin_dir` before any delay-loaded FFmpeg
/// or dynamic `libmpv-2.dll` symbol is resolved, avoiding system PATH shadowing.
#[cfg(windows)]
pub fn init_dll_search_dir(bin_dir: &Path) -> Result<PathBuf, String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetDllDirectoryW(path: *const u16) -> c_int;
    }

    let norm = normalize_win_path(bin_dir);
    if !norm.is_dir() {
        return Err(format!(
            "media DLL directory does not exist: {}",
            norm.display()
        ));
    }
    let wide: Vec<u16> = OsStr::new(&norm)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is a valid NUL-terminated UTF-16 directory path.
    let ok = unsafe { SetDllDirectoryW(wide.as_ptr()) };
    if ok == 0 {
        return Err(format!("SetDllDirectoryW({}) failed", norm.display()));
    }
    Ok(norm)
}

#[cfg(not(windows))]
pub fn init_dll_search_dir(bin_dir: &Path) -> Result<PathBuf, String> {
    Ok(bin_dir.to_path_buf())
}

#[cfg(has_ffmpeg_sdk)]
unsafe extern "C" {
    pub fn shear_index_media(
        path_utf8: *const c_char,
        fast_index_only: i32,
        cancel_flag: *const i32,
        out_result: *mut ShearIndexResult,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> c_int;

    pub fn shear_index_result_free(result: *mut ShearIndexResult);

    pub fn shear_remux_segments_ex(
        src_path_utf8: *const c_char,
        dst_path_utf8: *const c_char,
        segments: *const ShearCutSegment,
        segment_count: usize,
        enabled_streams: *const u32,
        enabled_stream_count: usize,
        rotation_cw_deg: i32,
        strip_metadata: i32,
        speed_num: i32,
        speed_den: i32,
        mute_audio: i32,
        cancel_flag: *const i32,
        progress_cb: ShearProgressCb,
        progress_user_data: *mut c_void,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> c_int;

    pub fn shear_probe_hidden_frames(
        path_utf8: *const c_char,
        out_lead_in: *mut u32,
        out_trailing: *mut u32,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> c_int;

    pub fn shear_concat_files(
        src_paths_utf8: *const *const c_char,
        src_count: usize,
        dst_path_utf8: *const c_char,
        strip_metadata: i32,
        cancel_flag: *const i32,
        progress_cb: ShearProgressCb,
        progress_user_data: *mut c_void,
        out_join_times_sec: *mut f64,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> c_int;

    pub fn shear_probe_encoders(out_caps: *mut ShearEncoderCaps) -> c_int;

    pub fn shear_transcode_segments(
        src_path_utf8: *const c_char,
        dst_path_utf8: *const c_char,
        segments: *const ShearCutSegment,
        segment_count: usize,
        enabled_streams: *const u32,
        enabled_stream_count: usize,
        options: *const ShearTranscodeOptions,
        cancel_flag: *const i32,
        progress_cb: ShearProgressCb,
        progress_user_data: *mut c_void,
        out_used_mpeg4_fallback: *mut i32,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> c_int;

    pub fn shear_verify_cold_seek(
        path_utf8: *const c_char,
        probe_times_sec: *const f64,
        probe_count: usize,
        out_result: *mut ShearVerifyResult,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> c_int;

    /// For tests only: `shear_verify_cold_seek` with reads that fail with EIO from
    /// `fault_at_sec` on, while it decodes the primary stream or, when `in_audio_check` is 1,
    /// while it checks the audio tracks beside it.
    #[allow(clippy::too_many_arguments)]
    pub fn shear_test_verify_cold_seek_with_read_fault(
        path_utf8: *const c_char,
        probe_times_sec: *const f64,
        probe_count: usize,
        in_audio_check: i32,
        fault_at_sec: f64,
        fault_once: i32,
        out_result: *mut ShearVerifyResult,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> c_int;

    pub fn shear_extract_audio_peaks(
        path_utf8: *const c_char,
        audio_stream_index: i32,
        samples_per_bin: i32,
        cancel_flag: *const i32,
        chunk_cb: ShearPeakChunkCb,
        chunk_user_data: *mut c_void,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> c_int;

    pub fn shear_thumb_decoder_open(
        path_utf8: *const c_char,
        out_width: i32,
        out_height: i32,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> *mut ShearThumbDecoder;

    pub fn shear_thumb_decoder_decode_at(
        dec: *mut ShearThumbDecoder,
        time_sec: f64,
        exact_frame: i32,
        out_bgra: *mut u8,
        out_bgra_len: usize,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> c_int;

    pub fn shear_thumb_decoder_close(dec: *mut ShearThumbDecoder);
}

#[cfg(not(has_ffmpeg_sdk))]
mod stubs {
    use super::*;

    /// # Safety
    /// Stub used only when `.local-media` FFmpeg SDK is absent at compile time.
    pub unsafe fn shear_index_media(
        _path_utf8: *const c_char,
        _fast_index_only: i32,
        _cancel_flag: *const i32,
        _out_result: *mut ShearIndexResult,
        _err_buf: *mut c_char,
        _err_buf_len: usize,
    ) -> c_int {
        SHEAR_ERR_NO_SDK
    }

    /// # Safety
    /// No-op stub when FFmpeg SDK is absent.
    pub unsafe fn shear_index_result_free(_result: *mut ShearIndexResult) {}

    /// # Safety
    /// Stub used only when `.local-media` FFmpeg SDK is absent at compile time.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn shear_remux_segments_ex(
        _src_path_utf8: *const c_char,
        _dst_path_utf8: *const c_char,
        _segments: *const ShearCutSegment,
        _segment_count: usize,
        _enabled_streams: *const u32,
        _enabled_stream_count: usize,
        _rotation_cw_deg: i32,
        _strip_metadata: i32,
        _speed_num: i32,
        _speed_den: i32,
        _mute_audio: i32,
        _cancel_flag: *const i32,
        _progress_cb: ShearProgressCb,
        _progress_user_data: *mut c_void,
        _err_buf: *mut c_char,
        _err_buf_len: usize,
    ) -> c_int {
        SHEAR_ERR_NO_SDK
    }

    /// # Safety
    /// Stub used only when `.local-media` FFmpeg SDK is absent at compile time.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn shear_concat_files(
        _src_paths_utf8: *const *const c_char,
        _src_count: usize,
        _dst_path_utf8: *const c_char,
        _strip_metadata: i32,
        _cancel_flag: *const i32,
        _progress_cb: ShearProgressCb,
        _progress_user_data: *mut c_void,
        _out_join_times_sec: *mut f64,
        _err_buf: *mut c_char,
        _err_buf_len: usize,
    ) -> c_int {
        SHEAR_ERR_NO_SDK
    }

    /// # Safety
    /// Stub used only when `.local-media` FFmpeg SDK is absent at compile time.
    pub unsafe fn shear_probe_hidden_frames(
        _path_utf8: *const c_char,
        _out_lead_in: *mut u32,
        _out_trailing: *mut u32,
        _err_buf: *mut c_char,
        _err_buf_len: usize,
    ) -> c_int {
        SHEAR_ERR_NO_SDK
    }

    /// # Safety
    /// Stub used only when `.local-media` FFmpeg SDK is absent at compile time.
    pub unsafe fn shear_probe_encoders(_out_caps: *mut ShearEncoderCaps) -> c_int {
        SHEAR_ERR_NO_SDK
    }

    /// # Safety
    /// Stub used only when `.local-media` FFmpeg SDK is absent at compile time.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn shear_transcode_segments(
        _src_path_utf8: *const c_char,
        _dst_path_utf8: *const c_char,
        _segments: *const ShearCutSegment,
        _segment_count: usize,
        _enabled_streams: *const u32,
        _enabled_stream_count: usize,
        _options: *const ShearTranscodeOptions,
        _cancel_flag: *const i32,
        _progress_cb: ShearProgressCb,
        _progress_user_data: *mut c_void,
        out_used_mpeg4_fallback: *mut i32,
        _err_buf: *mut c_char,
        _err_buf_len: usize,
    ) -> c_int {
        if !out_used_mpeg4_fallback.is_null() {
            // SAFETY: Caller passes a valid writable out-pointer when non-null.
            unsafe {
                *out_used_mpeg4_fallback = 0;
            }
        }
        SHEAR_ERR_NO_SDK
    }

    /// # Safety
    /// Stub used only when `.local-media` FFmpeg SDK is absent at compile time.
    pub unsafe fn shear_verify_cold_seek(
        _path_utf8: *const c_char,
        _probe_times_sec: *const f64,
        _probe_count: usize,
        _out_result: *mut ShearVerifyResult,
        _err_buf: *mut c_char,
        _err_buf_len: usize,
    ) -> c_int {
        SHEAR_ERR_NO_SDK
    }

    /// # Safety
    /// Stub used only when `.local-media` FFmpeg SDK is absent at compile time.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn shear_test_verify_cold_seek_with_read_fault(
        _path_utf8: *const c_char,
        _probe_times_sec: *const f64,
        _probe_count: usize,
        _in_audio_check: i32,
        _fault_at_sec: f64,
        _fault_once: i32,
        _out_result: *mut ShearVerifyResult,
        _err_buf: *mut c_char,
        _err_buf_len: usize,
    ) -> c_int {
        SHEAR_ERR_NO_SDK
    }

    /// # Safety
    /// Stub used only when `.local-media` FFmpeg SDK is absent at compile time.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn shear_extract_audio_peaks(
        _path_utf8: *const c_char,
        _audio_stream_index: i32,
        _samples_per_bin: i32,
        _cancel_flag: *const i32,
        _chunk_cb: ShearPeakChunkCb,
        _chunk_user_data: *mut c_void,
        _err_buf: *mut c_char,
        _err_buf_len: usize,
    ) -> c_int {
        SHEAR_ERR_NO_SDK
    }

    /// # Safety
    /// Stub used only when `.local-media` FFmpeg SDK is absent at compile time.
    pub unsafe fn shear_thumb_decoder_open(
        _path_utf8: *const c_char,
        _out_width: i32,
        _out_height: i32,
        _err_buf: *mut c_char,
        _err_buf_len: usize,
    ) -> *mut ShearThumbDecoder {
        std::ptr::null_mut()
    }

    /// # Safety
    /// Stub used only when `.local-media` FFmpeg SDK is absent at compile time.
    pub unsafe fn shear_thumb_decoder_decode_at(
        _dec: *mut ShearThumbDecoder,
        _time_sec: f64,
        _exact_frame: i32,
        _out_bgra: *mut u8,
        _out_bgra_len: usize,
        _err_buf: *mut c_char,
        _err_buf_len: usize,
    ) -> c_int {
        SHEAR_ERR_NO_SDK
    }

    /// # Safety
    /// No-op stub when FFmpeg SDK is absent.
    pub unsafe fn shear_thumb_decoder_close(_dec: *mut ShearThumbDecoder) {}
}

#[cfg(not(has_ffmpeg_sdk))]
pub use stubs::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_win_path_preserves_unc_and_strips_drive_verbatim_prefix() {
        assert_eq!(
            normalize_win_path(Path::new(r"\\?\UNC\fileserver\videos\clip.mp4")),
            PathBuf::from(r"\\fileserver\videos\clip.mp4")
        );
        assert_eq!(
            normalize_win_path(Path::new(r"\\?\unc\fileserver\videos\clip.mp4")),
            PathBuf::from(r"\\fileserver\videos\clip.mp4")
        );
        assert_eq!(
            normalize_win_path(Path::new(r"\\fileserver\videos\clip.mp4")),
            PathBuf::from(r"\\fileserver\videos\clip.mp4")
        );
        assert_eq!(
            normalize_win_path(Path::new(r"\\?\C:\videos\clip.mp4")),
            PathBuf::from(r"C:\videos\clip.mp4")
        );
        assert_eq!(
            normalize_win_path(Path::new(r"\\?\Volume{01234567}\videos\clip.mp4")),
            PathBuf::from(r"\\?\Volume{01234567}\videos\clip.mp4")
        );
    }
}
