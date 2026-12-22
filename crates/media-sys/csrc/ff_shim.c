#include "ff_shim.h"

#include <limits.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#endif

#include <libavcodec/avcodec.h>
#include <libavcodec/bsf.h>
#include <libavcodec/packet.h>
#include <libavfilter/avfilter.h>
#include <libavfilter/buffersink.h>
#include <libavfilter/buffersrc.h>
#include <libavformat/avformat.h>
#include <libavutil/audio_fifo.h>
#include <libavutil/avutil.h>
#include <libavutil/channel_layout.h>
#include <libavutil/dict.h>
#include <libavutil/display.h>
#include <libavutil/error.h>
#include <libavutil/imgutils.h>
#include <libavutil/intreadwrite.h>
#include <libavutil/mathematics.h>
#include <libavutil/opt.h>
#include <libavutil/pixdesc.h>
#include <libavutil/pixfmt.h>
#include <libavutil/samplefmt.h>
#include <libswresample/swresample.h>
#include <libswscale/swscale.h>

static void set_err(char *buf, size_t len, const char *msg) {
    if (!buf || len == 0) return;
    snprintf(buf, len, "%s", msg ? msg : "unknown error");
}

static void set_av_err(char *buf, size_t len, const char *ctx, int errnum) {
    if (!buf || len == 0) return;
    char avbuf[AV_ERROR_MAX_STRING_SIZE];
    av_strerror(errnum, avbuf, sizeof(avbuf));
    snprintf(buf, len, "%s: %s (%d)", ctx, avbuf, errnum);
}

static int is_cancelled(const volatile int32_t *flag) {
    return flag && (*flag != 0);
}

static void copy_str(char *dst, size_t dst_len, const char *src) {
    if (!dst || dst_len == 0) return;
    if (!src) {
        dst[0] = '\0';
        return;
    }
    snprintf(dst, dst_len, "%s", src);
}

static int is_unindexed_or_mpeg_format(const AVFormatContext *fmt, AVStream *st) {
    if (fmt && fmt->iformat && fmt->iformat->name) {
        const char *name = fmt->iformat->name;
        if (strstr(name, "mpegts") != NULL ||
            strstr(name, "mpeg") != NULL ||
            strstr(name, "m2ts") != NULL) {
            return 1;
        }
    }
    if (st && avformat_index_get_entries_count(st) <= 1) {
        return 1;
    }
    return 0;
}

static int seek_to_stream_start(AVFormatContext *fmt, int stream_idx) {
    int64_t zero_us = 0;
    if (fmt->start_time != AV_NOPTS_VALUE && fmt->start_time < 0) {
        zero_us = fmt->start_time;
    }
    int rc = avformat_seek_file(fmt, -1, INT64_MIN, zero_us, INT64_MAX, 0);
    if (rc < 0 && stream_idx >= 0) {
        rc = av_seek_frame(fmt, stream_idx, 0, AVSEEK_FLAG_BACKWARD);
    }
    if (rc < 0) {
        rc = av_seek_frame(fmt, -1, 0, AVSEEK_FLAG_BYTE);
    }
    avformat_flush(fmt);
    return rc;
}

static int seek_video_segment_safe(
    AVFormatContext *in_fmt,
    int v_idx,
    int64_t seg_start_v,
    AVRational v_tb,
    int *out_rewound_to_start
) {
    if (out_rewound_to_start) *out_rewound_to_start = 0;
    AVStream *vst = in_fmt->streams[v_idx];
    if (!is_unindexed_or_mpeg_format(in_fmt, vst)) {
        int rc = av_seek_frame(in_fmt, v_idx, seg_start_v, AVSEEK_FLAG_BACKWARD);
        if (rc < 0) {
            rc = seek_to_stream_start(in_fmt, v_idx);
            if (out_rewound_to_start) *out_rewound_to_start = 1;
        } else {
            avformat_flush(in_fmt);
        }
        return rc;
    }

    /* Indexless/MPEG-TS streams seek by byte interpolation (DTS/PCR), which can overshoot
     * keyframes whose PTS > DTS (B-frames) or land mid-GOP. Step backward until a video
     * keyframe at or before seg_start_v is confirmed ahead, or rewind to stream start. */
    static const int64_t backoffs_ms[] = {1000, 3000, 8000, 20000};
    const size_t n_backoffs = sizeof(backoffs_ms) / sizeof(backoffs_ms[0]);
    AVRational ms_tb = {1, 1000};
    int64_t half_sec_v = av_rescale_q(500, ms_tb, v_tb);
    int64_t start_bound = (vst->start_time != AV_NOPTS_VALUE) ? vst->start_time : 0;

    AVPacket *probe_pkt = av_packet_alloc();
    if (!probe_pkt) {
        int rc = seek_to_stream_start(in_fmt, v_idx);
        if (out_rewound_to_start) *out_rewound_to_start = 1;
        return rc;
    }

    for (size_t b = 0; b < n_backoffs; b++) {
        int64_t backoff_v = av_rescale_q(backoffs_ms[b], ms_tb, v_tb);
        int64_t cand = seg_start_v - backoff_v;
        if (cand <= start_bound) {
            break;
        }
        int rc = av_seek_frame(in_fmt, v_idx, cand, AVSEEK_FLAG_BACKWARD);
        if (rc < 0) {
            break;
        }
        avformat_flush(in_fmt);

        int found_kf_at_or_before = 0;
        int v_pkts_checked = 0;
        while (v_pkts_checked < 600 && av_read_frame(in_fmt, probe_pkt) >= 0) {
            if (probe_pkt->stream_index == v_idx) {
                v_pkts_checked++;
                int64_t p_pts = (probe_pkt->pts != AV_NOPTS_VALUE) ? probe_pkt->pts : probe_pkt->dts;
                if (p_pts != AV_NOPTS_VALUE) {
                    if ((probe_pkt->flags & AV_PKT_FLAG_KEY) && p_pts <= seg_start_v) {
                        found_kf_at_or_before = 1;
                        av_packet_unref(probe_pkt);
                        break;
                    }
                    if (p_pts > seg_start_v + half_sec_v) {
                        av_packet_unref(probe_pkt);
                        break;
                    }
                }
            }
            av_packet_unref(probe_pkt);
        }

        if (found_kf_at_or_before) {
            av_packet_free(&probe_pkt);
            rc = av_seek_frame(in_fmt, v_idx, cand, AVSEEK_FLAG_BACKWARD);
            if (rc < 0) {
                rc = seek_to_stream_start(in_fmt, v_idx);
                if (out_rewound_to_start) *out_rewound_to_start = 1;
            } else {
                avformat_flush(in_fmt);
            }
            return rc;
        }
    }

    av_packet_free(&probe_pkt);
    int rc = seek_to_stream_start(in_fmt, v_idx);
    if (out_rewound_to_start) *out_rewound_to_start = 1;
    return rc;
}

static int find_primary_video_stream(const AVFormatContext *fmt) {
    if (!fmt) return -1;
    int best = av_find_best_stream((AVFormatContext *)fmt, AVMEDIA_TYPE_VIDEO, -1, -1, NULL, 0);
    if (best >= 0 && (unsigned int)best < fmt->nb_streams) {
        const AVStream *st = fmt->streams[best];
        if ((st->disposition & AV_DISPOSITION_ATTACHED_PIC) == 0) {
            return best;
        }
    }
    int fallback = -1;
    int64_t best_score = -1;
    for (unsigned int i = 0; i < fmt->nb_streams; i++) {
        const AVStream *st = fmt->streams[i];
        if (st->codecpar->codec_type != AVMEDIA_TYPE_VIDEO) continue;
        if ((st->disposition & AV_DISPOSITION_ATTACHED_PIC) != 0) continue;
        int64_t pixels = (int64_t)st->codecpar->width * (int64_t)st->codecpar->height;
        int is_def = (st->disposition & AV_DISPOSITION_DEFAULT) ? 1 : 0;
        int64_t score = (is_def ? (1LL << 50) : 0) + pixels;
        if (fallback < 0 || score > best_score) {
            fallback = (int)i;
            best_score = score;
        }
    }
    return fallback;
}

static void set_identity_display_matrix(int32_t m[9]) {
    memset(m, 0, sizeof(int32_t) * 9);
    m[0] = 1 << 16;
    m[4] = 1 << 16;
    m[8] = 1 << 30;
}

static int is_identity_display_matrix(const int32_t m[9]) {
    return m[0] == (1 << 16) && m[1] == 0 && m[2] == 0 &&
           m[3] == 0 && m[4] == (1 << 16) && m[5] == 0 &&
           m[8] == (1 << 30);
}

static int read_source_display_matrix(const AVStream *st, int32_t out[9]) {
    const AVPacketSideData *sd = av_packet_side_data_get(
        st->codecpar->coded_side_data,
        st->codecpar->nb_coded_side_data,
        AV_PKT_DATA_DISPLAYMATRIX
    );
    if (sd && sd->size >= 9 * (int)sizeof(int32_t)) {
        memcpy(out, sd->data, sizeof(int32_t) * 9);
        return 1;
    }
    AVDictionaryEntry *rot = av_dict_get(st->metadata, "rotate", NULL, 0);
    if (rot && rot->value) {
        int deg = (atoi(rot->value) % 360 + 360) % 360;
        if (deg != 0) {
            av_display_rotation_set(out, (double)deg);
            return 1;
        }
    }
    set_identity_display_matrix(out);
    return 0;
}

/*
 * Multiplies two ISO/IEC 14496-12 / libavutil 3x3 fixed-point display matrices (out = a * b).
 * Columns 0 and 1 use 16.16 fixed point (2^16); column 2 uses 2.30 fixed point (2^30).
 * Row-vector convention: [p', q', z] = [p, q, 1] * M_src * R_cw applies M_src first, then R_cw.
 */
static void multiply_display_matrix(const int32_t a[9], const int32_t b[9], int32_t out[9]) {
    int32_t tmp[9];
    for (int r = 0; r < 3; r++) {
        for (int c = 0; c < 3; c++) {
            int64_t acc = 0;
            for (int k = 0; k < 3; k++) {
                int64_t denom = (k == 2) ? (1LL << 30) : (1LL << 16);
                int64_t prod = (int64_t)a[r * 3 + k] * (int64_t)b[k * 3 + c];
                int64_t half = denom / 2;
                acc += (prod >= 0) ? ((prod + half) / denom) : ((prod - half) / denom);
            }
            if (acc > INT32_MAX) acc = INT32_MAX;
            if (acc < INT32_MIN) acc = INT32_MIN;
            tmp[r * 3 + c] = (int32_t)acc;
        }
    }
    memcpy(out, tmp, sizeof(tmp));
}

static int32_t detect_stream_rotation_deg(const AVStream *st) {
    const AVPacketSideData *sd = av_packet_side_data_get(
        st->codecpar->coded_side_data,
        st->codecpar->nb_coded_side_data,
        AV_PKT_DATA_DISPLAYMATRIX
    );
    if (sd && sd->size >= 9 * (int)sizeof(int32_t)) {
        double theta = -av_display_rotation_get((const int32_t *)sd->data);
        if (!isnan(theta)) {
            int deg = ((int)llround(theta) % 360 + 360) % 360;
            return deg;
        }
    }
    AVDictionaryEntry *rot = av_dict_get(st->metadata, "rotate", NULL, 0);
    if (rot && rot->value) {
        int deg = (atoi(rot->value) % 360 + 360) % 360;
        return deg;
    }
    return 0;
}

static int32_t is_hdr_stream(const AVCodecParameters *par) {
    if (par->color_trc == AVCOL_TRC_SMPTE2084 || par->color_trc == AVCOL_TRC_ARIB_STD_B67) {
        return 1;
    }
    if (par->color_primaries == AVCOL_PRI_BT2020) {
        return 1;
    }
    return 0;
}

static int32_t is_allowlisted_telemetry(const AVStream *st) {
    uint32_t tag = st->codecpar->codec_tag;
    if (tag == MKTAG('g', 'p', 'm', 'd') || tag == MKTAG('d', 'j', 'm', 'd')) {
        return 1;
    }
    AVDictionaryEntry *handler = av_dict_get(st->metadata, "handler_name", NULL, 0);
    if (handler && handler->value) {
        if (strstr(handler->value, "GoPro MET") || strstr(handler->value, "DJI")) {
            return 1;
        }
    }
    return 0;
}

static int32_t inspect_gop_kind(
    enum AVCodecID codec_id,
    const uint8_t *extradata,
    int extradata_size,
    const uint8_t *data,
    int size,
    int is_keyframe
) {
    if (!is_keyframe || !data || size < 4) {
        return SHEAR_GOP_UNKNOWN;
    }

    if (codec_id != AV_CODEC_ID_HEVC && codec_id != AV_CODEC_ID_H264) {
        return SHEAR_GOP_CLOSED;
    }

    int nal_len_size = 0;
    if (codec_id == AV_CODEC_ID_HEVC && extradata && extradata_size >= 23 && extradata[0] == 1) {
        nal_len_size = (extradata[21] & 0x03) + 1;
    } else if (codec_id == AV_CODEC_ID_H264 && extradata && extradata_size >= 7 && extradata[0] == 1) {
        nal_len_size = (extradata[4] & 0x03) + 1;
    }

    int saw_closed = 0;
    int saw_open = 0;

    if (nal_len_size >= 1 && nal_len_size <= 4) {
        int pos = 0;
        while (pos + nal_len_size < size) {
            uint32_t nlen = 0;
            for (int k = 0; k < nal_len_size; k++) {
                nlen = (nlen << 8) | data[pos + k];
            }
            pos += nal_len_size;
            if (nlen == 0 || pos >= size || nlen > (uint32_t)(size - pos)) {
                break;
            }
            uint8_t b0 = data[pos];
            if (codec_id == AV_CODEC_ID_HEVC) {
                int nt = (b0 >> 1) & 0x3F;
                if (nt == 19 || nt == 20 || (nt >= 16 && nt <= 18)) {
                    saw_closed = 1;
                } else if (nt == 21) {
                    saw_open = 1;
                }
            } else {
                int nt = b0 & 0x1F;
                if (nt == 5) {
                    saw_closed = 1;
                } else if (nt == 1 || nt == 6) {
                    saw_open = 1;
                }
            }
            pos += (int)nlen;
        }
    } else {
        /* Annex-B start-code scan */
        for (int pos = 0; pos + 4 < size; pos++) {
            int sc = 0;
            if (data[pos] == 0 && data[pos + 1] == 0 && data[pos + 2] == 1) {
                sc = 3;
            } else if (data[pos] == 0 && data[pos + 1] == 0 && data[pos + 2] == 0 && data[pos + 3] == 1) {
                sc = 4;
            }
            if (sc > 0 && pos + sc < size) {
                uint8_t b0 = data[pos + sc];
                if (codec_id == AV_CODEC_ID_HEVC) {
                    int nt = (b0 >> 1) & 0x3F;
                    if (nt == 19 || nt == 20 || (nt >= 16 && nt <= 18)) {
                        saw_closed = 1;
                    } else if (nt == 21) {
                        saw_open = 1;
                    }
                } else {
                    int nt = b0 & 0x1F;
                    if (nt == 5) {
                        saw_closed = 1;
                    } else if (nt == 1 || nt == 6) {
                        saw_open = 1;
                    }
                }
                pos += sc;
            }
        }
    }

    if (saw_closed) return SHEAR_GOP_CLOSED;
    if (saw_open) return SHEAR_GOP_OPEN;
    return SHEAR_GOP_CLOSED;
}

/* The bits of each sample that lossless audio keeps, which every clip of a stream copy must share,
   or 0 for lossy audio and any other stream. A FLAC decoder takes the depth from the STREAMINFO in
   its extradata and refuses frames of any other, so for FLAC that header decides. */
static int audio_bits_per_sample(const AVCodecParameters *par) {
    const AVCodecDescriptor *desc = avcodec_descriptor_get(par->codec_id);
    if (par->codec_type != AVMEDIA_TYPE_AUDIO || !desc || !(desc->props & AV_CODEC_PROP_LOSSLESS) ||
        (desc->props & AV_CODEC_PROP_LOSSY)) {
        return 0;
    }
    if (par->codec_id == AV_CODEC_ID_FLAC) {
        int at = (par->extradata_size >= 42 && memcmp(par->extradata, "fLaC", 4) == 0) ? 8 : 0;
        if (par->extradata_size >= at + 34) {
            const uint8_t *info = par->extradata + at;
            return (((info[12] & 1) << 4) | (info[13] >> 4)) + 1;
        }
    }
    if (par->bits_per_raw_sample > 0) return par->bits_per_raw_sample;
    if (par->bits_per_coded_sample > 0) return par->bits_per_coded_sample;
    return av_get_exact_bits_per_sample(par->codec_id);
}

int shear_index_media(
    const char *path_utf8,
    int32_t fast_index_only,
    const volatile int32_t *cancel_flag,
    ShearIndexResult *out_result,
    char *err_buf,
    size_t err_buf_len
) {
    if (!path_utf8 || !out_result) {
        set_err(err_buf, err_buf_len, "null argument to shear_index_media");
        return SHEAR_ERR_INVALID_ARG;
    }
    memset(out_result, 0, sizeof(*out_result));

    av_log_set_level(AV_LOG_ERROR);

    AVFormatContext *fmt = NULL;
    int rc = avformat_open_input(&fmt, path_utf8, NULL, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "avformat_open_input", rc);
        return rc;
    }

    rc = avformat_find_stream_info(fmt, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "avformat_find_stream_info", rc);
        avformat_close_input(&fmt);
        return rc;
    }

    int v_idx = find_primary_video_stream(fmt);
    int primary_idx = v_idx;
    int is_audio_only = 0;
    if (v_idx < 0) {
        int a_idx = av_find_best_stream(fmt, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0);
        if (a_idx < 0) {
            set_err(err_buf, err_buf_len, "no video or audio stream found");
            avformat_close_input(&fmt);
            return SHEAR_ERR_NO_VIDEO;
        }
        primary_idx = a_idx;
        is_audio_only = 1;
    }

    AVStream *pst = fmt->streams[primary_idx];
    out_result->primary_video_stream = primary_idx;
    out_result->video_tb_num = pst->time_base.num > 0 ? pst->time_base.num : 1;
    out_result->video_tb_den = pst->time_base.den > 0 ? pst->time_base.den : 1000;
    out_result->start_time_ticks = (pst->start_time != AV_NOPTS_VALUE) ? pst->start_time : 0;
    if (pst->duration != AV_NOPTS_VALUE && pst->duration > 0) {
        out_result->duration_ticks = pst->duration;
    } else if (fmt->duration != AV_NOPTS_VALUE && fmt->duration > 0) {
        AVRational us_tb = {1, AV_TIME_BASE};
        int64_t fmt_dur_us = fmt->duration;
        int is_matroska = (fmt->iformat && fmt->iformat->name &&
                           (strstr(fmt->iformat->name, "matroska") != NULL ||
                            strstr(fmt->iformat->name, "webm") != NULL));
        if (is_matroska && fmt->start_time != AV_NOPTS_VALUE && fmt->start_time > 0 &&
            fmt_dur_us > fmt->start_time) {
            /* Matroska/WebM Segment.Duration is relative to 0 (start_time + span). */
            fmt_dur_us -= fmt->start_time;
        }
        out_result->duration_ticks = av_rescale_q(fmt_dur_us, us_tb, pst->time_base);
    } else {
        out_result->duration_ticks = 0;
    }

    /* Populate stream metadata */
    out_result->stream_count = fmt->nb_streams;
    out_result->streams = (ShearStreamMeta *)calloc(fmt->nb_streams, sizeof(ShearStreamMeta));
    if (!out_result->streams) {
        avformat_close_input(&fmt);
        set_err(err_buf, err_buf_len, "out of memory allocating streams");
        return AVERROR(ENOMEM);
    }

    for (unsigned int i = 0; i < fmt->nb_streams; i++) {
        AVStream *st = fmt->streams[i];
        ShearStreamMeta *m = &out_result->streams[i];
        m->index = i;
        m->tb_num = st->time_base.num > 0 ? st->time_base.num : 1;
        m->tb_den = st->time_base.den > 0 ? st->time_base.den : 1000;
        const AVCodecDescriptor *desc = avcodec_descriptor_get(st->codecpar->codec_id);
        copy_str(m->codec_name, sizeof(m->codec_name), desc ? desc->name : "unknown");

        AVDictionaryEntry *lang = av_dict_get(st->metadata, "language", NULL, 0);
        copy_str(m->language, sizeof(m->language), lang ? lang->value : NULL);
        AVDictionaryEntry *title = av_dict_get(st->metadata, "title", NULL, 0);
        copy_str(m->title, sizeof(m->title), title ? title->value : NULL);

        switch (st->codecpar->codec_type) {
            case AVMEDIA_TYPE_VIDEO:
                if ((st->disposition & AV_DISPOSITION_ATTACHED_PIC) != 0) {
                    m->kind = SHEAR_STREAM_OTHER;
                    m->width = 0;
                    m->height = 0;
                    m->rotation_deg = 0;
                    m->is_hdr = 0;
                    m->default_enabled = 0;
                    if (m->title[0] == '\0') {
                        copy_str(m->title, sizeof(m->title), "Cover art");
                    }
                    if (out_result->cover_art_data == NULL &&
                        st->attached_pic.data != NULL &&
                        st->attached_pic.size > 0 &&
                        st->attached_pic.size <= 8 * 1024 * 1024) {
                        int32_t art_fmt = SHEAR_COVER_ART_NONE;
                        switch (st->codecpar->codec_id) {
                            case AV_CODEC_ID_PNG:
                                art_fmt = SHEAR_COVER_ART_PNG;
                                break;
                            case AV_CODEC_ID_MJPEG:
                                art_fmt = SHEAR_COVER_ART_JPEG;
                                break;
                            case AV_CODEC_ID_WEBP:
                                art_fmt = SHEAR_COVER_ART_WEBP;
                                break;
                            case AV_CODEC_ID_BMP:
                                art_fmt = SHEAR_COVER_ART_BMP;
                                break;
                            default:
                                break;
                        }
                        if (art_fmt != SHEAR_COVER_ART_NONE) {
                            size_t art_sz = (size_t)st->attached_pic.size;
                            uint8_t *art_buf = (uint8_t *)malloc(art_sz);
                            if (art_buf != NULL) {
                                memcpy(art_buf, st->attached_pic.data, art_sz);
                                out_result->cover_art_data = art_buf;
                                out_result->cover_art_size = art_sz;
                                out_result->cover_art_format = art_fmt;
                            }
                        }
                    }
                } else {
                    m->kind = SHEAR_STREAM_VIDEO;
                    m->width = st->codecpar->width;
                    m->height = st->codecpar->height;
                    copy_str(
                        m->pixel_format,
                        sizeof(m->pixel_format),
                        av_get_pix_fmt_name((enum AVPixelFormat)st->codecpar->format)
                    );
                    m->rotation_deg = detect_stream_rotation_deg(st);
                    m->is_hdr = is_hdr_stream(st->codecpar);
                    m->default_enabled = 1;
                }
                break;
            case AVMEDIA_TYPE_AUDIO:
                m->kind = SHEAR_STREAM_AUDIO;
                m->sample_rate = st->codecpar->sample_rate;
                m->channels = st->codecpar->ch_layout.nb_channels;
                m->bits_per_sample = audio_bits_per_sample(st->codecpar);
                copy_str(
                    m->sample_format,
                    sizeof(m->sample_format),
                    av_get_sample_fmt_name((enum AVSampleFormat)st->codecpar->format)
                );
                m->default_enabled = 1;
                break;
            case AVMEDIA_TYPE_SUBTITLE:
                m->kind = SHEAR_STREAM_SUBTITLE;
                m->default_enabled = 1;
                break;
            case AVMEDIA_TYPE_DATA:
                m->kind = SHEAR_STREAM_DATA;
                m->is_telemetry = is_allowlisted_telemetry(st);
                m->default_enabled = m->is_telemetry;
                break;
            default:
                m->kind = SHEAR_STREAM_OTHER;
                m->default_enabled = 0;
                break;
        }
    }

    /* Populate container chapters (available immediately in both fast and full scans) */
    if (fmt->nb_chapters > 0) {
        out_result->chapters = (ShearChapterMeta *)calloc((size_t)fmt->nb_chapters, sizeof(ShearChapterMeta));
        if (!out_result->chapters) {
            shear_index_result_free(out_result);
            avformat_close_input(&fmt);
            set_err(err_buf, err_buf_len, "out of memory allocating chapters");
            return AVERROR(ENOMEM);
        }
        out_result->chapter_count = (size_t)fmt->nb_chapters;
        AVRational us_tb = {1, AV_TIME_BASE};
        for (unsigned int i = 0; i < fmt->nb_chapters; i++) {
            AVChapter *ch = fmt->chapters[i];
            ShearChapterMeta *cm = &out_result->chapters[i];
            int64_t start_us = 0;
            int64_t end_us = 0;
            if (ch && ch->time_base.num > 0 && ch->time_base.den > 0) {
                if (ch->start != AV_NOPTS_VALUE) {
                    start_us = av_rescale_q(ch->start, ch->time_base, us_tb);
                }
                if (ch->end != AV_NOPTS_VALUE) {
                    end_us = av_rescale_q(ch->end, ch->time_base, us_tb);
                }
            }
            if (start_us < 0) start_us = 0;
            if (end_us < start_us) end_us = start_us;
            cm->start_us = start_us;
            cm->end_us = end_us;
            AVDictionaryEntry *title = ch ? av_dict_get(ch->metadata, "title", NULL, 0) : NULL;
            copy_str(cm->title, sizeof(cm->title), title ? title->value : NULL);
        }
    }

    if (fast_index_only) {
        int nb = avformat_index_get_entries_count(pst);
        if (!is_audio_only && nb <= 1) {
            /* Trigger lazy MKV Cues parsing */
            av_seek_frame(fmt, primary_idx, 0, AVSEEK_FLAG_BACKWARD);
            nb = avformat_index_get_entries_count(pst);
        }
        if ((!is_audio_only && (nb >= 2 || (nb == 1 && pst->codecpar->codec_id != AV_CODEC_ID_GIF))) ||
            (is_audio_only && nb >= 2)) {
            out_result->frames = (ShearRawFrame *)calloc((size_t)nb, sizeof(ShearRawFrame));
            if (!out_result->frames) {
                shear_index_result_free(out_result);
                avformat_close_input(&fmt);
                return AVERROR(ENOMEM);
            }
            for (int i = 0; i < nb; i++) {
                const AVIndexEntry *e = avformat_index_get_entry(pst, i);
                if (!e) continue;
                ShearRawFrame *rf = &out_result->frames[out_result->frame_count++];
                rf->pts_ticks = e->timestamp;
                rf->duration_ticks = 0;
                if (is_audio_only) {
                    rf->is_keyframe = 1;
                    rf->gop_kind = SHEAR_GOP_CLOSED;
                } else {
                    rf->is_keyframe = (e->flags & AVINDEX_KEYFRAME) ? 1 : 0;
                    rf->gop_kind = rf->is_keyframe ? SHEAR_GOP_CLOSED : SHEAR_GOP_UNKNOWN;
                }
            }
            /* Infer frame durations from adjacent timestamps when missing */
            for (size_t i = 0; i + 1 < out_result->frame_count; i++) {
                int64_t delta = out_result->frames[i + 1].pts_ticks - out_result->frames[i].pts_ticks;
                if (delta > 0) out_result->frames[i].duration_ticks = delta;
            }
            if (out_result->frame_count >= 2 && out_result->frames[out_result->frame_count - 1].duration_ticks == 0) {
                out_result->frames[out_result->frame_count - 1].duration_ticks =
                    out_result->frames[out_result->frame_count - 2].duration_ticks;
            }
            if (out_result->duration_ticks <= 0 && out_result->frame_count > 0) {
                int64_t first_pts = out_result->frames[0].pts_ticks;
                const ShearRawFrame *last = &out_result->frames[out_result->frame_count - 1];
                int64_t span = (last->pts_ticks + last->duration_ticks) - first_pts;
                if (span > 0) out_result->duration_ticks = span;
            }
            avformat_close_input(&fmt);
            return SHEAR_OK;
        }
    }

    /* Full primary-stream packet scan (discards non-primary streams for speed) */
    for (unsigned int i = 0; i < fmt->nb_streams; i++) {
        if ((int)i != primary_idx) {
            fmt->streams[i]->discard = AVDISCARD_ALL;
        }
    }

    size_t cap = 4096;
    ShearRawFrame *frames = (ShearRawFrame *)malloc(cap * sizeof(ShearRawFrame));
    if (!frames) {
        shear_index_result_free(out_result);
        avformat_close_input(&fmt);
        return AVERROR(ENOMEM);
    }

    AVPacket *pkt = av_packet_alloc();
    if (!pkt) {
        free(frames);
        shear_index_result_free(out_result);
        avformat_close_input(&fmt);
        return AVERROR(ENOMEM);
    }

    size_t count = 0;
    int64_t next_expected_pts = out_result->start_time_ticks;
    int64_t min_pts = 0;
    int64_t max_end_pts = 0;
    while (av_read_frame(fmt, pkt) >= 0) {
        if (is_cancelled(cancel_flag)) {
            av_packet_unref(pkt);
            av_packet_free(&pkt);
            free(frames);
            shear_index_result_free(out_result);
            avformat_close_input(&fmt);
            set_err(err_buf, err_buf_len, "indexing cancelled");
            return SHEAR_ERR_CANCELLED;
        }
        if (pkt->stream_index == primary_idx) {
            if (count == cap) {
                size_t next_cap = cap * 2;
                ShearRawFrame *grown = (ShearRawFrame *)realloc(frames, next_cap * sizeof(ShearRawFrame));
                if (!grown) {
                    av_packet_unref(pkt);
                    av_packet_free(&pkt);
                    free(frames);
                    shear_index_result_free(out_result);
                    avformat_close_input(&fmt);
                    return AVERROR(ENOMEM);
                }
                frames = grown;
                cap = next_cap;
            }
            int64_t pts = (pkt->pts != AV_NOPTS_VALUE)
                              ? pkt->pts
                              : ((pkt->dts != AV_NOPTS_VALUE) ? pkt->dts : next_expected_pts);
            int64_t dur = pkt->duration > 0 ? pkt->duration : 0;
            if (is_audio_only && count > 0 && pts < next_expected_pts && pkt->pts == AV_NOPTS_VALUE && pkt->dts == AV_NOPTS_VALUE) {
                pts = next_expected_pts;
            }
            frames[count].pts_ticks = pts;
            frames[count].duration_ticks = dur;
            if (is_audio_only) {
                frames[count].is_keyframe = 1;
                frames[count].gop_kind = SHEAR_GOP_CLOSED;
            } else {
                int is_kf = (pkt->flags & AV_PKT_FLAG_KEY) ? 1 : 0;
                frames[count].is_keyframe = is_kf;
                frames[count].gop_kind = inspect_gop_kind(
                    pst->codecpar->codec_id,
                    pst->codecpar->extradata,
                    pst->codecpar->extradata_size,
                    pkt->data,
                    pkt->size,
                    is_kf
                );
            }
            if (count == 0 || pts < min_pts) min_pts = pts;
            if (count == 0 || pts + dur > max_end_pts) max_end_pts = pts + dur;
            next_expected_pts = pts + (dur > 0 ? dur : 1);
            count++;
        }
        av_packet_unref(pkt);
    }

    av_packet_free(&pkt);

    /* Infer missing packet durations when container packets omit duration */
    for (size_t i = 0; i + 1 < count; i++) {
        if (frames[i].duration_ticks <= 0) {
            int64_t delta = frames[i + 1].pts_ticks - frames[i].pts_ticks;
            if (delta > 0) frames[i].duration_ticks = delta;
        }
    }
    if (count >= 2 && frames[count - 1].duration_ticks <= 0) {
        frames[count - 1].duration_ticks = frames[count - 2].duration_ticks;
    }
    if (count > 0) {
        if (pst->start_time == AV_NOPTS_VALUE) {
            out_result->start_time_ticks = min_pts;
        }
        for (size_t i = 0; i < count; i++) {
            int64_t end_i = frames[i].pts_ticks + frames[i].duration_ticks;
            if (end_i > max_end_pts) max_end_pts = end_i;
        }
        if (max_end_pts > min_pts) {
            out_result->duration_ticks = max_end_pts - min_pts;
        }
    }

    avformat_close_input(&fmt);

    out_result->frames = frames;
    out_result->frame_count = count;
    return SHEAR_OK;
}

void shear_index_result_free(ShearIndexResult *result) {
    if (!result) return;
    free(result->streams);
    free(result->chapters);
    free(result->frames);
    free(result->cover_art_data);
    result->chapters = NULL;
    result->chapter_count = 0;
    memset(result, 0, sizeof(*result));
}

static int stream_is_enabled(uint32_t idx, const uint32_t *enabled, size_t count) {
    for (size_t i = 0; i < count; i++) {
        if (enabled[i] == idx) return 1;
    }
    return 0;
}

static int flac_encode_and_write(
    AVCodecContext *enc,
    AVFormatContext *out_fmt,
    AVStream *out_st,
    AVFrame *frame,
    AVPacket *out_pkt,
    char *err_buf,
    size_t err_buf_len
) {
    int rc = avcodec_send_frame(enc, frame);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "flac avcodec_send_frame", rc);
        return rc;
    }
    while (1) {
        rc = avcodec_receive_packet(enc, out_pkt);
        if (rc == AVERROR(EAGAIN) || rc == AVERROR_EOF) {
            return SHEAR_OK;
        }
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "flac avcodec_receive_packet", rc);
            return rc;
        }
        av_packet_rescale_ts(out_pkt, enc->time_base, out_st->time_base);
        out_pkt->stream_index = out_st->index;
        rc = av_interleaved_write_frame(out_fmt, out_pkt);
        av_packet_unref(out_pkt);
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "flac av_interleaved_write_frame", rc);
            return rc;
        }
    }
}

