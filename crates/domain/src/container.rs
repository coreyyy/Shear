use std::path::Path;

use crate::index::{StreamInfo, StreamKind};
use crate::speed::{ExportSpeed, SpeedAudioPolicy, check_speed_export_compatibility};
use crate::time::StreamIndex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerFormat {
    Mp4,
    Mkv,
    Mov,
    Webm,
    M4a,
    Opus,
    Flac,
    Mp3,
    Wav,
}

impl ContainerFormat {
    pub const VIDEO_COMMON: [Self; 3] = [Self::Mp4, Self::Mkv, Self::Mov];
    pub const AUDIO_COMMON: [Self; 4] = [Self::M4a, Self::Mkv, Self::Flac, Self::Mp3];

    #[must_use]
    pub const fn ext(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
            Self::Mov => "mov",
            Self::Webm => "webm",
            Self::M4a => "m4a",
            Self::Opus => "opus",
            Self::Flac => "flac",
            Self::Mp3 => "mp3",
            Self::Wav => "wav",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4",
            Self::Mkv => "MKV",
            Self::Mov => "MOV",
            Self::Webm => "WebM",
            Self::M4a => "M4A",
            Self::Opus => "Opus",
            Self::Flac => "FLAC",
            Self::Mp3 => "MP3",
            Self::Wav => "WAV",
        }
    }

    #[must_use]
    pub const fn is_audio_only(self) -> bool {
        matches!(
            self,
            Self::M4a | Self::Opus | Self::Flac | Self::Mp3 | Self::Wav
        )
    }

    /// Whether a lossless merge into this container keeps the first clip's hidden lead-in frames
    /// hidden. MP4, MOV and M4A share FFmpeg's MOV writer, whose edit list does; any other
    /// container would play them. M4A holds no video, so Export and Merge refuse video into it
    /// before its edit list matters.
    #[must_use]
    pub const fn supports_leading_video_edit_list(self) -> bool {
        matches!(self, Self::Mp4 | Self::Mov | Self::M4a)
    }

    /// Whether a stream copy into this container keeps a video stream of `codec`, FFmpeg's
    /// lowercase codec name.
    pub(crate) fn copies_video(self, codec: &str) -> bool {
        match self {
            Self::Mp4 => is_mp4_compatible_video(codec),
            Self::Mov => is_mov_compatible_video(codec),
            Self::Webm => is_webm_compatible_video(codec),
            Self::Mkv => true,
            Self::M4a | Self::Opus | Self::Flac | Self::Mp3 | Self::Wav => false,
        }
    }

    /// Whether a stream copy into this container keeps an audio stream of `codec`, FFmpeg's
    /// lowercase codec name.
    pub(crate) fn copies_audio(self, codec: &str) -> bool {
        match self {
            Self::Mp4 => is_mp4_compatible_audio(codec),
            Self::Mov => is_mov_compatible_audio(codec),
            Self::Webm => is_webm_compatible_audio(codec),
            Self::Mkv => true,
            Self::M4a => matches!(codec, "aac" | "alac"),
            Self::Opus => codec == "opus",
            Self::Flac => codec == "flac",
            Self::Mp3 => codec == "mp3",
            Self::Wav => is_wav_compatible_audio(codec),
        }
    }

    /// Whether a stream copy into this container keeps a subtitle stream of `codec`, FFmpeg's
    /// lowercase codec name.
    pub(crate) fn copies_subtitle(self, codec: &str) -> bool {
        let mov_text = matches!(codec, "mov_text" | "tx3g");
        match self {
            Self::Mp4 | Self::Mov => mov_text,
            Self::Webm => codec == "webvtt",
            Self::Mkv => !mov_text,
            Self::M4a | Self::Opus | Self::Flac | Self::Mp3 | Self::Wav => false,
        }
    }

    /// Whether this container holds at most one audio track.
    pub(crate) const fn holds_one_audio_track(self) -> bool {
        matches!(self, Self::Opus | Self::Flac | Self::Mp3 | Self::Wav)
    }

    #[must_use]
    pub fn from_extension(path: &Path) -> Option<Self> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)?;
        match ext.as_str() {
            "mp4" | "m4v" => Some(Self::Mp4),
            "mkv" | "mka" => Some(Self::Mkv),
            "mov" => Some(Self::Mov),
            "webm" => Some(Self::Webm),
            "m4a" | "m4b" => Some(Self::M4a),
            "opus" => Some(Self::Opus),
            "flac" => Some(Self::Flac),
            "mp3" => Some(Self::Mp3),
            "wav" => Some(Self::Wav),
            _ => None,
        }
    }

    /// Selects the safest lossless container for `path` and the currently enabled streams.
    ///
    /// - Audio-only mode picks a matching lossless audio container (`M4a`, `Flac`, `Mp3`, `Opus`)
    ///   or `Mkv` for codecs/combinations without a dedicated single-codec audio muxer.
    /// - Video mode preserves `.mkv`, `.mov`, `.webm`, `.mp4`/`.m4v` when compatible, and defaults
    ///   `.ts`/`.m2ts`/`.avi` or MP4-incompatible streams to `Mkv`.
    #[must_use]
    pub fn default_for_source(
        path: &Path,
        streams: &[StreamInfo],
        enabled: &[StreamIndex],
    ) -> Self {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);

        // Provisional fallback before stream inspection finishes.
        if streams.is_empty() {
            return match ext.as_deref() {
                Some("mkv" | "mka" | "ts" | "m2ts" | "avi") => Self::Mkv,
                Some("mov") => Self::Mov,
                Some("webm") => Self::Webm,
                Some("m4a" | "m4b") => Self::M4a,
                Some("opus") => Self::Opus,
                Some("flac") => Self::Flac,
                Some("mp3") => Self::Mp3,
                Some("wav") => Self::Wav,
                _ => Self::Mp4,
            };
        }

        let enabled_infos: Vec<&StreamInfo> = streams
            .iter()
            .filter(|s| enabled.contains(&s.index))
            .collect();

        let has_video = enabled_infos.iter().any(|s| s.kind == StreamKind::Video);
        if !has_video {
            let audios: Vec<&StreamInfo> = enabled_infos
                .iter()
                .copied()
                .filter(|s| s.kind == StreamKind::Audio)
                .collect();
            if audios.is_empty() {
                return Self::Mkv;
            }
            let has_subtitles = enabled_infos.iter().any(|s| s.kind == StreamKind::Subtitle);
            if has_subtitles
                && !check_export_compatibility(streams, enabled, Self::Mkv)
                    .iter()
                    .any(|issue| issue.severity == IssueSeverity::Error)
            {
                return Self::Mkv;
            }
            return best_audio_container_for(&audios);
        }

        let candidate = match ext.as_deref() {
            Some("mkv" | "mka" | "ts" | "m2ts" | "avi") => Self::Mkv,
            Some("mov") => Self::Mov,
            Some("webm") => Self::Webm,
            _ => Self::Mp4,
        };

        if candidate == Self::Mkv {
            return Self::Mkv;
        }

        let has_error = check_export_compatibility(streams, enabled, candidate)
            .iter()
            .any(|issue| issue.severity == IssueSeverity::Error);
        if !has_error {
            return candidate;
        }
        let mkv_has_error = check_export_compatibility(streams, enabled, Self::Mkv)
            .iter()
            .any(|issue| issue.severity == IssueSeverity::Error);
        if mkv_has_error
            && candidate != Self::Mp4
            && !check_export_compatibility(streams, enabled, Self::Mp4)
                .iter()
                .any(|issue| issue.severity == IssueSeverity::Error)
        {
            return Self::Mp4;
        }
        Self::Mkv
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IssueSeverity {
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompatibilityFix {
    SwitchContainer(ContainerFormat),
    DisableStreams(Vec<StreamIndex>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompatibilityIssue {
    pub severity: IssueSeverity,
    pub message: String,
    pub fix: Option<CompatibilityFix>,
    pub fix_label: Option<String>,
}

/// Filters `enabled` streams according to `strip_metadata`, omitting `StreamKind::Data`
/// and GoPro/DJI GPS telemetry tracks when metadata stripping is armed.
#[must_use]
pub fn effective_export_streams(
    streams: &[StreamInfo],
    enabled: &[StreamIndex],
    strip_metadata: bool,
) -> Vec<StreamIndex> {
    if !strip_metadata {
        return enabled.to_vec();
    }
    enabled
        .iter()
        .copied()
        .filter(|idx| {
            streams
                .iter()
                .find(|s| s.index == *idx)
                .is_none_or(|s| s.kind != StreamKind::Data && !s.is_telemetry)
        })
        .collect()
}

/// Validates lossless stream-copy compatibility before invoking the remuxer.
#[must_use]
pub fn check_export_compatibility(
    streams: &[StreamInfo],
    enabled: &[StreamIndex],
    container: ContainerFormat,
) -> Vec<CompatibilityIssue> {
    check_export_compatibility_inner(streams, enabled, container, true)
}

/// Validates lossless export compatibility taking `speed` and `audio_policy` into account.
///
/// At normal (`1x`) speed this delegates directly to [`check_export_compatibility`]. When speed
/// is changed, stream-copy audio codec checks are skipped because audio is muted or re-encoded,
/// while non-audio stream checks and [`check_speed_export_compatibility`] still run.
#[must_use]
pub fn check_lossless_export_compatibility(
    streams: &[StreamInfo],
    enabled_streams: &[StreamIndex],
    container: ContainerFormat,
    speed: ExportSpeed,
    audio_policy: SpeedAudioPolicy,
) -> Vec<CompatibilityIssue> {
    if speed.is_default() {
        return check_export_compatibility(streams, enabled_streams, container);
    }

    let mut issues = check_export_compatibility_inner(streams, enabled_streams, container, false);
    let enabled_infos: Vec<&StreamInfo> = streams
        .iter()
        .filter(|s| enabled_streams.contains(&s.index))
        .collect();
    let has_video = enabled_infos.iter().any(|s| s.kind == StreamKind::Video);
    let has_audio = enabled_infos.iter().any(|s| s.kind == StreamKind::Audio);

    if (has_video || has_audio)
        && let Some(speed_issue) =
            check_speed_export_compatibility(container, speed, audio_policy, has_video, has_audio)
    {
        issues.push(speed_issue);
    }

    issues
}

fn check_export_compatibility_inner(
    streams: &[StreamInfo],
    enabled: &[StreamIndex],
    container: ContainerFormat,
    check_audio_codecs: bool,
) -> Vec<CompatibilityIssue> {
    let enabled_infos: Vec<&StreamInfo> = streams
        .iter()
        .filter(|s| enabled.contains(&s.index))
        .collect();

    if enabled_infos.is_empty() {
        return vec![CompatibilityIssue {
            severity: IssueSeverity::Error,
            message: "No streams selected to export.".to_owned(),
            fix: None,
            fix_label: None,
        }];
    }

    let videos: Vec<&StreamInfo> = enabled_infos
        .iter()
        .copied()
        .filter(|s| s.kind == StreamKind::Video)
        .collect();
    let audios: Vec<&StreamInfo> = enabled_infos
        .iter()
        .copied()
        .filter(|s| s.kind == StreamKind::Audio)
        .collect();
    let subtitles: Vec<&StreamInfo> = enabled_infos
        .iter()
        .copied()
        .filter(|s| s.kind == StreamKind::Subtitle)
        .collect();
    let datas: Vec<&StreamInfo> = enabled_infos
        .iter()
        .copied()
        .filter(|s| s.kind == StreamKind::Data)
        .collect();

    if videos.is_empty() && audios.is_empty() {
        return vec![CompatibilityIssue {
            severity: IssueSeverity::Error,
            message: "Enable at least one video or audio track.".to_owned(),
            fix: None,
            fix_label: None,
        }];
    }

    let mut issues = Vec::new();

    if container.is_audio_only() {
        if !videos.is_empty() {
            let suggested = suggest_video_container(streams, enabled, check_audio_codecs);
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::Error,
                message: format!(
                    "{} is audio-only; disable video or switch container.",
                    container.label()
                ),
                fix: Some(CompatibilityFix::SwitchContainer(suggested)),
                fix_label: Some(format!("Use {}", suggested.label())),
            });
            return issues;
        }

        if !subtitles.is_empty() || !datas.is_empty() {
            let non_audio_ids: Vec<StreamIndex> = subtitles
                .iter()
                .chain(datas.iter())
                .map(|s| s.index)
                .collect();
            let (noun, btn) = if datas.is_empty() {
                ("subtitles", "Skip subtitles")
            } else if subtitles.is_empty() {
                if datas.iter().all(|s| s.is_telemetry) {
                    ("GPS/telemetry tracks", "Skip telemetry")
                } else {
                    ("data tracks", "Skip data tracks")
                }
            } else {
                ("non-audio tracks", "Skip non-audio")
            };
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::Error,
                message: format!("{} cannot store {noun}.", container.label()),
                fix: Some(CompatibilityFix::DisableStreams(non_audio_ids)),
                fix_label: Some(btn.to_owned()),
            });
        }

        if container.holds_one_audio_track() && audios.len() > 1 {
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::Error,
                message: format!(
                    "{} supports 1 audio track ({} selected).",
                    container.label(),
                    audios.len()
                ),
                fix: Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv)),
                fix_label: Some("Use MKV".to_owned()),
            });
        }

        if check_audio_codecs {
            let bad_audio = collect_bad_codecs(&audios, |c| container.copies_audio(c));
            if !bad_audio.is_empty() {
                let mut suggested = best_audio_container_for(&audios);
                if suggested == container {
                    suggested = ContainerFormat::Mkv;
                }
                issues.push(CompatibilityIssue {
                    severity: IssueSeverity::Error,
                    message: audio_copy_refusal(container, &bad_audio),
                    fix: Some(CompatibilityFix::SwitchContainer(suggested)),
                    fix_label: Some(format!("Use {}", suggested.label())),
                });
            }
        }

        return issues;
    }

    match container {
        ContainerFormat::Mp4 => {
            let bad_video = collect_bad_codecs(&videos, |c| container.copies_video(c));
            if !bad_video.is_empty() {
                issues.push(CompatibilityIssue {
                    severity: IssueSeverity::Error,
                    message: video_copy_refusal(container, &bad_video),
                    fix: Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv)),
                    fix_label: Some("Use MKV".to_owned()),
                });
            }

            if check_audio_codecs {
                let bad_audio = collect_bad_codecs(&audios, |c| container.copies_audio(c));
                if !bad_audio.is_empty() {
                    issues.push(CompatibilityIssue {
                        severity: IssueSeverity::Error,
                        message: audio_copy_refusal(container, &bad_audio),
                        fix: Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv)),
                        fix_label: Some("Use MKV".to_owned()),
                    });
                }
            }

            check_iso_subtitles(
                ContainerFormat::Mp4,
                &subtitles,
                !datas.is_empty(),
                &mut issues,
            );

            check_iso_data_tracks(ContainerFormat::Mp4, &datas, &mut issues);
        }
        ContainerFormat::Mov => {
            let bad_video = collect_bad_codecs(&videos, |c| container.copies_video(c));
            if !bad_video.is_empty() {
                let suggested = suggest_video_container(streams, enabled, check_audio_codecs);
                issues.push(CompatibilityIssue {
                    severity: IssueSeverity::Error,
                    message: video_copy_refusal(container, &bad_video),
                    fix: Some(CompatibilityFix::SwitchContainer(suggested)),
                    fix_label: Some(format!("Use {}", suggested.label())),
                });
            }

            if check_audio_codecs {
                let bad_audio = collect_bad_codecs(&audios, |c| container.copies_audio(c));
                if !bad_audio.is_empty() {
                    issues.push(CompatibilityIssue {
                        severity: IssueSeverity::Error,
                        message: audio_copy_refusal(container, &bad_audio),
                        fix: Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv)),
                        fix_label: Some("Use MKV".to_owned()),
                    });
                }
            }

            check_iso_subtitles(
                ContainerFormat::Mov,
                &subtitles,
                !datas.is_empty(),
                &mut issues,
            );

            check_iso_data_tracks(ContainerFormat::Mov, &datas, &mut issues);
        }
        ContainerFormat::Webm => {
            let bad_video = collect_bad_codecs(&videos, |c| container.copies_video(c));
            if !bad_video.is_empty() {
                issues.push(CompatibilityIssue {
                    severity: IssueSeverity::Error,
                    message: video_copy_refusal(container, &bad_video),
                    fix: Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv)),
                    fix_label: Some("Use MKV".to_owned()),
                });
            }

            if check_audio_codecs {
                let bad_audio = collect_bad_codecs(&audios, |c| container.copies_audio(c));
                if !bad_audio.is_empty() {
                    issues.push(CompatibilityIssue {
                        severity: IssueSeverity::Error,
                        message: audio_copy_refusal(container, &bad_audio),
                        fix: Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv)),
                        fix_label: Some("Use MKV".to_owned()),
                    });
                }
            }

            let bad_subs = collect_bad_codecs(&subtitles, |c| container.copies_subtitle(c));
            if !bad_subs.is_empty() {
                let sub_ids: Vec<StreamIndex> = subtitles
                    .iter()
                    .filter(|s| !container.copies_subtitle(&s.codec_name.to_ascii_lowercase()))
                    .map(|s| s.index)
                    .collect();
                let (fix, fix_label) = if datas.is_empty() {
                    (
                        Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv)),
                        Some("Use MKV".to_owned()),
                    )
                } else {
                    (
                        Some(CompatibilityFix::DisableStreams(sub_ids)),
                        Some("Skip subtitles".to_owned()),
                    )
                };
                issues.push(CompatibilityIssue {
                    severity: IssueSeverity::Error,
                    message: subtitle_copy_refusal(container, &bad_subs),
                    fix,
                    fix_label,
                });
            }

            if !datas.is_empty() {
                let data_ids: Vec<StreamIndex> = datas.iter().map(|s| s.index).collect();
                issues.push(CompatibilityIssue {
                    severity: IssueSeverity::Error,
                    message: "WebM cannot store data tracks.".to_owned(),
                    fix: Some(CompatibilityFix::DisableStreams(data_ids)),
                    fix_label: Some("Skip data".to_owned()),
                });
            }
        }
        ContainerFormat::Mkv => {
            let mov_text_ids: Vec<StreamIndex> = subtitles
                .iter()
                .filter(|s| !container.copies_subtitle(&s.codec_name.to_ascii_lowercase()))
                .map(|s| s.index)
                .collect();
            if !mov_text_ids.is_empty() {
                issues.push(CompatibilityIssue {
                    severity: IssueSeverity::Error,
                    message: subtitle_copy_refusal(container, &["mov_text".to_owned()]),
                    fix: Some(CompatibilityFix::DisableStreams(mov_text_ids)),
                    fix_label: Some("Skip subtitles".to_owned()),
                });
            }

            if !datas.is_empty() {
                let data_ids: Vec<StreamIndex> = datas.iter().map(|s| s.index).collect();
                let all_telemetry = datas.iter().all(|s| s.is_telemetry);
                let (msg, label) = if all_telemetry {
                    ("MKV cannot store GPS/telemetry tracks.", "Skip telemetry")
                } else {
                    ("MKV cannot store data tracks.", "Skip data")
                };
                issues.push(CompatibilityIssue {
                    severity: IssueSeverity::Error,
                    message: msg.to_owned(),
                    fix: Some(CompatibilityFix::DisableStreams(data_ids)),
                    fix_label: Some(label.to_owned()),
                });
            }
        }
        ContainerFormat::M4a
        | ContainerFormat::Opus
        | ContainerFormat::Flac
        | ContainerFormat::Mp3
        | ContainerFormat::Wav => unreachable!("handled by is_audio_only branch"),
    }

    issues
}

