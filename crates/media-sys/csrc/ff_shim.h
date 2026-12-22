#ifndef SHEAR_FF_SHIM_H
#define SHEAR_FF_SHIM_H

#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

#define SHEAR_OK 0
#define SHEAR_ERR_CANCELLED (-1001)
#define SHEAR_ERR_INVALID_ARG (-1002)
#define SHEAR_ERR_NO_VIDEO (-1003)
#define SHEAR_ERR_NO_AUDIO (-1004)

#define SHEAR_STREAM_VIDEO 0
#define SHEAR_STREAM_AUDIO 1
#define SHEAR_STREAM_SUBTITLE 2
#define SHEAR_STREAM_DATA 3
#define SHEAR_STREAM_OTHER 4

#define SHEAR_GOP_UNKNOWN 0
#define SHEAR_GOP_CLOSED 1
#define SHEAR_GOP_OPEN 2

#define SHEAR_COVER_ART_NONE 0
#define SHEAR_COVER_ART_PNG 1
#define SHEAR_COVER_ART_JPEG 2
#define SHEAR_COVER_ART_WEBP 3
#define SHEAR_COVER_ART_BMP 4

#define SHEAR_VCODEC_H264 1
#define SHEAR_VCODEC_HEVC 2
#define SHEAR_VCODEC_AV1  3
#define SHEAR_VCODEC_GIF  4

#define SHEAR_RC_TARGET_BITRATE 1
#define SHEAR_RC_QUALITY        2

#define SHEAR_AUDIO_MUTE     0
#define SHEAR_AUDIO_PASSTHRU 1
#define SHEAR_AUDIO_AAC      2

typedef struct ShearStreamMeta {
    uint32_t index;
    int32_t kind;
    int32_t tb_num;
    int32_t tb_den;
    int32_t width;
    int32_t height;
    int32_t sample_rate;
    int32_t channels;
    /* Bits of each sample a lossless audio codec keeps; 0 for lossy audio and other streams. */
    int32_t bits_per_sample;
    int32_t rotation_deg;
    int32_t is_hdr;
    int32_t default_enabled;
    int32_t is_telemetry;
    char codec_name[64];
    char language[32];
    char title[128];
    /* FFmpeg's name for a video stream's pixel format, empty when unknown. */
    char pixel_format[32];
    /* FFmpeg's name for the samples an audio stream decodes to, empty when unknown. */
    char sample_format[32];
} ShearStreamMeta;

typedef struct ShearChapterMeta {
    int64_t start_us;
    int64_t end_us;
    char title[128];
} ShearChapterMeta;

typedef struct ShearRawFrame {
    int64_t pts_ticks;
    int64_t duration_ticks;
    int32_t is_keyframe;
    int32_t gop_kind;
} ShearRawFrame;

typedef struct ShearIndexResult {
    int32_t primary_video_stream;
    int32_t video_tb_num;
    int32_t video_tb_den;
    int64_t start_time_ticks;
    int64_t duration_ticks;
    ShearStreamMeta *streams;
    size_t stream_count;
    ShearChapterMeta *chapters;
    size_t chapter_count;
    ShearRawFrame *frames;
    size_t frame_count;
    uint8_t *cover_art_data;
    size_t cover_art_size;
    int32_t cover_art_format;
} ShearIndexResult;

typedef struct ShearCutSegment {
    int64_t start_pts;
    int64_t end_pts;
} ShearCutSegment;

typedef struct ShearEncoderCaps {
    int32_t h264_mf;
    int32_t hevc_mf;
    int32_t av1_mf;
} ShearEncoderCaps;

typedef struct ShearTranscodeOptions {
    int32_t video_codec;
    int32_t rate_control;
    int32_t video_bitrate_kbps;
    int32_t max_video_bitrate_kbps;
    int32_t mf_quality;
    int32_t max_height;
    int32_t target_fps; /* Resolved CFR, including speed and plan cap. */
    int32_t audio_mode;
    int32_t audio_bitrate_kbps;
    int32_t speed_num;
    int32_t speed_den;
    int32_t rotation_cw_deg;
    int32_t strip_metadata;
    int32_t gif_fps;
    int32_t gif_max_width;
    /* The part of the turned picture to keep, in its pixels. A width of 0 keeps all of it. */
    int32_t crop_x;
    int32_t crop_y;
    int32_t crop_w;
    int32_t crop_h;
} ShearTranscodeOptions;

typedef struct ShearVerifyResult {
    int32_t stream_count;
    int32_t video_stream_index;
    int32_t decoded_probe_frames;
    int32_t rotation_deg;
    int64_t duration_us;
} ShearVerifyResult;