static int flac_drain_fifo_frames(
    AVAudioFifo *fifo,
    AVCodecContext *enc,
    AVFormatContext *out_fmt,
    AVStream *out_st,
    AVFrame *enc_frame,
    AVPacket *out_pkt,
    int min_chunk_size,
    int64_t *out_pts_samp,
    char *err_buf,
    size_t err_buf_len
) {
    int chunk = enc->frame_size > 0 ? enc->frame_size : 4096;
    while (av_audio_fifo_size(fifo) >= min_chunk_size && av_audio_fifo_size(fifo) > 0) {
        int cur = av_audio_fifo_size(fifo);
        int take = (cur >= chunk) ? chunk : cur;
        av_frame_unref(enc_frame);
        enc_frame->nb_samples = take;
        enc_frame->format = enc->sample_fmt;
        enc_frame->sample_rate = enc->sample_rate;
        int rc = av_channel_layout_copy(&enc_frame->ch_layout, &enc->ch_layout);
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "flac enc_frame ch_layout", rc);
            return rc;
        }
        rc = av_frame_get_buffer(enc_frame, 0);
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "flac enc_frame buffer", rc);
            return rc;
        }
        int got = av_audio_fifo_read(fifo, (void **)enc_frame->data, take);
        if (got < take) {
            set_err(err_buf, err_buf_len, "flac av_audio_fifo_read short read");
            return AVERROR_INVALIDDATA;
        }
        enc_frame->pts = *out_pts_samp;
        *out_pts_samp += take;
        rc = flac_encode_and_write(enc, out_fmt, out_st, enc_frame, out_pkt, err_buf, err_buf_len);
        av_frame_unref(enc_frame);
        if (rc < 0) return rc;
    }
    return SHEAR_OK;
}

/* Queues `count` interleaved samples and encodes every whole frame the queue then holds. */
static int flac_queue_samples(
    uint8_t *samples,
    int count,
    AVAudioFifo *fifo,
    AVCodecContext *enc,
    AVFormatContext *out_fmt,
    AVStream *out_st,
    AVFrame *enc_frame,
    AVPacket *out_pkt,
    int64_t *out_pts_samp,
    char *err_buf,
    size_t err_buf_len
) {
    int rc = av_audio_fifo_realloc(fifo, av_audio_fifo_size(fifo) + count);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "flac av_audio_fifo_realloc", rc);
        return rc;
    }
    void *planes[1] = {samples};
    if (av_audio_fifo_write(fifo, planes, count) < count) {
        set_err(err_buf, err_buf_len, "flac av_audio_fifo_write failed");
        return AVERROR(ENOMEM);
    }
    int chunk = enc->frame_size > 0 ? enc->frame_size : 4096;
    return flac_drain_fifo_frames(
        fifo, enc, out_fmt, out_st, enc_frame, out_pkt, chunk, out_pts_samp, err_buf, err_buf_len
    );
}

/* Opens a decoder for `st` that yields exact integer samples, as lossless FLAC needs. */
static int flac_open_decoder(const AVStream *st, AVCodecContext **out_dec, char *err_buf, size_t err_buf_len) {
    const AVCodec *decoder = avcodec_find_decoder(st->codecpar->codec_id);
    if (!decoder || !avcodec_find_encoder(AV_CODEC_ID_FLAC)) {
        set_err(err_buf, err_buf_len, "FLAC decoder or encoder unavailable");
        return AVERROR_ENCODER_NOT_FOUND;
    }
    AVCodecContext *dec = avcodec_alloc_context3(decoder);
    if (!dec) return AVERROR(ENOMEM);
    int rc = avcodec_parameters_to_context(dec, st->codecpar);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "flac dec parameters", rc);
    } else if ((rc = avcodec_open2(dec, decoder, NULL)) < 0) {
        set_av_err(err_buf, err_buf_len, "flac dec open", rc);
    } else if (dec->sample_fmt != AV_SAMPLE_FMT_S16 && dec->sample_fmt != AV_SAMPLE_FMT_S32) {
        set_err(err_buf, err_buf_len, "unsupported sample format for lossless FLAC export");
        rc = AVERROR(EINVAL);
    }
    if (rc < 0) {
        avcodec_free_context(&dec);
        return rc;
    }
    *out_dec = dec;
    return SHEAR_OK;
}

/* The bit depth `dec` decodes `st` at, 24 for 24-bit FLAC in 32-bit samples. */
static int flac_raw_bits(const AVCodecContext *dec, const AVStream *st) {
    return dec->bits_per_raw_sample > 0 ? dec->bits_per_raw_sample : st->codecpar->bits_per_raw_sample;
}

/* Opens a FLAC encoder for `dec`'s samples and writes the header of `out_fmt` with that one
   stream, tagged as `in_fmt` and `in_ast` unless metadata is stripped. */
static int flac_open_output(
    const AVCodecContext *dec,
    const AVStream *in_ast,
    const AVFormatContext *in_fmt,
    AVFormatContext *out_fmt,
    const char *dst_path_utf8,
    int32_t strip_metadata,
    AVDictionary **mux_opts,
    AVCodecContext **out_enc,
    AVStream **out_st,
    char *err_buf,
    size_t err_buf_len
) {
    AVCodecContext *enc = avcodec_alloc_context3(avcodec_find_encoder(AV_CODEC_ID_FLAC));
    if (!enc) return AVERROR(ENOMEM);
    *out_enc = enc;
    int sample_rate = dec->sample_rate > 0 ? dec->sample_rate : 48000;
    enc->sample_rate = sample_rate;
    enc->sample_fmt = dec->sample_fmt;
    enc->time_base.num = 1;
    enc->time_base.den = sample_rate;
    int rc = av_channel_layout_copy(&enc->ch_layout, &dec->ch_layout);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "flac enc ch_layout", rc);
        return rc;
    }
    int raw_bits = flac_raw_bits(dec, in_ast);
    if (raw_bits > 0) {
        enc->bits_per_raw_sample = raw_bits;
    }

    rc = avcodec_open2(enc, enc->codec, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "flac enc open", rc);
        return rc;
    }

    if (strip_metadata != 0) {
        out_fmt->flags |= AVFMT_FLAG_BITEXACT;
    } else {
        av_dict_copy(&out_fmt->metadata, in_fmt->metadata, 0);
    }

    AVStream *st = avformat_new_stream(out_fmt, NULL);
    if (!st) {
        set_err(err_buf, err_buf_len, "flac avformat_new_stream failed");
        return AVERROR(ENOMEM);
    }
    rc = avcodec_parameters_from_context(st->codecpar, enc);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "flac avcodec_parameters_from_context", rc);
        return rc;
    }
    st->time_base = enc->time_base;
    if (strip_metadata == 0) {
        av_dict_copy(&st->metadata, in_ast->metadata, 0);
    }
    *out_st = st;

    if (!(out_fmt->oformat->flags & AVFMT_NOFILE)) {
        rc = avio_open(&out_fmt->pb, dst_path_utf8, AVIO_FLAG_WRITE);
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "flac avio_open destination", rc);
            return rc;
        }
    }

    rc = avformat_write_header(out_fmt, mux_opts);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "flac avformat_write_header", rc);
        return rc;
    }
    return SHEAR_OK;
}

/* Encodes what the queue still holds, flushes the encoder, whose last packet carries the final
   STREAMINFO (total samples and MD5), and writes the trailer. */
static int flac_finish_output(
    AVAudioFifo *fifo,
    AVCodecContext *enc,
    AVFormatContext *out_fmt,
    AVStream *out_st,
    AVFrame *enc_frame,
    AVPacket *out_pkt,
    int64_t *out_pts_samp,
    char *err_buf,
    size_t err_buf_len
) {
    int rc = flac_drain_fifo_frames(
        fifo, enc, out_fmt, out_st, enc_frame, out_pkt, 1, out_pts_samp, err_buf, err_buf_len
    );
    if (rc < 0) return rc;
    rc = flac_encode_and_write(enc, out_fmt, out_st, NULL, out_pkt, err_buf, err_buf_len);
    if (rc < 0) return rc;
    if (enc->extradata && enc->extradata_size >= 34) {
        avcodec_parameters_from_context(out_st->codecpar, enc);
    }
    rc = av_write_trailer(out_fmt);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "flac av_write_trailer", rc);
    }
    return rc;
}

static int flac_append_clipped_frame(
    AVFrame *dec_frame,
    AVRational in_tb,
    AVRational sample_tb,
    int64_t seg_start_samp,
    int64_t seg_end_samp,
    int64_t *cursor_samp,
    AVAudioFifo *fifo,
    AVCodecContext *enc,
    AVFormatContext *out_fmt,
    AVStream *out_st,
    AVFrame *enc_frame,
    AVPacket *out_pkt,
    int64_t *out_pts_samp,
    int *reached_seg_end,
    char *err_buf,
    size_t err_buf_len
) {
    int64_t raw_pts = (dec_frame->best_effort_timestamp != AV_NOPTS_VALUE)
                          ? dec_frame->best_effort_timestamp
                          : dec_frame->pts;
    int64_t f_start = (raw_pts != AV_NOPTS_VALUE)
                          ? av_rescale_q(raw_pts, in_tb, sample_tb)
                          : *cursor_samp;
    int64_t f_end = f_start + dec_frame->nb_samples;
    *cursor_samp = f_end;

    if (f_end <= seg_start_samp) {
        return SHEAR_OK;
    }
    if (f_start >= seg_end_samp) {
        *reached_seg_end = 1;
        return SHEAR_OK;
    }

    int clip_start = (f_start < seg_start_samp) ? (int)(seg_start_samp - f_start) : 0;
    int clip_end = (f_end > seg_end_samp) ? (int)(seg_end_samp - f_start) : dec_frame->nb_samples;
    int keep_n = clip_end - clip_start;
    if (keep_n > 0) {
        int bps = av_get_bytes_per_sample(enc->sample_fmt);
        int stride = bps * enc->ch_layout.nb_channels;
        int rc = flac_queue_samples(
            dec_frame->data[0] + (size_t)clip_start * (size_t)stride,
            keep_n,
            fifo,
            enc,
            out_fmt,
            out_st,
            enc_frame,
            out_pkt,
            out_pts_samp,
            err_buf,
            err_buf_len
        );
        if (rc < 0) return rc;
    }
    if (f_end >= seg_end_samp) {
        *reached_seg_end = 1;
    }
    return SHEAR_OK;
}

/*
 * Native LGPL lossless FLAC export path:
 * Native `.flac` embeds absolute sample/frame numbers in every frame header and uncut
 * `total_samples` + MD5 in `STREAMINFO`. Decoding to exact integer PCM and re-encoding with
 * native LGPL `AV_CODEC_ID_FLAC` preserves bit-for-bit identical audio while producing a
 * spec-valid STREAMINFO, zero-rebased start_time, and contiguous frame numbering across splices.
 */
static int remux_lossless_flac(
    AVFormatContext *in_fmt,
    AVFormatContext *out_fmt,
    int in_ast_idx,
    AVRational ref_tb,
    const char *dst_path_utf8,
    const ShearCutSegment *segments,
    size_t segment_count,
    int32_t strip_metadata,
    const volatile int32_t *cancel_flag,
    ShearProgressCb progress_cb,
    void *progress_user_data,
    char *err_buf,
    size_t err_buf_len
) {
    AVStream *in_ast = in_fmt->streams[in_ast_idx];
    for (unsigned int i = 0; i < in_fmt->nb_streams; i++) {
        if ((int)i != in_ast_idx) {
            in_fmt->streams[i]->discard = AVDISCARD_ALL;
        }
    }

    AVCodecContext *dec = NULL;
    AVCodecContext *enc = NULL;
    AVStream *out_st = NULL;
    AVAudioFifo *fifo = NULL;
    AVPacket *in_pkt = NULL;
    AVPacket *out_pkt = NULL;
    AVFrame *dec_frame = NULL;
    AVFrame *enc_frame = NULL;

    int rc = flac_open_decoder(in_ast, &dec, err_buf, err_buf_len);
    if (rc < 0) goto cleanup;
    rc = flac_open_output(
        dec, in_ast, in_fmt, out_fmt, dst_path_utf8, strip_metadata, NULL, &enc, &out_st, err_buf, err_buf_len
    );
    if (rc < 0) goto cleanup;
    int sample_rate = enc->sample_rate;

    int init_fifo = (enc->frame_size > 0 ? enc->frame_size : 4096) * 4;
    fifo = av_audio_fifo_alloc(enc->sample_fmt, enc->ch_layout.nb_channels, init_fifo);
    in_pkt = av_packet_alloc();
    out_pkt = av_packet_alloc();
    dec_frame = av_frame_alloc();
    enc_frame = av_frame_alloc();
    if (!fifo || !in_pkt || !out_pkt || !dec_frame || !enc_frame) {
        rc = AVERROR(ENOMEM);
        goto cleanup;
    }

    AVRational sample_tb = {1, sample_rate};
    int64_t total_cut_samp = 0;
    for (size_t s = 0; s < segment_count; s++) {
        if (segments[s].end_pts > segments[s].start_pts) {
            int64_t ss = av_rescale_q(segments[s].start_pts, ref_tb, sample_tb);
            int64_t se = av_rescale_q(segments[s].end_pts, ref_tb, sample_tb);
            if (se > ss) total_cut_samp += (se - ss);
        }
    }

    int64_t out_pts_samp = 0;
    int64_t done_samp = 0;

    for (size_t s = 0; s < segment_count; s++) {
        int64_t seg_start_ref = segments[s].start_pts;
        int64_t seg_end_ref = segments[s].end_pts;
        if (seg_end_ref <= seg_start_ref) continue;

        int64_t seg_start_samp = av_rescale_q(seg_start_ref, ref_tb, sample_tb);
        int64_t seg_end_samp = av_rescale_q(seg_end_ref, ref_tb, sample_tb);
        if (seg_end_samp <= seg_start_samp) continue;

        int64_t seek_a = av_rescale_q(seg_start_ref, ref_tb, in_ast->time_base);
        int did_rewind = (seg_start_samp <= 0);
        if (seek_a <= 0 || av_seek_frame(in_fmt, in_ast_idx, seek_a, AVSEEK_FLAG_BACKWARD) < 0) {
            av_seek_frame(in_fmt, in_ast_idx, 0, AVSEEK_FLAG_BACKWARD);
            did_rewind = 1;
        }
        avformat_flush(in_fmt);
        avcodec_flush_buffers(dec);

        int64_t cursor_samp = 0;
        int checked_first = 0;
        int reached_seg_end = 0;

        while (!reached_seg_end && av_read_frame(in_fmt, in_pkt) >= 0) {
            if (is_cancelled(cancel_flag)) {
                av_packet_unref(in_pkt);
                set_err(err_buf, err_buf_len, "export cancelled");
                rc = SHEAR_ERR_CANCELLED;
                goto cleanup;
            }
            if (in_pkt->stream_index != in_ast_idx) {
                av_packet_unref(in_pkt);
                continue;
            }
            rc = avcodec_send_packet(dec, in_pkt);
            av_packet_unref(in_pkt);
            if (rc < 0 && rc != AVERROR(EAGAIN)) {
                set_av_err(err_buf, err_buf_len, "flac avcodec_send_packet", rc);
                goto cleanup;
            }

            int need_rewind = 0;
            while (!reached_seg_end) {
                rc = avcodec_receive_frame(dec, dec_frame);
                if (rc == AVERROR(EAGAIN) || rc == AVERROR_EOF) {
                    rc = SHEAR_OK;
                    break;
                }
                if (rc < 0) {
                    set_av_err(err_buf, err_buf_len, "flac avcodec_receive_frame", rc);
                    goto cleanup;
                }
                if (!checked_first) {
                    checked_first = 1;
                    int64_t raw_pts = (dec_frame->best_effort_timestamp != AV_NOPTS_VALUE)
                                          ? dec_frame->best_effort_timestamp
                                          : dec_frame->pts;
                    if (!did_rewind && raw_pts != AV_NOPTS_VALUE) {
                        int64_t first_samp = av_rescale_q(raw_pts, in_ast->time_base, sample_tb);
                        if (first_samp > seg_start_samp) {
                            /* Raw FLAC without SEEKTABLE overshot target; rewind to 0 and scan cleanly. */
                            av_frame_unref(dec_frame);
                            need_rewind = 1;
                            break;
                        }
                    }
                }
                rc = flac_append_clipped_frame(
                    dec_frame,
                    in_ast->time_base,
                    sample_tb,
                    seg_start_samp,
                    seg_end_samp,
                    &cursor_samp,
                    fifo,
                    enc,
                    out_fmt,
                    out_st,
                    enc_frame,
                    out_pkt,
                    &out_pts_samp,
                    &reached_seg_end,
                    err_buf,
                    err_buf_len
                );
                av_frame_unref(dec_frame);
                if (rc < 0) goto cleanup;

                if (progress_cb && total_cut_samp > 0 && cursor_samp > seg_start_samp) {
                    int64_t seg_prog = cursor_samp - seg_start_samp;
                    int64_t seg_len = seg_end_samp - seg_start_samp;
                    if (seg_prog > seg_len) seg_prog = seg_len;
                    double frac = (double)(done_samp + seg_prog) / (double)total_cut_samp;
                    if (frac > 0.99) frac = 0.99;
                    progress_cb(frac, progress_user_data);
                }
            }
            if (need_rewind) {
                did_rewind = 1;
                checked_first = 0;
                cursor_samp = 0;
                if (av_seek_frame(in_fmt, in_ast_idx, 0, AVSEEK_FLAG_BACKWARD) < 0) {
                    avformat_seek_file(in_fmt, -1, INT64_MIN, 0, INT64_MAX, 0);
                }
                avformat_flush(in_fmt);
                avcodec_flush_buffers(dec);
            }
        }

        if (!reached_seg_end) {
            /* Drain any buffered decoder frames when the segment reaches EOF */
            if (avcodec_send_packet(dec, NULL) >= 0) {
                while (!reached_seg_end && avcodec_receive_frame(dec, dec_frame) == 0) {
                    rc = flac_append_clipped_frame(
                        dec_frame,
                        in_ast->time_base,
                        sample_tb,
                        seg_start_samp,
                        seg_end_samp,
                        &cursor_samp,
                        fifo,
                        enc,
                        out_fmt,
                        out_st,
                        enc_frame,
                        out_pkt,
                        &out_pts_samp,
                        &reached_seg_end,
                        err_buf,
                        err_buf_len
                    );
                    av_frame_unref(dec_frame);
                    if (rc < 0) goto cleanup;
                }
            }
        }

        done_samp += (seg_end_samp - seg_start_samp);
    }

    rc = flac_finish_output(fifo, enc, out_fmt, out_st, enc_frame, out_pkt, &out_pts_samp, err_buf, err_buf_len);
    if (rc < 0) goto cleanup;

    if (progress_cb) {
        progress_cb(1.0, progress_user_data);
    }

cleanup:
    if (enc_frame) av_frame_free(&enc_frame);
    if (dec_frame) av_frame_free(&dec_frame);
    if (out_pkt) av_packet_free(&out_pkt);
    if (in_pkt) av_packet_free(&in_pkt);
    if (fifo) av_audio_fifo_free(fifo);
    if (enc) avcodec_free_context(&enc);
    if (dec) avcodec_free_context(&dec);
    return rc;
}

static int64_t rescale_speed_ts(
    int64_t val,
    AVRational src_tb,
    AVRational dst_tb,
    int32_t speed_num,
    int32_t speed_den,
    enum AVRounding rnd
) {
    if (val == AV_NOPTS_VALUE) return AV_NOPTS_VALUE;
    if (speed_num == speed_den) {
        return av_rescale_q_rnd(val, src_tb, dst_tb, rnd);
    }
    int64_t b = (int64_t)src_tb.num * (int64_t)speed_den;
    int64_t c = (int64_t)src_tb.den * (int64_t)speed_num;
    if (dst_tb.den > 0 && dst_tb.num > 0 && b > 0 && c > 0 &&
        b <= INT64_MAX / (int64_t)dst_tb.den &&
        c <= INT64_MAX / (int64_t)dst_tb.num) {
        return av_rescale_rnd(val, b * (int64_t)dst_tb.den, c * (int64_t)dst_tb.num, rnd);
    }
    AVRational us_tb = {1, AV_TIME_BASE};
    int64_t us = av_rescale_q_rnd(val, src_tb, us_tb, rnd);
    int64_t scaled_us = av_rescale_rnd(us, (int64_t)speed_den, (int64_t)speed_num, rnd);
    return av_rescale_q_rnd(scaled_us, us_tb, dst_tb, rnd);
}

static void build_atempo_chain(int32_t speed_num, int32_t speed_den, char *buf, size_t buf_len) {
    if (!buf || buf_len == 0) return;
    double rem = (double)speed_num / (double)speed_den;
    size_t pos = 0;
    buf[0] = '\0';
    while (rem > 2.0 + 1e-6) {
        int n = snprintf(buf + pos, pos < buf_len ? buf_len - pos : 0, "%satempo=2.0", pos > 0 ? "," : "");
        if (n > 0) pos += (size_t)n;
        rem /= 2.0;
    }
    while (rem < 0.5 - 1e-6) {
        int n = snprintf(buf + pos, pos < buf_len ? buf_len - pos : 0, "%satempo=0.5", pos > 0 ? "," : "");
        if (n > 0) pos += (size_t)n;
        rem /= 0.5;
    }
    if (fabs(rem - 1.0) > 1e-6 || pos == 0) {
        snprintf(buf + pos, pos < buf_len ? buf_len - pos : 0, "%satempo=%.6f", pos > 0 ? "," : "", rem);
    }
}

static int normalize_channel_layout(const AVChannelLayout *in_ch, AVChannelLayout *out_ch) {
    av_channel_layout_uninit(out_ch);
    if (!in_ch || in_ch->nb_channels <= 0) {
        av_channel_layout_default(out_ch, 2);
        return 0;
    }
    if (in_ch->order == AV_CHANNEL_ORDER_UNSPEC) {
        av_channel_layout_default(out_ch, in_ch->nb_channels);
        return 0;
    }
    return av_channel_layout_copy(out_ch, in_ch);
}

static enum AVSampleFormat pick_supported_sample_fmt(
    const AVCodecContext *enc,
    const AVCodec *codec,
    enum AVSampleFormat preferred
) {
    const void *configs = NULL;
    int nb = 0;
    if (avcodec_get_supported_config(enc, codec, AV_CODEC_CONFIG_SAMPLE_FORMAT, 0, &configs, &nb) == 0 &&
        configs && nb > 0) {
        const enum AVSampleFormat *fmts = (const enum AVSampleFormat *)configs;
        for (int i = 0; i < nb; i++) {
            if (fmts[i] == preferred) return preferred;
        }
        return fmts[0];
    }
    return preferred;
}

static int pick_supported_sample_rate(
    const AVCodecContext *enc,
    const AVCodec *codec,
    int preferred
) {
    if (preferred <= 0) preferred = 48000;
    const void *configs = NULL;
    int nb = 0;
    if (avcodec_get_supported_config(enc, codec, AV_CODEC_CONFIG_SAMPLE_RATE, 0, &configs, &nb) == 0 &&
        configs && nb > 0) {
        const int *rates = (const int *)configs;
        int best = rates[0];
        int best_diff = abs(rates[0] - preferred);
        for (int i = 0; i < nb; i++) {
            if (rates[i] == preferred) return preferred;
            int d = abs(rates[i] - preferred);
            if (d < best_diff) {
                best_diff = d;
                best = rates[i];
            }
        }
        return best;
    }
    return preferred;
}

static int pick_supported_channel_layout(
    const AVCodecContext *enc,
    const AVCodec *codec,
    const AVChannelLayout *in_ch,
    AVChannelLayout *out_ch
) {
    AVChannelLayout pref = {0};
    int rc = normalize_channel_layout(in_ch, &pref);
    if (rc < 0) return rc;

    const void *configs = NULL;
    int nb = 0;
    if (avcodec_get_supported_config(enc, codec, AV_CODEC_CONFIG_CHANNEL_LAYOUT, 0, &configs, &nb) == 0 &&
        configs && nb > 0) {
        const AVChannelLayout *layouts = (const AVChannelLayout *)configs;
        const AVChannelLayout *best = NULL;
        int best_score = INT_MAX;
        for (int i = 0; i < nb; i++) {
            if (av_channel_layout_compare(&layouts[i], &pref) == 0) {
                av_channel_layout_uninit(out_ch);
                rc = av_channel_layout_copy(out_ch, &layouts[i]);
                av_channel_layout_uninit(&pref);
                return rc;
            }
            int diff = abs(layouts[i].nb_channels - pref.nb_channels);
            int penalty = (layouts[i].nb_channels > pref.nb_channels) ? 1000 : 0;
            int score = diff + penalty;
            if (!best || score < best_score) {
                best = &layouts[i];
                best_score = score;
            }
        }
        av_channel_layout_uninit(out_ch);
        rc = av_channel_layout_copy(out_ch, best ? best : &layouts[0]);
        av_channel_layout_uninit(&pref);
        return rc;
    }

    if (codec && codec->id == AV_CODEC_ID_AAC && pref.nb_channels > 6) {
        static const AVChannelLayout fallback_5p1 = AV_CHANNEL_LAYOUT_5POINT1;
        av_channel_layout_uninit(&pref);
        av_channel_layout_uninit(out_ch);
        return av_channel_layout_copy(out_ch, &fallback_5p1);
    }

    av_channel_layout_uninit(out_ch);
    rc = av_channel_layout_copy(out_ch, &pref);
    av_channel_layout_uninit(&pref);
    return rc;
}

typedef struct ShearSpeedAudioTrack {
    int in_idx;
    int out_idx;
    AVCodecContext *dec;
    AVCodecContext *enc;
    AVFilterGraph *graph;
    AVFilterContext *src_ctx;
    AVFilterContext *sink_ctx;
    AVFrame *dec_frame;
    AVFrame *trim_frame;
    AVFrame *filt_frame;
    AVPacket *enc_pkt;
    int graph_initialized;
    int graph_in_sr;
    enum AVSampleFormat graph_in_fmt;
    AVChannelLayout graph_in_ch_layout;
    int64_t fed_samples;
    int64_t next_out_pts_samples;
    int64_t seg_start_samples;
    int64_t seg_end_samples;
    int64_t seg_in_cursor_samples;
    int seg_done;
    int anchor_locked;
} ShearSpeedAudioTrack;

static void speed_audio_track_free(ShearSpeedAudioTrack *tr) {
    if (!tr) return;
    av_channel_layout_uninit(&tr->graph_in_ch_layout);
    if (tr->graph) avfilter_graph_free(&tr->graph);
    tr->src_ctx = NULL;
    tr->sink_ctx = NULL;
    if (tr->enc_pkt) av_packet_free(&tr->enc_pkt);
    if (tr->filt_frame) av_frame_free(&tr->filt_frame);
    if (tr->trim_frame) av_frame_free(&tr->trim_frame);
    if (tr->dec_frame) av_frame_free(&tr->dec_frame);
    if (tr->enc) avcodec_free_context(&tr->enc);
    if (tr->dec) avcodec_free_context(&tr->dec);
}

static int speed_audio_track_open(
    ShearSpeedAudioTrack *tr,
    AVFormatContext *in_fmt,
    int in_idx,
    AVFormatContext *out_fmt,
    int64_t override_bitrate,
    int32_t strip_metadata,
    char *err_buf,
    size_t err_buf_len
) {
    memset(tr, 0, sizeof(*tr));
    tr->in_idx = in_idx;
    tr->out_idx = -1;
    tr->graph_in_fmt = AV_SAMPLE_FMT_NONE;

    AVStream *in_st = in_fmt->streams[in_idx];
    const AVCodec *decoder = avcodec_find_decoder(in_st->codecpar->codec_id);
    if (!decoder) {
        set_err(err_buf, err_buf_len, "audio decoder not found for speed export");
        return AVERROR_DECODER_NOT_FOUND;
    }

    tr->dec = avcodec_alloc_context3(decoder);
    if (!tr->dec) return AVERROR(ENOMEM);
    int rc = avcodec_parameters_to_context(tr->dec, in_st->codecpar);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "audio dec parameters", rc);
        return rc;
    }
    rc = avcodec_open2(tr->dec, decoder, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "audio dec open", rc);
        return rc;
    }

    const char *fmt_name = (out_fmt->oformat && out_fmt->oformat->name) ? out_fmt->oformat->name : "";
    enum AVCodecID enc_id = AV_CODEC_ID_AAC;
    enum AVSampleFormat pref_fmt = AV_SAMPLE_FMT_FLTP;
    int64_t target_bps = override_bitrate > 0 ? override_bitrate : 192000;
    if (strcmp(fmt_name, "wav") == 0) {
        enc_id = AV_CODEC_ID_PCM_S16LE;
        pref_fmt = AV_SAMPLE_FMT_S16;
        target_bps = 0;
    } else if (strcmp(fmt_name, "flac") == 0) {
        enc_id = AV_CODEC_ID_FLAC;
        pref_fmt = (tr->dec->sample_fmt == AV_SAMPLE_FMT_S32 || tr->dec->sample_fmt == AV_SAMPLE_FMT_S32P)
                       ? AV_SAMPLE_FMT_S32
                       : AV_SAMPLE_FMT_S16;
        target_bps = 0;
    }

    const AVCodec *encoder = avcodec_find_encoder(enc_id);
    if (!encoder) {
        set_err(err_buf, err_buf_len, "LGPL audio encoder unavailable for target container");
        return AVERROR_ENCODER_NOT_FOUND;
    }

    tr->enc = avcodec_alloc_context3(encoder);
    if (!tr->enc) return AVERROR(ENOMEM);

    int dec_sr = tr->dec->sample_rate > 0 ? tr->dec->sample_rate : 48000;
    tr->enc->sample_rate = pick_supported_sample_rate(tr->enc, encoder, dec_sr);
    tr->enc->sample_fmt = pick_supported_sample_fmt(tr->enc, encoder, pref_fmt);
    rc = pick_supported_channel_layout(tr->enc, encoder, &tr->dec->ch_layout, &tr->enc->ch_layout);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "audio enc channel layout", rc);
        return rc;
    }
    if (target_bps > 0) {
        tr->enc->bit_rate = target_bps;
    }
    tr->enc->time_base.num = 1;
    tr->enc->time_base.den = tr->enc->sample_rate;
    if (out_fmt->oformat && (out_fmt->oformat->flags & AVFMT_GLOBALHEADER)) {
        tr->enc->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
    }

    rc = avcodec_open2(tr->enc, encoder, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "audio enc open", rc);
        return rc;
    }

    AVStream *out_st = avformat_new_stream(out_fmt, NULL);
    if (!out_st) {
        set_err(err_buf, err_buf_len, "audio avformat_new_stream failed");
        return AVERROR(ENOMEM);
    }
    rc = avcodec_parameters_from_context(out_st->codecpar, tr->enc);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "audio avcodec_parameters_from_context", rc);
        return rc;
    }
    out_st->time_base = tr->enc->time_base;
    out_st->disposition = in_st->disposition;
    if (strip_metadata == 0) {
        av_dict_copy(&out_st->metadata, in_st->metadata, 0);
    }

    tr->dec_frame = av_frame_alloc();
    tr->trim_frame = av_frame_alloc();
    tr->filt_frame = av_frame_alloc();
    tr->enc_pkt = av_packet_alloc();
    if (!tr->dec_frame || !tr->trim_frame || !tr->filt_frame || !tr->enc_pkt) {
        return AVERROR(ENOMEM);
    }

    tr->out_idx = out_st->index;
    return SHEAR_OK;
}

static int speed_audio_track_encode_frame(
    ShearSpeedAudioTrack *tr,
    AVFrame *frame,
    AVFormatContext *out_fmt,
    int64_t *last_out_dts,
    char *err_buf,
    size_t err_buf_len
) {
    int rc = avcodec_send_frame(tr->enc, frame);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "audio avcodec_send_frame", rc);
        return rc;
    }
    AVStream *out_st = out_fmt->streams[tr->out_idx];
    while (1) {
        rc = avcodec_receive_packet(tr->enc, tr->enc_pkt);
        if (rc == AVERROR(EAGAIN) || rc == AVERROR_EOF) {
            return SHEAR_OK;
        }
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "audio avcodec_receive_packet", rc);
            return rc;
        }
        av_packet_rescale_ts(tr->enc_pkt, tr->enc->time_base, out_st->time_base);
        if (tr->enc_pkt->pts == AV_NOPTS_VALUE && tr->enc_pkt->dts != AV_NOPTS_VALUE) {
            tr->enc_pkt->pts = tr->enc_pkt->dts;
        }
        if (tr->enc_pkt->dts == AV_NOPTS_VALUE && tr->enc_pkt->pts != AV_NOPTS_VALUE) {
            tr->enc_pkt->dts = tr->enc_pkt->pts;
        }
        if (last_out_dts[tr->out_idx] != AV_NOPTS_VALUE &&
            tr->enc_pkt->dts <= last_out_dts[tr->out_idx]) {
            int64_t bump = (last_out_dts[tr->out_idx] + 1) - tr->enc_pkt->dts;
            tr->enc_pkt->dts += bump;
            if (tr->enc_pkt->pts < tr->enc_pkt->dts) {
                tr->enc_pkt->pts = tr->enc_pkt->dts;
            }
        }
        if (tr->enc_pkt->pts < tr->enc_pkt->dts) {
            tr->enc_pkt->pts = tr->enc_pkt->dts;
        }
        last_out_dts[tr->out_idx] = tr->enc_pkt->dts;
        tr->enc_pkt->stream_index = tr->out_idx;
        tr->enc_pkt->pos = -1;

        rc = av_interleaved_write_frame(out_fmt, tr->enc_pkt);
        av_packet_unref(tr->enc_pkt);
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "audio av_interleaved_write_frame", rc);
            return rc;
        }
    }
}

static int speed_audio_track_drain_sink(
    ShearSpeedAudioTrack *tr,
    AVFormatContext *out_fmt,
    int64_t *last_out_dts,
    char *err_buf,
    size_t err_buf_len
) {
    if (!tr->graph_initialized || !tr->sink_ctx) return SHEAR_OK;
    while (1) {
        int rc = av_buffersink_get_frame(tr->sink_ctx, tr->filt_frame);
        if (rc == AVERROR(EAGAIN) || rc == AVERROR_EOF) {
            return SHEAR_OK;
        }
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "audio av_buffersink_get_frame", rc);
            return rc;
        }
        if (tr->filt_frame->nb_samples > 0) {
            tr->filt_frame->pts = tr->next_out_pts_samples;
            tr->next_out_pts_samples += tr->filt_frame->nb_samples;
            rc = speed_audio_track_encode_frame(
                tr, tr->filt_frame, out_fmt, last_out_dts, err_buf, err_buf_len
            );
            av_frame_unref(tr->filt_frame);
            if (rc < 0) return rc;
        } else {
            av_frame_unref(tr->filt_frame);
        }
    }
}