fn check_iso_subtitles(
    container: ContainerFormat,
    subtitles: &[&StreamInfo],
    has_data_tracks: bool,
    issues: &mut Vec<CompatibilityIssue>,
) {
    let mut unsupported_ids = Vec::new();
    let mut unsupported_codecs = Vec::new();
    let mut mov_text_ids = Vec::new();

    for st in subtitles {
        let lower = st.codec_name.to_ascii_lowercase();
        if container.copies_subtitle(&lower) {
            mov_text_ids.push(st.index);
        } else {
            unsupported_ids.push(st.index);
            let display = friendly_codec_label(&lower);
            if !unsupported_codecs.contains(&display) {
                unsupported_codecs.push(display);
            }
        }
    }

    if !unsupported_ids.is_empty() {
        let (fix, fix_label) = if has_data_tracks {
            (
                Some(CompatibilityFix::DisableStreams(unsupported_ids)),
                Some("Skip subtitles".to_owned()),
            )
        } else {
            (
                Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv)),
                Some("Use MKV".to_owned()),
            )
        };
        issues.push(CompatibilityIssue {
            severity: IssueSeverity::Error,
            message: subtitle_copy_refusal(container, &unsupported_codecs),
            fix,
            fix_label,
        });
    }

    if !mov_text_ids.is_empty() {
        issues.push(CompatibilityIssue {
            severity: IssueSeverity::Warning,
            message: format!(
                "{} mov_text subtitles may not display in all players.",
                container.label()
            ),
            fix: Some(CompatibilityFix::DisableStreams(mov_text_ids)),
            fix_label: Some("Skip subtitles".to_owned()),
        });
    }
}