typedef struct ShearPeak {
    int16_t min_val;
    int16_t max_val;
    uint16_t rms_val;
} ShearPeak;

typedef void (*ShearProgressCb)(double fraction, void *user_data);
typedef void (*ShearPeakChunkCb)(const ShearPeak *peaks, size_t count, void *user_data);

/* Indexing */
int shear_index_media(
    const char *path_utf8,
    int32_t fast_index_only,
    const volatile int32_t *cancel_flag,
    ShearIndexResult *out_result,
    char *err_buf,
    size_t err_buf_len
);
void shear_index_result_free(ShearIndexResult *result);

int shear_remux_segments_ex(
    const char *src_path_utf8,
    const char *dst_path_utf8,
    const ShearCutSegment *segments,
    size_t segment_count,
    const uint32_t *enabled_streams,
    size_t enabled_stream_count,
    int32_t rotation_cw_deg,
    int32_t strip_metadata,
    int32_t speed_num,
    int32_t speed_den,
    int32_t mute_audio,
    const volatile int32_t *cancel_flag,
    ShearProgressCb progress_cb,
    void *progress_user_data,
    char *err_buf,
    size_t err_buf_len
);

/* Counts the video frames an edit list hides before the file's first presented frame and
   after its last. */
int shear_probe_hidden_frames(
    const char *path_utf8,
    uint32_t *out_lead_in,
    uint32_t *out_trailing,
    char *err_buf,
    size_t err_buf_len
);

int shear_concat_files(
    const char *const *src_paths_utf8,
    size_t src_count,
    const char *dst_path_utf8,
    int32_t strip_metadata,
    const volatile int32_t *cancel_flag,
    ShearProgressCb progress_cb,
    void *progress_user_data,
    double *out_join_times_sec,
    char *err_buf,
    size_t err_buf_len
);

int shear_probe_encoders(ShearEncoderCaps *out_caps);

int shear_transcode_segments(
    const char *src_path_utf8,
    const char *dst_path_utf8,
    const ShearCutSegment *segments,
    size_t segment_count,
    const uint32_t *enabled_streams,
    size_t enabled_stream_count,
    const ShearTranscodeOptions *options,
    const volatile int32_t *cancel_flag,
    ShearProgressCb progress_cb,
    void *progress_user_data,
    int32_t *out_used_mpeg4_fallback,
    char *err_buf,
    size_t err_buf_len
);

/* Cold-seek verification on staged output */
int shear_verify_cold_seek(
    const char *path_utf8,
    const double *probe_times_sec,
    size_t probe_count,
    ShearVerifyResult *out_result,
    char *err_buf,
    size_t err_buf_len
);

/* For tests only: shear_verify_cold_seek on a failing disk. While it decodes the primary stream
   (the picture, or an audio-only file's sound), or checks the audio tracks beside it when
   `in_audio_check` is set, every read of a packet at or past `fault_at_sec` into the file fails
   with EIO, or only the first when `fault_once` is set. */
int shear_test_verify_cold_seek_with_read_fault(
    const char *path_utf8,
    const double *probe_times_sec,
    size_t probe_count,
    int32_t in_audio_check,
    double fault_at_sec,
    int32_t fault_once,
    ShearVerifyResult *out_result,
    char *err_buf,
    size_t err_buf_len
);

/* Audio waveform peak extraction (AVDISCARD_ALL on video) */
int shear_extract_audio_peaks(
    const char *path_utf8,
    int32_t audio_stream_index,
    int32_t samples_per_bin,
    const volatile int32_t *cancel_flag,
    ShearPeakChunkCb chunk_cb,
    void *chunk_user_data,
    char *err_buf,
    size_t err_buf_len
);

/* Reusable CPU keyframe thumbnail decoder (AVDISCARD_NONKEY + zscale/tonemap HDR->SDR) */
typedef struct ShearThumbDecoder ShearThumbDecoder;

ShearThumbDecoder *shear_thumb_decoder_open(
    const char *path_utf8,
    int32_t out_width,
    int32_t out_height,
    char *err_buf,
    size_t err_buf_len
);

int shear_thumb_decoder_decode_at(
    ShearThumbDecoder *dec,
    double time_sec,
    int32_t exact_frame,
    uint8_t *out_bgra,
    size_t out_bgra_len,
    char *err_buf,
    size_t err_buf_len
);

void shear_thumb_decoder_close(ShearThumbDecoder *dec);

#ifdef __cplusplus
}
#endif

#endif /* SHEAR_FF_SHIM_H */