static int speed_audio_track_init_graph(
    ShearSpeedAudioTrack *tr,
    int in_sr,
    enum AVSampleFormat in_fmt,
    const AVChannelLayout *in_ch,
    int32_t speed_num,
    int32_t speed_den,
    AVFormatContext *out_fmt,
    int64_t *last_out_dts,
    char *err_buf,
    size_t err_buf_len
) {
    AVChannelLayout norm_in = {0};
    int rc = normalize_channel_layout(in_ch, &norm_in);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "audio filter in ch_layout", rc);
        return rc;
    }

    if (tr->graph_initialized &&
        tr->graph_in_sr == in_sr &&
        tr->graph_in_fmt == in_fmt &&
        av_channel_layout_compare(&tr->graph_in_ch_layout, &norm_in) == 0) {
        av_channel_layout_uninit(&norm_in);
        return SHEAR_OK;
    }

    if (tr->graph_initialized) {
        if (tr->src_ctx) {
            av_buffersrc_add_frame_flags(tr->src_ctx, NULL, 0);
        }
        rc = speed_audio_track_drain_sink(tr, out_fmt, last_out_dts, err_buf, err_buf_len);
        avfilter_graph_free(&tr->graph);
        tr->src_ctx = NULL;
        tr->sink_ctx = NULL;
        tr->graph_initialized = 0;
        if (rc < 0) {
            av_channel_layout_uninit(&norm_in);
            return rc;
        }
    }

    tr->graph = avfilter_graph_alloc();
    if (!tr->graph) {
        av_channel_layout_uninit(&norm_in);
        return AVERROR(ENOMEM);
    }

    const AVFilter *abuffer = avfilter_get_by_name("abuffer");
    const AVFilter *abuffersink = avfilter_get_by_name("abuffersink");
    if (!abuffer || !abuffersink) {
        av_channel_layout_uninit(&norm_in);
        set_err(err_buf, err_buf_len, "abuffer or abuffersink filter missing");
        return AVERROR_FILTER_NOT_FOUND;
    }

    char in_ch_str[64];
    char out_ch_str[64];
    av_channel_layout_describe(&norm_in, in_ch_str, sizeof(in_ch_str));
    av_channel_layout_describe(&tr->enc->ch_layout, out_ch_str, sizeof(out_ch_str));

    const char *in_fmt_name = av_get_sample_fmt_name(in_fmt);
    const char *out_fmt_name = av_get_sample_fmt_name(tr->enc->sample_fmt);
    if (!in_fmt_name || !out_fmt_name) {
        av_channel_layout_uninit(&norm_in);
        set_err(err_buf, err_buf_len, "invalid audio sample format name");
        return AVERROR(EINVAL);
    }

    char src_args[256];
    snprintf(
        src_args,
        sizeof(src_args),
        "time_base=1/%d:sample_rate=%d:sample_fmt=%s:channel_layout=%s",
        in_sr,
        in_sr,
        in_fmt_name,
        in_ch_str
    );

    rc = avfilter_graph_create_filter(&tr->src_ctx, abuffer, "in", src_args, NULL, tr->graph);
    if (rc < 0) {
        av_channel_layout_uninit(&norm_in);
        set_av_err(err_buf, err_buf_len, "create abuffer", rc);
        return rc;
    }
    rc = avfilter_graph_create_filter(&tr->sink_ctx, abuffersink, "out", NULL, NULL, tr->graph);
    if (rc < 0) {
        av_channel_layout_uninit(&norm_in);
        set_av_err(err_buf, err_buf_len, "create abuffersink", rc);
        return rc;
    }

    char filter_descr[512];
    if (speed_num != speed_den) {
        char atempo_buf[192];
        build_atempo_chain(speed_num, speed_den, atempo_buf, sizeof(atempo_buf));
        snprintf(
            filter_descr,
            sizeof(filter_descr),
            "%s,aresample=%d,aformat=sample_fmts=%s:sample_rates=%d:channel_layouts=%s",
            atempo_buf,
            tr->enc->sample_rate,
            out_fmt_name,
            tr->enc->sample_rate,
            out_ch_str
        );
    } else {
        snprintf(
            filter_descr,
            sizeof(filter_descr),
            "aresample=%d,aformat=sample_fmts=%s:sample_rates=%d:channel_layouts=%s",
            tr->enc->sample_rate,
            out_fmt_name,
            tr->enc->sample_rate,
            out_ch_str
        );
    }

    AVFilterInOut *outputs = avfilter_inout_alloc();
    AVFilterInOut *inputs = avfilter_inout_alloc();
    if (!outputs || !inputs) {
        avfilter_inout_free(&outputs);
        avfilter_inout_free(&inputs);
        av_channel_layout_uninit(&norm_in);
        return AVERROR(ENOMEM);
    }
    outputs->name = av_strdup("in");
    outputs->filter_ctx = tr->src_ctx;
    outputs->pad_idx = 0;
    outputs->next = NULL;

    inputs->name = av_strdup("out");
    inputs->filter_ctx = tr->sink_ctx;
    inputs->pad_idx = 0;
    inputs->next = NULL;

    rc = avfilter_graph_parse_ptr(tr->graph, filter_descr, &inputs, &outputs, NULL);
    avfilter_inout_free(&inputs);
    avfilter_inout_free(&outputs);
    if (rc < 0) {
        av_channel_layout_uninit(&norm_in);
        set_av_err(err_buf, err_buf_len, "parse audio filtergraph", rc);
        return rc;
    }

    rc = avfilter_graph_config(tr->graph, NULL);
    if (rc < 0) {
        av_channel_layout_uninit(&norm_in);
        set_av_err(err_buf, err_buf_len, "config audio filtergraph", rc);
        return rc;
    }

    if (tr->enc->frame_size > 0) {
        av_buffersink_set_frame_size(tr->sink_ctx, (unsigned)tr->enc->frame_size);
    }

    av_channel_layout_uninit(&tr->graph_in_ch_layout);
    rc = av_channel_layout_copy(&tr->graph_in_ch_layout, &norm_in);
    av_channel_layout_uninit(&norm_in);
    if (rc < 0) return rc;

    tr->graph_in_sr = in_sr;
    tr->graph_in_fmt = in_fmt;
    tr->graph_initialized = 1;
    tr->fed_samples = 0;
    return SHEAR_OK;
}

static int speed_audio_track_push_decoded(
    ShearSpeedAudioTrack *tr,
    AVFrame *dec_frame,
    AVRational in_tb,
    int32_t speed_num,
    int32_t speed_den,
    AVFormatContext *out_fmt,
    int64_t *last_out_dts,
    char *err_buf,
    size_t err_buf_len
) {
    if (tr->seg_done) return SHEAR_OK;

    int in_sr = dec_frame->sample_rate > 0
                    ? dec_frame->sample_rate
                    : (tr->dec->sample_rate > 0 ? tr->dec->sample_rate : 48000);
    AVRational dec_tb = {1, in_sr};

    int64_t raw_pts = (dec_frame->best_effort_timestamp != AV_NOPTS_VALUE)
                          ? dec_frame->best_effort_timestamp
                          : dec_frame->pts;
    int64_t f_start = (raw_pts != AV_NOPTS_VALUE)
                          ? av_rescale_q(raw_pts, in_tb, dec_tb)
                          : tr->seg_in_cursor_samples;
    int64_t f_end = f_start + dec_frame->nb_samples;
    tr->seg_in_cursor_samples = f_end;

    if (f_end <= tr->seg_start_samples) {
        return SHEAR_OK;
    }
    if (f_start >= tr->seg_end_samples) {
        tr->seg_done = 1;
        return SHEAR_OK;
    }

    int clip_start = (f_start < tr->seg_start_samples) ? (int)(tr->seg_start_samples - f_start) : 0;
    int clip_end = (f_end > tr->seg_end_samples) ? (int)(tr->seg_end_samples - f_start) : dec_frame->nb_samples;
    int keep_n = clip_end - clip_start;
    if (keep_n > 0) {
        tr->anchor_locked = 1;
        int rc = speed_audio_track_init_graph(
            tr,
            in_sr,
            (enum AVSampleFormat)dec_frame->format,
            &dec_frame->ch_layout,
            speed_num,
            speed_den,
            out_fmt,
            last_out_dts,
            err_buf,
            err_buf_len
        );
        if (rc < 0) return rc;

        AVFrame *to_push = dec_frame;
        if (clip_start > 0 || keep_n < dec_frame->nb_samples ||
            dec_frame->ch_layout.order == AV_CHANNEL_ORDER_UNSPEC ||
            dec_frame->sample_rate != in_sr) {
            av_frame_unref(tr->trim_frame);
            tr->trim_frame->format = dec_frame->format;
            tr->trim_frame->sample_rate = in_sr;
            tr->trim_frame->nb_samples = keep_n;
            rc = normalize_channel_layout(&dec_frame->ch_layout, &tr->trim_frame->ch_layout);
            if (rc < 0) {
                set_av_err(err_buf, err_buf_len, "audio trim ch_layout", rc);
                return rc;
            }
            rc = av_frame_get_buffer(tr->trim_frame, 0);
            if (rc < 0) {
                set_av_err(err_buf, err_buf_len, "audio trim buffer", rc);
                return rc;
            }
            av_samples_copy(
                tr->trim_frame->extended_data,
                dec_frame->extended_data,
                0,
                clip_start,
                keep_n,
                tr->trim_frame->ch_layout.nb_channels,
                (enum AVSampleFormat)dec_frame->format
            );
            to_push = tr->trim_frame;
        }
        to_push->pts = tr->fed_samples;
        tr->fed_samples += keep_n;

        rc = av_buffersrc_add_frame_flags(tr->src_ctx, to_push, AV_BUFFERSRC_FLAG_KEEP_REF);
        if (to_push == tr->trim_frame) {
            av_frame_unref(tr->trim_frame);
        }
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "audio av_buffersrc_add_frame_flags", rc);
            return rc;
        }

        rc = speed_audio_track_drain_sink(tr, out_fmt, last_out_dts, err_buf, err_buf_len);
        if (rc < 0) return rc;
    }

    if (f_end >= tr->seg_end_samples) {
        tr->seg_done = 1;
    }
    return SHEAR_OK;
}

static int speed_audio_track_feed_packet(
    ShearSpeedAudioTrack *tr,
    const AVPacket *pkt,
    AVRational in_tb,
    int32_t speed_num,
    int32_t speed_den,
    AVFormatContext *out_fmt,
    int64_t *last_out_dts,
    char *err_buf,
    size_t err_buf_len
) {
    if (tr->seg_done) return SHEAR_OK;
    int rc = avcodec_send_packet(tr->dec, pkt);
    if (rc < 0 && rc != AVERROR(EAGAIN) && rc != AVERROR_EOF) {
        set_av_err(err_buf, err_buf_len, "audio avcodec_send_packet", rc);
        return rc;
    }
    while (!tr->seg_done) {
        rc = avcodec_receive_frame(tr->dec, tr->dec_frame);
        if (rc == AVERROR(EAGAIN) || rc == AVERROR_EOF) {
            return SHEAR_OK;
        }
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "audio avcodec_receive_frame", rc);
            return rc;
        }
        rc = speed_audio_track_push_decoded(
            tr, tr->dec_frame, in_tb, speed_num, speed_den, out_fmt, last_out_dts, err_buf, err_buf_len
        );
        av_frame_unref(tr->dec_frame);
        if (rc < 0) return rc;
    }
    return SHEAR_OK;
}

static int speed_audio_track_flush_segment_decoder(
    ShearSpeedAudioTrack *tr,
    AVRational in_tb,
    int32_t speed_num,
    int32_t speed_den,
    AVFormatContext *out_fmt,
    int64_t *last_out_dts,
    char *err_buf,
    size_t err_buf_len
) {
    if (tr->seg_done) return SHEAR_OK;
    if (avcodec_send_packet(tr->dec, NULL) >= 0) {
        while (!tr->seg_done) {
            int rc = avcodec_receive_frame(tr->dec, tr->dec_frame);
            if (rc == AVERROR(EAGAIN) || rc == AVERROR_EOF) {
                break;
            }
            if (rc < 0) {
                set_av_err(err_buf, err_buf_len, "audio flush receive_frame", rc);
                return rc;
            }
            rc = speed_audio_track_push_decoded(
                tr, tr->dec_frame, in_tb, speed_num, speed_den, out_fmt, last_out_dts, err_buf, err_buf_len
            );
            av_frame_unref(tr->dec_frame);
            if (rc < 0) return rc;
        }
    }
    avcodec_flush_buffers(tr->dec);
    return SHEAR_OK;
}

static int speed_audio_track_finish(
    ShearSpeedAudioTrack *tr,
    AVFormatContext *out_fmt,
    int64_t *last_out_dts,
    char *err_buf,
    size_t err_buf_len
) {
    if (tr->graph_initialized && tr->src_ctx) {
        int rc = av_buffersrc_add_frame_flags(tr->src_ctx, NULL, 0);
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "audio filtergraph EOF", rc);
            return rc;
        }
        rc = speed_audio_track_drain_sink(tr, out_fmt, last_out_dts, err_buf, err_buf_len);
        if (rc < 0) return rc;
    }
    int rc = speed_audio_track_encode_frame(tr, NULL, out_fmt, last_out_dts, err_buf, err_buf_len);
    if (rc < 0) return rc;

    if (out_fmt->oformat && out_fmt->oformat->name &&
        strcmp(out_fmt->oformat->name, "flac") == 0 &&
        tr->enc->extradata && tr->enc->extradata_size >= 34) {
        avcodec_parameters_from_context(out_fmt->streams[tr->out_idx]->codecpar, tr->enc);
    }
    return SHEAR_OK;
}

static int remux_rescale_and_write_packet(
    AVFormatContext *out_fmt,
    AVStream *in_st,
    AVStream *out_st,
    AVPacket *pkt,
    int64_t pkt_pts,
    int64_t pkt_dts,
    int64_t video_anchor_pts,
    int64_t stitched_offset_v,
    AVRational v_tb,
    int32_t speed_num,
    int32_t speed_den,
    int video_enabled,
    size_t seg_idx,
    int64_t *last_out_dts,
    char *err_buf,
    size_t err_buf_len
) {
    int out_idx = out_st->index;
    int64_t anchor_in_st = av_rescale_q(video_anchor_pts, v_tb, in_st->time_base);
    int64_t offset_in_st = av_rescale_q(stitched_offset_v, v_tb, in_st->time_base);

    int64_t new_pts_in = (pkt_pts - anchor_in_st) + offset_in_st;
    int64_t out_pts = rescale_speed_ts(
        new_pts_in,
        in_st->time_base,
        out_st->time_base,
        speed_num,
        speed_den,
        (enum AVRounding)(AV_ROUND_NEAR_INF | AV_ROUND_PASS_MINMAX)
    );
    int64_t out_dur = rescale_speed_ts(
        pkt->duration,
        in_st->time_base,
        out_st->time_base,
        speed_num,
        speed_den,
        AV_ROUND_NEAR_INF
    );
    if (pkt->duration > 0 && out_dur <= 0) {
        out_dur = 1;
    }

    int has_in_dts = (pkt_dts != AV_NOPTS_VALUE);
    int64_t out_dts = AV_NOPTS_VALUE;
    if (has_in_dts) {
        int64_t new_dts_in = (pkt_dts - anchor_in_st) + offset_in_st;
        out_dts = rescale_speed_ts(
            new_dts_in,
            in_st->time_base,
            out_st->time_base,
            speed_num,
            speed_den,
            (enum AVRounding)(AV_ROUND_NEAR_INF | AV_ROUND_PASS_MINMAX)
        );

        if (!video_enabled && seg_idx == 0 && last_out_dts[out_idx] == AV_NOPTS_VALUE && out_dts < 0) {
            out_pts -= out_dts;
            out_dts = 0;
        }

        if (last_out_dts[out_idx] != AV_NOPTS_VALUE && out_dts <= last_out_dts[out_idx]) {
            int64_t bump = (last_out_dts[out_idx] + 1) - out_dts;
            out_dts += bump;
            if (out_pts < out_dts) {
                out_pts = out_dts;
            }
        }
        if (out_pts < out_dts) {
            out_pts = out_dts;
        }
        last_out_dts[out_idx] = out_dts;
    } else if (last_out_dts[out_idx] != AV_NOPTS_VALUE) {
        out_dts = last_out_dts[out_idx] + 1;
        if (out_pts < out_dts) {
            out_pts = out_dts;
        }
        last_out_dts[out_idx] = out_dts;
    }

    pkt->stream_index = out_idx;
    pkt->pts = out_pts;
    pkt->dts = out_dts;
    pkt->duration = out_dur;
    pkt->pos = -1;

    int rc = av_interleaved_write_frame(out_fmt, pkt);
    av_packet_unref(pkt);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "av_interleaved_write_frame", rc);
    }
    return rc;
}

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
) {
    if (!src_path_utf8 || !dst_path_utf8 || !segments || segment_count == 0 || !enabled_streams || enabled_stream_count == 0) {
        set_err(err_buf, err_buf_len, "invalid arguments to shear_remux_segments_ex");
        return SHEAR_ERR_INVALID_ARG;
    }

    if (speed_num <= 0 || speed_den <= 0) {
        set_err(err_buf, err_buf_len, "speed_num and speed_den must be positive");
        return SHEAR_ERR_INVALID_ARG;
    }

    int32_t norm_rot_cw = ((rotation_cw_deg % 360) + 360) % 360;
    if (norm_rot_cw != 0 && norm_rot_cw != 90 && norm_rot_cw != 180 && norm_rot_cw != 270) {
        set_err(err_buf, err_buf_len, "rotation_cw_deg must be a multiple of 90");
        return SHEAR_ERR_INVALID_ARG;
    }

    int speed_changed = (speed_num != speed_den);
    int drop_audio = (mute_audio != 0);

    av_log_set_level(AV_LOG_ERROR);

    AVFormatContext *in_fmt = NULL;
    AVFormatContext *out_fmt = NULL;
    int *in_to_out = NULL;
    int64_t *last_out_dts = NULL;
    int64_t *audio_drift_ticks = NULL;
    int64_t *audio_emitted_ticks = NULL;
    uint8_t *audio_done = NULL;
    ShearSpeedAudioTrack *speed_audio_tracks = NULL;
    size_t nb_speed_audio = 0;
    ShearSpeedAudioTrack **audio_track_by_in = NULL;
    AVPacket *pkt = NULL;
    AVPacket *pending_cra_pkt = NULL;
    int rc = SHEAR_OK;

    rc = avformat_open_input(&in_fmt, src_path_utf8, NULL, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "open source", rc);
        goto cleanup;
    }
    rc = avformat_find_stream_info(in_fmt, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "find stream info", rc);
        goto cleanup;
    }

    int v_idx = find_primary_video_stream(in_fmt);
    int ref_idx = v_idx;
    int has_primary_video = (v_idx >= 0);
    if (ref_idx < 0) {
        ref_idx = av_find_best_stream(in_fmt, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0);
    }
    if (ref_idx < 0) {
        set_err(err_buf, err_buf_len, "no video or audio stream in source");
        rc = SHEAR_ERR_NO_VIDEO;
        goto cleanup;
    }
    AVStream *in_ref = in_fmt->streams[ref_idx];
    AVRational v_tb = in_ref->time_base;

    rc = avformat_alloc_output_context2(&out_fmt, NULL, NULL, dst_path_utf8);
    if (rc < 0 || !out_fmt) {
        set_av_err(err_buf, err_buf_len, "alloc output context", rc);
        goto cleanup;
    }

    if (!speed_changed && !drop_audio &&
        out_fmt->oformat && out_fmt->oformat->name && strcmp(out_fmt->oformat->name, "flac") == 0) {
        int flac_audio_idx = -1;
        int valid_enabled = 0;
        for (unsigned int i = 0; i < in_fmt->nb_streams; i++) {
            if (!stream_is_enabled(i, enabled_streams, enabled_stream_count)) continue;
            valid_enabled++;
            if (in_fmt->streams[i]->codecpar->codec_type == AVMEDIA_TYPE_AUDIO) {
                flac_audio_idx = (int)i;
            }
        }
        if (valid_enabled == 1 && flac_audio_idx >= 0 && avcodec_find_encoder(AV_CODEC_ID_FLAC)) {
            rc = remux_lossless_flac(
                in_fmt,
                out_fmt,
                flac_audio_idx,
                v_tb,
                dst_path_utf8,
                segments,
                segment_count,
                strip_metadata,
                cancel_flag,
                progress_cb,
                progress_user_data,
                err_buf,
                err_buf_len
            );
            goto cleanup;
        }
    }

    if (strip_metadata != 0) {
        out_fmt->flags |= AVFMT_FLAG_BITEXACT;
    } else {
        av_dict_copy(&out_fmt->metadata, in_fmt->metadata, 0);
    }

    in_to_out = (int *)malloc(in_fmt->nb_streams * sizeof(int));
    audio_track_by_in = (ShearSpeedAudioTrack **)calloc(in_fmt->nb_streams, sizeof(ShearSpeedAudioTrack *));
    if (!in_to_out || !audio_track_by_in) {
        rc = AVERROR(ENOMEM);
        goto cleanup;
    }
    for (unsigned int i = 0; i < in_fmt->nb_streams; i++) {
        in_to_out[i] = -1;
    }

    if (speed_changed && !drop_audio) {
        size_t max_audio = 0;
        for (unsigned int i = 0; i < in_fmt->nb_streams; i++) {
            if (stream_is_enabled(i, enabled_streams, enabled_stream_count) &&
                in_fmt->streams[i]->codecpar->codec_type == AVMEDIA_TYPE_AUDIO) {
                max_audio++;
            }
        }
        if (max_audio > 0) {
            speed_audio_tracks = (ShearSpeedAudioTrack *)calloc(max_audio, sizeof(ShearSpeedAudioTrack));
            if (!speed_audio_tracks) {
                rc = AVERROR(ENOMEM);
                goto cleanup;
            }
        }
    }

    for (unsigned int i = 0; i < in_fmt->nb_streams; i++) {
        if (!stream_is_enabled(i, enabled_streams, enabled_stream_count)) {
            in_fmt->streams[i]->discard = AVDISCARD_ALL;
            continue;
        }
        AVStream *in_st = in_fmt->streams[i];
        if (drop_audio && in_st->codecpar->codec_type == AVMEDIA_TYPE_AUDIO) {
            in_st->discard = AVDISCARD_ALL;
            continue;
        }

        if (speed_changed && !drop_audio && in_st->codecpar->codec_type == AVMEDIA_TYPE_AUDIO) {
            ShearSpeedAudioTrack *tr = &speed_audio_tracks[nb_speed_audio];
            rc = speed_audio_track_open(
                tr, in_fmt, (int)i, out_fmt, 0, strip_metadata, err_buf, err_buf_len
            );
            if (rc < 0) {
                speed_audio_track_free(tr);
                goto cleanup;
            }
            nb_speed_audio++;
            in_to_out[i] = tr->out_idx;
            audio_track_by_in[i] = tr;
            continue;
        }

        AVStream *out_st = avformat_new_stream(out_fmt, NULL);
        if (!out_st) {
            set_err(err_buf, err_buf_len, "avformat_new_stream failed");
            rc = AVERROR(ENOMEM);
            goto cleanup;
        }
        rc = avcodec_parameters_copy(out_st->codecpar, in_st->codecpar);
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "avcodec_parameters_copy", rc);
            goto cleanup;
        }

        /* Keep GoPro/DJI telemetry tags; clear incompatible codec tags across containers. */
        int keep_tag = is_allowlisted_telemetry(in_st);
        if (!keep_tag) {
            if (out_fmt->oformat->codec_tag) {
                enum AVCodecID tag_id = av_codec_get_id(out_fmt->oformat->codec_tag, in_st->codecpar->codec_tag);
                if (tag_id == AV_CODEC_ID_NONE || tag_id != out_st->codecpar->codec_id) {
                    out_st->codecpar->codec_tag = 0;
                }
            } else {
                out_st->codecpar->codec_tag = 0;
            }
        }

        if (speed_changed &&
            in_st->codecpar->codec_type == AVMEDIA_TYPE_VIDEO &&
            (in_st->disposition & AV_DISPOSITION_ATTACHED_PIC) == 0) {
            AVRational hi_tb = {1, 90000};
            out_st->time_base = hi_tb;
        } else {
            out_st->time_base = in_st->time_base;
        }
        out_st->disposition = in_st->disposition;
        out_st->sample_aspect_ratio = in_st->sample_aspect_ratio;
        if (out_st->sample_aspect_ratio.num > 0 && out_st->sample_aspect_ratio.den > 0) {
            out_st->codecpar->sample_aspect_ratio = out_st->sample_aspect_ratio;
        }
        out_st->avg_frame_rate = in_st->avg_frame_rate;
        out_st->r_frame_rate = in_st->r_frame_rate;
        if (speed_changed &&
            in_st->codecpar->codec_type == AVMEDIA_TYPE_VIDEO &&
            (in_st->disposition & AV_DISPOSITION_ATTACHED_PIC) == 0) {
            if (in_st->avg_frame_rate.num > 0 && in_st->avg_frame_rate.den > 0) {
                av_reduce(
                    &out_st->avg_frame_rate.num,
                    &out_st->avg_frame_rate.den,
                    (int64_t)in_st->avg_frame_rate.num * (int64_t)speed_num,
                    (int64_t)in_st->avg_frame_rate.den * (int64_t)speed_den,
                    1000000
                );
            }
            if (in_st->r_frame_rate.num > 0 && in_st->r_frame_rate.den > 0) {
                av_reduce(
                    &out_st->r_frame_rate.num,
                    &out_st->r_frame_rate.den,
                    (int64_t)in_st->r_frame_rate.num * (int64_t)speed_num,
                    (int64_t)in_st->r_frame_rate.den * (int64_t)speed_den,
                    1000000
                );
            }
        }
        if (strip_metadata == 0) {
            av_dict_copy(&out_st->metadata, in_st->metadata, 0);
        }

        /* Lossless display-matrix rotation (composes M_out = M_src * R_cw, preserving reflections). */
        if (in_st->codecpar->codec_type == AVMEDIA_TYPE_VIDEO &&
            (in_st->disposition & AV_DISPOSITION_ATTACHED_PIC) == 0) {
            if (norm_rot_cw != 0) {
                int32_t src_mat[9];
                int32_t rot_mat[9];
                int32_t out_mat[9];
                read_source_display_matrix(in_st, src_mat);
                /* av_display_rotation_set builds a clockwise rotation matrix in row-vector convention. */
                av_display_rotation_set(rot_mat, (double)norm_rot_cw);
                multiply_display_matrix(src_mat, rot_mat, out_mat);
                out_mat[6] = 0;
                out_mat[7] = 0;
                if (out_st->codecpar->nb_coded_side_data > 0) {
                    av_packet_side_data_remove(
                        out_st->codecpar->coded_side_data,
                        &out_st->codecpar->nb_coded_side_data,
                        AV_PKT_DATA_DISPLAYMATRIX
                    );
                }
                av_dict_set(&out_st->metadata, "rotate", NULL, 0);
                if (!is_identity_display_matrix(out_mat)) {
                    AVPacketSideData *sd = av_packet_side_data_new(
                        &out_st->codecpar->coded_side_data,
                        &out_st->codecpar->nb_coded_side_data,
                        AV_PKT_DATA_DISPLAYMATRIX,
                        sizeof(int32_t) * 9,
                        0
                    );
                    if (!sd || !sd->data) {
                        set_err(err_buf, err_buf_len, "failed to allocate display matrix side data");
                        rc = AVERROR(ENOMEM);
                        goto cleanup;
                    }
                    memcpy(sd->data, out_mat, sizeof(out_mat));
                }
            } else if (strip_metadata != 0) {
                const AVPacketSideData *existing = av_packet_side_data_get(
                    out_st->codecpar->coded_side_data,
                    out_st->codecpar->nb_coded_side_data,
                    AV_PKT_DATA_DISPLAYMATRIX
                );
                int32_t src_mat[9];
                if (!existing && read_source_display_matrix(in_st, src_mat) && !is_identity_display_matrix(src_mat)) {
                    AVPacketSideData *sd = av_packet_side_data_new(
                        &out_st->codecpar->coded_side_data,
                        &out_st->codecpar->nb_coded_side_data,
                        AV_PKT_DATA_DISPLAYMATRIX,
                        sizeof(int32_t) * 9,
                        0
                    );
                    if (sd && sd->data) {
                        memcpy(sd->data, src_mat, sizeof(src_mat));
                    }
                }
            }
        }

        in_to_out[i] = out_st->index;
    }

    if (out_fmt->nb_streams == 0) {
        set_err(err_buf, err_buf_len, "no valid enabled streams mapped");
        rc = SHEAR_ERR_INVALID_ARG;
        goto cleanup;
    }

    if (strip_metadata == 0 && in_fmt->nb_chapters > 0) {
        int64_t out_offset_v = 0;
        AVChapter **chapters = NULL;
        unsigned int nb_ch = 0;
        AVRational us_tb = {1, AV_TIME_BASE};
        for (size_t s = 0; s < segment_count; s++) {
            int64_t seg_start = segments[s].start_pts;
            int64_t seg_end = segments[s].end_pts;
            for (unsigned int c = 0; c < in_fmt->nb_chapters; c++) {
                AVChapter *ic = in_fmt->chapters[c];
                int64_t cs = av_rescale_q(ic->start, ic->time_base, v_tb);
                int64_t ce = av_rescale_q(ic->end, ic->time_base, v_tb);
                if (ce <= seg_start || cs >= seg_end) continue;
                int64_t clipped_s = cs < seg_start ? seg_start : cs;
                int64_t clipped_e = ce > seg_end ? seg_end : ce;
                AVChapter *oc = (AVChapter *)av_mallocz(sizeof(AVChapter));
                if (!oc) continue;
                oc->id = (int64_t)nb_ch + 1;
                if (speed_changed) {
                    oc->time_base = us_tb;
                    oc->start = rescale_speed_ts(
                        out_offset_v + (clipped_s - seg_start),
                        v_tb,
                        us_tb,
                        speed_num,
                        speed_den,
                        AV_ROUND_NEAR_INF
                    );
                    oc->end = rescale_speed_ts(
                        out_offset_v + (clipped_e - seg_start),
                        v_tb,
                        us_tb,
                        speed_num,
                        speed_den,
                        AV_ROUND_NEAR_INF
                    );
                } else {
                    oc->time_base = v_tb;
                    oc->start = out_offset_v + (clipped_s - seg_start);
                    oc->end = out_offset_v + (clipped_e - seg_start);
                }
                av_dict_copy(&oc->metadata, ic->metadata, 0);
                AVChapter **grown = (AVChapter **)av_realloc_array(chapters, nb_ch + 1, sizeof(AVChapter *));
                if (!grown) {
                    av_dict_free(&oc->metadata);
                    av_free(oc);
                    continue;
                }
                chapters = grown;
                chapters[nb_ch++] = oc;
            }
            out_offset_v += (seg_end - seg_start);
        }
        out_fmt->chapters = chapters;
        out_fmt->nb_chapters = nb_ch;
    }

    if (!(out_fmt->oformat->flags & AVFMT_NOFILE)) {
        rc = avio_open(&out_fmt->pb, dst_path_utf8, AVIO_FLAG_WRITE);
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "avio_open destination", rc);
            goto cleanup;
        }
    }

    AVDictionary *mux_opts = NULL;
    if (out_fmt->oformat->name &&
        (strstr(out_fmt->oformat->name, "mp4") ||
         strstr(out_fmt->oformat->name, "mov") ||
         strstr(out_fmt->oformat->name, "ipod"))) {
        av_dict_set(&mux_opts, "movflags", "+faststart", 0);
    }

    rc = avformat_write_header(out_fmt, &mux_opts);
    av_dict_free(&mux_opts);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "avformat_write_header", rc);
        goto cleanup;
    }

    last_out_dts = (int64_t *)malloc(out_fmt->nb_streams * sizeof(int64_t));
    audio_drift_ticks = (int64_t *)calloc(out_fmt->nb_streams, sizeof(int64_t));
    audio_emitted_ticks = (int64_t *)calloc(out_fmt->nb_streams, sizeof(int64_t));
    audio_done = (uint8_t *)calloc(out_fmt->nb_streams, sizeof(uint8_t));
    if (!last_out_dts || !audio_drift_ticks || !audio_emitted_ticks || !audio_done) {
        rc = AVERROR(ENOMEM);
        goto cleanup;
    }
    for (unsigned int i = 0; i < out_fmt->nb_streams; i++) {
        last_out_dts[i] = AV_NOPTS_VALUE;
    }

    pkt = av_packet_alloc();
    pending_cra_pkt = av_packet_alloc();
    if (!pkt || !pending_cra_pkt) {
        rc = AVERROR(ENOMEM);
        goto cleanup;
    }

    int video_enabled = (has_primary_video && in_to_out[v_idx] >= 0);
    uint64_t video_packets_written = 0;
    int enabled_audio_streams = 0;
    int primary_audio_in = -1;
    for (unsigned int i = 0; i < in_fmt->nb_streams; i++) {
        if (in_to_out[i] >= 0 && in_fmt->streams[i]->codecpar->codec_type == AVMEDIA_TYPE_AUDIO) {
            if (primary_audio_in < 0) primary_audio_in = (int)i;
            enabled_audio_streams++;
        }
    }

    int64_t total_cut_ticks = 0;
    for (size_t s = 0; s < segment_count; s++) {
        if (segments[s].end_pts > segments[s].start_pts) {
            total_cut_ticks += (segments[s].end_pts - segments[s].start_pts);
        }
    }

    AVRational sec_tb = {1, 1};
    AVRational ms_tb = {1, 1000};
    int64_t two_sec_v = av_rescale_q(2, sec_tb, v_tb);
    int64_t half_sec_v = av_rescale_q(500, ms_tb, v_tb);
    int64_t stitched_offset_v = 0;
    int64_t done_ticks = 0;

    for (size_t s = 0; s < segment_count; s++) {
        int64_t seg_start_v = segments[s].start_pts;
        int64_t seg_end_v = segments[s].end_pts;
        if (seg_end_v <= seg_start_v) continue;

        int64_t seek_target = seg_start_v;
        int did_audio_rewind = 0;
        if (video_enabled) {
            rc = seek_video_segment_safe(in_fmt, v_idx, seek_target, v_tb, NULL);
        } else {
            rc = av_seek_frame(in_fmt, ref_idx, seek_target, AVSEEK_FLAG_BACKWARD);
            if (rc < 0 && primary_audio_in >= 0) {
                int64_t a_target = av_rescale_q(seek_target, v_tb, in_fmt->streams[primary_audio_in]->time_base);
                rc = av_seek_frame(in_fmt, primary_audio_in, a_target, AVSEEK_FLAG_BACKWARD);
                if (rc < 0) {
                    rc = av_seek_frame(in_fmt, primary_audio_in, 0, AVSEEK_FLAG_BACKWARD);
                    did_audio_rewind = 1;
                }
            }
            if (rc < 0) {
                rc = seek_to_stream_start(in_fmt, ref_idx);
                did_audio_rewind = 1;
            } else {
                avformat_flush(in_fmt);
            }
        }
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "av_seek_frame segment", rc);
            goto cleanup;
        }

        for (size_t a = 0; a < nb_speed_audio; a++) {
            ShearSpeedAudioTrack *tr = &speed_audio_tracks[a];
            avcodec_flush_buffers(tr->dec);
            int dec_sr = tr->dec->sample_rate > 0 ? tr->dec->sample_rate : 48000;
            AVRational dec_tb = {1, dec_sr};
            tr->seg_start_samples = av_rescale_q(seg_start_v, v_tb, dec_tb);
            tr->seg_end_samples = av_rescale_q(seg_end_v, v_tb, dec_tb);
            tr->seg_in_cursor_samples = tr->seg_start_samples;
            tr->seg_done = (tr->seg_end_samples <= tr->seg_start_samples) ? 1 : 0;
            tr->anchor_locked = 0;
        }

        int video_started = 0;
        int video_finished = 0;
        int pending_cra_active = 0;
        int pending_cra_flushed = 0;
        int64_t pending_cra_pts = AV_NOPTS_VALUE;
        int64_t pending_cra_dts = AV_NOPTS_VALUE;
        int64_t pending_cra_end_pts = AV_NOPTS_VALUE;
        int64_t cra_boundary_tol = av_rescale_q(5, ms_tb, v_tb);
        av_packet_unref(pending_cra_pkt);
        int audio_done_count = 0;
        for (size_t a = 0; a < nb_speed_audio; a++) {
            if (speed_audio_tracks[a].seg_done) audio_done_count++;
        }
        int checked_audio_seek = 0;
        int64_t video_anchor_pts = seg_start_v;
        memset(audio_emitted_ticks, 0, out_fmt->nb_streams * sizeof(int64_t));
        memset(audio_done, 0, out_fmt->nb_streams * sizeof(uint8_t));

        while (av_read_frame(in_fmt, pkt) >= 0) {
            if (is_cancelled(cancel_flag)) {
                av_packet_unref(pkt);
                set_err(err_buf, err_buf_len, "export cancelled");
                rc = SHEAR_ERR_CANCELLED;
                goto cleanup;
            }

            int in_idx = pkt->stream_index;
            if (in_idx < 0 || (unsigned int)in_idx >= in_fmt->nb_streams || in_to_out[in_idx] < 0) {
                av_packet_unref(pkt);
                continue;
            }

            int out_idx = in_to_out[in_idx];
            AVStream *in_st = in_fmt->streams[in_idx];
            AVStream *out_st = out_fmt->streams[out_idx];

            int64_t pkt_pts = (pkt->pts != AV_NOPTS_VALUE) ? pkt->pts : pkt->dts;
            int64_t pkt_dts = (pkt->dts != AV_NOPTS_VALUE)
                                  ? pkt->dts
                                  : ((in_st->codecpar->codec_type == AVMEDIA_TYPE_VIDEO) ? AV_NOPTS_VALUE : pkt_pts);
            if (pkt_pts == AV_NOPTS_VALUE) {
                av_packet_unref(pkt);
                continue;
            }

            /* Guard against audio-only demuxer seek overshoot on formats without seek tables. */
            if (!video_enabled && !checked_audio_seek && in_idx == primary_audio_in) {
                checked_audio_seek = 1;
                if (!did_audio_rewind) {
                    int64_t seg_start_a = av_rescale_q(seg_start_v, v_tb, in_st->time_base);
                    AVRational quarter_sec_tb = {1, 4};
                    int64_t overshoot_tol = av_rescale_q(1, quarter_sec_tb, in_st->time_base);
                    if (pkt_pts > seg_start_a + overshoot_tol && seg_start_a > 0) {
                        av_packet_unref(pkt);
                        did_audio_rewind = 1;
                        checked_audio_seek = 0;
                        if (av_seek_frame(in_fmt, primary_audio_in, 0, AVSEEK_FLAG_BACKWARD) < 0) {
                            avformat_seek_file(in_fmt, -1, INT64_MIN, 0, INT64_MAX, 0);
                        }
                        avformat_flush(in_fmt);
                        for (size_t a = 0; a < nb_speed_audio; a++) {
                            avcodec_flush_buffers(speed_audio_tracks[a].dec);
                        }
                        continue;
                    }
                }
            }

            int64_t pkt_v_pts = av_rescale_q(pkt_pts, in_st->time_base, v_tb);

            if (audio_track_by_in[in_idx] != NULL) {
                ShearSpeedAudioTrack *tr = audio_track_by_in[in_idx];
                if (tr->seg_done) {
                    av_packet_unref(pkt);
                    if (video_finished && audio_done_count >= (int)nb_speed_audio) {
                        break;
                    }
                    continue;
                }
                if (video_enabled && !video_started && pkt_v_pts < seg_start_v - half_sec_v) {
                    av_packet_unref(pkt);
                    continue;
                }
                int was_done = tr->seg_done;
                rc = speed_audio_track_feed_packet(
                    tr,
                    pkt,
                    in_st->time_base,
                    speed_num,
                    speed_den,
                    out_fmt,
                    last_out_dts,
                    err_buf,
                    err_buf_len
                );
                av_packet_unref(pkt);
                if (rc < 0) goto cleanup;

                if (!was_done && tr->seg_done) {
                    audio_done_count++;
                }
                if (progress_cb && !video_enabled && in_idx == primary_audio_in && total_cut_ticks > 0) {
                    int64_t seg_prog = pkt_v_pts - video_anchor_pts;
                    if (seg_prog < 0) seg_prog = 0;
                    double frac = (double)(done_ticks + seg_prog) / (double)total_cut_ticks;
                    if (frac > 0.99) frac = 0.99;
                    progress_cb(frac, progress_user_data);
                }
                if ((video_finished && audio_done_count >= (int)nb_speed_audio) ||
                    (!video_enabled && audio_done_count >= (int)nb_speed_audio) ||
                    (video_finished && pkt_v_pts > seg_end_v + two_sec_v)) {
                    break;
                }
                continue;
            }

            if (in_idx == v_idx) {
                if (video_finished) {
                    av_packet_unref(pkt);
                    if (nb_speed_audio == 0 || audio_done_count >= (int)nb_speed_audio ||
                        pkt_pts > seg_end_v + two_sec_v) {
                        break;
                    }
                    continue;
                }
                if (!video_started) {
                    if ((pkt->flags & AV_PKT_FLAG_KEY) && pkt_pts >= seg_start_v) {
                        video_started = 1;
                        video_anchor_pts = pkt_pts;
                        for (size_t a = 0; a < nb_speed_audio; a++) {
                            ShearSpeedAudioTrack *tr = &speed_audio_tracks[a];
                            if (!tr->anchor_locked) {
                                int dec_sr = tr->dec->sample_rate > 0 ? tr->dec->sample_rate : 48000;
                                AVRational dec_tb = {1, dec_sr};
                                tr->seg_start_samples = av_rescale_q(video_anchor_pts, v_tb, dec_tb);
                                tr->seg_in_cursor_samples = tr->seg_start_samples;
                            }
                        }
                    } else {
                        av_packet_unref(pkt);
                        continue;
                    }
                }
                if (pkt_pts >= seg_end_v) {
                    if (!pending_cra_active &&
                        (pkt->flags & AV_PKT_FLAG_KEY) &&
                        (pkt_pts - seg_end_v) <= cra_boundary_tol &&
                        inspect_gop_kind(
                            in_st->codecpar->codec_id,
                            in_st->codecpar->extradata,
                            in_st->codecpar->extradata_size,
                            pkt->data,
                            pkt->size,
                            1
                        ) == SHEAR_GOP_OPEN) {
                        /* Open-GOP CRA at end boundary: hold until we see if RASL frames
                         * (pts < seg_end_v) follow in decode order referencing this CRA. */
                        av_packet_move_ref(pending_cra_pkt, pkt);
                        pending_cra_active = 1;
                        pending_cra_pts = pkt_pts;
                        pending_cra_dts = pkt_dts;
                        int64_t cra_dur = pending_cra_pkt->duration;
                        if (cra_dur <= 0 && in_st->avg_frame_rate.num > 0 && in_st->avg_frame_rate.den > 0) {
                            cra_dur = av_rescale_q(1, av_inv_q(in_st->avg_frame_rate), v_tb);
                        }
                        if (cra_dur <= 0) cra_dur = 1;
                        pending_cra_end_pts = pkt_pts + cra_dur;
                        continue;
                    }
                    av_packet_unref(pending_cra_pkt);
                    video_finished = 1;
                    av_packet_unref(pkt);
                    if (nb_speed_audio == 0 || audio_done_count >= (int)nb_speed_audio) {
                        break;
                    }
                    continue;
                }
                if (pending_cra_active && !pending_cra_flushed) {
                    rc = remux_rescale_and_write_packet(
                        out_fmt,
                        in_st,
                        out_st,
                        pending_cra_pkt,
                        pending_cra_pts,
                        pending_cra_dts,
                        video_anchor_pts,
                        stitched_offset_v,
                        v_tb,
                        speed_num,
                        speed_den,
                        video_enabled,
                        s,
                        last_out_dts,
                        err_buf,
                        err_buf_len
                    );
                    if (rc < 0) {
                        av_packet_unref(pkt);
                        goto cleanup;
                    }
                    video_packets_written++;
                    pending_cra_flushed = 1;
                }
            } else if (in_st->codecpar->codec_type == AVMEDIA_TYPE_AUDIO) {
                if (video_enabled && !video_started && pkt_v_pts < seg_start_v) {
                    av_packet_unref(pkt);
                    continue;
                }
                int64_t seg_start_a = av_rescale_q(video_anchor_pts, v_tb, in_st->time_base);
                int64_t seg_end_a = av_rescale_q(seg_end_v, v_tb, in_st->time_base);
                int64_t desired_a = (seg_end_a - seg_start_a) + audio_drift_ticks[out_idx];
                int64_t half_pkt = pkt->duration > 0 ? (pkt->duration / 2) : 0;
                if (pkt_pts < seg_start_a - half_pkt) {
                    av_packet_unref(pkt);
                    continue;
                }
                int reached_end = (desired_a <= 0) ||
                    (pkt->duration > 0
                        ? (audio_emitted_ticks[out_idx] + half_pkt >= desired_a)
                        : (pkt_pts >= seg_end_a));
                if (reached_end) {
                    if (!audio_done[out_idx]) {
                        audio_done[out_idx] = 1;
                        audio_done_count++;
                    }
                    av_packet_unref(pkt);
                    if (video_finished ||
                        (!video_enabled && enabled_audio_streams > 0 && audio_done_count >= enabled_audio_streams)) {
                        break;
                    }
                    continue;
                }
                if (pkt->duration > 0) {
                    audio_emitted_ticks[out_idx] += pkt->duration;
                }
            } else {
                if (pkt_v_pts < seg_start_v || pkt_v_pts >= seg_end_v) {
                    av_packet_unref(pkt);
                    continue;
                }
            }

            rc = remux_rescale_and_write_packet(
                out_fmt,
                in_st,
                out_st,
                pkt,
                pkt_pts,
                pkt_dts,
                video_anchor_pts,
                stitched_offset_v,
                v_tb,
                speed_num,
                speed_den,
                video_enabled,
                s,
                last_out_dts,
                err_buf,
                err_buf_len
            );
            if (rc < 0) {
                goto cleanup;
            }
            if (video_enabled && in_idx == v_idx) {
                video_packets_written++;
            }

            if (progress_cb && total_cut_ticks > 0 &&
                ((video_enabled && in_idx == v_idx) || (!video_enabled && in_idx == primary_audio_in))) {
                int64_t seg_prog = (video_enabled ? pkt_pts : pkt_v_pts) - video_anchor_pts;
                if (seg_prog < 0) seg_prog = 0;
                double frac = (double)(done_ticks + seg_prog) / (double)total_cut_ticks;
                if (frac > 0.99) frac = 0.99;
                progress_cb(frac, progress_user_data);
            }
        }

        av_packet_unref(pending_cra_pkt);

        for (size_t a = 0; a < nb_speed_audio; a++) {
            ShearSpeedAudioTrack *tr = &speed_audio_tracks[a];
            if (!tr->seg_done) {
                AVStream *in_st = in_fmt->streams[tr->in_idx];
                rc = speed_audio_track_flush_segment_decoder(
                    tr, in_st->time_base, speed_num, speed_den, out_fmt, last_out_dts, err_buf, err_buf_len
                );
                if (rc < 0) goto cleanup;
            }
        }

        if (!speed_changed) {
            for (unsigned int i = 0; i < in_fmt->nb_streams; i++) {
                int out_idx = in_to_out[i];
                if (out_idx >= 0 && in_fmt->streams[i]->codecpar->codec_type == AVMEDIA_TYPE_AUDIO) {
                    AVStream *in_st = in_fmt->streams[i];
                    int64_t seg_start_a = av_rescale_q(video_anchor_pts, v_tb, in_st->time_base);
                    int64_t seg_end_a = av_rescale_q(seg_end_v, v_tb, in_st->time_base);
                    int64_t desired_a = (seg_end_a - seg_start_a) + audio_drift_ticks[out_idx];
                    audio_drift_ticks[out_idx] = desired_a - audio_emitted_ticks[out_idx];
                }
            }
        }

        int64_t effective_seg_end_v = seg_end_v;
        if (pending_cra_flushed && pending_cra_end_pts > effective_seg_end_v) {
            effective_seg_end_v = pending_cra_end_pts;
        }
        int64_t seg_dur_v = effective_seg_end_v - video_anchor_pts;
        if (seg_dur_v > 0) {
            stitched_offset_v += seg_dur_v;
            int64_t nominal_dur_v = seg_end_v - video_anchor_pts;
            done_ticks += (nominal_dur_v > 0) ? nominal_dur_v : seg_dur_v;
        }
    }

    if (video_enabled && video_packets_written == 0) {
        set_err(err_buf, err_buf_len, "no video packets were written for the selected segments");
        rc = AVERROR_INVALIDDATA;
        goto cleanup;
    }

    for (size_t a = 0; a < nb_speed_audio; a++) {
        rc = speed_audio_track_finish(
            &speed_audio_tracks[a], out_fmt, last_out_dts, err_buf, err_buf_len
        );
        if (rc < 0) goto cleanup;
    }

    rc = av_write_trailer(out_fmt);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "av_write_trailer", rc);
        goto cleanup;
    }

    if (progress_cb) {
        progress_cb(1.0, progress_user_data);
    }