fn check_iso_data_tracks(
    container: ContainerFormat,
    datas: &[&StreamInfo],
    issues: &mut Vec<CompatibilityIssue>,
) {
    let bad_data_ids: Vec<StreamIndex> = datas
        .iter()
        .filter(|s| !s.is_telemetry)
        .map(|s| s.index)
        .collect();
    if !bad_data_ids.is_empty() {
        issues.push(CompatibilityIssue {
            severity: IssueSeverity::Error,
            message: format!(
                "{} cannot copy extra data/attachment tracks.",
                container.label()
            ),
            fix: Some(CompatibilityFix::DisableStreams(bad_data_ids)),
            fix_label: Some("Skip data tracks".to_owned()),
        });
    }
}

fn best_audio_container_for(audios: &[&StreamInfo]) -> ContainerFormat {
    if audios.is_empty() {
        return ContainerFormat::Mkv;
    }
    let all_m4a = audios
        .iter()
        .all(|s| matches!(s.codec_name.to_ascii_lowercase().as_str(), "aac" | "alac"));
    if all_m4a {
        return ContainerFormat::M4a;
    }
    if audios.len() == 1 {
        return audio_container_for(&audios[0].codec_name.to_ascii_lowercase());
    }
    ContainerFormat::Mkv
}

/// The audio-only container that stream-copies `codec`, FFmpeg's lowercase codec name, or MKV
/// when none does.
pub(crate) fn audio_container_for(codec: &str) -> ContainerFormat {
    match codec {
        "aac" | "alac" => ContainerFormat::M4a,
        "flac" => ContainerFormat::Flac,
        "mp3" => ContainerFormat::Mp3,
        "opus" => ContainerFormat::Opus,
        c if is_wav_compatible_audio(c) => ContainerFormat::Wav,
        _ => ContainerFormat::Mkv,
    }
}