cleanup:
    if (speed_audio_tracks) {
        for (size_t a = 0; a < nb_speed_audio; a++) {
            speed_audio_track_free(&speed_audio_tracks[a]);
        }
        free(speed_audio_tracks);
    }
    free(audio_track_by_in);
    if (pending_cra_pkt) av_packet_free(&pending_cra_pkt);
    if (pkt) av_packet_free(&pkt);
    free(audio_done);
    free(audio_emitted_ticks);
    free(audio_drift_ticks);
    free(last_out_dts);
    free(in_to_out);
    if (out_fmt) {
        if (!(out_fmt->oformat->flags & AVFMT_NOFILE) && out_fmt->pb) {
            avio_closep(&out_fmt->pb);
        }
        avformat_free_context(out_fmt);
    }
    if (in_fmt) avformat_close_input(&in_fmt);
    return rc;
}

/* Counts the video frames an edit list hides: lead-in before the first presented frame, and
   trailing frames after the last, which an edit list that ends between keyframes keeps for the
   decoder. Presented frames span one run of timestamps, so a hidden frame leads when it presents
   before a presented frame and trails otherwise. */
static int count_hidden_video_frames(
    const char *path_utf8,
    uint32_t *out_lead_in,
    uint32_t *out_trailing,
    char *err_buf,
    size_t err_buf_len
) {
    *out_lead_in = 0;
    *out_trailing = 0;
    AVFormatContext *fmt = NULL;
    int rc = avformat_open_input(&fmt, path_utf8, NULL, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "hidden frame probe open input", rc);
        return rc;
    }
    int vidx = av_find_best_stream(fmt, AVMEDIA_TYPE_VIDEO, -1, -1, NULL, 0);
    if (vidx < 0 || (fmt->streams[vidx]->disposition & AV_DISPOSITION_ATTACHED_PIC) != 0) {
        avformat_close_input(&fmt);
        return SHEAR_OK;
    }
    /* A demuxer that hides frames flags them in its index, so most files need no read. Without
       an index the scan covers the first GOP, where a lead-in would be. */
    AVStream *vst = fmt->streams[vidx];
    int indexed = avformat_index_get_entries_count(vst);
    int64_t to_find = -1;
    if (indexed > 0) {
        to_find = 0;
        for (int i = 0; i < indexed; i++) {
            const AVIndexEntry *e = avformat_index_get_entry(vst, i);
            if (e && (e->flags & AVINDEX_DISCARD_FRAME)) to_find++;
        }
        if (to_find == 0) {
            avformat_close_input(&fmt);
            return SHEAR_OK;
        }
    }
    for (unsigned int i = 0; i < fmt->nb_streams; i++) {
        if ((int)i != vidx) fmt->streams[i]->discard = AVDISCARD_ALL;
    }
    AVPacket *pkt = av_packet_alloc();
    int64_t *pending = (int64_t *)malloc(4096 * sizeof(int64_t));
    if (!pkt || !pending) {
        av_packet_free(&pkt);
        free(pending);
        avformat_close_input(&fmt);
        return AVERROR(ENOMEM);
    }
    size_t n_pending = 0;
    int64_t first_shown = AV_NOPTS_VALUE;
    int64_t found = 0;
    int64_t seen = 0;
    while (av_read_frame(fmt, pkt) >= 0) {
        if (pkt->stream_index != vidx) {
            av_packet_unref(pkt);
            continue;
        }
        int64_t ts = pkt->pts != AV_NOPTS_VALUE ? pkt->pts : pkt->dts;
        int hidden = (pkt->flags & AV_PKT_FLAG_DISCARD) != 0;
        int next_gop = seen > 0 && (pkt->flags & AV_PKT_FLAG_KEY);
        av_packet_unref(pkt);
        if (to_find < 0 && (next_gop || seen >= 4096)) break;
        seen++;
        if (hidden) {
            found++;
            if (first_shown != AV_NOPTS_VALUE) {
                if (ts < first_shown) (*out_lead_in)++;
                else (*out_trailing)++;
            } else if (n_pending < 4096) {
                pending[n_pending++] = ts;
            } else {
                (*out_lead_in)++;
            }
        } else if (first_shown == AV_NOPTS_VALUE && ts != AV_NOPTS_VALUE) {
            first_shown = ts;
            for (size_t i = 0; i < n_pending; i++) {
                if (pending[i] < first_shown) (*out_lead_in)++;
                else (*out_trailing)++;
            }
            n_pending = 0;
        }
        if (found == to_find && first_shown != AV_NOPTS_VALUE) break;
    }
    /* With no presented frame to compare against, every hidden frame counts as lead-in. */
    *out_lead_in += (uint32_t)n_pending;
    free(pending);
    av_packet_free(&pkt);
    avformat_close_input(&fmt);
    return SHEAR_OK;
}

int shear_probe_hidden_frames(
    const char *path_utf8,
    uint32_t *out_lead_in,
    uint32_t *out_trailing,
    char *err_buf,
    size_t err_buf_len
) {
    if (!path_utf8 || !out_lead_in || !out_trailing) {
        set_err(err_buf, err_buf_len, "invalid arguments to shear_probe_hidden_frames");
        return SHEAR_ERR_INVALID_ARG;
    }
    av_log_set_level(AV_LOG_ERROR);
    return count_hidden_video_frames(path_utf8, out_lead_in, out_trailing, err_buf, err_buf_len);
}

/* MP4, MOV and M4A/M4V share FFmpeg's MOV writer, whose edit list keeps a first clip's hidden
   lead-in hidden in the output. Every other muxer would play those frames. */
static int output_hides_video_lead_in(const AVOutputFormat *ofmt) {
    return ofmt && (strcmp(ofmt->name, "mp4") == 0 || strcmp(ofmt->name, "mov") == 0 ||
                    strcmp(ofmt->name, "ipod") == 0);
}

static const char *output_format_label(const AVOutputFormat *ofmt) {
    if (!ofmt) return "this output format";
    if (strcmp(ofmt->name, "matroska") == 0) return "MKV";
    if (strcmp(ofmt->name, "webm") == 0) return "WebM";
    if (strcmp(ofmt->name, "mpegts") == 0) return "TS";
    return ofmt->name;
}

/* A stream a merge copies, and what every clip's stream of the same kind and position must share
   with it for one decoder to play them all. */
typedef struct ShearConcatStreamSpec {
    enum AVMediaType codec_type;
    int ordinal_in_type;
    enum AVCodecID codec_id;
    int width;
    int height;
    /* Pixel or sample format, or -1 when unknown. */
    int format;
    /* The clockwise turn a video's display matrix asks for, in degrees. */
    int rotation_deg;
    int sample_rate;
    int channels;
    int bits_per_sample;
    int out_idx;
} ShearConcatStreamSpec;

#ifdef _WIN32
static wchar_t *utf8_to_wide(const char *utf8) {
    int len = MultiByteToWideChar(CP_UTF8, 0, utf8, -1, NULL, 0);
    wchar_t *wide = len > 0 ? (wchar_t *)malloc((size_t)len * sizeof(wchar_t)) : NULL;
    if (wide && MultiByteToWideChar(CP_UTF8, 0, utf8, -1, wide, len) <= 0) {
        free(wide);
        return NULL;
    }
    return wide;
}

/* The extended-length form of `path` (\\?\C:\... or \\?\UNC\server\...), which reaches past
   MAX_PATH, or NULL when `path` already has one or cannot be resolved. */
static wchar_t *extended_length_path(const wchar_t *path) {
    if (wcsncmp(path, L"\\\\?\\", 4) == 0 || wcsncmp(path, L"\\\\.\\", 4) == 0) return NULL;
    DWORD len = GetFullPathNameW(path, 0, NULL, NULL);
    wchar_t *full = len > 0 ? (wchar_t *)malloc((size_t)len * sizeof(wchar_t)) : NULL;
    if (!full) return NULL;
    DWORD got = GetFullPathNameW(path, len, full, NULL);
    if (got == 0 || got >= len) {
        free(full);
        return NULL;
    }
    int unc = wcsncmp(full, L"\\\\", 2) == 0;
    const wchar_t *prefix = unc ? L"\\\\?\\UNC\\" : L"\\\\?\\";
    const wchar_t *rest = unc ? full + 2 : full;
    size_t out_len = wcslen(prefix) + wcslen(rest) + 1;
    wchar_t *out = (wchar_t *)malloc(out_len * sizeof(wchar_t));
    if (out) {
        wcscpy(out, prefix);
        wcscat(out, rest);
    }
    free(full);
    return out;
}
#endif

/* Deletes the file at a UTF-8 path. FFmpeg opens a path past MAX_PATH in its extended-length form,
   which Windows needs to reach it, so a delete that fails retries that form. */
static void remove_output_file(const char *path_utf8) {
#ifdef _WIN32
    wchar_t *wide = utf8_to_wide(path_utf8);
    if (wide && !DeleteFileW(wide)) {
        wchar_t *extended = extended_length_path(wide);
        if (extended) DeleteFileW(extended);
        free(extended);
    }
    free(wide);
#else
    remove(path_utf8);
#endif
}

static int concat_merges_stream(const AVStream *st) {
    enum AVMediaType type = st->codecpar->codec_type;
    if (type == AVMEDIA_TYPE_VIDEO) return (st->disposition & AV_DISPOSITION_ATTACHED_PIC) == 0;
    return type == AVMEDIA_TYPE_AUDIO || type == AVMEDIA_TYPE_SUBTITLE;
}

static const char *concat_kind_name(enum AVMediaType type) {
    return type == AVMEDIA_TYPE_VIDEO ? "video" : type == AVMEDIA_TYPE_AUDIO ? "audio" : "subtitle";
}

/* Describes into `specs`, which holds `fmt->nb_streams` entries, each stream of `fmt` a merge copies,
   in order, and returns how many there are. */
static size_t concat_describe_streams(const AVFormatContext *fmt, ShearConcatStreamSpec *specs) {
    int ordinals[3] = {0, 0, 0};
    size_t count = 0;
    for (unsigned int s = 0; s < fmt->nb_streams; s++) {
        const AVStream *st = fmt->streams[s];
        if (!concat_merges_stream(st)) continue;
        const AVCodecParameters *par = st->codecpar;
        int kind = par->codec_type == AVMEDIA_TYPE_VIDEO ? 0 : par->codec_type == AVMEDIA_TYPE_AUDIO ? 1 : 2;
        ShearConcatStreamSpec *spec = &specs[count++];
        memset(spec, 0, sizeof(*spec));
        spec->codec_type = par->codec_type;
        spec->ordinal_in_type = ordinals[kind]++;
        spec->codec_id = par->codec_id;
        spec->format = -1;
        spec->out_idx = -1;
        if (par->codec_type == AVMEDIA_TYPE_VIDEO) {
            spec->width = par->width;
            spec->height = par->height;
            spec->format = par->format;
            spec->rotation_deg = detect_stream_rotation_deg(st);
        } else if (par->codec_type == AVMEDIA_TYPE_AUDIO) {
            spec->format = par->format;
            spec->sample_rate = par->sample_rate;
            spec->channels = par->ch_layout.nb_channels;
            spec->bits_per_sample = audio_bits_per_sample(par);
        }
    }
    return count;
}

/* Writes why clip `clip_no`'s streams, `b`, cannot join clip `ref_no`'s, `a`, in one stream copy
   and returns SHEAR_ERR_INVALID_ARG, or returns SHEAR_OK when every stream matches. Parameters a
   probe left unknown are not compared. */
static int concat_compare_streams(
    const ShearConcatStreamSpec *a,
    size_t a_count,
    const ShearConcatStreamSpec *b,
    size_t b_count,
    size_t clip_no,
    size_t ref_no,
    char *err_buf,
    size_t err_buf_len
) {
    static const char *const need = "a lossless merge needs every clip to match";
    static const enum AVMediaType kinds[3] = {AVMEDIA_TYPE_VIDEO, AVMEDIA_TYPE_AUDIO, AVMEDIA_TYPE_SUBTITLE};
    for (int k = 0; k < 3; k++) {
        int in_a = 0;
        int in_b = 0;
        for (size_t i = 0; i < a_count; i++) in_a += a[i].codec_type == kinds[k];
        for (size_t i = 0; i < b_count; i++) in_b += b[i].codec_type == kinds[k];
        if (in_a != in_b) {
            snprintf(
                err_buf,
                err_buf_len,
                "clip %zu has %d %s track%s, but clip %zu has %d; %s",
                clip_no,
                in_b,
                concat_kind_name(kinds[k]),
                in_b == 1 ? "" : "s",
                ref_no,
                in_a,
                need
            );
            return SHEAR_ERR_INVALID_ARG;
        }
    }
    for (size_t i = 0; i < a_count; i++) {
        const ShearConcatStreamSpec *x = &a[i];
        const ShearConcatStreamSpec *y = NULL;
        for (size_t j = 0; j < b_count && !y; j++) {
            if (b[j].codec_type == x->codec_type && b[j].ordinal_in_type == x->ordinal_in_type) y = &b[j];
        }
        const char *kind = concat_kind_name(x->codec_type);
        int track = x->ordinal_in_type + 1;
        if (y->codec_id != x->codec_id) {
            snprintf(
                err_buf,
                err_buf_len,
                "clip %zu %s track %d is %s, but clip %zu's is %s; %s",
                clip_no,
                kind,
                track,
                avcodec_get_name(y->codec_id),
                ref_no,
                avcodec_get_name(x->codec_id),
                need
            );
            return SHEAR_ERR_INVALID_ARG;
        }
        if (x->codec_type == AVMEDIA_TYPE_VIDEO) {
            if (x->width > 0 && y->width > 0 && (x->width != y->width || x->height != y->height)) {
                snprintf(
                    err_buf,
                    err_buf_len,
                    "clip %zu video track %d is %dx%d, but clip %zu's is %dx%d; %s",
                    clip_no,
                    track,
                    y->width,
                    y->height,
                    ref_no,
                    x->width,
                    x->height,
                    need
                );
                return SHEAR_ERR_INVALID_ARG;
            }
            if (x->format >= 0 && y->format >= 0 && x->format != y->format) {
                snprintf(
                    err_buf,
                    err_buf_len,
                    "clip %zu video track %d is %s, but clip %zu's is %s; %s",
                    clip_no,
                    track,
                    av_get_pix_fmt_name((enum AVPixelFormat)y->format),
                    ref_no,
                    av_get_pix_fmt_name((enum AVPixelFormat)x->format),
                    need
                );
                return SHEAR_ERR_INVALID_ARG;
            }
            if (x->rotation_deg != y->rotation_deg) {
                snprintf(
                    err_buf,
                    err_buf_len,
                    "clip %zu video track %d turns %d degrees, but clip %zu's turns %d; %s",
                    clip_no,
                    track,
                    y->rotation_deg,
                    ref_no,
                    x->rotation_deg,
                    need
                );
                return SHEAR_ERR_INVALID_ARG;
            }
        } else if (x->codec_type == AVMEDIA_TYPE_AUDIO) {
            if (x->bits_per_sample > 0 && y->bits_per_sample > 0 && x->bits_per_sample != y->bits_per_sample) {
                snprintf(
                    err_buf,
                    err_buf_len,
                    "clip %zu audio track %d is %d-bit, but clip %zu's is %d-bit; %s",
                    clip_no,
                    track,
                    y->bits_per_sample,
                    ref_no,
                    x->bits_per_sample,
                    need
                );
                return SHEAR_ERR_INVALID_ARG;
            }
            if (x->sample_rate > 0 && y->sample_rate > 0 && x->sample_rate != y->sample_rate) {
                snprintf(
                    err_buf,
                    err_buf_len,
                    "clip %zu audio track %d is %d Hz, but clip %zu's is %d Hz; %s",
                    clip_no,
                    track,
                    y->sample_rate,
                    ref_no,
                    x->sample_rate,
                    need
                );
                return SHEAR_ERR_INVALID_ARG;
            }
            if (x->channels > 0 && y->channels > 0 && x->channels != y->channels) {
                snprintf(
                    err_buf,
                    err_buf_len,
                    "clip %zu audio track %d has %d channels, but clip %zu's has %d; %s",
                    clip_no,
                    track,
                    y->channels,
                    ref_no,
                    x->channels,
                    need
                );
                return SHEAR_ERR_INVALID_ARG;
            }
            if (x->format >= 0 && y->format >= 0 && x->format != y->format) {
                snprintf(
                    err_buf,
                    err_buf_len,
                    "clip %zu audio track %d decodes to %s samples, but clip %zu's decodes to %s; %s",
                    clip_no,
                    track,
                    av_get_sample_fmt_name((enum AVSampleFormat)y->format),
                    ref_no,
                    av_get_sample_fmt_name((enum AVSampleFormat)x->format),
                    need
                );
                return SHEAR_ERR_INVALID_ARG;
            }
        }
    }
    return SHEAR_OK;
}

/* Whether a merge's checks were cancelled. The progress report first lets the caller copy a
   Cancel clicked since its last report into `cancel_flag`: nothing else reports before the copy. */
static int concat_check_cancelled(
    const volatile int32_t *cancel_flag,
    ShearProgressCb progress_cb,
    void *progress_user_data,
    char *err_buf,
    size_t err_buf_len
) {
    if (progress_cb) {
        progress_cb(0.0, progress_user_data);
    }
    if (!is_cancelled(cancel_flag)) return 0;
    set_err(err_buf, err_buf_len, "merge cancelled");
    return 1;
}

/* Opens every clip after the first and checks its streams against every earlier clip's, clip 1's
   `specs` first, so a merge that cannot play as one stream is refused before its output exists. A
   value one clip's probe left unknown neither matches nor masks a mismatch between two others. A
   cancel stops it between clips. */
static int concat_check_later_clips(
    const char *const *src_paths_utf8,
    size_t src_count,
    const ShearConcatStreamSpec *specs,
    size_t spec_count,
    const volatile int32_t *cancel_flag,
    ShearProgressCb progress_cb,
    void *progress_user_data,
    char *err_buf,
    size_t err_buf_len
) {
    ShearConcatStreamSpec **seen = (ShearConcatStreamSpec **)calloc(src_count, sizeof(*seen));
    size_t *seen_count = (size_t *)calloc(src_count, sizeof(*seen_count));
    int rc = seen && seen_count ? SHEAR_OK : AVERROR(ENOMEM);
    for (size_t i = 1; i < src_count && rc >= 0; i++) {
        if (concat_check_cancelled(cancel_flag, progress_cb, progress_user_data, err_buf, err_buf_len)) {
            rc = SHEAR_ERR_CANCELLED;
            break;
        }
        AVFormatContext *in = NULL;
        rc = avformat_open_input(&in, src_paths_utf8[i], NULL, NULL);
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "concat open input", rc);
        } else if ((rc = avformat_find_stream_info(in, NULL)) < 0) {
            set_av_err(err_buf, err_buf_len, "concat find stream info", rc);
        } else if (!(seen[i] = (ShearConcatStreamSpec *)calloc(in->nb_streams > 0 ? in->nb_streams : 1, sizeof(**seen)))) {
            rc = AVERROR(ENOMEM);
        } else {
            seen_count[i] = concat_describe_streams(in, seen[i]);
            for (size_t j = 0; j < i && rc >= 0; j++) {
                rc = concat_compare_streams(
                    j == 0 ? specs : seen[j],
                    j == 0 ? spec_count : seen_count[j],
                    seen[i],
                    seen_count[i],
                    i + 1,
                    j + 1,
                    err_buf,
                    err_buf_len
                );
            }
        }
        avformat_close_input(&in);
    }
    for (size_t i = 0; seen && i < src_count; i++) free(seen[i]);
    free(seen);
    free(seen_count);
    return rc;
}

/* The index of `fmt`'s one merged stream when that stream is FLAC audio, or -1. */
static int concat_lone_flac_stream(const AVFormatContext *fmt) {
    int found = -1;
    for (unsigned int s = 0; s < fmt->nb_streams; s++) {
        const AVStream *st = fmt->streams[s];
        if (!concat_merges_stream(st)) continue;
        if (found >= 0 || st->codecpar->codec_type != AVMEDIA_TYPE_AUDIO ||
            st->codecpar->codec_id != AV_CODEC_ID_FLAC) {
            return -1;
        }
        found = (int)s;
    }
    return found;
}

static AVDictionary *concat_mux_options(const AVFormatContext *out_fmt) {
    AVDictionary *opts = NULL;
    const char *name = out_fmt->oformat->name;
    if (name && (strstr(name, "mp4") || strstr(name, "mov") || strstr(name, "ipod"))) {
        av_dict_set(&opts, "movflags", "+faststart", 0);
    }
    return opts;
}

/* FLAC numbers every frame from the start of its stream, and its STREAMINFO holds the stream's
   total samples, the MD5 of all of them and the range of its block sizes, so packets copied
   from a second clip would restart the numbering under the first clip's header. Decoding every
   clip to its exact integer samples and encoding them as one stream keeps each sample bit for
   bit and writes a header that describes all of them, in any container. `in0` stays open. */
static int concat_lossless_flac(
    AVFormatContext *in0,
    int in0_ast,
    const char *const *src_paths_utf8,
    size_t src_count,
    AVFormatContext *out_fmt,
    const char *dst_path_utf8,
    int32_t strip_metadata,
    const volatile int32_t *cancel_flag,
    ShearProgressCb progress_cb,
    void *progress_user_data,
    double *out_join_times_sec,
    char *err_buf,
    size_t err_buf_len
) {
    AVFormatContext *in = NULL;
    AVCodecContext *dec = NULL;
    AVCodecContext *enc = NULL;
    AVStream *out_st = NULL;
    AVAudioFifo *fifo = NULL;
    AVPacket *in_pkt = av_packet_alloc();
    AVPacket *out_pkt = av_packet_alloc();
    AVFrame *dec_frame = av_frame_alloc();
    AVFrame *enc_frame = av_frame_alloc();
    int64_t out_pts_samp = 0;
    int64_t merged_samp = 0;
    int rc = SHEAR_OK;
    if (!in_pkt || !out_pkt || !dec_frame || !enc_frame) {
        rc = AVERROR(ENOMEM);
        goto cleanup;
    }

    for (size_t file_idx = 0; file_idx < src_count; file_idx++) {
        AVFormatContext *cur = in0;
        int ast = in0_ast;
        if (file_idx > 0) {
            rc = avformat_open_input(&in, src_paths_utf8[file_idx], NULL, NULL);
            if (rc < 0) {
                set_av_err(err_buf, err_buf_len, "concat open input", rc);
                goto cleanup;
            }
            rc = avformat_find_stream_info(in, NULL);
            if (rc < 0) {
                set_av_err(err_buf, err_buf_len, "concat find stream info", rc);
                goto cleanup;
            }
            /* shear_concat_files checked that this clip, like the first, is one FLAC stream of the
               same depth, rate and channels. */
            cur = in;
            ast = concat_lone_flac_stream(in);
        }
        AVStream *in_ast = cur->streams[ast];
        for (unsigned int s = 0; s < cur->nb_streams; s++) {
            if ((int)s != ast) cur->streams[s]->discard = AVDISCARD_ALL;
        }
        rc = flac_open_decoder(in_ast, &dec, err_buf, err_buf_len);
        if (rc < 0) goto cleanup;
        if (file_idx == 0) {
            AVDictionary *mux_opts = concat_mux_options(out_fmt);
            rc = flac_open_output(
                dec, in_ast, cur, out_fmt, dst_path_utf8, strip_metadata, &mux_opts, &enc, &out_st,
                err_buf, err_buf_len
            );
            av_dict_free(&mux_opts);
            if (rc < 0) goto cleanup;
            int frame = enc->frame_size > 0 ? enc->frame_size : 4096;
            fifo = av_audio_fifo_alloc(enc->sample_fmt, enc->ch_layout.nb_channels, frame * 4);
            if (!fifo) {
                rc = AVERROR(ENOMEM);
                goto cleanup;
            }
        }
        if (file_idx > 0 && out_join_times_sec) {
            out_join_times_sec[file_idx - 1] = (double)merged_samp / (double)enc->sample_rate;
        }

        int64_t file_dur = in_ast->duration > 0 ? in_ast->duration : 0;
        uint64_t pkt_counter = 0;
        int flushed = 0;
        while (!flushed) {
            if (is_cancelled(cancel_flag)) {
                set_err(err_buf, err_buf_len, "merge cancelled");
                rc = SHEAR_ERR_CANCELLED;
                goto cleanup;
            }
            if (av_read_frame(cur, in_pkt) < 0) {
                flushed = 1;
                rc = avcodec_send_packet(dec, NULL);
            } else if (in_pkt->stream_index != ast) {
                av_packet_unref(in_pkt);
                continue;
            } else {
                pkt_counter++;
                if (progress_cb && file_dur > 0 && in_pkt->pts != AV_NOPTS_VALUE && (pkt_counter & 31u) == 0u) {
                    double file_frac = (double)in_pkt->pts / (double)file_dur;
                    if (file_frac < 0.0) file_frac = 0.0;
                    if (file_frac > 0.99) file_frac = 0.99;
                    progress_cb(((double)file_idx + file_frac) / (double)src_count, progress_user_data);
                }
                rc = avcodec_send_packet(dec, in_pkt);
                av_packet_unref(in_pkt);
            }
            if (rc < 0) {
                set_av_err(err_buf, err_buf_len, "flac avcodec_send_packet", rc);
                goto cleanup;
            }
            while ((rc = avcodec_receive_frame(dec, dec_frame)) >= 0) {
                merged_samp += dec_frame->nb_samples;
                rc = flac_queue_samples(
                    dec_frame->data[0],
                    dec_frame->nb_samples,
                    fifo,
                    enc,
                    out_fmt,
                    out_st,
                    enc_frame,
                    out_pkt,
                    &out_pts_samp,
                    err_buf,
                    err_buf_len
                );
                av_frame_unref(dec_frame);
                if (rc < 0) goto cleanup;
            }
            if (rc != AVERROR(EAGAIN) && rc != AVERROR_EOF) {
                set_av_err(err_buf, err_buf_len, "flac avcodec_receive_frame", rc);
                goto cleanup;
            }
            rc = SHEAR_OK;
        }
        avcodec_free_context(&dec);
        avformat_close_input(&in);
        if (progress_cb) {
            double frac = (double)(file_idx + 1) / (double)src_count;
            progress_cb(frac > 0.99 ? 0.99 : frac, progress_user_data);
        }
    }

    rc = flac_finish_output(fifo, enc, out_fmt, out_st, enc_frame, out_pkt, &out_pts_samp, err_buf, err_buf_len);
    if (rc < 0) goto cleanup;
    if (progress_cb) {
        progress_cb(1.0, progress_user_data);
    }

cleanup:
    av_frame_free(&enc_frame);
    av_frame_free(&dec_frame);
    av_packet_free(&out_pkt);
    av_packet_free(&in_pkt);
    if (fifo) av_audio_fifo_free(fifo);
    avcodec_free_context(&enc);
    avcodec_free_context(&dec);
    avformat_close_input(&in);
    return rc;
}

/* Matroska keeps a packet's trimmed tail as DiscardPadding, so a decoder drops it mid-stream too.
   No other output can trim audio anywhere but at its start and end. */
static int output_keeps_discard_padding(const AVOutputFormat *ofmt) {
    return ofmt && (strcmp(ofmt->name, "matroska") == 0 || strcmp(ofmt->name, "webm") == 0);
}

/* Marks at least `samples` at the end of `pkt` for a decoder to discard. */
static void raise_end_discard(AVPacket *pkt, int64_t samples) {
    if (samples <= 0) return;
    size_t sd_size = 0;
    uint8_t *sd = av_packet_get_side_data(pkt, AV_PKT_DATA_SKIP_SAMPLES, &sd_size);
    if (!sd || sd_size < 10) {
        sd = av_packet_new_side_data(pkt, AV_PKT_DATA_SKIP_SAMPLES, 10);
        if (sd) memset(sd, 0, 10);
    }
    if (sd && samples > (int64_t)AV_RL32(sd + 4)) {
        AV_WL32(sd + 4, (uint32_t)samples);
    }
}

/* The samples at the end of `pkt` that a decoder discards. */
static int64_t read_end_discard(const AVPacket *pkt) {
    size_t sd_size = 0;
    const uint8_t *sd = av_packet_get_side_data(pkt, AV_PKT_DATA_SKIP_SAMPLES, &sd_size);
    return (sd && sd_size >= 10) ? (int64_t)AV_RL32(sd + 4) : 0;
}

/* The samples a decoder outputs for `pkt` before any trim, for codecs whose packets each hold a
   fixed run of samples, or 0. An Opus packet states its own length in its TOC byte. */
static int64_t audio_packet_frame_samples(const AVCodecParameters *par, const AVPacket *pkt) {
    switch (par->codec_id) {
    case AV_CODEC_ID_OPUS: {
        static const int silk[4] = {480, 960, 1920, 2880};
        static const int celt[4] = {120, 240, 480, 960};
        if (pkt->size < 1) return 0;
        int config = pkt->data[0] >> 3;
        int frame = config < 12 ? silk[config & 3] : config < 16 ? 480 << (config & 1) : celt[config & 3];
        int code = pkt->data[0] & 3;
        int frames = code == 0 ? 1 : code < 3 ? 2 : pkt->size >= 2 ? (pkt->data[1] & 0x3F) : 0;
        return (int64_t)frame * frames;
    }
    case AV_CODEC_ID_AAC:
    case AV_CODEC_ID_MP2:
    case AV_CODEC_ID_MP3:
    case AV_CODEC_ID_AC3:
    case AV_CODEC_ID_EAC3:
        return par->frame_size > 0 ? par->frame_size : 0;
    default:
        return 0;
    }
}

/* What of `duration`, in `tb`, plays once a decoder drops the end discard of `pkt`. A demuxer
   either leaves the whole frame in the duration beside the discard or has already shortened it
   (an MP4 sample table, an Ogg granule position, a Matroska BlockDuration); the frame's own
   length tells the two apart. Without it, a duration shorter than the discard can only be one
   already shortened. */
static int64_t audio_packet_kept_duration(
    const AVCodecParameters *par,
    const AVPacket *pkt,
    int64_t duration,
    AVRational tb
) {
    int64_t end_discard = read_end_discard(pkt);
    if (end_discard <= 0 || par->sample_rate <= 0) return duration;
    AVRational sample_tb = {1, par->sample_rate};
    int64_t full = audio_packet_frame_samples(par, pkt);
    if (full > 0) {
        int64_t kept = av_rescale_q(full > end_discard ? full - end_discard : 0, sample_tb, tb);
        return kept < duration ? kept : duration;
    }
    int64_t kept = duration - av_rescale_q(end_discard, sample_tb, tb);
    return kept >= 0 ? kept : duration;
}

/* Copied FLAC packets keep their own encoder's frames, so the first clip's STREAMINFO cannot
   describe the merged stream: its sample count, MD5 and frame size range become unknown, as the
   FLAC format allows. */
static void forget_flac_stream_totals(AVCodecParameters *par) {
    int at = (par->extradata_size >= 42 && memcmp(par->extradata, "fLaC", 4) == 0) ? 8 : 0;
    if (par->extradata_size < at + 34) return;
    uint8_t *info = par->extradata + at;
    memset(info + 4, 0, 6);
    info[13] &= 0xF0;
    memset(info + 14, 0, 4);
    memset(info + 18, 0, 16);
}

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
) {
    if (!src_paths_utf8 || src_count < 2 || !dst_path_utf8) {
        set_err(err_buf, err_buf_len, "invalid arguments to shear_concat_files (requires >= 2 sources)");
        return SHEAR_ERR_INVALID_ARG;
    }
    for (size_t i = 0; i < src_count; i++) {
        if (!src_paths_utf8[i] || src_paths_utf8[i][0] == '\0') {
            set_err(err_buf, err_buf_len, "null or empty source path in shear_concat_files");
            return SHEAR_ERR_INVALID_ARG;
        }
    }

    av_log_set_level(AV_LOG_ERROR);

    /* Only the output's own edit list, which comes from the first clip, can hide a lead-in, and
       only an MP4-family output writes one. Nothing can hide trailing frames: the next clip, or the
       output's end, follows them. The output is guessed from its name exactly as
       avformat_alloc_output_context2 guesses it below. */
    const AVOutputFormat *guessed_ofmt = av_guess_format(NULL, dst_path_utf8, NULL);
    int hides_lead_in = output_hides_video_lead_in(guessed_ofmt);
    for (size_t i = 0; i < src_count; i++) {
        if (concat_check_cancelled(cancel_flag, progress_cb, progress_user_data, err_buf, err_buf_len)) {
            return SHEAR_ERR_CANCELLED;
        }
        uint32_t lead_in = 0;
        uint32_t trailing = 0;
        int probe_rc = count_hidden_video_frames(src_paths_utf8[i], &lead_in, &trailing, err_buf, err_buf_len);
        if (probe_rc < 0) return probe_rc;
        if (trailing > 0) {
            snprintf(
                err_buf,
                err_buf_len,
                "clip %zu ends between keyframes (%u hidden trailing frames); a lossless merge would "
                "play the trailing frames its edit list hides. Re-export it to end on a keyframe",
                i + 1,
                trailing
            );
            return SHEAR_ERR_INVALID_ARG;
        }
        if (lead_in > 0 && !hides_lead_in) {
            snprintf(
                err_buf,
                err_buf_len,
                "clip %zu starts between keyframes (%u hidden lead-in frames); %s cannot hide "
                "lead-in frames. Re-export it to start on a keyframe",
                i + 1,
                lead_in,
                output_format_label(guessed_ofmt)
            );
            return SHEAR_ERR_INVALID_ARG;
        }
        if (i > 0 && lead_in > 0) {
            snprintf(
                err_buf,
                err_buf_len,
                "clip %zu starts between keyframes; a lossless merge would play the lead-in frames "
                "its edit list hides. Move it first in the order or re-export it to start on a keyframe",
                i + 1
            );
            return SHEAR_ERR_INVALID_ARG;
        }
    }

    AVFormatContext *in0 = NULL;
    AVFormatContext *cur_in = NULL;
    AVFormatContext *out_fmt = NULL;
    ShearConcatStreamSpec *specs = NULL;
    size_t spec_count = 0;
    int64_t *last_out_dts = NULL;
    int *file_in_to_out = NULL;
    AVPacket **held_audio = NULL;
    int64_t *written_dts = NULL;
    int64_t *shift_us = NULL;
    uint8_t *shift_known = NULL;
    AVPacket *pkt = NULL;
    int rc = SHEAR_OK;

    rc = avformat_open_input(&in0, src_paths_utf8[0], NULL, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "concat open first input", rc);
        goto cleanup;
    }
    rc = avformat_find_stream_info(in0, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "concat find stream info (input 1)", rc);
        goto cleanup;
    }

    specs = (ShearConcatStreamSpec *)calloc(in0->nb_streams > 0 ? in0->nb_streams : 1, sizeof(ShearConcatStreamSpec));
    if (!specs) {
        rc = AVERROR(ENOMEM);
        goto cleanup;
    }
    spec_count = concat_describe_streams(in0, specs);
    if (spec_count == 0) {
        set_err(err_buf, err_buf_len, "first input contains no video, audio, or subtitle streams");
        rc = SHEAR_ERR_NO_VIDEO;
        goto cleanup;
    }
    rc = concat_check_later_clips(
        src_paths_utf8,
        src_count,
        specs,
        spec_count,
        cancel_flag,
        progress_cb,
        progress_user_data,
        err_buf,
        err_buf_len
    );
    if (rc < 0) goto cleanup;

    rc = avformat_alloc_output_context2(&out_fmt, NULL, NULL, dst_path_utf8);
    if (rc < 0 || !out_fmt) {
        set_av_err(err_buf, err_buf_len, "concat alloc output context", rc);
        goto cleanup;
    }

    int lone_flac = concat_lone_flac_stream(in0);
    if (lone_flac >= 0) {
        rc = concat_lossless_flac(
            in0,
            lone_flac,
            src_paths_utf8,
            src_count,
            out_fmt,
            dst_path_utf8,
            strip_metadata,
            cancel_flag,
            progress_cb,
            progress_user_data,
            out_join_times_sec,
            err_buf,
            err_buf_len
        );
        goto cleanup;
    }

    if (strip_metadata != 0) {
        out_fmt->flags |= AVFMT_FLAG_BITEXACT;
    } else {
        av_dict_copy(&out_fmt->metadata, in0->metadata, 0);
    }

    size_t next_spec = 0;
    for (unsigned int s = 0; s < in0->nb_streams; s++) {
        AVStream *in_st = in0->streams[s];
        enum AVMediaType ctype = in_st->codecpar->codec_type;
        if (!concat_merges_stream(in_st)) {
            continue;
        }

        AVStream *out_st = avformat_new_stream(out_fmt, NULL);
        if (!out_st) {
            set_err(err_buf, err_buf_len, "concat avformat_new_stream failed");
            rc = AVERROR(ENOMEM);
            goto cleanup;
        }
        rc = avcodec_parameters_copy(out_st->codecpar, in_st->codecpar);
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "concat avcodec_parameters_copy", rc);
            goto cleanup;
        }
        if (out_st->codecpar->codec_id == AV_CODEC_ID_FLAC) {
            forget_flac_stream_totals(out_st->codecpar);
        }

        if (out_fmt->oformat->codec_tag) {
            enum AVCodecID tag_id = av_codec_get_id(out_fmt->oformat->codec_tag, in_st->codecpar->codec_tag);
            if (tag_id == AV_CODEC_ID_NONE || tag_id != out_st->codecpar->codec_id) {
                out_st->codecpar->codec_tag = 0;
            }
        } else {
            out_st->codecpar->codec_tag = 0;
        }

        if (ctype == AVMEDIA_TYPE_VIDEO && in_st->time_base.den < 1000) {
            AVRational hi_tb = {1, 90000};
            out_st->time_base = hi_tb;
        } else {
            out_st->time_base = in_st->time_base;
        }
        out_st->disposition = in_st->disposition;
        out_st->sample_aspect_ratio = in_st->sample_aspect_ratio;
        if (out_st->sample_aspect_ratio.num > 0 && out_st->sample_aspect_ratio.den > 0) {
            out_st->codecpar->sample_aspect_ratio = out_st->sample_aspect_ratio;
        }
        out_st->avg_frame_rate = in_st->avg_frame_rate;
        out_st->r_frame_rate = in_st->r_frame_rate;
        if (strip_metadata == 0) {
            av_dict_copy(&out_st->metadata, in_st->metadata, 0);
        } else if (ctype == AVMEDIA_TYPE_VIDEO) {
            const AVPacketSideData *existing = av_packet_side_data_get(
                out_st->codecpar->coded_side_data,
                out_st->codecpar->nb_coded_side_data,
                AV_PKT_DATA_DISPLAYMATRIX
            );
            int32_t src_mat[9];
            if (!existing && read_source_display_matrix(in_st, src_mat) && !is_identity_display_matrix(src_mat)) {
                AVPacketSideData *sd = av_packet_side_data_new(
                    &out_st->codecpar->coded_side_data,
                    &out_st->codecpar->nb_coded_side_data,
                    AV_PKT_DATA_DISPLAYMATRIX,
                    sizeof(int32_t) * 9,
                    0
                );
                if (sd && sd->data) {
                    memcpy(sd->data, src_mat, sizeof(src_mat));
                }
            }
        }

        specs[next_spec++].out_idx = out_st->index;
    }

    if (!(out_fmt->oformat->flags & AVFMT_NOFILE)) {
        rc = avio_open(&out_fmt->pb, dst_path_utf8, AVIO_FLAG_WRITE);
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "concat avio_open destination", rc);
            goto cleanup;
        }
    }

    AVDictionary *mux_opts = concat_mux_options(out_fmt);
    rc = avformat_write_header(out_fmt, &mux_opts);
    av_dict_free(&mux_opts);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "concat avformat_write_header", rc);
        goto cleanup;
    }

    last_out_dts = (int64_t *)malloc(out_fmt->nb_streams * sizeof(int64_t));
    held_audio = (AVPacket **)calloc(out_fmt->nb_streams, sizeof(AVPacket *));
    written_dts = (int64_t *)malloc(out_fmt->nb_streams * sizeof(int64_t));
    pkt = av_packet_alloc();
    if (!last_out_dts || !held_audio || !written_dts || !pkt) {
        rc = AVERROR(ENOMEM);
        goto cleanup;
    }
    for (unsigned int i = 0; i < out_fmt->nb_streams; i++) {
        last_out_dts[i] = AV_NOPTS_VALUE;
        written_dts[i] = AV_NOPTS_VALUE;
    }

    AVRational us_tb = {1, AV_TIME_BASE};
    int64_t timeline_offset_us = 0;
    int keeps_discard = output_keeps_discard_padding(out_fmt->oformat);

    for (size_t file_idx = 0; file_idx < src_count; file_idx++) {
        if (is_cancelled(cancel_flag)) {
            set_err(err_buf, err_buf_len, "merge cancelled");
            rc = SHEAR_ERR_CANCELLED;
            goto cleanup;
        }

        if (file_idx == 0) {
            cur_in = in0;
            in0 = NULL;
        } else {
            rc = avformat_open_input(&cur_in, src_paths_utf8[file_idx], NULL, NULL);
            if (rc < 0) {
                set_av_err(err_buf, err_buf_len, "concat open input", rc);
                goto cleanup;
            }
            rc = avformat_find_stream_info(cur_in, NULL);
            if (rc < 0) {
                set_av_err(err_buf, err_buf_len, "concat find stream info", rc);
                goto cleanup;
            }
        }

        free(file_in_to_out);
        free(shift_us);
        free(shift_known);
        size_t in_slots = cur_in->nb_streams > 0 ? cur_in->nb_streams : 1;
        file_in_to_out = (int *)malloc(in_slots * sizeof(int));
        shift_us = (int64_t *)calloc(in_slots, sizeof(int64_t));
        shift_known = (uint8_t *)calloc(in_slots, sizeof(uint8_t));
        if (!file_in_to_out || !shift_us || !shift_known) {
            rc = AVERROR(ENOMEM);
            goto cleanup;
        }

        int f_vid = 0;
        int f_aud = 0;
        int f_sub = 0;
        int has_header_base = 0;
        int64_t header_base_us = 0;
        int has_av_streams = 0;

        for (unsigned int s = 0; s < cur_in->nb_streams; s++) {
            file_in_to_out[s] = -1;
            AVStream *in_st = cur_in->streams[s];
            enum AVMediaType ctype = in_st->codecpar->codec_type;
            if (!concat_merges_stream(in_st)) {
                in_st->discard = AVDISCARD_ALL;
                continue;
            }
            int ord = 0;
            if (ctype == AVMEDIA_TYPE_VIDEO) ord = f_vid++;
            else if (ctype == AVMEDIA_TYPE_AUDIO) ord = f_aud++;
            else ord = f_sub++;

            int mapped_spec = -1;
            for (size_t k = 0; k < spec_count; k++) {
                if (specs[k].codec_type == ctype && specs[k].ordinal_in_type == ord) {
                    mapped_spec = (int)k;
                    break;
                }
            }
            if (mapped_spec < 0) {
                in_st->discard = AVDISCARD_ALL;
                continue;
            }

            file_in_to_out[s] = specs[mapped_spec].out_idx;
            if (ctype == AVMEDIA_TYPE_VIDEO || ctype == AVMEDIA_TYPE_AUDIO) {
                has_av_streams = 1;
                if (in_st->start_time != AV_NOPTS_VALUE) {
                    int64_t st_us = av_rescale_q(in_st->start_time, in_st->time_base, us_tb);
                    if (!has_header_base || st_us < header_base_us) {
                        header_base_us = st_us;
                        has_header_base = 1;
                    }
                }
            }
        }

        if (!has_header_base && cur_in->start_time != AV_NOPTS_VALUE) {
            header_base_us = cur_in->start_time;
            has_header_base = 1;
        }

        if (file_idx >= 1 && out_join_times_sec != NULL) {
            out_join_times_sec[file_idx - 1] = (double)timeline_offset_us / 1000000.0;
        }

        /* A file plays from its earliest stream start, which already excludes pre-roll such as
           B-frame reorder delay and AAC priming. Basing on a pre-roll DTS would put a gap that
           long at every join. */
        int have_file_base = has_header_base;
        int64_t file_base_us = header_base_us;
        int64_t file_max_end_us = 0;
        int64_t video_end_us = 0;
        int64_t audio_last_start_us = INT64_MIN;
        int file_has_video = 0;
        int64_t file_dur_us = (cur_in->duration != AV_NOPTS_VALUE && cur_in->duration > 0) ? cur_in->duration : 0;
        uint64_t pkt_counter = 0;

        while (av_read_frame(cur_in, pkt) >= 0) {
            if (is_cancelled(cancel_flag)) {
                av_packet_unref(pkt);
                set_err(err_buf, err_buf_len, "merge cancelled");
                rc = SHEAR_ERR_CANCELLED;
                goto cleanup;
            }

            int in_idx = pkt->stream_index;
            if (in_idx < 0 || (unsigned int)in_idx >= cur_in->nb_streams || file_in_to_out[in_idx] < 0) {
                av_packet_unref(pkt);
                continue;
            }

            int out_idx = file_in_to_out[in_idx];
            AVStream *in_st = cur_in->streams[in_idx];
            AVStream *out_st = out_fmt->streams[out_idx];

            int64_t pkt_pts = (pkt->pts != AV_NOPTS_VALUE) ? pkt->pts : pkt->dts;
            int has_dts = (pkt->dts != AV_NOPTS_VALUE);
            int64_t pkt_dts = has_dts ? pkt->dts : pkt_pts;
            if (pkt_pts == AV_NOPTS_VALUE) {
                av_packet_unref(pkt);
                continue;
            }

            enum AVMediaType pkt_type = in_st->codecpar->codec_type;
            /* The up-front probe misses hidden frames only past the first GOP of a file without
               an index. Mid-track there is no edit list to hide them. */
            if (file_idx > 0 && pkt_type == AVMEDIA_TYPE_VIDEO && (pkt->flags & AV_PKT_FLAG_DISCARD)) {
                av_packet_unref(pkt);
                snprintf(
                    err_buf,
                    err_buf_len,
                    "clip %zu has frames its edit list hides; a lossless merge would play them. "
                    "Re-export it to start and end on keyframes",
                    file_idx + 1
                );
                rc = SHEAR_ERR_INVALID_ARG;
                goto cleanup;
            }

            int64_t pkt_pts_us = av_rescale_q(pkt_pts, in_st->time_base, us_tb);
            int is_av = (pkt_type == AVMEDIA_TYPE_VIDEO || pkt_type == AVMEDIA_TYPE_AUDIO);

            if (!have_file_base && (is_av || !has_av_streams)) {
                file_base_us = pkt_pts_us;
                have_file_base = 1;
            }

            int64_t base_us = have_file_base ? file_base_us : header_base_us;
            int64_t pkt_dur_us = (pkt->duration > 0)
                                     ? av_rescale_q(pkt->duration, in_st->time_base, us_tb)
                                     : 0;

            /* The first file keeps its priming: the muxer's edit list skips it, as the source's
               did. Mid-track there is no edit list, so a later file's priming would play as
               extra audio and push its sound behind its picture. */
            if (file_idx > 0 && pkt_type == AVMEDIA_TYPE_AUDIO &&
                pkt_pts_us < base_us && pkt_pts_us + pkt_dur_us <= base_us) {
                av_packet_unref(pkt);
                continue;
            }
            /* Priming that ends inside a packet (Opus) cannot be cut without decoding. Starting
               that packet at the join keeps the audio contiguous; overlapping the clip before
               it would add the priming to the audio's length at every join. */
            if (!shift_known[in_idx]) {
                shift_known[in_idx] = 1;
                if (file_idx > 0 && pkt_type == AVMEDIA_TYPE_AUDIO && pkt_pts_us < base_us) {
                    shift_us[in_idx] = base_us - pkt_pts_us;
                }
            }
            if (shift_us[in_idx] != 0) {
                int64_t shift_tb = av_rescale_q(shift_us[in_idx], us_tb, in_st->time_base);
                pkt_pts += shift_tb;
                pkt_dts += shift_tb;
                pkt_pts_us += shift_us[in_idx];
            }

            int64_t base_in_tb = av_rescale_q(base_us, us_tb, in_st->time_base);
            int64_t offset_out_tb = av_rescale_q(timeline_offset_us, us_tb, out_st->time_base);

            int64_t out_pts = av_rescale_q_rnd(
                pkt_pts - base_in_tb,
                in_st->time_base,
                out_st->time_base,
                (enum AVRounding)(AV_ROUND_NEAR_INF | AV_ROUND_PASS_MINMAX)
            ) + offset_out_tb;
            int64_t out_dts = av_rescale_q_rnd(
                pkt_dts - base_in_tb,
                in_st->time_base,
                out_st->time_base,
                (enum AVRounding)(AV_ROUND_NEAR_INF | AV_ROUND_PASS_MINMAX)
            ) + offset_out_tb;
            int64_t out_dur = av_rescale_q(pkt->duration, in_st->time_base, out_st->time_base);

            /* Matroska stores no DTS, so the first packets of a B-frame clip arrive without one.
               Using the PTS in its place runs ahead of the reordered frames that follow, and
               the monotonic bump below would then drag their PTS out of order. The smallest
               step past the previous DTS stays behind every later frame. */
            if (!has_dts && last_out_dts[out_idx] != AV_NOPTS_VALUE) {
                out_dts = last_out_dts[out_idx] + 1;
            }
            if (last_out_dts[out_idx] != AV_NOPTS_VALUE && out_dts <= last_out_dts[out_idx]) {
                out_dts = last_out_dts[out_idx] + 1;
            }
            if (out_pts < out_dts) {
                out_pts = out_dts;
            }
            last_out_dts[out_idx] = out_dts;

            if (is_av || !has_av_streams) {
                if (pkt_dur_us <= 0 &&
                    in_st->codecpar->codec_type == AVMEDIA_TYPE_VIDEO &&
                    in_st->avg_frame_rate.num > 0 && in_st->avg_frame_rate.den > 0) {
                    pkt_dur_us = av_rescale_q(1, av_inv_q(in_st->avg_frame_rate), us_tb);
                }
                /* Matroska drops a discarded tail wherever it falls, so the clip ends before it
                   and the next one starts there. */
                int64_t kept_dur_us = (keeps_discard && pkt_type == AVMEDIA_TYPE_AUDIO)
                                          ? audio_packet_kept_duration(in_st->codecpar, pkt, pkt_dur_us, us_tb)
                                          : pkt_dur_us;
                int64_t rel_end_us = (pkt_pts_us - base_us) + kept_dur_us;
                if (rel_end_us > file_max_end_us) {
                    file_max_end_us = rel_end_us;
                }
                if (pkt_type == AVMEDIA_TYPE_VIDEO) {
                    file_has_video = 1;
                    if (rel_end_us > video_end_us) video_end_us = rel_end_us;
                } else if (pkt_type == AVMEDIA_TYPE_AUDIO) {
                    int64_t own_start_us = pkt_pts_us - shift_us[in_idx] - base_us;
                    if (own_start_us > audio_last_start_us) audio_last_start_us = own_start_us;
                }
            }

            pkt->stream_index = out_idx;
            pkt->pts = out_pts;
            pkt->dts = out_dts;
            pkt->duration = out_dur;
            pkt->pos = -1;

            /* Each audio stream's latest packet waits until the clip's picture end is known:
               the last one may run past it and need its tail discarded. */
            if (pkt_type == AVMEDIA_TYPE_AUDIO) {
                AVPacket *prev = held_audio[out_idx];
                if (!prev) {
                    prev = av_packet_alloc();
                    if (!prev) {
                        av_packet_unref(pkt);
                        rc = AVERROR(ENOMEM);
                        goto cleanup;
                    }
                    held_audio[out_idx] = prev;
                } else if (prev->data) {
                    written_dts[out_idx] = prev->dts;
                    rc = av_interleaved_write_frame(out_fmt, prev);
                    av_packet_unref(prev);
                    if (rc < 0) {
                        av_packet_unref(pkt);
                        set_av_err(err_buf, err_buf_len, "concat av_interleaved_write_frame", rc);
                        goto cleanup;
                    }
                }
                av_packet_move_ref(prev, pkt);
                rc = 0;
            } else {
                rc = av_interleaved_write_frame(out_fmt, pkt);
                av_packet_unref(pkt);
            }
            if (rc < 0) {
                set_av_err(err_buf, err_buf_len, "concat av_interleaved_write_frame", rc);
                goto cleanup;
            }

            pkt_counter++;
            if (progress_cb && (pkt_counter & 31u) == 0u) {
                double file_frac = 0.0;
                if (file_dur_us > 0) {
                    int64_t rel_us = pkt_pts_us - base_us;
                    if (rel_us > 0) {
                        file_frac = (double)rel_us / (double)file_dur_us;
                        if (file_frac > 0.99) file_frac = 0.99;
                    }
                }
                double frac = ((double)file_idx + file_frac) / (double)src_count;
                if (frac > 0.99) frac = 0.99;
                progress_cb(frac, progress_user_data);
            }
        }

        /* Audio that runs past the last frame by less than one packet is padding to the
           codec's frame size, so the clip ends with its picture. Before another clip follows,
           the straddling packet's tail is marked for discard so the two never overlap. */
        int ends_with_picture = file_has_video && audio_last_start_us < video_end_us;
        if (ends_with_picture) {
            file_max_end_us = video_end_us;
        }
        int last_file = (file_idx + 1 == src_count);
        for (unsigned int o = 0; o < out_fmt->nb_streams; o++) {
            AVPacket *held = held_audio[o];
            if (!held || !held->data) continue;
            AVStream *o_st = out_fmt->streams[o];
            int sample_rate = o_st->codecpar->sample_rate;
            int64_t offset_out_tb = av_rescale_q(timeline_offset_us, us_tb, o_st->time_base);
            int64_t start_us = av_rescale_q(held->pts - offset_out_tb, o_st->time_base, us_tb);
            int64_t end_us = start_us + av_rescale_q(held->duration, o_st->time_base, us_tb);
            if (!last_file && ends_with_picture && end_us > video_end_us) {
                /* Only a priming shift can start the last packet past the picture: what it
                   holds is the sound the shift moved there, and keeping it would overlap the
                   next clip. */
                if (start_us >= video_end_us) {
                    av_packet_unref(held);
                    last_out_dts[o] = written_dts[o];
                    continue;
                }
                if (sample_rate > 0) {
                    raise_end_discard(held, av_rescale(end_us - video_end_us, sample_rate, AV_TIME_BASE));
                }
            } else if (!last_file && !file_has_video && sample_rate > 0) {
                /* A demuxer trims a clip's padded last frame by shortening its packet (an MP4 edit
                   list, an Ogg granule position), yet a decoder plays all of that frame once
                   another clip follows it. Matroska discards the tail there; in any other output
                   the next clip starts after it, so its timestamps cover everything that plays. */
                AVRational sample_tb = {1, sample_rate};
                int64_t full = av_rescale_q(audio_packet_frame_samples(o_st->codecpar, held), sample_tb, o_st->time_base);
                if (full > held->duration && keeps_discard) {
                    raise_end_discard(held, av_rescale_q(full - held->duration, o_st->time_base, sample_tb));
                } else if (full > held->duration) {
                    held->duration = full;
                    int64_t full_end_us = start_us + av_rescale_q(full, o_st->time_base, us_tb);
                    if (full_end_us > file_max_end_us) file_max_end_us = full_end_us;
                }
            }
            /* Matroska writes this duration and counts it into the file's length. */
            if (keeps_discard) {
                held->duration = audio_packet_kept_duration(o_st->codecpar, held, held->duration, o_st->time_base);
            }
            written_dts[o] = held->dts;
            rc = av_interleaved_write_frame(out_fmt, held);
            av_packet_unref(held);
            if (rc < 0) {
                set_av_err(err_buf, err_buf_len, "concat av_interleaved_write_frame", rc);
                goto cleanup;
            }
        }

        if (file_max_end_us <= 0 && file_dur_us > 0) {
            file_max_end_us = file_dur_us;
        }
        if (file_max_end_us > 0) {
            timeline_offset_us += file_max_end_us;
        }

        avformat_close_input(&cur_in);
        if (progress_cb) {
            double frac = (double)(file_idx + 1) / (double)src_count;
            if (frac > 0.99) frac = 0.99;
            progress_cb(frac, progress_user_data);
        }
    }

    rc = av_write_trailer(out_fmt);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "concat av_write_trailer", rc);
        goto cleanup;
    }

    if (progress_cb) {
        progress_cb(1.0, progress_user_data);
    }