/// Why a stream copy into `container` cannot keep video of `codecs`, as display labels.
pub(crate) fn video_copy_refusal(container: ContainerFormat, codecs: &[String]) -> String {
    let found = codecs.join("/");
    match container {
        ContainerFormat::Webm => format!("WebM only supports VP8/VP9/AV1 video (found {found})."),
        _ => format!("{} cannot copy {found} video.", container.label()),
    }
}

/// Why a stream copy into `container` cannot keep audio of `codecs`, as display labels.
pub(crate) fn audio_copy_refusal(container: ContainerFormat, codecs: &[String]) -> String {
    let found = codecs.join("/");
    match container {
        ContainerFormat::Webm => format!("WebM only supports Opus/Vorbis audio (found {found})."),
        _ => format!("{} cannot copy {found} audio.", container.label()),
    }
}

/// Why a stream copy into `container` cannot keep subtitles of `codecs`, as display labels.
pub(crate) fn subtitle_copy_refusal(container: ContainerFormat, codecs: &[String]) -> String {
    format!(
        "{} cannot copy {} subtitles.",
        container.label(),
        codecs.join("/")
    )
}

fn suggest_video_container(
    streams: &[StreamInfo],
    enabled: &[StreamIndex],
    check_audio_codecs: bool,
) -> ContainerFormat {
    let mp4_has_error = check_export_compatibility_inner(
        streams,
        enabled,
        ContainerFormat::Mp4,
        check_audio_codecs,
    )
    .iter()
    .any(|i| i.severity == IssueSeverity::Error);
    if mp4_has_error {
        ContainerFormat::Mkv
    } else {
        ContainerFormat::Mp4
    }
}

fn is_wav_compatible_audio(codec: &str) -> bool {
    matches!(
        codec,
        "pcm_u8"
            | "pcm_s16le"
            | "pcm_s24le"
            | "pcm_s32le"
            | "pcm_f32le"
            | "pcm_f64le"
            | "pcm_alaw"
            | "pcm_mulaw"
    )
}

fn is_mp4_compatible_video(codec: &str) -> bool {
    matches!(
        codec,
        "h264" | "hevc" | "av1" | "mpeg4" | "mpeg2video" | "mpeg1video" | "mjpeg"
    )
}

fn is_mp4_compatible_audio(codec: &str) -> bool {
    matches!(
        codec,
        "aac" | "mp3" | "ac3" | "eac3" | "alac" | "flac" | "opus" | "mp2" | "dts"
    )
}

fn is_mov_compatible_video(codec: &str) -> bool {
    matches!(
        codec,
        "h264"
            | "hevc"
            | "prores"
            | "dnxhd"
            | "mpeg4"
            | "mpeg2video"
            | "mpeg1video"
            | "mjpeg"
            | "dvvideo"
            | "qtrle"
            | "rawvideo"
            | "v210"
            | "apv"
            | "cfhd"
            | "hap"
            | "png"
            | "jpeg2000"
    )
}

fn is_mov_compatible_audio(codec: &str) -> bool {
    matches!(
        codec,
        "aac"
            | "mp3"
            | "ac3"
            | "eac3"
            | "alac"
            | "mp2"
            | "dts"
            | "amr_nb"
            | "pcm_s16le"
            | "pcm_s16be"
            | "pcm_s24le"
            | "pcm_s24be"
            | "pcm_s32le"
            | "pcm_s32be"
            | "pcm_f32le"
            | "pcm_f32be"
            | "pcm_u8"
            | "pcm_alaw"
            | "pcm_mulaw"
    )
}

fn is_webm_compatible_video(codec: &str) -> bool {
    matches!(codec, "vp8" | "vp9" | "av1")
}

fn is_webm_compatible_audio(codec: &str) -> bool {
    matches!(codec, "opus" | "vorbis")
}

fn collect_bad_codecs(streams: &[&StreamInfo], is_supported: impl Fn(&str) -> bool) -> Vec<String> {
    unsupported_codec_labels(streams.iter().map(|s| &s.codec_name), is_supported)
}

/// The display labels of `codecs` that `is_supported` refuses, once each, in order.
pub(crate) fn unsupported_codec_labels(
    codecs: impl IntoIterator<Item = impl AsRef<str>>,
    is_supported: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut bad = Vec::new();
    for codec in codecs {
        let lower = codec.as_ref().to_ascii_lowercase();
        if !is_supported(&lower) {
            let label = friendly_codec_label(&lower);
            if !bad.contains(&label) {
                bad.push(label);
            }
        }
    }
    bad
}