cleanup:
    if (pkt) av_packet_free(&pkt);
    if (held_audio && out_fmt) {
        for (unsigned int o = 0; o < out_fmt->nb_streams; o++) {
            av_packet_free(&held_audio[o]);
        }
    }
    free(held_audio);
    free(written_dts);
    free(shift_us);
    free(shift_known);
    free(file_in_to_out);
    free(last_out_dts);
    free(specs);
    if (out_fmt) {
        /* Only this call opened the destination, so a merge that fails after creating or
           truncating it leaves nothing there. */
        int opened_dst = !(out_fmt->oformat->flags & AVFMT_NOFILE) && out_fmt->pb;
        if (opened_dst) {
            avio_closep(&out_fmt->pb);
        }
        avformat_free_context(out_fmt);
        if (opened_dst && rc < 0) {
            remove_output_file(dst_path_utf8);
        }
    }
    if (cur_in) avformat_close_input(&cur_in);
    if (in0) avformat_close_input(&in0);
    return rc;
}

static void format_geometry_prefix(
    int total_rot_cw,
    const ShearTranscodeOptions *options,
    const AVFrame *frame,
    int src_w,
    int src_h,
    char *buf,
    size_t buf_len
) {
    const char *transpose = "";
    if (total_rot_cw == 90) {
        transpose = "transpose=1,";
    } else if (total_rot_cw == 180) {
        transpose = "transpose=1,transpose=1,";
    } else if (total_rot_cw == 270) {
        transpose = "transpose=2,";
    }
    if (options->crop_w <= 0) {
        snprintf(buf, buf_len, "%s", transpose);
        return;
    }
    char resize[64] = "";
    if (frame->width != src_w || frame->height != src_h) {
        snprintf(resize, sizeof(resize), "scale=%d:%d:flags=lanczos,", src_w, src_h);
    }
    snprintf(
        buf,
        buf_len,
        "%s%scrop=%d:%d:%d:%d,",
        resize,
        transpose,
        options->crop_w,
        options->crop_h,
        options->crop_x,
        options->crop_y
    );
}

static int probe_mf_encoder(const char *name, int hw_encoding) {
    const AVCodec *enc = avcodec_find_encoder_by_name(name);
    if (!enc) return 0;

    AVCodecContext *ctx = avcodec_alloc_context3(enc);
    if (!ctx) return 0;

    /* 256x144 avoids RTX 40-series Ada av1_mf false negatives on tiny probe frames. */
    ctx->width = 256;
    ctx->height = 144;
    ctx->pix_fmt = AV_PIX_FMT_NV12;
    ctx->time_base.num = 1;
    ctx->time_base.den = 30;
    ctx->framerate.num = 30;
    ctx->framerate.den = 1;
    ctx->bit_rate = 1000000;

    AVDictionary *opts = NULL;
    if (hw_encoding) {
        av_dict_set(&opts, "hw_encoding", "1", 0);
    }
    int rc = avcodec_open2(ctx, enc, &opts);
    av_dict_free(&opts);
    avcodec_free_context(&ctx);
    return (rc == 0) ? 1 : 0;
}

int shear_probe_encoders(ShearEncoderCaps *out_caps) {
    if (!out_caps) return SHEAR_ERR_INVALID_ARG;
    memset(out_caps, 0, sizeof(*out_caps));
    av_log_set_level(AV_LOG_ERROR);
    out_caps->h264_mf = probe_mf_encoder("h264_mf", 1) || probe_mf_encoder("h264_mf", 0);
    /* Require hardware MFT for HEVC/AV1: Windows software HEVC extension fails E_FAIL on input. */
    out_caps->hevc_mf = probe_mf_encoder("hevc_mf", 1);
    out_caps->av1_mf = probe_mf_encoder("av1_mf", 1);
    return SHEAR_OK;
}

/*
 * Media Foundation encoders write no colour description into the bitstream, and HEVC and AV1
 * decoders trust the bitstream over the container `colr` box. The codec's metadata filter
 * writes the tags into every parameter set and into `par`'s extradata. `*out_bsf` stays NULL
 * when there is nothing to tag or the codec has no such filter.
 */
static int transcode_open_color_bsf(
    AVCodecParameters *par,
    AVRational time_base,
    enum AVColorPrimaries col_pri,
    enum AVColorTransferCharacteristic col_trc,
    enum AVColorSpace col_spc,
    enum AVColorRange col_range,
    AVBSFContext **out_bsf
) {
    *out_bsf = NULL;
    const char *bsf_name;
    const char *pri_opt = "colour_primaries";
    const char *range_opt = "video_full_range_flag";
    switch (par->codec_id) {
    case AV_CODEC_ID_H264:
        bsf_name = "h264_metadata";
        break;
    case AV_CODEC_ID_HEVC:
        bsf_name = "hevc_metadata";
        break;
    case AV_CODEC_ID_AV1:
        bsf_name = "av1_metadata";
        pri_opt = "color_primaries";
        range_opt = "color_range";
        break;
    default:
        return SHEAR_OK;
    }
    if (col_pri == AVCOL_PRI_UNSPECIFIED && col_trc == AVCOL_TRC_UNSPECIFIED &&
        col_spc == AVCOL_SPC_UNSPECIFIED && col_range == AVCOL_RANGE_UNSPECIFIED) {
        return SHEAR_OK;
    }

    const AVBitStreamFilter *filter = av_bsf_get_by_name(bsf_name);
    if (!filter) return AVERROR_BSF_NOT_FOUND;
    AVBSFContext *bsf = NULL;
    int rc = av_bsf_alloc(filter, &bsf);
    if (rc < 0) return rc;

    rc = av_opt_set_int(bsf->priv_data, pri_opt, col_pri, 0);
    if (rc >= 0) rc = av_opt_set_int(bsf->priv_data, "transfer_characteristics", col_trc, 0);
    if (rc >= 0) rc = av_opt_set_int(bsf->priv_data, "matrix_coefficients", col_spc, 0);
    if (rc >= 0 && col_range != AVCOL_RANGE_UNSPECIFIED) {
        rc = av_opt_set_int(bsf->priv_data, range_opt, col_range == AVCOL_RANGE_JPEG, 0);
    }
    if (rc >= 0) rc = avcodec_parameters_copy(bsf->par_in, par);
    if (rc >= 0) {
        bsf->time_base_in = time_base;
        rc = av_bsf_init(bsf);
    }
    if (rc >= 0) rc = avcodec_parameters_copy(par, bsf->par_out);
    if (rc < 0) {
        av_bsf_free(&bsf);
        return rc;
    }
    *out_bsf = bsf;
    return SHEAR_OK;
}

static int transcode_write_video_packet(
    AVFormatContext *out_fmt,
    AVStream *out_vst,
    AVPacket *out_pkt,
    AVRational pkt_tb,
    int64_t *last_v_dts,
    int64_t *fallback_v_pts,
    char *err_buf,
    size_t err_buf_len
) {
    if (out_pkt->pts == AV_NOPTS_VALUE && out_pkt->dts != AV_NOPTS_VALUE) {
        out_pkt->pts = out_pkt->dts;
    }
    if (out_pkt->dts == AV_NOPTS_VALUE && out_pkt->pts != AV_NOPTS_VALUE) {
        out_pkt->dts = out_pkt->pts;
    }
    if (out_pkt->pts == AV_NOPTS_VALUE) {
        out_pkt->pts = (*fallback_v_pts)++;
        out_pkt->dts = out_pkt->pts;
    }
    av_packet_rescale_ts(out_pkt, pkt_tb, out_vst->time_base);
    if (*last_v_dts != AV_NOPTS_VALUE && out_pkt->dts <= *last_v_dts) {
        int64_t bump = (*last_v_dts + 1) - out_pkt->dts;
        out_pkt->dts += bump;
        if (out_pkt->pts < out_pkt->dts) {
            out_pkt->pts = out_pkt->dts;
        }
    }
    if (out_pkt->pts < out_pkt->dts) {
        out_pkt->pts = out_pkt->dts;
    }
    *last_v_dts = out_pkt->dts;
    out_pkt->stream_index = out_vst->index;
    out_pkt->pos = -1;

    int rc = av_interleaved_write_frame(out_fmt, out_pkt);
    av_packet_unref(out_pkt);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "transcode video av_interleaved_write_frame", rc);
    }
    return rc;
}

/* `v_bsf` may be NULL. Encoder EOF also flushes it. */
static int transcode_drain_video_packets(
    AVCodecContext *v_enc,
    AVBSFContext *v_bsf,
    AVFormatContext *out_fmt,
    AVStream *out_vst,
    AVPacket *out_pkt,
    int64_t *last_v_dts,
    int64_t *fallback_v_pts,
    char *err_buf,
    size_t err_buf_len
) {
    while (1) {
        int rc = avcodec_receive_packet(v_enc, out_pkt);
        if (rc == AVERROR(EAGAIN)) {
            return SHEAR_OK;
        }
        int enc_eof = (rc == AVERROR_EOF);
        if (rc < 0 && !enc_eof) {
            set_av_err(err_buf, err_buf_len, "transcode video avcodec_receive_packet", rc);
            return rc;
        }
        if (!v_bsf) {
            if (enc_eof) return SHEAR_OK;
            rc = transcode_write_video_packet(
                out_fmt, out_vst, out_pkt, v_enc->time_base, last_v_dts, fallback_v_pts, err_buf, err_buf_len
            );
            if (rc < 0) return rc;
            continue;
        }

        rc = av_bsf_send_packet(v_bsf, enc_eof ? NULL : out_pkt);
        if (rc < 0) {
            av_packet_unref(out_pkt);
            set_av_err(err_buf, err_buf_len, "transcode video av_bsf_send_packet", rc);
            return rc;
        }
        while ((rc = av_bsf_receive_packet(v_bsf, out_pkt)) >= 0) {
            rc = transcode_write_video_packet(
                out_fmt, out_vst, out_pkt, v_bsf->time_base_out, last_v_dts, fallback_v_pts, err_buf, err_buf_len
            );
            if (rc < 0) return rc;
        }
        if (rc != AVERROR(EAGAIN) && rc != AVERROR_EOF) {
            set_av_err(err_buf, err_buf_len, "transcode video av_bsf_receive_packet", rc);
            return rc;
        }
        if (enc_eof) return SHEAR_OK;
    }
}

static int transcode_encode_video_frame(
    AVCodecContext *v_enc,
    AVBSFContext *v_bsf,
    AVFormatContext *out_fmt,
    AVStream *out_vst,
    AVFrame *frame,
    AVPacket *out_pkt,
    int64_t *last_v_dts,
    int64_t *fallback_v_pts,
    char *err_buf,
    size_t err_buf_len
) {
    int rc = avcodec_send_frame(v_enc, frame);
    if (rc == AVERROR(EAGAIN)) {
        rc = transcode_drain_video_packets(
            v_enc, v_bsf, out_fmt, out_vst, out_pkt, last_v_dts, fallback_v_pts, err_buf, err_buf_len
        );
        if (rc < 0) return rc;
        rc = avcodec_send_frame(v_enc, frame);
    }
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "transcode video avcodec_send_frame", rc);
        return rc;
    }
    return transcode_drain_video_packets(
        v_enc, v_bsf, out_fmt, out_vst, out_pkt, last_v_dts, fallback_v_pts, err_buf, err_buf_len
    );
}

static int transcode_drain_video_sink(
    AVFilterContext *v_sink_ctx,
    AVCodecContext *v_enc,
    AVBSFContext *v_bsf,
    AVFormatContext *out_fmt,
    AVStream *out_vst,
    AVFrame *filt_frame,
    AVPacket *out_pkt,
    int64_t *last_v_enc_pts,
    int64_t *last_v_dts,
    int64_t *fallback_v_pts,
    char *err_buf,
    size_t err_buf_len
) {
    if (!v_sink_ctx || !v_enc || !out_vst) return SHEAR_OK;
    AVRational sink_tb = av_buffersink_get_time_base(v_sink_ctx);
    while (1) {
        int rc = av_buffersink_get_frame(v_sink_ctx, filt_frame);
        if (rc == AVERROR(EAGAIN) || rc == AVERROR_EOF) {
            return SHEAR_OK;
        }
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "transcode video av_buffersink_get_frame", rc);
            return rc;
        }
        int64_t enc_pts = (filt_frame->pts != AV_NOPTS_VALUE)
                              ? av_rescale_q(filt_frame->pts, sink_tb, v_enc->time_base)
                              : (*last_v_enc_pts != AV_NOPTS_VALUE ? *last_v_enc_pts + 1 : 0);
        if (*last_v_enc_pts != AV_NOPTS_VALUE && enc_pts <= *last_v_enc_pts) {
            enc_pts = *last_v_enc_pts + 1;
        }
        *last_v_enc_pts = enc_pts;
        filt_frame->pts = enc_pts;
        filt_frame->pict_type = AV_PICTURE_TYPE_NONE;

        rc = transcode_encode_video_frame(
            v_enc, v_bsf, out_fmt, out_vst, filt_frame, out_pkt, last_v_dts, fallback_v_pts, err_buf, err_buf_len
        );
        av_frame_unref(filt_frame);
        if (rc < 0) return rc;
    }
}

static int transcode_build_video_graph(
    AVFilterGraph **out_graph,
    AVFilterContext **out_src,
    AVFilterContext **out_sink,
    const AVFrame *first_frame,
    const char *filter_descr,
    char *err_buf,
    size_t err_buf_len
) {
    AVFilterGraph *graph = avfilter_graph_alloc();
    if (!graph) return AVERROR(ENOMEM);

    const AVFilter *buffersrc = avfilter_get_by_name("buffer");
    const AVFilter *buffersink = avfilter_get_by_name("buffersink");
    if (!buffersrc || !buffersink) {
        avfilter_graph_free(&graph);
        set_err(err_buf, err_buf_len, "buffer or buffersink filter missing");
        return AVERROR_FILTER_NOT_FOUND;
    }

    int sar_num = (first_frame->sample_aspect_ratio.num > 0 && first_frame->sample_aspect_ratio.den > 0)
                      ? first_frame->sample_aspect_ratio.num
                      : 1;
    int sar_den = (first_frame->sample_aspect_ratio.num > 0 && first_frame->sample_aspect_ratio.den > 0)
                      ? first_frame->sample_aspect_ratio.den
                      : 1;
    char src_args[256];
    snprintf(
        src_args,
        sizeof(src_args),
        "video_size=%dx%d:pix_fmt=%d:time_base=1/%d:pixel_aspect=%d/%d",
        first_frame->width,
        first_frame->height,
        first_frame->format,
        AV_TIME_BASE,
        sar_num,
        sar_den
    );

    AVFilterContext *src_ctx = NULL;
    AVFilterContext *sink_ctx = NULL;
    int rc = avfilter_graph_create_filter(&src_ctx, buffersrc, "in", src_args, NULL, graph);
    if (rc < 0) {
        avfilter_graph_free(&graph);
        set_av_err(err_buf, err_buf_len, "transcode create buffer filter", rc);
        return rc;
    }
    rc = avfilter_graph_create_filter(&sink_ctx, buffersink, "out", NULL, NULL, graph);
    if (rc < 0) {
        avfilter_graph_free(&graph);
        set_av_err(err_buf, err_buf_len, "transcode create buffersink filter", rc);
        return rc;
    }

    AVFilterInOut *outputs = avfilter_inout_alloc();
    AVFilterInOut *inputs = avfilter_inout_alloc();
    if (!outputs || !inputs) {
        avfilter_inout_free(&outputs);
        avfilter_inout_free(&inputs);
        avfilter_graph_free(&graph);
        return AVERROR(ENOMEM);
    }
    outputs->name = av_strdup("in");
    outputs->filter_ctx = src_ctx;
    outputs->pad_idx = 0;
    outputs->next = NULL;

    inputs->name = av_strdup("out");
    inputs->filter_ctx = sink_ctx;
    inputs->pad_idx = 0;
    inputs->next = NULL;

    rc = avfilter_graph_parse_ptr(graph, filter_descr, &inputs, &outputs, NULL);
    avfilter_inout_free(&inputs);
    avfilter_inout_free(&outputs);
    if (rc < 0) {
        avfilter_graph_free(&graph);
        set_av_err(err_buf, err_buf_len, "transcode parse video filtergraph", rc);
        return rc;
    }

    rc = avfilter_graph_config(graph, NULL);
    if (rc < 0) {
        avfilter_graph_free(&graph);
        set_av_err(err_buf, err_buf_len, "transcode config video filtergraph", rc);
        return rc;
    }

    *out_graph = graph;
    *out_src = src_ctx;
    *out_sink = sink_ctx;
    return SHEAR_OK;
}

static void transcode_format_video_descr(
    int is_gif,
    int use_hdr_tonemap,
    const char *geometry_prefix,
    int target_fps,
    int out_w,
    int out_h,
    const char *pix_name,
    int gif_fps,
    int gif_max_width,
    int gif_max_height,
    char *out_buf,
    size_t out_buf_len
) {
    const char *hdr_chain = use_hdr_tonemap
        ? "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,"
        : "";
    if (is_gif) {
        if (gif_max_height > 0) {
            snprintf(
                out_buf,
                out_buf_len,
                "fps=fps=%d,%s%sscale=w='min(iw,%d)':h='min(ih,%d)':force_original_aspect_ratio=decrease:flags=lanczos,split[s0][s1];"
                "[s0]palettegen=stats_mode=diff[p];"
                "[s1][p]paletteuse=dither=sierra2_4a",
                gif_fps,
                geometry_prefix,
                hdr_chain,
                gif_max_width,
                gif_max_height
            );
        } else {
            snprintf(
                out_buf,
                out_buf_len,
                "fps=fps=%d,%s%sscale=w='min(iw,%d)':h=-1:flags=lanczos,split[s0][s1];"
                "[s0]palettegen=stats_mode=diff[p];"
                "[s1][p]paletteuse=dither=sierra2_4a",
                gif_fps,
                geometry_prefix,
                hdr_chain,
                gif_max_width
            );
        }
    } else {
        snprintf(
            out_buf,
            out_buf_len,
            "fps=fps=%d,%s%sscale=%d:%d:flags=lanczos,format=%s",
            target_fps,
            geometry_prefix,
            hdr_chain,
            out_w,
            out_h,
            pix_name ? pix_name : "nv12"
        );
    }
}

static int transcode_open_mf_encoder(
    const char *enc_name,
    int allow_sw_fallback,
    int out_w,
    int out_h,
    int target_fps,
    int gop_size,
    int global_header,
    const ShearTranscodeOptions *options,
    enum AVColorPrimaries col_pri,
    enum AVColorTransferCharacteristic col_trc,
    enum AVColorSpace col_spc,
    enum AVColorRange col_range,
    AVCodecContext **out_enc
) {
    *out_enc = NULL;
    const AVCodec *enc = avcodec_find_encoder_by_name(enc_name);
    if (!enc) return AVERROR_ENCODER_NOT_FOUND;

    int is_quality = (options->rate_control == SHEAR_RC_QUALITY);
    int64_t v_bps = (int64_t)(options->video_bitrate_kbps > 0
                                  ? options->video_bitrate_kbps
                                  : (is_quality ? 6000 : 2000)) * 1000LL;
    int64_t v_max_bps = (options->max_video_bitrate_kbps > 0)
                            ? ((int64_t)options->max_video_bitrate_kbps * 1000LL)
                            : ((v_bps * 5) / 4);
    if (v_max_bps < v_bps) v_max_bps = v_bps;
    int64_t v_buf_size = v_bps * 2;
    if (v_buf_size > INT_MAX) v_buf_size = INT_MAX;

    int mf_q = options->mf_quality;
    if (mf_q < 1) mf_q = 1;
    if (mf_q > 100) mf_q = 100;

    int hw_passes = allow_sw_fallback ? 2 : 1;
    int attempts = is_quality ? 4 : 3;
    int last_err = AVERROR_UNKNOWN;
    for (int hw_pass = 0; hw_pass < hw_passes; hw_pass++) {
        int use_hw = (hw_pass == 0) ? 1 : 0;
        for (int attempt = 0; attempt < attempts; attempt++) {
            AVCodecContext *ctx = avcodec_alloc_context3(enc);
            if (!ctx) return AVERROR(ENOMEM);

            ctx->width = out_w;
            ctx->height = out_h;
            ctx->pix_fmt = AV_PIX_FMT_NV12;
            ctx->time_base.num = 1;
            ctx->time_base.den = target_fps;
            ctx->framerate.num = target_fps;
            ctx->framerate.den = 1;
            ctx->gop_size = gop_size;
            ctx->color_primaries = col_pri;
            ctx->color_trc = col_trc;
            ctx->colorspace = col_spc;
            ctx->color_range = col_range;
            if (global_header) {
                ctx->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
            }

            AVDictionary *opts = NULL;
            if (use_hw) {
                av_dict_set(&opts, "hw_encoding", "1", 0);
            }
            if (is_quality) {
                if (attempt == 0) {
                    av_dict_set(&opts, "rate_control", "quality", 0);
                    av_dict_set_int(&opts, "quality", mf_q, 0);
                    av_dict_set(&opts, "scenario", "archive", 0);
                } else if (attempt == 1) {
                    av_dict_set(&opts, "rate_control", "quality", 0);
                    av_dict_set_int(&opts, "quality", mf_q, 0);
                } else if (attempt == 2) {
                    av_dict_set(&opts, "rate_control", "u_vbr", 0);
                    ctx->bit_rate = v_bps;
                } else {
                    ctx->bit_rate = v_bps;
                }
            } else {
                ctx->bit_rate = v_bps;
                ctx->rc_max_rate = v_max_bps;
                ctx->rc_buffer_size = (int)v_buf_size;
                /* The software encoder runs far over a low peak-constrained target, and further
                   the lower it is set; it holds a constant one closer. */
                const char *first = use_hw ? "pc_vbr" : "cbr";
                const char *second = use_hw ? "cbr" : "pc_vbr";
                if (attempt < 2) {
                    av_dict_set(&opts, "rate_control", attempt == 0 ? first : second, 0);
                }
            }

            int rc = avcodec_open2(ctx, enc, &opts);
            av_dict_free(&opts);
            if (rc == 0) {
                *out_enc = ctx;
                return SHEAR_OK;
            }
            last_err = rc;
            avcodec_free_context(&ctx);
        }
    }
    return last_err;
}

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
) {
    if (out_used_mpeg4_fallback) {
        *out_used_mpeg4_fallback = 0;
    }
    if (!src_path_utf8 || !dst_path_utf8 || !segments || segment_count == 0 || !options) {
        set_err(err_buf, err_buf_len, "invalid arguments to shear_transcode_segments");
        return SHEAR_ERR_INVALID_ARG;
    }
    if (options->video_codec != SHEAR_VCODEC_H264 &&
        options->video_codec != SHEAR_VCODEC_HEVC &&
        options->video_codec != SHEAR_VCODEC_AV1 &&
        options->video_codec != SHEAR_VCODEC_GIF) {
        set_err(err_buf, err_buf_len, "unsupported transcode video codec");
        return SHEAR_ERR_INVALID_ARG;
    }
    if (options->rate_control != SHEAR_RC_TARGET_BITRATE &&
        options->rate_control != SHEAR_RC_QUALITY) {
        set_err(err_buf, err_buf_len, "unsupported transcode rate control");
        return SHEAR_ERR_INVALID_ARG;
    }
    if (options->audio_mode != SHEAR_AUDIO_MUTE &&
        options->audio_mode != SHEAR_AUDIO_PASSTHRU &&
        options->audio_mode != SHEAR_AUDIO_AAC) {
        set_err(err_buf, err_buf_len, "unsupported transcode audio mode");
        return SHEAR_ERR_INVALID_ARG;
    }

    int32_t speed_num = options->speed_num > 0 ? options->speed_num : 1;
    int32_t speed_den = options->speed_den > 0 ? options->speed_den : 1;
    int32_t norm_rot_cw = ((options->rotation_cw_deg % 360) + 360) % 360;
    if (norm_rot_cw != 0 && norm_rot_cw != 90 && norm_rot_cw != 180 && norm_rot_cw != 270) {
        set_err(err_buf, err_buf_len, "rotation_cw_deg must be a multiple of 90");
        return SHEAR_ERR_INVALID_ARG;
    }

    av_log_set_level(AV_LOG_ERROR);

    AVFormatContext *in_fmt = NULL;
    AVFormatContext *out_fmt = NULL;
    AVCodecContext *v_dec = NULL;
    AVCodecContext *v_enc = NULL;
    AVBSFContext *v_bsf = NULL;
    AVStream *out_vst = NULL;
    AVStream *out_ast = NULL;
    AVFilterGraph *v_graph = NULL;
    AVFilterContext *v_src_ctx = NULL;
    AVFilterContext *v_sink_ctx = NULL;
    AVPacket *in_pkt = NULL;
    AVPacket *out_pkt = NULL;
    AVFrame *dec_v_frame = NULL;
    AVFrame *filt_v_frame = NULL;
    ShearSpeedAudioTrack audio_track;
    int audio_aac_active = 0;
    int audio_passthru_active = 0;
    int header_written = 0;
    int64_t *last_out_dts = NULL;
    int rc = SHEAR_OK;

    memset(&audio_track, 0, sizeof(audio_track));
    audio_track.in_idx = -1;
    audio_track.out_idx = -1;
    audio_track.graph_in_fmt = AV_SAMPLE_FMT_NONE;

    rc = avformat_open_input(&in_fmt, src_path_utf8, NULL, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "transcode open source", rc);
        goto cleanup;
    }
    rc = avformat_find_stream_info(in_fmt, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "transcode find stream info", rc);
        goto cleanup;
    }

    int v_idx = -1;
    int a_idx = -1;
    for (unsigned int i = 0; i < in_fmt->nb_streams; i++) {
        if (enabled_streams && enabled_stream_count > 0 &&
            !stream_is_enabled(i, enabled_streams, enabled_stream_count)) {
            continue;
        }
        AVStream *st = in_fmt->streams[i];
        if (v_idx < 0 && st->codecpar->codec_type == AVMEDIA_TYPE_VIDEO &&
            (st->disposition & AV_DISPOSITION_ATTACHED_PIC) == 0) {
            v_idx = (int)i;
        }
        if (a_idx < 0 && st->codecpar->codec_type == AVMEDIA_TYPE_AUDIO) {
            a_idx = (int)i;
        }
    }
    if (v_idx < 0) {
        v_idx = find_primary_video_stream(in_fmt);
    }
    if (v_idx < 0) {
        set_err(err_buf, err_buf_len, "transcode requires a video stream");
        rc = SHEAR_ERR_NO_VIDEO;
        goto cleanup;
    }

    int is_gif = (options->video_codec == SHEAR_VCODEC_GIF);
    int eff_audio_mode = options->audio_mode;
    if (is_gif || a_idx < 0 || eff_audio_mode == SHEAR_AUDIO_MUTE) {
        eff_audio_mode = SHEAR_AUDIO_MUTE;
        a_idx = -1;
    } else if (eff_audio_mode == SHEAR_AUDIO_PASSTHRU) {
        if (speed_num != speed_den) {
            eff_audio_mode = SHEAR_AUDIO_AAC;
        } else if (in_fmt->streams[a_idx]->codecpar->codec_id == AV_CODEC_ID_AAC &&
                   in_fmt->streams[a_idx]->codecpar->extradata_size == 0) {
            eff_audio_mode = SHEAR_AUDIO_AAC;
        }
    }

    for (unsigned int i = 0; i < in_fmt->nb_streams; i++) {
        if ((int)i != v_idx && (int)i != a_idx) {
            in_fmt->streams[i]->discard = AVDISCARD_ALL;
        }
    }

    AVStream *in_vst = in_fmt->streams[v_idx];
    AVRational v_tb = in_vst->time_base;
    int total_rot_cw = (detect_stream_rotation_deg(in_vst) + norm_rot_cw) % 360;
    int src_is_hdr = (in_vst->codecpar->color_trc == AVCOL_TRC_SMPTE2084 ||
                      in_vst->codecpar->color_trc == AVCOL_TRC_ARIB_STD_B67) ? 1 : 0;

    const AVCodec *v_decoder = avcodec_find_decoder(in_vst->codecpar->codec_id);
    if (!v_decoder) {
        set_err(err_buf, err_buf_len, "video decoder not found for transcode");
        rc = AVERROR_DECODER_NOT_FOUND;
        goto cleanup;
    }
    v_dec = avcodec_alloc_context3(v_decoder);
    if (!v_dec) {
        rc = AVERROR(ENOMEM);
        goto cleanup;
    }
    rc = avcodec_parameters_to_context(v_dec, in_vst->codecpar);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "transcode video dec parameters", rc);
        goto cleanup;
    }
    v_dec->thread_count = 2;
    rc = avcodec_open2(v_dec, v_decoder, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "transcode video dec open", rc);
        goto cleanup;
    }

    const char *mux_name = is_gif ? "gif" : "mp4";
    rc = avformat_alloc_output_context2(&out_fmt, NULL, mux_name, dst_path_utf8);
    if (rc < 0 || !out_fmt) {
        set_av_err(err_buf, err_buf_len, "transcode alloc output context", rc);
        goto cleanup;
    }
    if (options->strip_metadata != 0) {
        out_fmt->flags |= AVFMT_FLAG_BITEXACT;
    } else if (!is_gif) {
        av_dict_copy(&out_fmt->metadata, in_fmt->metadata, 0);
    }

    int target_fps = 30;
    int mp4_out_w = 0;
    int mp4_out_h = 0;
    enum AVPixelFormat mp4_pix_fmt = AV_PIX_FMT_NV12;
    int gif_fps = options->gif_fps > 0 ? options->gif_fps : 15;
    if (gif_fps < 1) gif_fps = 1;
    if (gif_fps > 50) gif_fps = 50;
    int gif_max_width = options->gif_max_width > 0 ? options->gif_max_width : 640;
    if (gif_max_width < 16) gif_max_width = 16;
    int gif_max_height = options->max_height > 0 ? options->max_height : 0;

    int src_w = in_vst->codecpar->width > 0 ? in_vst->codecpar->width : v_dec->width;
    int src_h = in_vst->codecpar->height > 0 ? in_vst->codecpar->height : v_dec->height;
    int pic_w = (total_rot_cw == 90 || total_rot_cw == 270) ? src_h : src_w;
    int pic_h = (total_rot_cw == 90 || total_rot_cw == 270) ? src_w : src_h;
    if (options->crop_w != 0) {
        if (options->crop_x < 0 || options->crop_y < 0 ||
            options->crop_w < 2 || options->crop_h < 2 ||
            options->crop_w > pic_w - options->crop_x ||
            options->crop_h > pic_h - options->crop_y) {
            set_err(err_buf, err_buf_len, "crop is outside the picture");
            rc = SHEAR_ERR_INVALID_ARG;
            goto cleanup;
        }
        pic_w = options->crop_w;
        pic_h = options->crop_h;
    }

    if (!is_gif) {
        if (pic_w < 2) pic_w = 2;
        if (pic_h < 2) pic_h = 2;

        if (options->max_height > 0 && pic_h > options->max_height) {
            mp4_out_h = options->max_height & ~1;
            if (mp4_out_h < 2) mp4_out_h = 2;
            int scaled_w = (int)llround((double)pic_w * (double)mp4_out_h / (double)pic_h);
            mp4_out_w = (scaled_w + 1) & ~1;
        } else {
            mp4_out_w = pic_w & ~1;
            mp4_out_h = pic_h & ~1;
        }
        if (mp4_out_w < 2) mp4_out_w = 2;
        if (mp4_out_h < 2) mp4_out_h = 2;

        target_fps = options->target_fps;
        if (target_fps < 1 || target_fps > 120) {
            set_err(err_buf, err_buf_len, "target_fps must be between 1 and 120");
            rc = SHEAR_ERR_INVALID_ARG;
            goto cleanup;
        }

        int gop_size = target_fps * 2;
        if (gop_size < 12) gop_size = 12;
        if (gop_size > 120) gop_size = 120;

        enum AVColorPrimaries out_pri = in_vst->codecpar->color_primaries;
        enum AVColorTransferCharacteristic out_trc = in_vst->codecpar->color_trc;
        enum AVColorSpace out_spc = in_vst->codecpar->color_space;
        enum AVColorRange out_range = in_vst->codecpar->color_range;
        if (src_is_hdr ||
            (out_trc == AVCOL_TRC_UNSPECIFIED && mp4_out_h >= 720)) {
            out_pri = AVCOL_PRI_BT709;
            out_trc = AVCOL_TRC_BT709;
            out_spc = AVCOL_SPC_BT709;
            out_range = AVCOL_RANGE_MPEG;
        }
        /* The encoders take 4:2:0 YUV, which an RGB source's identity matrix cannot describe. */
        if (out_spc == AVCOL_SPC_RGB) {
            out_spc = AVCOL_SPC_UNSPECIFIED;
        }

        int global_header = (out_fmt->oformat->flags & AVFMT_GLOBALHEADER) ? 1 : 0;
        if (options->video_codec == SHEAR_VCODEC_H264) {
            rc = transcode_open_mf_encoder(
                "h264_mf",
                1,
                mp4_out_w,
                mp4_out_h,
                target_fps,
                gop_size,
                global_header,
                options,
                out_pri,
                out_trc,
                out_spc,
                out_range,
                &v_enc
            );
            if (rc == SHEAR_OK) {
                mp4_pix_fmt = AV_PIX_FMT_NV12;
            } else {
                const AVCodec *fb_enc = avcodec_find_encoder(AV_CODEC_ID_MPEG4);
                if (!fb_enc) {
                    set_err(err_buf, err_buf_len, "neither h264_mf nor mpeg4 encoder available");
                    rc = AVERROR_ENCODER_NOT_FOUND;
                    goto cleanup;
                }
                v_enc = avcodec_alloc_context3(fb_enc);
                if (!v_enc) {
                    rc = AVERROR(ENOMEM);
                    goto cleanup;
                }
                int64_t fb_bps = (int64_t)(options->video_bitrate_kbps > 0
                                               ? options->video_bitrate_kbps
                                               : 2000) * 1000LL;
                int64_t fb_max_bps = (options->max_video_bitrate_kbps > 0)
                                         ? ((int64_t)options->max_video_bitrate_kbps * 1000LL)
                                         : ((fb_bps * 5) / 4);
                if (fb_max_bps < fb_bps) fb_max_bps = fb_bps;
                int64_t fb_buf = fb_bps * 2;
                if (fb_buf > INT_MAX) fb_buf = INT_MAX;

                v_enc->width = mp4_out_w;
                v_enc->height = mp4_out_h;
                v_enc->pix_fmt = AV_PIX_FMT_YUV420P;
                v_enc->time_base.num = 1;
                v_enc->time_base.den = target_fps;
                v_enc->framerate.num = target_fps;
                v_enc->framerate.den = 1;
                v_enc->bit_rate = fb_bps;
                v_enc->rc_max_rate = fb_max_bps;
                v_enc->rc_buffer_size = (int)fb_buf;
                v_enc->gop_size = gop_size;
                v_enc->color_primaries = out_pri;
                v_enc->color_trc = out_trc;
                v_enc->colorspace = out_spc;
                v_enc->color_range = out_range;
                if (global_header) {
                    v_enc->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
                }
                rc = avcodec_open2(v_enc, fb_enc, NULL);
                if (rc < 0) {
                    set_av_err(err_buf, err_buf_len, "transcode fallback mpeg4 enc open", rc);
                    goto cleanup;
                }
                mp4_pix_fmt = AV_PIX_FMT_YUV420P;
                if (out_used_mpeg4_fallback) {
                    *out_used_mpeg4_fallback = 1;
                }
            }
        } else if (options->video_codec == SHEAR_VCODEC_HEVC) {
            rc = transcode_open_mf_encoder(
                "hevc_mf",
                0,
                mp4_out_w,
                mp4_out_h,
                target_fps,
                gop_size,
                global_header,
                options,
                out_pri,
                out_trc,
                out_spc,
                out_range,
                &v_enc
            );
            if (rc < 0) {
                set_av_err(err_buf, err_buf_len, "HEVC hardware encoder (hevc_mf) failed to open", rc);
                goto cleanup;
            }
            mp4_pix_fmt = AV_PIX_FMT_NV12;
        } else {
            rc = transcode_open_mf_encoder(
                "av1_mf",
                0,
                mp4_out_w,
                mp4_out_h,
                target_fps,
                gop_size,
                global_header,
                options,
                out_pri,
                out_trc,
                out_spc,
                out_range,
                &v_enc
            );
            if (rc < 0) {
                set_av_err(err_buf, err_buf_len, "AV1 hardware encoder (av1_mf) failed to open", rc);
                goto cleanup;
            }
            mp4_pix_fmt = AV_PIX_FMT_NV12;
        }

        out_vst = avformat_new_stream(out_fmt, NULL);
        if (!out_vst) {
            set_err(err_buf, err_buf_len, "transcode avformat_new_stream video failed");
            rc = AVERROR(ENOMEM);
            goto cleanup;
        }
        rc = avcodec_parameters_from_context(out_vst->codecpar, v_enc);
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "transcode video parameters_from_context", rc);
            goto cleanup;
        }
        rc = transcode_open_color_bsf(
            out_vst->codecpar, v_enc->time_base, out_pri, out_trc, out_spc, out_range, &v_bsf
        );
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "transcode video colour metadata filter", rc);
            goto cleanup;
        }
        if (options->video_codec == SHEAR_VCODEC_HEVC) {
            /* hvc1 tag ensures native Apple/Windows/Discord HEVC MP4 playback. */
            out_vst->codecpar->codec_tag = MKTAG('h', 'v', 'c', '1');
        } else {
            out_vst->codecpar->codec_tag = 0;
        }
        out_vst->codecpar->color_primaries = out_pri;
        out_vst->codecpar->color_trc = out_trc;
        out_vst->codecpar->color_space = out_spc;
        out_vst->codecpar->color_range = out_range;
        out_vst->time_base = v_enc->time_base;
        out_vst->avg_frame_rate = v_enc->framerate;

        if (a_idx >= 0 && eff_audio_mode == SHEAR_AUDIO_PASSTHRU) {
            AVStream *in_ast = in_fmt->streams[a_idx];
            out_ast = avformat_new_stream(out_fmt, NULL);
            if (!out_ast) {
                set_err(err_buf, err_buf_len, "transcode avformat_new_stream audio passthru failed");
                rc = AVERROR(ENOMEM);
                goto cleanup;
            }
            rc = avcodec_parameters_copy(out_ast->codecpar, in_ast->codecpar);
            if (rc < 0) {
                set_av_err(err_buf, err_buf_len, "transcode audio passthru codecpar copy", rc);
                goto cleanup;
            }
            out_ast->codecpar->codec_tag = 0;
            out_ast->time_base = in_ast->time_base;
            out_ast->disposition = in_ast->disposition;
            if (options->strip_metadata == 0) {
                av_dict_copy(&out_ast->metadata, in_ast->metadata, 0);
            }
            audio_passthru_active = 1;
        } else if (a_idx >= 0 && eff_audio_mode == SHEAR_AUDIO_AAC) {
            int a_kbps = options->audio_bitrate_kbps > 0 ? options->audio_bitrate_kbps : 160;
            int64_t a_bps = (int64_t)a_kbps * 1000LL;
            rc = speed_audio_track_open(
                &audio_track, in_fmt, a_idx, out_fmt, a_bps, options->strip_metadata, err_buf, err_buf_len
            );
            if (rc < 0) {
                speed_audio_track_free(&audio_track);
                goto cleanup;
            }
            audio_aac_active = 1;
        }

        if (!(out_fmt->oformat->flags & AVFMT_NOFILE)) {
            rc = avio_open(&out_fmt->pb, dst_path_utf8, AVIO_FLAG_WRITE);
            if (rc < 0) {
                set_av_err(err_buf, err_buf_len, "transcode avio_open destination", rc);
                goto cleanup;
            }
        }
        AVDictionary *mux_opts = NULL;
        av_dict_set(&mux_opts, "movflags", "+faststart", 0);
        rc = avformat_write_header(out_fmt, &mux_opts);
        av_dict_free(&mux_opts);
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "transcode avformat_write_header", rc);
            goto cleanup;
        }
        header_written = 1;

        last_out_dts = (int64_t *)malloc(out_fmt->nb_streams * sizeof(int64_t));
        if (!last_out_dts) {
            rc = AVERROR(ENOMEM);
            goto cleanup;
        }
        for (unsigned int i = 0; i < out_fmt->nb_streams; i++) {
            last_out_dts[i] = AV_NOPTS_VALUE;
        }
    }

    in_pkt = av_packet_alloc();
    out_pkt = av_packet_alloc();
    dec_v_frame = av_frame_alloc();
    filt_v_frame = av_frame_alloc();
    if (!in_pkt || !out_pkt || !dec_v_frame || !filt_v_frame) {
        rc = AVERROR(ENOMEM);
        goto cleanup;
    }

    int64_t total_cut_ticks = 0;
    for (size_t s = 0; s < segment_count; s++) {
        if (segments[s].end_pts > segments[s].start_pts) {
            total_cut_ticks += (segments[s].end_pts - segments[s].start_pts);
        }
    }

    AVRational us_tb = {1, AV_TIME_BASE};
    AVRational sec_tb = {1, 1};
    AVRational ms_tb = {1, 1000};
    AVRational src_guessed_fr = av_guess_frame_rate(in_fmt, in_vst, NULL);
    int64_t fallback_frame_dur_us = 0;
    if (src_guessed_fr.num > 0 && src_guessed_fr.den > 0) {
        fallback_frame_dur_us = rescale_speed_ts(
            1, av_inv_q(src_guessed_fr), us_tb, speed_num, speed_den, AV_ROUND_NEAR_INF
        );
    }
    if (fallback_frame_dur_us <= 0) {
        int eff_fps = is_gif ? gif_fps : target_fps;
        fallback_frame_dur_us = AV_TIME_BASE / (eff_fps > 0 ? eff_fps : 30);
    }
    if (fallback_frame_dur_us < 1) {
        fallback_frame_dur_us = 1;
    }
    int64_t two_sec_v = av_rescale_q(2, sec_tb, v_tb);
    int64_t half_sec_v = av_rescale_q(500, ms_tb, v_tb);
    int64_t stitched_offset_v = 0;
    int64_t done_ticks = 0;
    int64_t last_v_in_us = AV_NOPTS_VALUE;
    int64_t last_v_enc_pts = AV_NOPTS_VALUE;
    int64_t last_v_dts = AV_NOPTS_VALUE;
    int64_t fallback_v_pts = 0;
    int v_graph_w = 0;
    int v_graph_h = 0;
    int v_graph_fmt = -1;

    for (size_t s = 0; s < segment_count; s++) {
        int64_t seg_start_v = segments[s].start_pts;
        int64_t seg_end_v = segments[s].end_pts;
        if (seg_end_v <= seg_start_v) continue;

        int64_t seg_start_us = av_rescale_q(seg_start_v, v_tb, us_tb);
        int64_t seg_end_us = av_rescale_q(seg_end_v, v_tb, us_tb);
        int64_t seg_out_offset_us = rescale_speed_ts(
            stitched_offset_v, v_tb, us_tb, speed_num, speed_den, AV_ROUND_NEAR_INF
        );

        rc = seek_video_segment_safe(in_fmt, v_idx, seg_start_v, v_tb, NULL);
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "transcode av_seek_frame segment", rc);
            goto cleanup;
        }
        avcodec_flush_buffers(v_dec);

        int audio_seg_done = 1;
        if (audio_aac_active) {
            avcodec_flush_buffers(audio_track.dec);
            int dec_sr = audio_track.dec->sample_rate > 0 ? audio_track.dec->sample_rate : 48000;
            AVRational dec_tb = {1, dec_sr};
            audio_track.seg_start_samples = av_rescale_q(seg_start_v, v_tb, dec_tb);
            audio_track.seg_end_samples = av_rescale_q(seg_end_v, v_tb, dec_tb);
            audio_track.seg_in_cursor_samples = audio_track.seg_start_samples;
            audio_track.seg_done = (audio_track.seg_end_samples <= audio_track.seg_start_samples) ? 1 : 0;
            audio_track.anchor_locked = 1;
            audio_seg_done = audio_track.seg_done;
        } else if (audio_passthru_active) {
            audio_seg_done = (seg_end_us <= seg_start_us) ? 1 : 0;
        }

        int video_done = 0;
        int64_t seg_fallback_pts = seg_start_v;
        int seg_eof = 0;

        while (!seg_eof) {
            int read_rc = av_read_frame(in_fmt, in_pkt);
            int flush_v_now = 0;
            int has_pending_v_pkt = 0;
            if (read_rc < 0) {
                seg_eof = 1;
                flush_v_now = 1;
            } else {
                if (is_cancelled(cancel_flag)) {
                    av_packet_unref(in_pkt);
                    set_err(err_buf, err_buf_len, "transcode cancelled");
                    rc = SHEAR_ERR_CANCELLED;
                    goto cleanup;
                }
                if (in_pkt->stream_index == a_idx && (audio_aac_active || audio_passthru_active)) {
                    if (audio_aac_active) {
                        if (!audio_track.seg_done) {
                            int64_t p_pts = (in_pkt->pts != AV_NOPTS_VALUE) ? in_pkt->pts : in_pkt->dts;
                            int64_t p_v_pts = (p_pts != AV_NOPTS_VALUE)
                                                  ? av_rescale_q(p_pts, in_fmt->streams[a_idx]->time_base, v_tb)
                                                  : seg_start_v;
                            if (p_v_pts >= seg_start_v - half_sec_v) {
                                rc = speed_audio_track_feed_packet(
                                    &audio_track,
                                    in_pkt,
                                    in_fmt->streams[a_idx]->time_base,
                                    speed_num,
                                    speed_den,
                                    out_fmt,
                                    last_out_dts,
                                    err_buf,
                                    err_buf_len
                                );
                                av_packet_unref(in_pkt);
                                if (rc < 0) goto cleanup;
                                audio_seg_done = audio_track.seg_done;
                            } else {
                                av_packet_unref(in_pkt);
                            }
                            if (video_done && (audio_seg_done || p_v_pts > seg_end_v + two_sec_v)) {
                                break;
                            }
                        } else {
                            av_packet_unref(in_pkt);
                            if (video_done) break;
                        }
                    } else if (audio_passthru_active) {
                        if (!audio_seg_done) {
                            AVStream *in_ast = in_fmt->streams[a_idx];
                            int64_t p_pts = (in_pkt->pts != AV_NOPTS_VALUE) ? in_pkt->pts : in_pkt->dts;
                            if (p_pts == AV_NOPTS_VALUE) {
                                av_packet_unref(in_pkt);
                                continue;
                            }
                            int64_t p_dts = (in_pkt->dts != AV_NOPTS_VALUE) ? in_pkt->dts : p_pts;
                            int64_t pkt_start_us = av_rescale_q(p_pts, in_ast->time_base, us_tb);
                            int64_t pkt_dur_us = 0;
                            if (in_pkt->duration > 0) {
                                pkt_dur_us = av_rescale_q(in_pkt->duration, in_ast->time_base, us_tb);
                            } else if (in_ast->codecpar->frame_size > 0 && in_ast->codecpar->sample_rate > 0) {
                                AVRational sr_tb = {1, in_ast->codecpar->sample_rate};
                                pkt_dur_us = av_rescale_q(in_ast->codecpar->frame_size, sr_tb, us_tb);
                            }
                            int64_t pkt_end_us = pkt_start_us + pkt_dur_us;

                            if ((pkt_dur_us > 0 && pkt_end_us <= seg_start_us) ||
                                (pkt_dur_us <= 0 && pkt_start_us < seg_start_us)) {
                                av_packet_unref(in_pkt);
                            } else if (pkt_start_us >= seg_end_us) {
                                audio_seg_done = 1;
                                av_packet_unref(in_pkt);
                                if (video_done) break;
                            } else {
                                int64_t pkt_dts_us = av_rescale_q(p_dts, in_ast->time_base, us_tb);
                                int64_t out_pts_us = (pkt_start_us - seg_start_us) + seg_out_offset_us;
                                int64_t out_dts_us = (pkt_dts_us - seg_start_us) + seg_out_offset_us;
                                if (out_pts_us < seg_out_offset_us) out_pts_us = seg_out_offset_us;
                                if (out_dts_us < seg_out_offset_us) out_dts_us = seg_out_offset_us;
                                if (out_pts_us < out_dts_us) out_pts_us = out_dts_us;

                                int64_t out_pts = av_rescale_q(out_pts_us, us_tb, out_ast->time_base);
                                int64_t out_dts = av_rescale_q(out_dts_us, us_tb, out_ast->time_base);
                                int64_t out_dur = (in_pkt->duration > 0)
                                                      ? av_rescale_q(in_pkt->duration, in_ast->time_base, out_ast->time_base)
                                                      : 0;
                                if (in_pkt->duration > 0 && out_dur <= 0) {
                                    out_dur = 1;
                                }

                                int a_out_idx = out_ast->index;
                                if (last_out_dts[a_out_idx] != AV_NOPTS_VALUE &&
                                    out_dts <= last_out_dts[a_out_idx]) {
                                    int64_t bump = (last_out_dts[a_out_idx] + 1) - out_dts;
                                    out_dts += bump;
                                    if (out_pts < out_dts) out_pts = out_dts;
                                }
                                if (out_pts < out_dts) out_pts = out_dts;
                                last_out_dts[a_out_idx] = out_dts;

                                in_pkt->pts = out_pts;
                                in_pkt->dts = out_dts;
                                in_pkt->duration = out_dur;
                                in_pkt->stream_index = a_out_idx;
                                in_pkt->pos = -1;

                                rc = av_interleaved_write_frame(out_fmt, in_pkt);
                                av_packet_unref(in_pkt);
                                if (rc < 0) {
                                    set_av_err(err_buf, err_buf_len, "transcode audio passthru write", rc);
                                    goto cleanup;
                                }
                            }
                            if (video_done && (audio_seg_done || pkt_start_us > seg_end_us + 2000000LL)) {
                                break;
                            }
                        } else {
                            av_packet_unref(in_pkt);
                            if (video_done) break;
                        }
                    }
                    continue;
                }
                if (in_pkt->stream_index != v_idx) {
                    av_packet_unref(in_pkt);
                    continue;
                }
                if (video_done) {
                    int64_t p_pts = (in_pkt->pts != AV_NOPTS_VALUE) ? in_pkt->pts : in_pkt->dts;
                    av_packet_unref(in_pkt);
                    if (audio_seg_done || (p_pts != AV_NOPTS_VALUE && p_pts > seg_end_v + two_sec_v)) {
                        break;
                    }
                    continue;
                }
                rc = avcodec_send_packet(v_dec, in_pkt);
                if (rc == AVERROR(EAGAIN)) {
                    has_pending_v_pkt = 1;
                    rc = SHEAR_OK;
                } else {
                    av_packet_unref(in_pkt);
                    if (rc < 0) {
                        set_av_err(err_buf, err_buf_len, "transcode video avcodec_send_packet", rc);
                        goto cleanup;
                    }
                }
            }

            if (flush_v_now && !video_done) {
                avcodec_send_packet(v_dec, NULL);
            }

            while (!video_done) {
                rc = avcodec_receive_frame(v_dec, dec_v_frame);
                if (rc == AVERROR(EAGAIN)) {
                    rc = SHEAR_OK;
                    if (has_pending_v_pkt) {
                        has_pending_v_pkt = 0;
                        rc = avcodec_send_packet(v_dec, in_pkt);
                        av_packet_unref(in_pkt);
                        if (rc < 0) {
                            set_av_err(err_buf, err_buf_len, "transcode video avcodec_send_packet retry", rc);
                            goto cleanup;
                        }
                        continue;
                    }
                    break;
                }
                if (rc == AVERROR_EOF) {
                    rc = SHEAR_OK;
                    break;
                }
                if (rc < 0) {
                    set_av_err(err_buf, err_buf_len, "transcode video avcodec_receive_frame", rc);
                    goto cleanup;
                }

                int64_t fpts = (dec_v_frame->best_effort_timestamp != AV_NOPTS_VALUE)
                                   ? dec_v_frame->best_effort_timestamp
                                   : dec_v_frame->pts;
                if (fpts == AV_NOPTS_VALUE) {
                    fpts = seg_fallback_pts++;
                } else {
                    seg_fallback_pts = fpts + 1;
                }

                if (fpts < seg_start_v) {
                    av_frame_unref(dec_v_frame);
                    continue;
                }
                if (fpts >= seg_end_v) {
                    video_done = 1;
                    av_frame_unref(dec_v_frame);
                    if (has_pending_v_pkt) {
                        av_packet_unref(in_pkt);
                        has_pending_v_pkt = 0;
                    }
                    break;
                }

                int frame_is_hdr = src_is_hdr ||
                                   dec_v_frame->color_trc == AVCOL_TRC_SMPTE2084 ||
                                   dec_v_frame->color_trc == AVCOL_TRC_ARIB_STD_B67;
                if (frame_is_hdr) {
                    if (dec_v_frame->color_trc == AVCOL_TRC_UNSPECIFIED) {
                        dec_v_frame->color_trc = in_vst->codecpar->color_trc;
                    }
                    if (dec_v_frame->color_primaries == AVCOL_PRI_UNSPECIFIED) {
                        dec_v_frame->color_primaries = (in_vst->codecpar->color_primaries != AVCOL_PRI_UNSPECIFIED)
                                                           ? in_vst->codecpar->color_primaries
                                                           : AVCOL_PRI_BT2020;
                    }
                    if (dec_v_frame->colorspace == AVCOL_SPC_UNSPECIFIED) {
                        dec_v_frame->colorspace = (in_vst->codecpar->color_space != AVCOL_SPC_UNSPECIFIED)
                                                      ? in_vst->codecpar->color_space
                                                      : AVCOL_SPC_BT2020_NCL;
                    }
                }

                if (!v_graph ||
                    (!is_gif && (dec_v_frame->width != v_graph_w ||
                                 dec_v_frame->height != v_graph_h ||
                                 dec_v_frame->format != v_graph_fmt))) {
                    if (v_graph && !is_gif) {
                        av_buffersrc_add_frame_flags(v_src_ctx, NULL, 0);
                        rc = transcode_drain_video_sink(
                            v_sink_ctx,
                            v_enc,
                            v_bsf,
                            out_fmt,
                            out_vst,
                            filt_v_frame,
                            out_pkt,
                            &last_v_enc_pts,
                            &last_v_dts,
                            &fallback_v_pts,
                            err_buf,
                            err_buf_len
                        );
                        avfilter_graph_free(&v_graph);
                        v_src_ctx = NULL;
                        v_sink_ctx = NULL;
                        if (rc < 0) {
                            av_frame_unref(dec_v_frame);
                            goto cleanup;
                        }
                    }

                    char geometry_prefix[192];
                    format_geometry_prefix(
                        total_rot_cw,
                        options,
                        dec_v_frame,
                        src_w,
                        src_h,
                        geometry_prefix,
                        sizeof(geometry_prefix)
                    );
                    const char *pix_name = av_get_pix_fmt_name(mp4_pix_fmt);
                    char v_descr[768];
                    transcode_format_video_descr(
                        is_gif,
                        frame_is_hdr,
                        geometry_prefix,
                        target_fps,
                        mp4_out_w,
                        mp4_out_h,
                        pix_name,
                        gif_fps,
                        gif_max_width,
                        gif_max_height,
                        v_descr,
                        sizeof(v_descr)
                    );

                    rc = transcode_build_video_graph(
                        &v_graph, &v_src_ctx, &v_sink_ctx, dec_v_frame, v_descr, err_buf, err_buf_len
                    );
                    if (rc < 0) {
                        av_frame_unref(dec_v_frame);
                        goto cleanup;
                    }
                    v_graph_w = dec_v_frame->width;
                    v_graph_h = dec_v_frame->height;
                    v_graph_fmt = dec_v_frame->format;

                    if (is_gif && !header_written) {
                        int gif_w = av_buffersink_get_w(v_sink_ctx);
                        int gif_h = av_buffersink_get_h(v_sink_ctx);
                        const AVCodec *gif_enc = avcodec_find_encoder(AV_CODEC_ID_GIF);
                        if (!gif_enc) {
                            av_frame_unref(dec_v_frame);
                            set_err(err_buf, err_buf_len, "LGPL GIF encoder unavailable");
                            rc = AVERROR_ENCODER_NOT_FOUND;
                            goto cleanup;
                        }
                        v_enc = avcodec_alloc_context3(gif_enc);
                        if (!v_enc) {
                            av_frame_unref(dec_v_frame);
                            rc = AVERROR(ENOMEM);
                            goto cleanup;
                        }
                        v_enc->width = gif_w > 0 ? gif_w : dec_v_frame->width;
                        v_enc->height = gif_h > 0 ? gif_h : dec_v_frame->height;
                        v_enc->pix_fmt = AV_PIX_FMT_PAL8;
                        v_enc->time_base.num = 1;
                        v_enc->time_base.den = 100;
                        v_enc->framerate.num = gif_fps;
                        v_enc->framerate.den = 1;
                        rc = avcodec_open2(v_enc, gif_enc, NULL);
                        if (rc < 0) {
                            av_frame_unref(dec_v_frame);
                            set_av_err(err_buf, err_buf_len, "transcode gif enc open", rc);
                            goto cleanup;
                        }
                        out_vst = avformat_new_stream(out_fmt, NULL);
                        if (!out_vst) {
                            av_frame_unref(dec_v_frame);
                            rc = AVERROR(ENOMEM);
                            goto cleanup;
                        }
                        rc = avcodec_parameters_from_context(out_vst->codecpar, v_enc);
                        if (rc < 0) {
                            av_frame_unref(dec_v_frame);
                            set_av_err(err_buf, err_buf_len, "transcode gif parameters_from_context", rc);
                            goto cleanup;
                        }
                        out_vst->time_base = v_enc->time_base;
                        out_vst->avg_frame_rate = v_enc->framerate;

                        if (!(out_fmt->oformat->flags & AVFMT_NOFILE)) {
                            rc = avio_open(&out_fmt->pb, dst_path_utf8, AVIO_FLAG_WRITE);
                            if (rc < 0) {
                                av_frame_unref(dec_v_frame);
                                set_av_err(err_buf, err_buf_len, "transcode gif avio_open", rc);
                                goto cleanup;
                            }
                        }
                        AVDictionary *mux_opts = NULL;
                        av_dict_set(&mux_opts, "loop", "0", 0);
                        rc = avformat_write_header(out_fmt, &mux_opts);
                        av_dict_free(&mux_opts);
                        if (rc < 0) {
                            av_frame_unref(dec_v_frame);
                            set_av_err(err_buf, err_buf_len, "transcode gif avformat_write_header", rc);
                            goto cleanup;
                        }
                        header_written = 1;
                    }
                }

                int64_t scaled_us = rescale_speed_ts(
                    stitched_offset_v + (fpts - seg_start_v),
                    v_tb,
                    us_tb,
                    speed_num,
                    speed_den,
                    AV_ROUND_NEAR_INF
                );
                if (last_v_in_us != AV_NOPTS_VALUE && scaled_us <= last_v_in_us) {
                    scaled_us = last_v_in_us + 1;
                }
                last_v_in_us = scaled_us;
                int64_t frame_dur_us = 0;
                if (dec_v_frame->duration > 0) {
                    frame_dur_us = rescale_speed_ts(
                        dec_v_frame->duration,
                        v_tb,
                        us_tb,
                        speed_num,
                        speed_den,
                        AV_ROUND_NEAR_INF
                    );
                }
                if (frame_dur_us <= 0) {
                    frame_dur_us = fallback_frame_dur_us;
                }
                if (frame_dur_us < 1) {
                    frame_dur_us = 1;
                }
                dec_v_frame->pts = scaled_us;
                dec_v_frame->duration = frame_dur_us;
                dec_v_frame->pict_type = AV_PICTURE_TYPE_NONE;

                rc = av_buffersrc_add_frame_flags(v_src_ctx, dec_v_frame, AV_BUFFERSRC_FLAG_KEEP_REF);
                av_frame_unref(dec_v_frame);
                if (rc < 0) {
                    set_av_err(err_buf, err_buf_len, "transcode video av_buffersrc_add_frame_flags", rc);
                    goto cleanup;
                }

                rc = transcode_drain_video_sink(
                    v_sink_ctx,
                    v_enc,
                    v_bsf,
                    out_fmt,
                    out_vst,
                    filt_v_frame,
                    out_pkt,
                    &last_v_enc_pts,
                    &last_v_dts,
                    &fallback_v_pts,
                    err_buf,
                    err_buf_len
                );
                if (rc < 0) {
                    goto cleanup;
                }

                if (progress_cb && total_cut_ticks > 0) {
                    int64_t seg_prog = fpts - seg_start_v;
                    if (seg_prog < 0) seg_prog = 0;
                    double cap = is_gif ? 0.85 : 0.98;
                    double frac = ((double)(done_ticks + seg_prog) / (double)total_cut_ticks) * cap;
                    if (frac > cap) frac = cap;
                    progress_cb(frac, progress_user_data);
                }
            }

            if (has_pending_v_pkt) {
                av_packet_unref(in_pkt);
            }
            if (video_done && audio_seg_done) {
                break;
            }
        }

        if (audio_aac_active && !audio_track.seg_done) {
            rc = speed_audio_track_flush_segment_decoder(
                &audio_track,
                in_fmt->streams[a_idx]->time_base,
                speed_num,
                speed_den,
                out_fmt,
                last_out_dts,
                err_buf,
                err_buf_len
            );
            if (rc < 0) goto cleanup;
        }

        stitched_offset_v += (seg_end_v - seg_start_v);
        done_ticks += (seg_end_v - seg_start_v);
    }

    if (!v_graph || !header_written) {
        set_err(err_buf, err_buf_len, "no video frames decoded in selected segments");
        rc = AVERROR_INVALIDDATA;
        goto cleanup;
    }

    rc = av_buffersrc_add_frame_flags(v_src_ctx, NULL, 0);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "transcode video filtergraph EOF", rc);
        goto cleanup;
    }
    rc = transcode_drain_video_sink(
        v_sink_ctx,
        v_enc,
        v_bsf,
        out_fmt,
        out_vst,
        filt_v_frame,
        out_pkt,
        &last_v_enc_pts,
        &last_v_dts,
        &fallback_v_pts,
        err_buf,
        err_buf_len
    );
    if (rc < 0) goto cleanup;

    rc = transcode_encode_video_frame(
        v_enc, v_bsf, out_fmt, out_vst, NULL, out_pkt, &last_v_dts, &fallback_v_pts, err_buf, err_buf_len
    );
    if (rc < 0) goto cleanup;

    if (audio_aac_active) {
        rc = speed_audio_track_finish(&audio_track, out_fmt, last_out_dts, err_buf, err_buf_len);
        if (rc < 0) goto cleanup;
    }

    rc = av_write_trailer(out_fmt);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "transcode av_write_trailer", rc);
        goto cleanup;
    }

    if (progress_cb) {
        progress_cb(1.0, progress_user_data);
    }

cleanup:
    if (audio_aac_active) {
        speed_audio_track_free(&audio_track);
    }
    free(last_out_dts);
    if (filt_v_frame) av_frame_free(&filt_v_frame);
    if (dec_v_frame) av_frame_free(&dec_v_frame);
    if (out_pkt) av_packet_free(&out_pkt);
    if (in_pkt) av_packet_free(&in_pkt);
    if (v_graph) avfilter_graph_free(&v_graph);
    av_bsf_free(&v_bsf);
    if (v_enc) avcodec_free_context(&v_enc);
    if (v_dec) avcodec_free_context(&v_dec);
    if (out_fmt) {
        if (!(out_fmt->oformat->flags & AVFMT_NOFILE) && out_fmt->pb) {
            avio_closep(&out_fmt->pb);
        }
        avformat_free_context(out_fmt);
    }
    if (in_fmt) avformat_close_input(&in_fmt);
    return rc;
}

/* A test's failing disk: in one check of shear_test_verify_cold_seek_with_read_fault, every read
   that would return a packet at or past `at_sec` into the file fails with EIO instead, or only the
   first such read when `once` is set. */
typedef struct ShearReadFault {
    double at_sec;
    int once;
    int fired;
} ShearReadFault;

/* Reads `fmt`'s next packet as av_read_frame does, or fails where `fault`, NULL outside tests,
   says. */
static int verify_read_frame(AVFormatContext *fmt, AVPacket *pkt, ShearReadFault *fault) {
    int rc = av_read_frame(fmt, pkt);
    if (rc < 0 || !fault || (fault->once && fault->fired)) return rc;
    int64_t ts = pkt->pts != AV_NOPTS_VALUE ? pkt->pts : pkt->dts;
    if (ts == AV_NOPTS_VALUE) return rc;
    AVRational us_tb = {1, AV_TIME_BASE};
    int64_t at_us = av_rescale_q(ts, fmt->streams[pkt->stream_index]->time_base, us_tb);
    if (fmt->start_time != AV_NOPTS_VALUE) at_us -= fmt->start_time;
    if (at_us < (int64_t)(fault->at_sec * AV_TIME_BASE)) return rc;
    av_packet_unref(pkt);
    fault->fired = 1;
    return AVERROR(EIO);
}

/* Whether a frame of stream `stream_idx` decodes after a seek to `seek_sec`, reading on toward
   `target_sec` when it lies ahead: 1 when one does, 0 when none does, or the error of a read that
   failed before it did. */
static int decode_one_stream_frame_at(
    AVFormatContext *fmt,
    int stream_idx,
    AVCodecContext *dec,
    double seek_sec,
    double target_sec,
    int max_packets,
    ShearReadFault *fault
) {
    AVStream *st = fmt->streams[stream_idx];
    AVRational us_tb = {1, 1000000};
    int64_t seek_ts = av_rescale_q((int64_t)(seek_sec * 1000000.0), us_tb, st->time_base);
    int64_t target_ts = av_rescale_q((int64_t)(target_sec * 1000000.0), us_tb, st->time_base);
    if (st->start_time != AV_NOPTS_VALUE) {
        seek_ts += st->start_time;
        target_ts += st->start_time;
    }
    if (seek_sec <= 0.0) {
        seek_to_stream_start(fmt, stream_idx);
    } else if (av_seek_frame(fmt, stream_idx, seek_ts, AVSEEK_FLAG_BACKWARD) < 0) {
        seek_to_stream_start(fmt, stream_idx);
    } else {
        avformat_flush(fmt);
    }
    avcodec_flush_buffers(dec);

    AVPacket *pkt = av_packet_alloc();
    AVFrame *frame = av_frame_alloc();
    if (!pkt || !frame) {
        av_frame_free(&frame);
        av_packet_free(&pkt);
        return 0;
    }
    int got_frame = 0;
    int reached_target = 0;
    int64_t last_fpts = AV_NOPTS_VALUE;
    int packets_seen = 0;
    int seek_forward = (target_sec > seek_sec + 0.05);

    int read_rc = 0;
    while (packets_seen < max_packets && (read_rc = verify_read_frame(fmt, pkt, fault)) >= 0) {
        if (pkt->stream_index == stream_idx) {
            packets_seen++;
            if (avcodec_send_packet(dec, pkt) >= 0) {
                while (avcodec_receive_frame(dec, frame) == 0) {
                    got_frame = 1;
                    int64_t fpts = (frame->best_effort_timestamp != AV_NOPTS_VALUE)
                                       ? frame->best_effort_timestamp
                                       : frame->pts;
                    if (fpts != AV_NOPTS_VALUE) {
                        last_fpts = fpts;
                    }
                    av_frame_unref(frame);
                    if (!seek_forward || fpts == AV_NOPTS_VALUE || fpts >= target_ts) {
                        reached_target = 1;
                        av_packet_unref(pkt);
                        goto done;
                    }
                }
            }
        }
        av_packet_unref(pkt);
    }
    if (read_rc < 0 && read_rc != AVERROR_EOF) {
        av_frame_free(&frame);
        av_packet_free(&pkt);
        return read_rc;
    }

    if (!got_frame || (seek_forward && !reached_target)) {
        avcodec_send_packet(dec, NULL);
        while (avcodec_receive_frame(dec, frame) == 0) {
            got_frame = 1;
            int64_t fpts = (frame->best_effort_timestamp != AV_NOPTS_VALUE)
                               ? frame->best_effort_timestamp
                               : frame->pts;
            if (fpts != AV_NOPTS_VALUE) {
                last_fpts = fpts;
                if (fpts >= target_ts) {
                    reached_target = 1;
                }
            }
            av_frame_unref(frame);
        }
    }

done:
    av_frame_free(&frame);
    av_packet_free(&pkt);
    if (!got_frame) {
        return 0;
    }
    if (seek_forward && !reached_target && seek_sec <= 0.0 && last_fpts != AV_NOPTS_VALUE) {
        int64_t max_shortfall = av_rescale_q(1500000, us_tb, st->time_base);
        if (target_ts - last_fpts > max_shortfall) {
            return 0;
        }
    }
    return 1;
}