fn friendly_codec_label(lower: &str) -> String {
    match lower {
        "hdmv_pgs_subtitle" => "PGS".to_owned(),
        "dvd_subtitle" => "DVD".to_owned(),
        "dvb_subtitle" => "DVB".to_owned(),
        "subrip" => "SRT".to_owned(),
        "ass" | "ssa" => "ASS".to_owned(),
        "webvtt" => "WebVTT".to_owned(),
        "mov_text" | "tx3g" => "mov_text".to_owned(),
        "vp8" => "VP8".to_owned(),
        "vp9" => "VP9".to_owned(),
        "av1" => "AV1".to_owned(),
        "h264" => "H.264".to_owned(),
        "hevc" => "HEVC".to_owned(),
        "theora" => "Theora".to_owned(),
        "ffv1" => "FFV1".to_owned(),
        "prores" => "ProRes".to_owned(),
        "vorbis" => "Vorbis".to_owned(),
        "opus" => "Opus".to_owned(),
        "flac" => "FLAC".to_owned(),
        "aac" => "AAC".to_owned(),
        "alac" => "ALAC".to_owned(),
        "mp3" => "MP3".to_owned(),
        c if c.starts_with("pcm_") => "PCM".to_owned(),
        other => other.to_ascii_uppercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Timebase;

    fn mk_stream(index: u32, kind: StreamKind, codec: &str) -> StreamInfo {
        StreamInfo {
            index: StreamIndex(index),
            kind,
            codec_name: codec.to_owned(),
            timebase: Timebase::new(1, 1000).unwrap(),
            sample_rate: (kind == StreamKind::Audio).then_some(48_000),
            channels: (kind == StreamKind::Audio).then_some(2),
            bits_per_sample: None,
            sample_format: None,
            picture: None,
            language: None,
            title: None,
            default_enabled: true,
            is_telemetry: false,
        }
    }

    fn mk_telemetry(index: u32) -> StreamInfo {
        StreamInfo {
            index: StreamIndex(index),
            kind: StreamKind::Data,
            codec_name: "bin_data".to_owned(),
            timebase: Timebase::new(1, 1000).unwrap(),
            sample_rate: None,
            channels: None,
            bits_per_sample: None,
            sample_format: None,
            picture: None,
            language: None,
            title: Some("GoPro MET".to_owned()),
            default_enabled: true,
            is_telemetry: true,
        }
    }

    #[test]
    fn default_for_source_preserves_compatible_video_containers_and_upgrades_ts_avi() {
        let h264_aac = vec![
            mk_stream(0, StreamKind::Video, "h264"),
            mk_stream(1, StreamKind::Audio, "aac"),
        ];
        let all = [StreamIndex(0), StreamIndex(1)];

        assert_eq!(
            ContainerFormat::default_for_source(Path::new("clip.mp4"), &h264_aac, &all),
            ContainerFormat::Mp4
        );
        assert_eq!(
            ContainerFormat::default_for_source(Path::new("clip.m4v"), &h264_aac, &all),
            ContainerFormat::Mp4
        );
        assert_eq!(
            ContainerFormat::default_for_source(Path::new("clip.mkv"), &h264_aac, &all),
            ContainerFormat::Mkv
        );
        assert_eq!(
            ContainerFormat::default_for_source(Path::new("clip.mov"), &h264_aac, &all),
            ContainerFormat::Mov
        );
        assert_eq!(
            ContainerFormat::default_for_source(Path::new("broadcast.ts"), &h264_aac, &all),
            ContainerFormat::Mkv
        );
        assert_eq!(
            ContainerFormat::default_for_source(Path::new("bluray.m2ts"), &h264_aac, &all),
            ContainerFormat::Mkv
        );
        assert_eq!(
            ContainerFormat::default_for_source(Path::new("capture.avi"), &h264_aac, &all),
            ContainerFormat::Mkv
        );

        let vp9_opus = vec![
            mk_stream(0, StreamKind::Video, "vp9"),
            mk_stream(1, StreamKind::Audio, "opus"),
        ];
        assert_eq!(
            ContainerFormat::default_for_source(Path::new("clip.webm"), &vp9_opus, &all),
            ContainerFormat::Webm
        );
        // VP9 in MP4 smartly defaults to MKV.
        assert_eq!(
            ContainerFormat::default_for_source(Path::new("weird.mp4"), &vp9_opus, &all),
            ContainerFormat::Mkv
        );
    }

    #[test]
    fn default_for_source_switches_mp4_with_incompatible_audio_or_subs_to_mkv() {
        let pcm_mp4 = vec![
            mk_stream(0, StreamKind::Video, "h264"),
            mk_stream(1, StreamKind::Audio, "pcm_s16le"),
        ];
        assert_eq!(
            ContainerFormat::default_for_source(
                Path::new("camera.mp4"),
                &pcm_mp4,
                &[StreamIndex(0), StreamIndex(1)],
            ),
            ContainerFormat::Mkv
        );

        let ass_mp4 = vec![
            mk_stream(0, StreamKind::Video, "h264"),
            mk_stream(1, StreamKind::Audio, "aac"),
            mk_stream(2, StreamKind::Subtitle, "ass"),
        ];
        assert_eq!(
            ContainerFormat::default_for_source(
                Path::new("anime.mp4"),
                &ass_mp4,
                &[StreamIndex(0), StreamIndex(1), StreamIndex(2)],
            ),
            ContainerFormat::Mkv
        );

        // mov_text is only a warning in MP4, so MP4 stays default.
        let mov_text_mp4 = vec![
            mk_stream(0, StreamKind::Video, "h264"),
            mk_stream(1, StreamKind::Audio, "aac"),
            mk_stream(2, StreamKind::Subtitle, "mov_text"),
        ];
        assert_eq!(
            ContainerFormat::default_for_source(
                Path::new("subbed.mp4"),
                &mov_text_mp4,
                &[StreamIndex(0), StreamIndex(1), StreamIndex(2)],
            ),
            ContainerFormat::Mp4
        );
    }

    #[test]
    fn default_for_source_audio_only_picks_matching_lossless_container() {
        for (codec, expected) in [
            ("aac", ContainerFormat::M4a),
            ("alac", ContainerFormat::M4a),
            ("flac", ContainerFormat::Flac),
            ("mp3", ContainerFormat::Mp3),
            ("opus", ContainerFormat::Opus),
            ("vorbis", ContainerFormat::Mkv),
            ("pcm_s16le", ContainerFormat::Wav),
            ("pcm_s24le", ContainerFormat::Wav),
            ("pcm_s16be", ContainerFormat::Mkv),
        ] {
            let streams = vec![
                mk_stream(0, StreamKind::Video, "h264"),
                mk_stream(1, StreamKind::Audio, codec),
            ];
            assert_eq!(
                ContainerFormat::default_for_source(
                    Path::new("clip.mp4"),
                    &streams,
                    &[StreamIndex(1)],
                ),
                expected,
                "audio-only default mismatch for codec {codec}"
            );
        }

        // Two Opus tracks fall back to MKV because Ogg Opus is single-stream oriented.
        let two_opus = vec![
            mk_stream(0, StreamKind::Video, "vp9"),
            mk_stream(1, StreamKind::Audio, "opus"),
            mk_stream(2, StreamKind::Audio, "opus"),
        ];
        assert_eq!(
            ContainerFormat::default_for_source(
                Path::new("clip.mkv"),
                &two_opus,
                &[StreamIndex(1), StreamIndex(2)],
            ),
            ContainerFormat::Mkv
        );

        // Two AAC tracks fit cleanly in M4A.
        let two_aac = vec![
            mk_stream(0, StreamKind::Video, "h264"),
            mk_stream(1, StreamKind::Audio, "aac"),
            mk_stream(2, StreamKind::Audio, "aac"),
        ];
        assert_eq!(
            ContainerFormat::default_for_source(
                Path::new("clip.mp4"),
                &two_aac,
                &[StreamIndex(1), StreamIndex(2)],
            ),
            ContainerFormat::M4a
        );
    }

    #[test]
    fn check_compatibility_catches_mp4_mov_webm_incompatibilities_with_fixes() {
        // VP9 + Vorbis in MP4 -> two errors offering MKV.
        let vp9_vorbis = vec![
            mk_stream(0, StreamKind::Video, "vp9"),
            mk_stream(1, StreamKind::Audio, "vorbis"),
        ];
        let mp4_issues = check_export_compatibility(
            &vp9_vorbis,
            &[StreamIndex(0), StreamIndex(1)],
            ContainerFormat::Mp4,
        );
        assert_eq!(mp4_issues.len(), 2);
        assert!(
            mp4_issues
                .iter()
                .all(|i| i.severity == IssueSeverity::Error)
        );
        assert!(mp4_issues.iter().all(|i| {
            i.fix == Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv))
                && i.fix_label.as_deref() == Some("Use MKV")
        }));
        assert!(
            check_export_compatibility(
                &vp9_vorbis,
                &[StreamIndex(0), StreamIndex(1)],
                ContainerFormat::Mkv
            )
            .is_empty()
        );

        // PGS / SubRip in MP4 -> error with Use MKV.
        let pgs = vec![
            mk_stream(0, StreamKind::Video, "hevc"),
            mk_stream(1, StreamKind::Audio, "aac"),
            mk_stream(2, StreamKind::Subtitle, "hdmv_pgs_subtitle"),
        ];
        let pgs_issues = check_export_compatibility(
            &pgs,
            &[StreamIndex(0), StreamIndex(1), StreamIndex(2)],
            ContainerFormat::Mp4,
        );
        assert_eq!(pgs_issues.len(), 1);
        assert_eq!(pgs_issues[0].severity, IssueSeverity::Error);
        assert_eq!(
            pgs_issues[0].fix,
            Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv))
        );

        // H.264 + AAC in WebM -> errors offering MKV.
        let h264_aac = vec![
            mk_stream(0, StreamKind::Video, "h264"),
            mk_stream(1, StreamKind::Audio, "aac"),
        ];
        let webm_issues = check_export_compatibility(
            &h264_aac,
            &[StreamIndex(0), StreamIndex(1)],
            ContainerFormat::Webm,
        );
        assert_eq!(webm_issues.len(), 2);
        assert!(
            webm_issues
                .iter()
                .all(|i| i.severity == IssueSeverity::Error)
        );

        // ProRes + PCM is valid in MOV, invalid in MP4.
        let prores = vec![
            mk_stream(0, StreamKind::Video, "prores"),
            mk_stream(1, StreamKind::Audio, "pcm_s24le"),
        ];
        assert!(
            check_export_compatibility(
                &prores,
                &[StreamIndex(0), StreamIndex(1)],
                ContainerFormat::Mov
            )
            .is_empty()
        );
        assert_eq!(
            check_export_compatibility(
                &prores,
                &[StreamIndex(0), StreamIndex(1)],
                ContainerFormat::Mp4
            )
            .len(),
            2
        );
    }

    #[test]
    fn check_compatibility_emits_mov_text_warning_with_skip_fix() {
        let streams = vec![
            mk_stream(0, StreamKind::Video, "h264"),
            mk_stream(1, StreamKind::Audio, "aac"),
            mk_stream(2, StreamKind::Subtitle, "mov_text"),
        ];
        let issues = check_export_compatibility(
            &streams,
            &[StreamIndex(0), StreamIndex(1), StreamIndex(2)],
            ContainerFormat::Mp4,
        );
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].severity, IssueSeverity::Warning);
        assert_eq!(
            issues[0].fix,
            Some(CompatibilityFix::DisableStreams(vec![StreamIndex(2)]))
        );
        assert_eq!(issues[0].fix_label.as_deref(), Some("Skip subtitles"));
    }

    #[test]
    fn check_compatibility_catches_audio_only_video_and_codec_mismatches() {
        let streams = vec![
            mk_stream(0, StreamKind::Video, "h264"),
            mk_stream(1, StreamKind::Audio, "aac"),
        ];
        // Video still enabled in M4A -> error suggesting MP4.
        let with_video = check_export_compatibility(
            &streams,
            &[StreamIndex(0), StreamIndex(1)],
            ContainerFormat::M4a,
        );
        assert_eq!(with_video.len(), 1);
        assert_eq!(with_video[0].severity, IssueSeverity::Error);
        assert_eq!(
            with_video[0].fix,
            Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mp4))
        );

        // AAC audio in FLAC container -> error suggesting M4A.
        let aac_in_flac =
            check_export_compatibility(&streams, &[StreamIndex(1)], ContainerFormat::Flac);
        assert_eq!(aac_in_flac.len(), 1);
        assert_eq!(aac_in_flac[0].severity, IssueSeverity::Error);
        assert_eq!(
            aac_in_flac[0].fix,
            Some(CompatibilityFix::SwitchContainer(ContainerFormat::M4a))
        );
        assert_eq!(aac_in_flac[0].fix_label.as_deref(), Some("Use M4A"));

        // AAC audio in M4A -> zero issues.
        assert!(
            check_export_compatibility(&streams, &[StreamIndex(1)], ContainerFormat::M4a)
                .is_empty()
        );
    }

    #[test]
    fn strip_metadata_filters_telemetry_and_data_streams() {
        let streams = vec![
            mk_stream(0, StreamKind::Video, "h264"),
            mk_stream(1, StreamKind::Audio, "aac"),
            mk_telemetry(2),
        ];
        let all = [StreamIndex(0), StreamIndex(1), StreamIndex(2)];
        assert_eq!(
            effective_export_streams(&streams, &all, false),
            vec![StreamIndex(0), StreamIndex(1), StreamIndex(2)]
        );
        assert_eq!(
            effective_export_streams(&streams, &all, true),
            vec![StreamIndex(0), StreamIndex(1)]
        );

        // Telemetry in MKV is caught with a Skip telemetry fix when strip_metadata is off.
        let mkv_issues = check_export_compatibility(&streams, &all, ContainerFormat::Mkv);
        assert_eq!(mkv_issues.len(), 1);
        assert_eq!(mkv_issues[0].severity, IssueSeverity::Error);
        assert_eq!(
            mkv_issues[0].fix,
            Some(CompatibilityFix::DisableStreams(vec![StreamIndex(2)]))
        );
        assert_eq!(mkv_issues[0].fix_label.as_deref(), Some("Skip telemetry"));
    }

    #[test]
    fn check_compatibility_blocks_mov_text_in_mkv_with_skip_fix() {
        for sub_codec in ["mov_text", "tx3g"] {
            let streams = vec![
                mk_stream(0, StreamKind::Video, "h264"),
                mk_stream(1, StreamKind::Audio, "aac"),
                mk_stream(2, StreamKind::Subtitle, sub_codec),
            ];
            let all = [StreamIndex(0), StreamIndex(1), StreamIndex(2)];
            let issues = check_export_compatibility(&streams, &all, ContainerFormat::Mkv);
            assert_eq!(issues.len(), 1, "expected 1 MKV issue for {sub_codec}");
            assert_eq!(issues[0].severity, IssueSeverity::Error);
            assert_eq!(issues[0].message, "MKV cannot copy mov_text subtitles.");
            assert_eq!(
                issues[0].fix,
                Some(CompatibilityFix::DisableStreams(vec![StreamIndex(2)]))
            );
            assert_eq!(issues[0].fix_label.as_deref(), Some("Skip subtitles"));
        }
    }

    #[test]
    fn check_compatibility_blocks_av1_in_mov_and_suggests_mp4_or_mkv() {
        let av1_aac = vec![
            mk_stream(0, StreamKind::Video, "av1"),
            mk_stream(1, StreamKind::Audio, "aac"),
        ];
        let all = [StreamIndex(0), StreamIndex(1)];
        let mov_issues = check_export_compatibility(&av1_aac, &all, ContainerFormat::Mov);
        assert_eq!(mov_issues.len(), 1);
        assert_eq!(mov_issues[0].severity, IssueSeverity::Error);
        assert_eq!(mov_issues[0].message, "MOV cannot copy AV1 video.");
        assert_eq!(
            mov_issues[0].fix,
            Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mp4))
        );
        assert_eq!(mov_issues[0].fix_label.as_deref(), Some("Use MP4"));
        assert!(check_export_compatibility(&av1_aac, &all, ContainerFormat::Mp4).is_empty());

        // When audio is PCM (not MP4-compatible), AV1 in MOV must suggest MKV.
        let av1_pcm = vec![
            mk_stream(0, StreamKind::Video, "av1"),
            mk_stream(1, StreamKind::Audio, "pcm_s24le"),
        ];
        let pcm_issues = check_export_compatibility(&av1_pcm, &all, ContainerFormat::Mov);
        assert_eq!(pcm_issues.len(), 1);
        assert_eq!(pcm_issues[0].severity, IssueSeverity::Error);
        assert_eq!(pcm_issues[0].message, "MOV cannot copy AV1 video.");
        assert_eq!(
            pcm_issues[0].fix,
            Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv))
        );
        assert_eq!(pcm_issues[0].fix_label.as_deref(), Some("Use MKV"));

        // MOV source with AV1 + AAC + mov_text: MKV rejects mov_text, so MP4 is picked.
        let av1_mov_text = vec![
            mk_stream(0, StreamKind::Video, "av1"),
            mk_stream(1, StreamKind::Audio, "aac"),
            mk_stream(2, StreamKind::Subtitle, "mov_text"),
        ];
        assert_eq!(
            ContainerFormat::default_for_source(
                Path::new("clip.mov"),
                &av1_mov_text,
                &[StreamIndex(0), StreamIndex(1), StreamIndex(2)],
            ),
            ContainerFormat::Mp4
        );
    }

    #[test]
    fn check_compatibility_rejects_subtitle_only_and_data_only_in_all_containers() {
        let all_containers = [
            ContainerFormat::Mp4,
            ContainerFormat::Mkv,
            ContainerFormat::Mov,
            ContainerFormat::Webm,
            ContainerFormat::M4a,
            ContainerFormat::Opus,
            ContainerFormat::Flac,
            ContainerFormat::Mp3,
            ContainerFormat::Wav,
        ];

        let sub_streams = vec![
            mk_stream(0, StreamKind::Video, "h264"),
            mk_stream(1, StreamKind::Subtitle, "subrip"),
        ];
        for c in all_containers {
            let issues = check_export_compatibility(&sub_streams, &[StreamIndex(1)], c);
            assert_eq!(issues.len(), 1, "subtitle-only must error in {c:?}");
            assert_eq!(issues[0].severity, IssueSeverity::Error);
            assert_eq!(
                issues[0].message,
                "Enable at least one video or audio track."
            );
            assert_eq!(issues[0].fix, None);
        }

        let data_streams = vec![mk_stream(0, StreamKind::Video, "h264"), mk_telemetry(1)];
        for c in all_containers {
            let issues = check_export_compatibility(&data_streams, &[StreamIndex(1)], c);
            assert_eq!(issues.len(), 1, "data-only must error in {c:?}");
            assert_eq!(issues[0].severity, IssueSeverity::Error);
            assert_eq!(
                issues[0].message,
                "Enable at least one video or audio track."
            );
            assert_eq!(issues[0].fix, None);
        }
    }

    #[test]
    fn check_compatibility_blocks_non_telemetry_data_in_mp4_and_mov_while_allowing_gopro() {
        for data_codec in ["ttf", "otf", "tmcd", "none", "bin_data"] {
            let streams = vec![
                mk_stream(0, StreamKind::Video, "h264"),
                mk_stream(1, StreamKind::Audio, "aac"),
                mk_stream(2, StreamKind::Data, data_codec),
            ];
            let all = [StreamIndex(0), StreamIndex(1), StreamIndex(2)];
            for c in [ContainerFormat::Mp4, ContainerFormat::Mov] {
                let issues = check_export_compatibility(&streams, &all, c);
                assert_eq!(
                    issues.len(),
                    1,
                    "non-telemetry data ({data_codec}) must error in {c:?}"
                );
                assert_eq!(issues[0].severity, IssueSeverity::Error);
                assert_eq!(
                    issues[0].fix,
                    Some(CompatibilityFix::DisableStreams(vec![StreamIndex(2)]))
                );
                assert_eq!(issues[0].fix_label.as_deref(), Some("Skip data tracks"));
            }
        }

        // GoPro/DJI allowlisted telemetry stays valid in MP4 and MOV.
        let gopro = vec![
            mk_stream(0, StreamKind::Video, "h264"),
            mk_stream(1, StreamKind::Audio, "aac"),
            mk_telemetry(2),
        ];
        let all = [StreamIndex(0), StreamIndex(1), StreamIndex(2)];
        assert!(check_export_compatibility(&gopro, &all, ContainerFormat::Mp4).is_empty());
        assert!(check_export_compatibility(&gopro, &all, ContainerFormat::Mov).is_empty());
    }

    #[test]
    fn check_compatibility_allowlists_reject_unlisted_video_and_audio_codecs() {
        for vcodec in [
            "ffvhuff",
            "h263",
            "h263p",
            "msmpeg4v2",
            "msmpeg4v3",
            "utvideo",
        ] {
            let streams = vec![
                mk_stream(0, StreamKind::Video, vcodec),
                mk_stream(1, StreamKind::Audio, "aac"),
            ];
            let all = [StreamIndex(0), StreamIndex(1)];
            for c in [ContainerFormat::Mp4, ContainerFormat::Mov] {
                let issues = check_export_compatibility(&streams, &all, c);
                assert_eq!(issues.len(), 1, "{vcodec} must be blocked in {c:?}");
                assert_eq!(issues[0].severity, IssueSeverity::Error);
                assert_eq!(
                    issues[0].fix,
                    Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv))
                );
                assert_eq!(issues[0].fix_label.as_deref(), Some("Use MKV"));
            }
        }

        for acodec in ["wavpack", "tta", "vorbis", "wmav2", "truehd"] {
            let streams = vec![
                mk_stream(0, StreamKind::Video, "h264"),
                mk_stream(1, StreamKind::Audio, acodec),
            ];
            let all = [StreamIndex(0), StreamIndex(1)];
            for c in [ContainerFormat::Mp4, ContainerFormat::Mov] {
                let issues = check_export_compatibility(&streams, &all, c);
                assert_eq!(issues.len(), 1, "{acodec} must be blocked in {c:?}");
                assert_eq!(issues[0].severity, IssueSeverity::Error);
                assert_eq!(
                    issues[0].fix,
                    Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv))
                );
                assert_eq!(issues[0].fix_label.as_deref(), Some("Use MKV"));
            }
        }

        // FLAC and Opus are valid in MP4, rejected in MOV.
        for acodec in ["flac", "opus"] {
            let streams = vec![
                mk_stream(0, StreamKind::Video, "h264"),
                mk_stream(1, StreamKind::Audio, acodec),
            ];
            let all = [StreamIndex(0), StreamIndex(1)];
            assert!(check_export_compatibility(&streams, &all, ContainerFormat::Mp4).is_empty());
            let mov_issues = check_export_compatibility(&streams, &all, ContainerFormat::Mov);
            assert_eq!(mov_issues.len(), 1, "{acodec} must be blocked in MOV");
            assert_eq!(mov_issues[0].severity, IssueSeverity::Error);
            assert_eq!(
                mov_issues[0].fix,
                Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv))
            );
        }
    }

    #[test]
    fn default_for_source_gopro_audio_only_picks_m4a_not_mkv_and_flags_telemetry() {
        let gopro = vec![
            mk_stream(0, StreamKind::Video, "h264"),
            mk_stream(1, StreamKind::Audio, "aac"),
            mk_telemetry(2),
        ];
        // Direct domain call with video disabled and telemetry still enabled picks M4A, not MKV.
        let chosen = ContainerFormat::default_for_source(
            Path::new("GX010001.MP4"),
            &gopro,
            &[StreamIndex(1), StreamIndex(2)],
        );
        assert_eq!(chosen, ContainerFormat::M4a);

        // Pre-flight catches the remaining telemetry track with a 1-click Skip telemetry fix.
        let issues = check_export_compatibility(&gopro, &[StreamIndex(1), StreamIndex(2)], chosen);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].severity, IssueSeverity::Error);
        assert_eq!(
            issues[0].fix,
            Some(CompatibilityFix::DisableStreams(vec![StreamIndex(2)]))
        );
        assert_eq!(issues[0].fix_label.as_deref(), Some("Skip telemetry"));

        // After skipping telemetry, M4A is clean with 0 issues.
        assert!(check_export_compatibility(&gopro, &[StreamIndex(1)], chosen).is_empty());

        // Audio + compatible SRT subtitle still picks MKV cleanly with 0 issues.
        let audio_srt = vec![
            mk_stream(0, StreamKind::Video, "h264"),
            mk_stream(1, StreamKind::Audio, "aac"),
            mk_stream(2, StreamKind::Subtitle, "subrip"),
        ];
        let sub_chosen = ContainerFormat::default_for_source(
            Path::new("clip.mkv"),
            &audio_srt,
            &[StreamIndex(1), StreamIndex(2)],
        );
        assert_eq!(sub_chosen, ContainerFormat::Mkv);
        assert!(
            check_export_compatibility(&audio_srt, &[StreamIndex(1), StreamIndex(2)], sub_chosen)
                .is_empty()
        );
    }

    #[test]
    fn check_lossless_export_compatibility_skips_stream_copy_audio_checks_when_speed_changed() {
        let mp3_only = vec![mk_stream(0, StreamKind::Audio, "mp3")];
        let opus_only = vec![mk_stream(0, StreamKind::Audio, "opus")];
        let audio_idx = [StreamIndex(0)];

        assert!(
            check_lossless_export_compatibility(
                &mp3_only,
                &audio_idx,
                ContainerFormat::M4a,
                ExportSpeed::Double,
                SpeedAudioPolicy::PitchPreserved,
            )
            .is_empty()
        );
        assert!(
            check_lossless_export_compatibility(
                &opus_only,
                &audio_idx,
                ContainerFormat::M4a,
                ExportSpeed::Double,
                SpeedAudioPolicy::PitchPreserved,
            )
            .is_empty()
        );

        let mp3_at_2x = check_lossless_export_compatibility(
            &mp3_only,
            &audio_idx,
            ContainerFormat::Mp3,
            ExportSpeed::Double,
            SpeedAudioPolicy::PitchPreserved,
        );
        assert_eq!(mp3_at_2x.len(), 1);
        assert_eq!(
            mp3_at_2x[0].fix,
            Some(CompatibilityFix::SwitchContainer(ContainerFormat::M4a))
        );

        let opus_at_2x = check_lossless_export_compatibility(
            &opus_only,
            &audio_idx,
            ContainerFormat::Opus,
            ExportSpeed::Double,
            SpeedAudioPolicy::PitchPreserved,
        );
        assert_eq!(opus_at_2x.len(), 1);
        assert_eq!(
            opus_at_2x[0].fix,
            Some(CompatibilityFix::SwitchContainer(ContainerFormat::M4a))
        );

        let h264_pcm = vec![
            mk_stream(0, StreamKind::Video, "h264"),
            mk_stream(1, StreamKind::Audio, "pcm_s16le"),
        ];
        let av = [StreamIndex(0), StreamIndex(1)];
        assert!(
            check_lossless_export_compatibility(
                &h264_pcm,
                &av,
                ContainerFormat::Mp4,
                ExportSpeed::Double,
                SpeedAudioPolicy::Mute,
            )
            .is_empty()
        );
        assert!(
            check_lossless_export_compatibility(
                &h264_pcm,
                &av,
                ContainerFormat::Mp4,
                ExportSpeed::Double,
                SpeedAudioPolicy::PitchPreserved,
            )
            .is_empty()
        );
        let at_1x = check_lossless_export_compatibility(
            &h264_pcm,
            &av,
            ContainerFormat::Mp4,
            ExportSpeed::Normal,
            SpeedAudioPolicy::Mute,
        );
        assert_eq!(at_1x.len(), 1);
        assert_eq!(at_1x[0].severity, IssueSeverity::Error);
        assert_eq!(
            at_1x[0].fix,
            Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv))
        );

        let vp9_pcm_sub = vec![
            mk_stream(0, StreamKind::Video, "vp9"),
            mk_stream(1, StreamKind::Audio, "pcm_s16le"),
            mk_stream(2, StreamKind::Subtitle, "subrip"),
        ];
        let vp9_issues = check_lossless_export_compatibility(
            &vp9_pcm_sub,
            &[StreamIndex(0), StreamIndex(1), StreamIndex(2)],
            ContainerFormat::Mp4,
            ExportSpeed::Double,
            SpeedAudioPolicy::Mute,
        );
        assert_eq!(vp9_issues.len(), 2);
        assert!(
            vp9_issues
                .iter()
                .all(|i| i.severity == IssueSeverity::Error)
        );

        let muted_audio_only = check_lossless_export_compatibility(
            &mp3_only,
            &audio_idx,
            ContainerFormat::M4a,
            ExportSpeed::Double,
            SpeedAudioPolicy::Mute,
        );
        assert_eq!(muted_audio_only.len(), 1);
        assert_eq!(muted_audio_only[0].severity, IssueSeverity::Error);
    }
}