/* Whether audio stream `stream_idx` decodes from `probe_sec` on: after a seek there a frame decodes,
   and no packet or read fails between it and the first frame at or past the probe. A decoder may
   refuse the packets a seek lands in before its first frame, so those are forgiven. On failure
   `*out_err` holds the decoder's or the demuxer's error, or 0 when nothing decoded. `*out_saw_pkt`
   says whether any packet of it was read there: past the end of a track shorter than the file, the
   file ends first. */
static int audio_decodes_at(
    AVFormatContext *fmt,
    int stream_idx,
    AVCodecContext *dec,
    double probe_sec,
    ShearReadFault *fault,
    int *out_err,
    int *out_saw_pkt
) {
    AVStream *st = fmt->streams[stream_idx];
    AVRational us_tb = {1, AV_TIME_BASE};
    int64_t probe_us = (int64_t)(probe_sec * AV_TIME_BASE);
    int64_t base_us = fmt->start_time != AV_NOPTS_VALUE ? fmt->start_time : 0;
    int64_t target_ts = av_rescale_q(probe_us, us_tb, st->time_base);
    if (st->start_time != AV_NOPTS_VALUE) {
        target_ts += st->start_time;
    }
    /* The default stream's index (a video's keyframes in Matroska) finds the audio of any moment. */
    if (probe_sec <= 0.0 || av_seek_frame(fmt, -1, base_us + probe_us, AVSEEK_FLAG_BACKWARD) < 0) {
        seek_to_stream_start(fmt, stream_idx);
    } else {
        avformat_flush(fmt);
    }
    avcodec_flush_buffers(dec);

    AVPacket *pkt = av_packet_alloc();
    AVFrame *frame = av_frame_alloc();
    if (!pkt || !frame) {
        av_frame_free(&frame);
        av_packet_free(&pkt);
        *out_err = AVERROR(ENOMEM);
        return 0;
    }
    int decoded = 0;
    int reached = 0;
    *out_err = 0;
    *out_saw_pkt = 0;
    while (!reached && !*out_err) {
        int read_rc = verify_read_frame(fmt, pkt, fault);
        if (read_rc < 0) {
            /* Only the file's end shows that the track ended before the probe. */
            if (read_rc != AVERROR_EOF) *out_err = read_rc;
            break;
        }
        if (pkt->stream_index == stream_idx) {
            *out_saw_pkt = 1;
            int rc = avcodec_send_packet(dec, pkt);
            while (rc >= 0 && (rc = avcodec_receive_frame(dec, frame)) >= 0) {
                decoded = 1;
                int64_t pts = frame->best_effort_timestamp != AV_NOPTS_VALUE ? frame->best_effort_timestamp : frame->pts;
                reached = reached || pts == AV_NOPTS_VALUE || pts >= target_ts;
                av_frame_unref(frame);
            }
            if (rc < 0 && rc != AVERROR(EAGAIN) && rc != AVERROR_EOF && decoded) {
                *out_err = rc;
            }
        }
        av_packet_unref(pkt);
    }
    if (!decoded && !*out_err && avcodec_send_packet(dec, NULL) >= 0) {
        while (avcodec_receive_frame(dec, frame) >= 0) {
            decoded = 1;
            av_frame_unref(frame);
        }
    }
    av_frame_free(&frame);
    av_packet_free(&pkt);
    return decoded && !*out_err;
}

/* Checks that every audio stream of `fmt` but `skip_idx` decodes at each of `probes` and at
   `near_end_sec` (when positive), or near its own end when it knows that is earlier, writing why one
   does not. A stream with no decoder here is copied, not checked. A probe that reaches the file's
   end without a packet of a stream is past that stream's end (Matroska often keeps no track
   length), so passes: the first probe, at 0, reads its packets if it has any. */
static int verify_audio_streams(
    AVFormatContext *fmt,
    int skip_idx,
    const double *probes,
    size_t n_probes,
    double near_end_sec,
    ShearReadFault *fault,
    char *err_buf,
    size_t err_buf_len
) {
    int track = 0;
    for (unsigned int i = 0; i < fmt->nb_streams; i++) {
        AVStream *st = fmt->streams[i];
        if (st->codecpar->codec_type != AVMEDIA_TYPE_AUDIO) continue;
        track++;
        const AVCodec *codec = avcodec_find_decoder(st->codecpar->codec_id);
        if ((int)i == skip_idx || !codec) continue;
        AVCodecContext *dec = avcodec_alloc_context3(codec);
        if (!dec) return AVERROR(ENOMEM);
        int rc = avcodec_parameters_to_context(dec, st->codecpar);
        if (rc >= 0) rc = avcodec_open2(dec, codec, NULL);
        if (rc < 0) {
            set_av_err(err_buf, err_buf_len, "avcodec_open2 verify audio", rc);
            avcodec_free_context(&dec);
            return rc;
        }
        for (size_t p = 0; p <= n_probes; p++) {
            double at = p < n_probes ? probes[p] : near_end_sec;
            if (p == n_probes && at <= 0.0) break;
            if (p == n_probes && st->duration != AV_NOPTS_VALUE && st->duration > 0) {
                double track_sec = (double)st->duration * av_q2d(st->time_base);
                if (track_sec > 0.25 && track_sec - 0.15 < at) at = track_sec - 0.15;
            }
            int err = 0;
            int saw_pkt = 0;
            if (!audio_decodes_at(fmt, (int)i, dec, at, fault, &err, &saw_pkt) && (saw_pkt || err < 0)) {
                char reason[AV_ERROR_MAX_STRING_SIZE] = "no frame decodes";
                if (err < 0) av_strerror(err, reason, sizeof(reason));
                snprintf(err_buf, err_buf_len, "cold-seek decode of audio track %d failed at %.3fs (%s)", track, at, reason);
                avcodec_free_context(&dec);
                return AVERROR_INVALIDDATA;
            }
        }
        avcodec_free_context(&dec);
    }
    return SHEAR_OK;
}

/* shear_verify_cold_seek, whose reads fail where `primary_fault` says while it decodes the primary
   stream (the picture, or an audio-only file's sound) and where `audio_fault` says while it checks
   the audio tracks beside it. */
static int verify_cold_seek(
    const char *path_utf8,
    const double *probe_times_sec,
    size_t probe_count,
    ShearReadFault *primary_fault,
    ShearReadFault *audio_fault,
    ShearVerifyResult *out_result,
    char *err_buf,
    size_t err_buf_len
) {
    if (!path_utf8 || !out_result) {
        set_err(err_buf, err_buf_len, "invalid arguments to shear_verify_cold_seek");
        return SHEAR_ERR_INVALID_ARG;
    }
    memset(out_result, 0, sizeof(*out_result));

    av_log_set_level(AV_LOG_ERROR);

    AVFormatContext *fmt = NULL;
    AVCodecContext *dec = NULL;
    int rc = avformat_open_input(&fmt, path_utf8, NULL, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "verify open", rc);
        return rc;
    }
    rc = avformat_find_stream_info(fmt, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "verify find_stream_info", rc);
        avformat_close_input(&fmt);
        return rc;
    }

    int has_video_stream = 0;
    int first_video_idx = -1;
    for (unsigned int i = 0; i < fmt->nb_streams; i++) {
        const AVStream *st = fmt->streams[i];
        if (st->codecpar->codec_type == AVMEDIA_TYPE_VIDEO &&
            (st->disposition & AV_DISPOSITION_ATTACHED_PIC) == 0) {
            has_video_stream = 1;
            if (first_video_idx < 0) {
                first_video_idx = (int)i;
            }
        }
    }
    int v_idx = find_primary_video_stream(fmt);
    if (v_idx < 0 && has_video_stream) {
        v_idx = first_video_idx;
    }
    int target_idx = v_idx;
    int is_audio_only = 0;
    if (!has_video_stream && v_idx < 0) {
        int a_idx = av_find_best_stream(fmt, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0);
        if (a_idx < 0) {
            set_err(err_buf, err_buf_len, "verified file has no video or audio stream");
            avformat_close_input(&fmt);
            return SHEAR_ERR_NO_VIDEO;
        }
        target_idx = a_idx;
        is_audio_only = 1;
    }

    AVStream *tst = fmt->streams[target_idx];
    out_result->stream_count = (int32_t)fmt->nb_streams;
    out_result->video_stream_index = is_audio_only ? -1 : v_idx;
    out_result->rotation_deg = is_audio_only ? 0 : detect_stream_rotation_deg(tst);
    if (fmt->duration != AV_NOPTS_VALUE && fmt->duration > 0) {
        out_result->duration_us = fmt->duration;
    } else if (tst->duration != AV_NOPTS_VALUE && tst->duration > 0) {
        AVRational us_tb = {1, AV_TIME_BASE};
        out_result->duration_us = av_rescale_q(tst->duration, tst->time_base, us_tb);
    } else {
        out_result->duration_us = 0;
    }

    const AVCodec *codec = avcodec_find_decoder(tst->codecpar->codec_id);
    if (!codec) {
        set_err(err_buf, err_buf_len, "no decoder available for verified stream codec");
        avformat_close_input(&fmt);
        return AVERROR_DECODER_NOT_FOUND;
    }

    dec = avcodec_alloc_context3(codec);
    if (!dec) {
        avformat_close_input(&fmt);
        return AVERROR(ENOMEM);
    }
    rc = avcodec_parameters_to_context(dec, tst->codecpar);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "avcodec_parameters_to_context", rc);
        avcodec_free_context(&dec);
        avformat_close_input(&fmt);
        return rc;
    }
    if (!is_audio_only) {
        dec->thread_count = 2;
    }
    rc = avcodec_open2(dec, codec, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "avcodec_open2 verify", rc);
        avcodec_free_context(&dec);
        avformat_close_input(&fmt);
        return rc;
    }

    double default_probes[2] = {0.0, 0.0};
    const double *probes = probe_times_sec;
    size_t n_probes = probe_count;
    if (!probes || n_probes == 0) {
        double dur_sec = (out_result->duration_us > 0) ? ((double)out_result->duration_us / 1000000.0) : 0.0;
        default_probes[0] = 0.0;
        default_probes[1] = (dur_sec > 0.25) ? (dur_sec - 0.15) : 0.0;
        probes = default_probes;
        n_probes = (dur_sec > 0.25) ? 2 : 1;
    }

    int allow_backoff = is_audio_only || is_unindexed_or_mpeg_format(fmt, tst);
    int decoded = 0;
    for (size_t i = 0; i < n_probes; i++) {
        int ok = decode_one_stream_frame_at(fmt, target_idx, dec, probes[i], probes[i], 300, primary_fault);
        if (ok == 0 && allow_backoff && probes[i] > 0.0) {
            /* Indexless/transport containers (.ts/.m2ts, raw audio) can seek past the final
             * keyframe near EOF; step backward and decode forward toward the probe timestamp. */
            double retries[3];
            size_t n_retries = 0;
            if (probes[i] > 2.0) {
                retries[n_retries++] = probes[i] - 2.0;
            }
            retries[n_retries++] = probes[i] * 0.5;
            retries[n_retries++] = 0.0;
            for (size_t r = 0; r < n_retries && ok == 0; r++) {
                int budget = (retries[r] <= 0.0) ? 1500 : 600;
                ok = decode_one_stream_frame_at(fmt, target_idx, dec, retries[r], probes[i], budget, primary_fault);
            }
        }
        if (ok < 0) {
            char reason[AV_ERROR_MAX_STRING_SIZE];
            av_strerror(ok, reason, sizeof(reason));
            snprintf(err_buf, err_buf_len, "cold-seek decode failed at %.3fs (%s)", probes[i], reason);
        } else if (ok == 0) {
            snprintf(err_buf, err_buf_len, "cold-seek decode failed at %.3fs", probes[i]);
        }
        if (ok <= 0) {
            avcodec_free_context(&dec);
            avformat_close_input(&fmt);
            return AVERROR_INVALIDDATA;
        }
        decoded++;
    }
    out_result->decoded_probe_frames = decoded;
    avcodec_free_context(&dec);

    /* A picture that decodes says nothing of the sound beside it: every audio track must decode at
       the same probes and near the end, where the last clip plays. */
    double dur_sec = out_result->duration_us > 0 ? (double)out_result->duration_us / 1000000.0 : 0.0;
    rc = verify_audio_streams(
        fmt,
        is_audio_only ? target_idx : -1,
        probes,
        n_probes,
        dur_sec > 0.25 ? dur_sec - 0.15 : 0.0,
        audio_fault,
        err_buf,
        err_buf_len
    );
    avformat_close_input(&fmt);
    return rc;
}

int shear_verify_cold_seek(
    const char *path_utf8,
    const double *probe_times_sec,
    size_t probe_count,
    ShearVerifyResult *out_result,
    char *err_buf,
    size_t err_buf_len
) {
    return verify_cold_seek(path_utf8, probe_times_sec, probe_count, NULL, NULL, out_result, err_buf, err_buf_len);
}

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
) {
    ShearReadFault fault = {fault_at_sec, fault_once != 0, 0};
    return verify_cold_seek(
        path_utf8,
        probe_times_sec,
        probe_count,
        in_audio_check ? NULL : &fault,
        in_audio_check ? &fault : NULL,
        out_result,
        err_buf,
        err_buf_len
    );
}

int shear_extract_audio_peaks(
    const char *path_utf8,
    int32_t audio_stream_index,
    int32_t samples_per_bin,
    const volatile int32_t *cancel_flag,
    ShearPeakChunkCb chunk_cb,
    void *chunk_user_data,
    char *err_buf,
    size_t err_buf_len
) {
    if (!path_utf8 || !chunk_cb || samples_per_bin <= 0) {
        set_err(err_buf, err_buf_len, "invalid args to shear_extract_audio_peaks");
        return SHEAR_ERR_INVALID_ARG;
    }

    av_log_set_level(AV_LOG_ERROR);

    AVFormatContext *fmt = NULL;
    AVCodecContext *dec = NULL;
    SwrContext *swr = NULL;
    AVPacket *pkt = NULL;
    AVFrame *frame = NULL;
    int16_t *pcm_buf = NULL;
    int pcm_cap = 0;
    int rc = SHEAR_OK;

    rc = avformat_open_input(&fmt, path_utf8, NULL, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "waveform open", rc);
        goto cleanup;
    }
    rc = avformat_find_stream_info(fmt, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "waveform find_stream_info", rc);
        goto cleanup;
    }

    int a_idx = audio_stream_index;
    if (a_idx < 0) {
        a_idx = av_find_best_stream(fmt, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0);
    }
    if (a_idx < 0 || (unsigned int)a_idx >= fmt->nb_streams) {
        set_err(err_buf, err_buf_len, "no audio stream available");
        rc = SHEAR_ERR_NO_AUDIO;
        goto cleanup;
    }

    /* Discard video and all non-target streams so demux skips video bytes */
    for (unsigned int i = 0; i < fmt->nb_streams; i++) {
        if ((int)i != a_idx) {
            fmt->streams[i]->discard = AVDISCARD_ALL;
        }
    }

    AVStream *ast = fmt->streams[a_idx];
    const AVCodec *codec = avcodec_find_decoder(ast->codecpar->codec_id);
    if (!codec) {
        set_err(err_buf, err_buf_len, "audio decoder not found");
        rc = AVERROR_DECODER_NOT_FOUND;
        goto cleanup;
    }
    dec = avcodec_alloc_context3(codec);
    if (!dec) {
        rc = AVERROR(ENOMEM);
        goto cleanup;
    }
    rc = avcodec_parameters_to_context(dec, ast->codecpar);
    if (rc < 0) goto cleanup;
    rc = avcodec_open2(dec, codec, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "audio avcodec_open2", rc);
        goto cleanup;
    }

    AVChannelLayout out_layout;
    av_channel_layout_default(&out_layout, 1);
    rc = swr_alloc_set_opts2(
        &swr,
        &out_layout,
        AV_SAMPLE_FMT_S16,
        dec->sample_rate > 0 ? dec->sample_rate : 48000,
        &dec->ch_layout,
        dec->sample_fmt,
        dec->sample_rate > 0 ? dec->sample_rate : 48000,
        0,
        NULL
    );
    av_channel_layout_uninit(&out_layout);
    if (rc < 0 || swr_init(swr) < 0) {
        set_err(err_buf, err_buf_len, "swr_init failed");
        rc = AVERROR(EINVAL);
        goto cleanup;
    }

    pkt = av_packet_alloc();
    frame = av_frame_alloc();
    if (!pkt || !frame) {
        rc = AVERROR(ENOMEM);
        goto cleanup;
    }

    ShearPeak chunk[512];
    size_t chunk_len = 0;
    int32_t bin_acc = 0;
    int16_t cur_min = 32767;
    int16_t cur_max = -32768;
    uint64_t sum_sq = 0;

    while (av_read_frame(fmt, pkt) >= 0) {
        if (is_cancelled(cancel_flag)) {
            av_packet_unref(pkt);
            rc = SHEAR_ERR_CANCELLED;
            goto cleanup;
        }
        if (pkt->stream_index != a_idx) {
            av_packet_unref(pkt);
            continue;
        }
        if (avcodec_send_packet(dec, pkt) >= 0) {
            while (avcodec_receive_frame(dec, frame) == 0) {
                int out_samples = swr_get_out_samples(swr, frame->nb_samples);
                if (out_samples > pcm_cap) {
                    int16_t *grown = (int16_t *)realloc(pcm_buf, (size_t)out_samples * sizeof(int16_t));
                    if (!grown) {
                        av_packet_unref(pkt);
                        rc = AVERROR(ENOMEM);
                        goto cleanup;
                    }
                    pcm_buf = grown;
                    pcm_cap = out_samples;
                }
                uint8_t *out_planes[1] = {(uint8_t *)pcm_buf};
                int got = swr_convert(
                    swr,
                    out_planes,
                    out_samples,
                    (const uint8_t **)frame->extended_data,
                    frame->nb_samples
                );
                for (int i = 0; i < got; i++) {
                    int16_t v = pcm_buf[i];
                    if (v < cur_min) cur_min = v;
                    if (v > cur_max) cur_max = v;
                    int64_t wide = (int64_t)v;
                    sum_sq += (uint64_t)(wide * wide);
                    bin_acc++;
                    if (bin_acc >= samples_per_bin) {
                        double rms_f = sqrt((double)sum_sq / (double)bin_acc);
                        uint16_t rms = (rms_f >= 32768.0) ? 32768u : (uint16_t)(rms_f + 0.5);
                        chunk[chunk_len].min_val = cur_min;
                        chunk[chunk_len].max_val = cur_max;
                        chunk[chunk_len].rms_val = rms;
                        chunk_len++;
                        bin_acc = 0;
                        cur_min = 32767;
                        cur_max = -32768;
                        sum_sq = 0;
                        if (chunk_len == 512) {
                            chunk_cb(chunk, chunk_len, chunk_user_data);
                            chunk_len = 0;
                        }
                    }
                }
            }
        }
        av_packet_unref(pkt);
    }

    if (bin_acc > 0 && chunk_len < 512) {
        double rms_f = sqrt((double)sum_sq / (double)bin_acc);
        uint16_t rms = (rms_f >= 32768.0) ? 32768u : (uint16_t)(rms_f + 0.5);
        chunk[chunk_len].min_val = cur_min;
        chunk[chunk_len].max_val = cur_max;
        chunk[chunk_len].rms_val = rms;
        chunk_len++;
    }
    if (chunk_len > 0) {
        chunk_cb(chunk, chunk_len, chunk_user_data);
    }

cleanup:
    free(pcm_buf);
    if (frame) av_frame_free(&frame);
    if (pkt) av_packet_free(&pkt);
    if (swr) swr_free(&swr);
    if (dec) avcodec_free_context(&dec);
    if (fmt) avformat_close_input(&fmt);
    return rc;
}

struct ShearThumbDecoder {
    AVFormatContext *fmt;
    AVCodecContext *dec;
    int video_idx;
    int out_w;
    int out_h;
    int is_hdr;
    struct SwsContext *sws;
    AVFilterGraph *graph;
    AVFilterContext *buf_src;
    AVFilterContext *buf_sink;
    int graph_src_w;
    int graph_src_h;
    int graph_src_fmt;
    int64_t last_decoded_pts;
    int last_was_exact;
};

static int init_hdr_tonemap_graph(ShearThumbDecoder *td, const AVFrame *frame) {
    if (td->graph &&
        td->graph_src_w == frame->width &&
        td->graph_src_h == frame->height &&
        td->graph_src_fmt == frame->format) {
        return 0;
    }
    if (td->graph) {
        avfilter_graph_free(&td->graph);
        td->buf_src = NULL;
        td->buf_sink = NULL;
    }

    td->graph = avfilter_graph_alloc();
    if (!td->graph) return AVERROR(ENOMEM);

    const AVFilter *buffersrc = avfilter_get_by_name("buffer");
    const AVFilter *buffersink = avfilter_get_by_name("buffersink");
    if (!buffersrc || !buffersink) return AVERROR_FILTER_NOT_FOUND;

    AVStream *vst = td->fmt->streams[td->video_idx];
    char src_args[256];
    snprintf(
        src_args,
        sizeof(src_args),
        "video_size=%dx%d:pix_fmt=%d:time_base=%d/%d:pixel_aspect=1/1",
        frame->width,
        frame->height,
        frame->format,
        vst->time_base.num > 0 ? vst->time_base.num : 1,
        vst->time_base.den > 0 ? vst->time_base.den : 1000
    );

    int rc = avfilter_graph_create_filter(&td->buf_src, buffersrc, "in", src_args, NULL, td->graph);
    if (rc < 0) return rc;
    rc = avfilter_graph_create_filter(&td->buf_sink, buffersink, "out", NULL, NULL, td->graph);
    if (rc < 0) return rc;

    char filter_descr[512];
    snprintf(
        filter_descr,
        sizeof(filter_descr),
        "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,scale=%d:%d:flags=bilinear,format=bgra",
        td->out_w,
        td->out_h
    );

    AVFilterInOut *outputs = avfilter_inout_alloc();
    AVFilterInOut *inputs = avfilter_inout_alloc();
    outputs->name = av_strdup("in");
    outputs->filter_ctx = td->buf_src;
    outputs->pad_idx = 0;
    outputs->next = NULL;

    inputs->name = av_strdup("out");
    inputs->filter_ctx = td->buf_sink;
    inputs->pad_idx = 0;
    inputs->next = NULL;

    rc = avfilter_graph_parse_ptr(td->graph, filter_descr, &inputs, &outputs, NULL);
    avfilter_inout_free(&inputs);
    avfilter_inout_free(&outputs);
    if (rc < 0) {
        avfilter_graph_free(&td->graph);
        return rc;
    }

    rc = avfilter_graph_config(td->graph, NULL);
    if (rc < 0) {
        avfilter_graph_free(&td->graph);
        return rc;
    }

    td->graph_src_w = frame->width;
    td->graph_src_h = frame->height;
    td->graph_src_fmt = frame->format;
    return 0;
}

ShearThumbDecoder *shear_thumb_decoder_open(
    const char *path_utf8,
    int32_t out_width,
    int32_t out_height,
    char *err_buf,
    size_t err_buf_len
) {
    if (!path_utf8 || out_width <= 0 || out_height <= 0) {
        set_err(err_buf, err_buf_len, "invalid args to shear_thumb_decoder_open");
        return NULL;
    }

    av_log_set_level(AV_LOG_ERROR);

    ShearThumbDecoder *td = (ShearThumbDecoder *)calloc(1, sizeof(ShearThumbDecoder));
    if (!td) return NULL;
    td->out_w = out_width;
    td->out_h = out_height;
    td->graph_src_fmt = -1;
    td->last_decoded_pts = AV_NOPTS_VALUE;
    td->last_was_exact = 0;

    int rc = avformat_open_input(&td->fmt, path_utf8, NULL, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "thumb open", rc);
        shear_thumb_decoder_close(td);
        return NULL;
    }
    rc = avformat_find_stream_info(td->fmt, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "thumb find_stream_info", rc);
        shear_thumb_decoder_close(td);
        return NULL;
    }
    td->video_idx = find_primary_video_stream(td->fmt);
    if (td->video_idx < 0) {
        set_err(err_buf, err_buf_len, "thumb no video stream");
        shear_thumb_decoder_close(td);
        return NULL;
    }
    for (unsigned int i = 0; i < td->fmt->nb_streams; i++) {
        if ((int)i != td->video_idx) {
            td->fmt->streams[i]->discard = AVDISCARD_ALL;
        }
    }

    AVStream *vst = td->fmt->streams[td->video_idx];
    td->is_hdr = is_hdr_stream(vst->codecpar);

    const AVCodec *codec = avcodec_find_decoder(vst->codecpar->codec_id);
    if (!codec) {
        set_err(err_buf, err_buf_len, "thumb decoder not found");
        shear_thumb_decoder_close(td);
        return NULL;
    }
    td->dec = avcodec_alloc_context3(codec);
    if (!td->dec) {
        shear_thumb_decoder_close(td);
        return NULL;
    }
    avcodec_parameters_to_context(td->dec, vst->codecpar);
    td->dec->skip_frame = AVDISCARD_NONKEY;
    td->dec->thread_count = 2;
    rc = avcodec_open2(td->dec, codec, NULL);
    if (rc < 0) {
        set_av_err(err_buf, err_buf_len, "thumb avcodec_open2", rc);
        shear_thumb_decoder_close(td);
        return NULL;
    }
    return td;
}

int shear_thumb_decoder_decode_at(
    ShearThumbDecoder *td,
    double time_sec,
    int32_t exact_frame,
    uint8_t *out_bgra,
    size_t out_bgra_len,
    char *err_buf,
    size_t err_buf_len
) {
    if (!td || !out_bgra || out_bgra_len < (size_t)td->out_w * (size_t)td->out_h * 4) {
        set_err(err_buf, err_buf_len, "invalid thumbnail output buffer");
        return SHEAR_ERR_INVALID_ARG;
    }

    AVStream *vst = td->fmt->streams[td->video_idx];
    AVRational us_tb = {1, 1000000};
    int64_t ts = av_rescale_q((int64_t)(time_sec * 1000000.0), us_tb, vst->time_base);
    if (vst->start_time != AV_NOPTS_VALUE) {
        ts += vst->start_time;
    }

    int64_t max_seq_delta = av_rescale_q(3000000, us_tb, vst->time_base);
    int can_continue_seq = exact_frame != 0 &&
        td->last_was_exact &&
        td->last_decoded_pts != AV_NOPTS_VALUE &&
        ts > td->last_decoded_pts &&
        (ts - td->last_decoded_pts) <= max_seq_delta;

    td->dec->skip_frame = (exact_frame != 0) ? AVDISCARD_DEFAULT : AVDISCARD_NONKEY;
    td->last_was_exact = (exact_frame != 0) ? 1 : 0;

    AVPacket *pkt = av_packet_alloc();
    AVFrame *frame = av_frame_alloc();
    AVFrame *best_frame = av_frame_alloc();
    AVFrame *filt_frame = av_frame_alloc();
    int rc = SHEAR_OK;
    if (!pkt || !frame || !best_frame || !filt_frame) {
        set_err(err_buf, err_buf_len, "out of memory allocating thumbnail frames");
        rc = AVERROR(ENOMEM);
        goto cleanup;
    }

    int unindexed = is_unindexed_or_mpeg_format(td->fmt, vst);
    int64_t tol_ticks = av_rescale_q(80000, us_tb, vst->time_base);
    int64_t start_bound = (vst->start_time != AV_NOPTS_VALUE) ? vst->start_time : 0;
    static const int64_t backoffs_us[] = {0, 1500000, 4000000, -1};
    size_t max_attempts = (can_continue_seq || !unindexed) ? 1 : (sizeof(backoffs_us) / sizeof(backoffs_us[0]));

    int got = 0;
    for (size_t attempt = 0; attempt < max_attempts; attempt++) {
        int rewound = 0;
        if (!can_continue_seq) {
            int64_t backoff_us = backoffs_us[attempt];
            if (backoff_us < 0 || time_sec <= 0.0) {
                seek_to_stream_start(td->fmt, td->video_idx);
                rewound = 1;
            } else {
                int64_t seek_ts = ts - av_rescale_q(backoff_us, us_tb, vst->time_base);
                if (backoff_us > 0 && seek_ts <= start_bound) {
                    seek_to_stream_start(td->fmt, td->video_idx);
                    rewound = 1;
                } else if (av_seek_frame(td->fmt, td->video_idx, seek_ts, AVSEEK_FLAG_BACKWARD) < 0) {
                    seek_to_stream_start(td->fmt, td->video_idx);
                    rewound = 1;
                } else {
                    avformat_flush(td->fmt);
                }
            }
            avcodec_flush_buffers(td->dec);
            td->last_decoded_pts = AV_NOPTS_VALUE;
        }

        av_frame_unref(best_frame);
        got = 0;
        int64_t first_fpts = AV_NOPTS_VALUE;
        int seen = 0;
        int is_retry = (attempt > 0);
        int max_packets = (exact_frame != 0)
                              ? (attempt == 0 ? 240 : (rewound ? 1200 : 600))
                              : (attempt == 0 ? 120 : (rewound ? 1200 : 480));

        while (av_read_frame(td->fmt, pkt) >= 0 && seen < max_packets) {
            if (pkt->stream_index == td->video_idx) {
                seen++;
                if (avcodec_send_packet(td->dec, pkt) >= 0) {
                    int reached = 0;
                    while (avcodec_receive_frame(td->dec, frame) == 0) {
                        int64_t fpts = (frame->best_effort_timestamp != AV_NOPTS_VALUE)
                            ? frame->best_effort_timestamp
                            : frame->pts;
                        if (first_fpts == AV_NOPTS_VALUE && fpts != AV_NOPTS_VALUE) {
                            first_fpts = fpts;
                        }
                        if (exact_frame == 0 && is_retry && got &&
                            fpts != AV_NOPTS_VALUE && fpts > ts) {
                            av_frame_unref(frame);
                            reached = 1;
                            break;
                        }
                        av_frame_unref(best_frame);
                        av_frame_move_ref(best_frame, frame);
                        got = 1;
                        if (fpts != AV_NOPTS_VALUE) {
                            td->last_decoded_pts = fpts;
                        }
                        if (exact_frame == 0) {
                            if (!is_retry || fpts == AV_NOPTS_VALUE || fpts >= ts) {
                                reached = 1;
                                break;
                            }
                        } else if (fpts == AV_NOPTS_VALUE || fpts >= ts) {
                            reached = 1;
                            break;
                        }
                    }
                    if (reached) {
                        av_packet_unref(pkt);
                        break;
                    }
                }
            }
            av_packet_unref(pkt);
        }
        if (!got) {
            avcodec_send_packet(td->dec, NULL);
            while (avcodec_receive_frame(td->dec, frame) == 0) {
                int64_t fpts = (frame->best_effort_timestamp != AV_NOPTS_VALUE)
                    ? frame->best_effort_timestamp
                    : frame->pts;
                if (first_fpts == AV_NOPTS_VALUE && fpts != AV_NOPTS_VALUE) {
                    first_fpts = fpts;
                }
                av_frame_unref(best_frame);
                av_frame_move_ref(best_frame, frame);
                got = 1;
                if (fpts != AV_NOPTS_VALUE) {
                    td->last_decoded_pts = fpts;
                }
                if (exact_frame == 0 || fpts == AV_NOPTS_VALUE || fpts >= ts) {
                    break;
                }
            }
        }

        if (can_continue_seq || rewound) {
            break;
        }
        if (got && (first_fpts == AV_NOPTS_VALUE || first_fpts <= ts + tol_ticks)) {
            break;
        }
    }

    if (!got) {
        set_err(err_buf, err_buf_len, "failed to decode keyframe thumbnail");
        rc = AVERROR_EOF;
        goto cleanup;
    }

    int used_filter = 0;
    if (td->is_hdr && init_hdr_tonemap_graph(td, best_frame) == 0) {
        if (av_buffersrc_add_frame_flags(td->buf_src, best_frame, AV_BUFFERSRC_FLAG_KEEP_REF) >= 0 &&
            av_buffersink_get_frame(td->buf_sink, filt_frame) >= 0) {
            int stride = td->out_w * 4;
            for (int y = 0; y < td->out_h; y++) {
                memcpy(
                    out_bgra + (size_t)y * (size_t)stride,
                    filt_frame->data[0] + (size_t)y * (size_t)filt_frame->linesize[0],
                    (size_t)stride
                );
            }
            used_filter = 1;
        }
    }

    if (!used_filter) {
        td->sws = sws_getCachedContext(
            td->sws,
            best_frame->width,
            best_frame->height,
            (enum AVPixelFormat)best_frame->format,
            td->out_w,
            td->out_h,
            AV_PIX_FMT_BGRA,
            SWS_BILINEAR,
            NULL,
            NULL,
            NULL
        );
        if (!td->sws) {
            set_err(err_buf, err_buf_len, "sws_getCachedContext failed");
            rc = AVERROR(EINVAL);
            goto cleanup;
        }
        uint8_t *dst_data[4] = {out_bgra, NULL, NULL, NULL};
        int dst_linesize[4] = {td->out_w * 4, 0, 0, 0};
        sws_scale(
            td->sws,
            (const uint8_t *const *)best_frame->data,
            best_frame->linesize,
            0,
            best_frame->height,
            dst_data,
            dst_linesize
        );
    }

cleanup:
    av_frame_free(&filt_frame);
    av_frame_free(&best_frame);
    av_frame_free(&frame);
    av_packet_free(&pkt);
    return rc;
}

void shear_thumb_decoder_close(ShearThumbDecoder *td) {
    if (!td) return;
    if (td->graph) avfilter_graph_free(&td->graph);
    if (td->sws) sws_freeContext(td->sws);
    if (td->dec) avcodec_free_context(&td->dec);
    if (td->fmt) avformat_close_input(&td->fmt);
    free(td);
}
