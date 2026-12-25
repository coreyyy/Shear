use std::fmt;
use std::num::NonZeroU32;

use crate::speed::ExportSpeed;

const CONTAINER_RESERVE_BYTES_PER_SEC: f64 = 1_500.0;
const TARGET_SIZE_SAFETY_FACTOR: f64 = 0.93;
const MIN_TARGET_VIDEO_KBPS: f64 = 120.0;
const PASSTHRU_AUDIO_BUDGET_KBPS: u32 = 192;
const QUALITY_AAC_KBPS: u32 = 160;
const MIN_PASSTHRU_TARGET_MB: u32 = 500;
const REF_1080P_PIXELS: f64 = 1920.0 * 1080.0;
const MP4_PASSTHRU_AUDIO_CODECS: [&str; 5] = ["aac", "mp3", "alac", "ac3", "eac3"];

/// The smallest picture side to hand an encoder. NVENC, the strictest measured, refuses H.264
/// under 146 px wide, and HEVC and AV1 under 130.
pub const MIN_ENCODED_SIDE: u32 = 160;

pub const SIZE_LIMIT_LADDER_MB: [u32; 4] = [10, 20, 50, 100];
const FIX_SUGGESTION_LADDER_MB: [u32; 7] = [10, 20, 50, 100, 250, 500, 1000];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CutAccuracy {
    Keyframe,
    Exact,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ExportMode {
    #[default]
    Lossless,
    Transcode,
}

impl ExportMode {
    pub const ALL: [Self; 2] = [Self::Lossless, Self::Transcode];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Lossless => "Lossless",
            Self::Transcode => "Re-encode",
        }
    }

    #[must_use]
    pub const fn cut_accuracy(self) -> CutAccuracy {
        match self {
            Self::Lossless => CutAccuracy::Keyframe,
            Self::Transcode => CutAccuracy::Exact,
        }
    }

    #[must_use]
    pub const fn is_keyframe_constrained(self) -> bool {
        matches!(self.cut_accuracy(), CutAccuracy::Keyframe)
    }

    #[must_use]
    pub const fn requires_video(self) -> bool {
        matches!(self, Self::Transcode)
    }

    #[must_use]
    pub const fn allows_replace_source(self) -> bool {
        matches!(self, Self::Lossless)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AvailableEncoders {
    pub h264_mf: bool,
    pub hevc_mf: bool,
    pub av1_mf: bool,
}

impl Default for AvailableEncoders {
    fn default() -> Self {
        Self {
            h264_mf: true,
            hevc_mf: false,
            av1_mf: false,
        }
    }
}

impl AvailableEncoders {
    /// `H264` is always reported supported because the backend falls back to software `mpeg4`
    /// when `h264_mf` is unavailable.
    #[must_use]
    pub const fn supports_codec(&self, codec: VideoCodecChoice) -> bool {
        match codec {
            VideoCodecChoice::H264 => true,
            VideoCodecChoice::Hevc => self.hevc_mf,
            VideoCodecChoice::Av1 => self.av1_mf,
        }
    }

    #[must_use]
    pub const fn has_hardware(&self, codec: VideoCodecChoice) -> bool {
        match codec {
            VideoCodecChoice::H264 => self.h264_mf,
            VideoCodecChoice::Hevc => self.hevc_mf,
            VideoCodecChoice::Av1 => self.av1_mf,
        }
    }

    /// Picks the source video codec when a hardware encoder for it is available on this GPU,
    /// otherwise falls back to `H264`.
    #[must_use]
    pub fn preferred_for_source(&self, src_video_codec: Option<&str>) -> VideoCodecChoice {
        if let Some(matched) = src_video_codec.and_then(VideoCodecChoice::from_source_codec_name)
            && self.has_hardware(matched)
        {
            return matched;
        }
        VideoCodecChoice::H264
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VideoCodecChoice {
    #[default]
    H264,
    Hevc,
    Av1,
}

impl VideoCodecChoice {
    pub const ALL: [Self; 3] = [Self::H264, Self::Hevc, Self::Av1];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
            Self::Av1 => "AV1",
        }
    }

    #[must_use]
    pub const fn file_token(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Av1 => "av1",
        }
    }

    #[must_use]
    pub fn from_source_codec_name(codec_name: &str) -> Option<Self> {
        let norm = codec_name.trim().to_ascii_lowercase();
        if norm.starts_with("av1") || norm.starts_with("av01") {
            Some(Self::Av1)
        } else if norm.starts_with("hevc")
            || norm.starts_with("h265")
            || norm.starts_with("h.265")
            || norm.starts_with("hvc1")
            || norm.starts_with("hev1")
        {
            Some(Self::Hevc)
        } else if norm.starts_with("h264") || norm.starts_with("h.264") || norm.starts_with("avc") {
            Some(Self::H264)
        } else {
            None
        }
    }

    /// Relative bitrate needed for comparable perceptual clarity vs H.264.
    const fn efficiency_factor(self) -> f64 {
        match self {
            Self::H264 => 1.0,
            Self::Hevc => 0.72,
            Self::Av1 => 0.62,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum QualityLevel {
    Compact,
    Balanced,
    #[default]
    High,
}

impl QualityLevel {
    pub const ALL: [Self; 3] = [Self::Compact, Self::Balanced, Self::High];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact",
            Self::Balanced => "Balanced",
            Self::High => "High",
        }
    }

    #[must_use]
    pub const fn mf_quality(self) -> u8 {
        match self {
            Self::Compact => 58,
            Self::Balanced => 72,
            Self::High => 85,
        }
    }

    const fn bitrate_multiplier(self) -> f64 {
        match self {
            Self::Compact => 0.65,
            Self::Balanced => 1.0,
            Self::High => 1.6,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RateControlMode {
    Quality(QualityLevel),
    TargetSizeMb(u32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ResolutionCap {
    #[default]
    Source,
    P1440,
    P1080,
    P720,
    P480,
}

impl ResolutionCap {
    pub const ALL: [Self; 5] = [
        Self::Source,
        Self::P1440,
        Self::P1080,
        Self::P720,
        Self::P480,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Source => "Source",
            Self::P1440 => "1440p",
            Self::P1080 => "1080p",
            Self::P720 => "720p",
            Self::P480 => "480p",
        }
    }

    #[must_use]
    pub const fn file_token(self) -> Option<&'static str> {
        match self {
            Self::Source => None,
            Self::P1440 => Some("1440p"),
            Self::P1080 => Some("1080p"),
            Self::P720 => Some("720p"),
            Self::P480 => Some("480p"),
        }
    }

    #[must_use]
    pub const fn cap_height(self, src_height: u32) -> u32 {
        match self {
            Self::Source => src_height,
            Self::P1440 => 1440,
            Self::P1080 => 1080,
            Self::P720 => 720,
            Self::P480 => 480,
        }
    }

    /// Returns `Source` plus every downscale ceiling strictly smaller than `src_height`.
    #[must_use]
    pub fn options_for(src_height: u32) -> Vec<Self> {
        let mut out = vec![Self::Source];
        for cap in [Self::P1440, Self::P1080, Self::P720, Self::P480] {
            if src_height == 0 || cap.cap_height(src_height) < src_height {
                out.push(cap);
            }
        }
        out
    }

    /// Maps any cap that cannot reduce `src_height` back to `Source`.
    #[must_use]
    pub const fn normalized(self, src_height: u32) -> Self {
        if src_height == 0 {
            return self;
        }
        match self {
            Self::Source => Self::Source,
            cap if cap.cap_height(src_height) < src_height => cap,
            _ => Self::Source,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FrameRateCap {
    #[default]
    Source,
    Fps60,
    Fps30,
}

impl FrameRateCap {
    pub const ALL: [Self; 3] = [Self::Source, Self::Fps60, Self::Fps30];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Source => "Source",
            Self::Fps60 => "60 fps",
            Self::Fps30 => "30 fps",
        }
    }

    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Source => "Source",
            Self::Fps60 => "60",
            Self::Fps30 => "30",
        }
    }

    #[must_use]
    pub const fn as_max_fps(self) -> Option<u32> {
        match self {
            Self::Source => None,
            Self::Fps60 => Some(60),
            Self::Fps30 => Some(30),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TranscodeAudioMode {
    #[default]
    AutoPassthru,
    Aac,
    Mute,
}

impl TranscodeAudioMode {
    pub const ALL: [Self; 3] = [Self::AutoPassthru, Self::Aac, Self::Mute];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::AutoPassthru => "Auto",
            Self::Aac => "AAC",
            Self::Mute => "Off",
        }
    }
}

/// MP4 re-encode settings. Every field is directly visible in the Export spec sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TranscodeConfig {
    pub codec: VideoCodecChoice,
    pub quality: QualityLevel,
    pub size_limit_mb: Option<NonZeroU32>,
    pub max_resolution: ResolutionCap,
    pub max_fps: FrameRateCap,
    pub audio: TranscodeAudioMode,
}

impl Default for TranscodeConfig {
    fn default() -> Self {
        Self {
            codec: VideoCodecChoice::H264,
            quality: QualityLevel::High,
            size_limit_mb: None,
            max_resolution: ResolutionCap::Source,
            max_fps: FrameRateCap::Source,
            audio: TranscodeAudioMode::AutoPassthru,
        }
    }
}

impl TranscodeConfig {
    #[must_use]
    pub const fn rate_control(&self) -> RateControlMode {
        match self.size_limit_mb {
            Some(mb) => RateControlMode::TargetSizeMb(mb.get()),
            None => RateControlMode::Quality(self.quality),
        }
    }

    #[must_use]
    pub const fn output_ext(&self) -> &'static str {
        "mp4"
    }

    #[must_use]
    pub const fn normalized(self, src_height: u32, encoders: AvailableEncoders) -> Self {
        let codec = if encoders.supports_codec(self.codec) {
            self.codec
        } else {
            VideoCodecChoice::H264
        };
        Self {
            codec,
            max_resolution: self.max_resolution.normalized(src_height),
            ..self
        }
    }

    /// Derives a concise, honest filename suffix strictly from normalized effective settings.
    #[must_use]
    pub fn filename_suffix(
        &self,
        src_height: u32,
        encoders: AvailableEncoders,
        speed: ExportSpeed,
    ) -> String {
        let norm = self.normalized(src_height, encoders);
        let mut out = String::new();
        let mut has_primary = false;

        if let Some(mb) = norm.size_limit_mb {
            if mb.get() == 1000 {
                out.push_str("-1gb");
            } else {
                out.push_str(&format!("-{}mb", mb.get()));
            }
            has_primary = true;
        } else if let Some(res_tok) = norm.max_resolution.file_token() {
            out.push('-');
            out.push_str(res_tok);
            has_primary = true;
        }

        let is_sw_fallback = norm.codec == VideoCodecChoice::H264 && !encoders.h264_mf;
        if is_sw_fallback {
            out.push_str("-mpeg4");
        } else if norm.codec != VideoCodecChoice::H264 || !has_primary {
            out.push('-');
            out.push_str(norm.codec.file_token());
        }

        if !speed.is_default() {
            out.push('-');
            out.push_str(speed.label());
        }
        out
    }
}

/// What the user picked in the Export tab. A file or machine that cannot use a pick changes only
/// the `TranscodeConfig` it resolves to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportChoices {
    pub mode: ExportMode,
    /// `None` follows the source.
    pub codec: Option<VideoCodecChoice>,
    pub quality: QualityLevel,
    pub size_limit_mb: Option<NonZeroU32>,
    pub max_resolution: ResolutionCap,
    pub max_fps: FrameRateCap,
    pub audio: TranscodeAudioMode,
}

impl ExportChoices {
    #[must_use]
    pub fn resolve(
        &self,
        src_video_codec: Option<&str>,
        src_height: u32,
        encoders: AvailableEncoders,
    ) -> TranscodeConfig {
        TranscodeConfig {
            codec: self
                .codec
                .unwrap_or_else(|| encoders.preferred_for_source(src_video_codec)),
            quality: self.quality,
            size_limit_mb: self.size_limit_mb,
            max_resolution: self.max_resolution,
            max_fps: self.max_fps,
            audio: self.audio,
        }
        .normalized(src_height, encoders)
    }
}

#[must_use]
pub fn can_passthru_audio_in_mp4(
    src_audio_codec: Option<&str>,
    speed: ExportSpeed,
    is_strict_small_target: bool,
) -> bool {
    if !speed.is_default() || is_strict_small_target {
        return false;
    }
    let Some(codec) = src_audio_codec else {
        return false;
    };
    let codec = codec.trim();
    MP4_PASSTHRU_AUDIO_CODECS
        .iter()
        .any(|allowed| codec.eq_ignore_ascii_case(allowed))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvedRateControl {
    Quality {
        mf_quality: u8,
        fallback_kbps: u32,
    },
    TargetBitrate {
        video_kbps: u32,
        max_video_kbps: u32,
        target_max_bytes: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvedAudioPlan {
    Mute,
    Passthru,
    EncodeAac { kbps: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TranscodePlan {
    pub codec: VideoCodecChoice,
    pub h264_fallback: bool,
    pub rate_control: ResolvedRateControl,
    pub max_height: u32,
    pub max_fps: u32,
    pub audio: ResolvedAudioPlan,
    pub fit_reduced_height: bool,
    pub fit_reduced_fps: bool,
    pub est_bytes: u64,
}

impl TranscodePlan {
    /// The filter, encoder and inspector use the same indexed average. Scale before
    /// rounding so a fractional rate never loses a frame per second at higher speeds.
    #[must_use]
    pub fn target_fps(self, index: &crate::MediaIndex, speed: ExportSpeed) -> u32 {
        let average = index.frame_count() as f64 / index.duration.to_seconds();
        let source = if (1.0..=240.0).contains(&average) {
            average
        } else {
            30.0
        };
        let (num, den) = speed.rational();
        let limit = if self.max_fps == 0 {
            120
        } else {
            self.max_fps.min(120)
        };
        ((source * f64::from(num) / f64::from(den)).round() as u32).clamp(1, limit)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlanError {
    EmptyDuration,
    EncoderUnavailable(VideoCodecChoice),
    TooLongForLimit {
        limit_mb: u32,
        max_duration_sec: f64,
    },
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::EmptyDuration => write!(f, "Export duration must be greater than zero."),
            Self::EncoderUnavailable(codec) => {
                write!(
                    f,
                    "{} hardware encoder is unavailable on this GPU.",
                    codec.label()
                )
            }
            Self::TooLongForLimit {
                limit_mb,
                max_duration_sec,
            } => {
                let secs = max_duration_sec.floor().max(0.0) as u64;
                let mins = secs / 60;
                let rem = secs % 60;
                write!(f, "Too long for {limit_mb} MB (max {mins}:{rem:02})")
            }
        }
    }
}

const fn cap_even_dimension(src: u32, cap: u32) -> u32 {
    if src == 0 {
        return cap & !1;
    }
    if cap == 0 {
        let even = src & !1;
        return if even > 0 { even } else { src };
    }
    let capped = if src < cap { src } else { cap };
    let even = capped & !1;
    if even > 0 { even } else { capped }
}

#[must_use]
pub fn encodable_height(height: u32, src_width: u32, src_height: u32) -> u32 {
    let shorter = src_width.min(src_height);
    if shorter == 0 {
        return height;
    }
    let floor = (f64::from(MIN_ENCODED_SIDE) * f64::from(src_height) / f64::from(shorter)).ceil();
    height
        .max((floor as u32).next_multiple_of(2))
        .min(cap_even_dimension(src_height, 0))
}

const fn cap_fps(current: u32, cap: u32) -> u32 {
    if current == 0 || current > cap {
        cap
    } else {
        current
    }
}

fn clamp_est_bytes(raw: f64) -> u64 {
    if !raw.is_finite() || raw <= 0.0 {
        return 0;
    }
    if raw >= u64::MAX as f64 {
        u64::MAX
    } else {
        raw.round() as u64
    }
}

fn quality_video_rates(
    codec: VideoCodecChoice,
    level: QualityLevel,
    src_width: u32,
    src_height: u32,
    max_height: u32,
    h264_fallback: bool,
) -> (u32, u32) {
    let base_1080p = match codec {
        VideoCodecChoice::H264 => 6_000.0,
        VideoCodecChoice::Hevc => 3_600.0,
        VideoCodecChoice::Av1 => 3_000.0,
    };
    let ref_height = if max_height > 0 { max_height } else { 1080 };
    let area_scale = if src_width > 0 && src_height > 0 {
        let eff_width = (f64::from(src_width) * f64::from(ref_height)) / f64::from(src_height);
        (eff_width * f64::from(ref_height)) / REF_1080P_PIXELS
    } else {
        let h_ratio = f64::from(ref_height) / 1080.0;
        h_ratio * h_ratio
    };
    let scale = |kbps: f64| (kbps * area_scale).round().clamp(200.0, 45_000.0) as u32;
    let fallback = scale(base_1080p * level.bitrate_multiplier());
    // MF quality mode ignores the fallback bitrate. Nominal H.264 archive rates
    // measured at 720p for Q58, Q72 and Q85 vary with content and hardware.
    let estimate = if codec == VideoCodecChoice::H264 && !h264_fallback {
        let kbps_720p = match level {
            QualityLevel::Compact => 4_500.0,
            QualityLevel::Balanced => 6_000.0,
            QualityLevel::High => 7_800.0,
        };
        scale(kbps_720p * REF_1080P_PIXELS / (1280.0 * 720.0))
    } else {
        fallback
    };
    (fallback, estimate)
}

/// Computes the longest clip duration (in seconds) that can fit inside `limit_mb` at the
/// minimum video bitrate floor (`120 kbps`) plus minimum audio (`48 kbps` if audio is active).
#[must_use]
pub fn max_duration_for_limit_sec(limit_mb: u32, has_audio: bool) -> f64 {
    if limit_mb == 0 {
        return 0.0;
    }
    let target_bytes = f64::from(limit_mb) * 1_000_000.0;
    let min_audio_kbps = if has_audio { 48.0 } else { 0.0 };
    let min_total_kbps = MIN_TARGET_VIDEO_KBPS + min_audio_kbps;
    // (target_bytes - reserve_per_sec * d) * safety * 8 / 1000 >= min_total_kbps * d
    let factor = TARGET_SIZE_SAFETY_FACTOR * 8.0 / 1_000.0;
    let denom = min_total_kbps + CONTAINER_RESERVE_BYTES_PER_SEC * factor;
    if denom <= 0.0 {
        0.0
    } else {
        (target_bytes * factor / denom).max(0.0)
    }
}

/// Returns the smallest clean size stop (in MB) that can fit `output_duration_sec`.
#[must_use]
pub fn smallest_fitting_limit_mb(output_duration_sec: f64, has_audio: bool) -> Option<u32> {
    if !output_duration_sec.is_finite() || output_duration_sec <= 0.0 {
        return None;
    }
    FIX_SUGGESTION_LADDER_MB
        .into_iter()
        .find(|&mb| max_duration_for_limit_sec(mb, has_audio) >= output_duration_sec)
}

#[allow(clippy::too_many_arguments)]
pub fn plan_transcode(
    config: TranscodeConfig,
    output_duration_sec: f64,
    src_width: u32,
    src_height: u32,
    has_audio: bool,
    src_audio_codec: Option<&str>,
    export_speed: ExportSpeed,
    encoders: AvailableEncoders,
) -> Result<TranscodePlan, PlanError> {
    if !output_duration_sec.is_finite() || output_duration_sec <= 0.0 {
        return Err(PlanError::EmptyDuration);
    }

    if !encoders.supports_codec(config.codec) {
        return Err(PlanError::EncoderUnavailable(config.codec));
    }

    let h264_fallback = config.codec == VideoCodecChoice::H264 && !encoders.h264_mf;
    let audio_muted = config.audio == TranscodeAudioMode::Mute || !has_audio;
    let container_reserve = (output_duration_sec * CONTAINER_RESERVE_BYTES_PER_SEC).ceil();
    let requested_height = encodable_height(
        cap_even_dimension(src_height, config.max_resolution.cap_height(src_height)),
        src_width,
        src_height,
    );
    let requested_fps = config.max_fps.as_max_fps().unwrap_or(0);

    match config.rate_control() {
        RateControlMode::TargetSizeMb(mb) => {
            let target_max_bytes = u64::from(mb).saturating_mul(1_000_000);
            let usable_bytes =
                (target_max_bytes as f64 - container_reserve).max(0.0) * TARGET_SIZE_SAFETY_FACTOR;
            let total_kbps = (usable_bytes * 8.0) / (output_duration_sec * 1_000.0);

            let (audio, audio_kbps) = if audio_muted {
                (ResolvedAudioPlan::Mute, 0)
            } else if config.audio == TranscodeAudioMode::AutoPassthru
                && can_passthru_audio_in_mp4(
                    src_audio_codec,
                    export_speed,
                    mb < MIN_PASSTHRU_TARGET_MB,
                )
                && total_kbps - f64::from(PASSTHRU_AUDIO_BUDGET_KBPS) >= MIN_TARGET_VIDEO_KBPS
            {
                (ResolvedAudioPlan::Passthru, PASSTHRU_AUDIO_BUDGET_KBPS)
            } else {
                let kbps = if total_kbps >= 1_800.0 {
                    160
                } else if total_kbps >= 900.0 {
                    128
                } else if total_kbps >= 450.0 {
                    96
                } else if total_kbps >= 220.0 {
                    64
                } else {
                    48
                };
                (ResolvedAudioPlan::EncodeAac { kbps }, kbps)
            };

            let raw_video_kbps = total_kbps - f64::from(audio_kbps);
            if raw_video_kbps < MIN_TARGET_VIDEO_KBPS {
                return Err(PlanError::TooLongForLimit {
                    limit_mb: mb,
                    max_duration_sec: max_duration_for_limit_sec(mb, !audio_muted),
                });
            }

            let mut max_height = requested_height;
            let mut max_fps = requested_fps;

            // Scale resolution/fps step-down thresholds by codec compression efficiency so
            // AV1 and HEVC hold sharper resolution at moderate bitrates.
            let eff = config.codec.efficiency_factor();
            if raw_video_kbps < 450.0 * eff {
                max_height = cap_even_dimension(max_height, 480);
                max_fps = cap_fps(max_fps, 30);
            } else if raw_video_kbps < 1_100.0 * eff {
                max_height = cap_even_dimension(max_height, 720);
                max_fps = cap_fps(max_fps, 30);
            } else if raw_video_kbps < 2_400.0 * eff {
                max_height = cap_even_dimension(max_height, 1080);
                max_fps = cap_fps(max_fps, 30);
            } else if raw_video_kbps < 5_500.0 * eff {
                max_height = cap_even_dimension(max_height, 1440);
            }
            max_height = encodable_height(max_height, src_width, src_height);

            let fit_reduced_height = requested_height > 0 && max_height < requested_height;
            let fit_reduced_fps = max_fps > 0 && (requested_fps == 0 || max_fps < requested_fps);

            let ref_height = if max_height > 0 { max_height } else { 1080 };
            let visual_ceiling_kbps = if ref_height > 1440 {
                32_000.0
            } else if ref_height > 1080 {
                24_000.0
            } else if ref_height > 720 {
                16_000.0
            } else if ref_height > 480 {
                8_000.0
            } else {
                4_000.0
            } * eff;

            let video_kbps = raw_video_kbps.floor().min(visual_ceiling_kbps) as u32;
            let max_video_kbps = (video_kbps.saturating_mul(5) / 4).max(video_kbps);

            let est_raw = f64::from(video_kbps + audio_kbps) * 125.0 * output_duration_sec
                + container_reserve;
            let est_bytes = clamp_est_bytes(est_raw).min(target_max_bytes);

            Ok(TranscodePlan {
                codec: config.codec,
                h264_fallback,
                rate_control: ResolvedRateControl::TargetBitrate {
                    video_kbps,
                    max_video_kbps,
                    target_max_bytes,
                },
                max_height,
                max_fps,
                audio,
                fit_reduced_height,
                fit_reduced_fps,
                est_bytes,
            })
        }
        RateControlMode::Quality(level) => {
            let (fallback_kbps, estimate_kbps) = quality_video_rates(
                config.codec,
                level,
                src_width,
                src_height,
                requested_height,
                h264_fallback,
            );

            let (audio, audio_kbps) = if audio_muted {
                (ResolvedAudioPlan::Mute, 0)
            } else if config.audio == TranscodeAudioMode::AutoPassthru
                && can_passthru_audio_in_mp4(src_audio_codec, export_speed, false)
            {
                (ResolvedAudioPlan::Passthru, PASSTHRU_AUDIO_BUDGET_KBPS)
            } else {
                (
                    ResolvedAudioPlan::EncodeAac {
                        kbps: QUALITY_AAC_KBPS,
                    },
                    QUALITY_AAC_KBPS,
                )
            };

            let est_raw = f64::from(estimate_kbps + audio_kbps) * 125.0 * output_duration_sec
                + container_reserve;
            let est_bytes = clamp_est_bytes(est_raw);

            Ok(TranscodePlan {
                codec: config.codec,
                h264_fallback,
                rate_control: ResolvedRateControl::Quality {
                    mf_quality: level.mf_quality(),
                    fallback_kbps,
                },
                max_height: requested_height,
                max_fps: requested_fps,
                audio,
                fit_reduced_height: false,
                fit_reduced_fps: false,
                est_bytes,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_ENCODERS: AvailableEncoders = AvailableEncoders {
        h264_mf: true,
        hevc_mf: true,
        av1_mf: true,
    };

    #[test]
    fn export_mode_labels_accuracy_and_replace_source() {
        assert_eq!(ExportMode::default(), ExportMode::Lossless);
        assert_eq!(
            ExportMode::ALL,
            [ExportMode::Lossless, ExportMode::Transcode]
        );
        assert_eq!(ExportMode::Lossless.label(), "Lossless");
        assert_eq!(ExportMode::Transcode.label(), "Re-encode");
        assert_eq!(ExportMode::Lossless.cut_accuracy(), CutAccuracy::Keyframe);
        assert_eq!(ExportMode::Transcode.cut_accuracy(), CutAccuracy::Exact);
        assert!(ExportMode::Lossless.is_keyframe_constrained());
        assert!(!ExportMode::Transcode.is_keyframe_constrained());
        assert!(ExportMode::Lossless.allows_replace_source());
        assert!(!ExportMode::Transcode.allows_replace_source());
    }

    #[test]
    fn available_encoders_and_source_preference() {
        let def = AvailableEncoders::default();
        assert!(def.supports_codec(VideoCodecChoice::H264));
        assert!(!def.supports_codec(VideoCodecChoice::Hevc));
        assert!(!def.supports_codec(VideoCodecChoice::Av1));
        assert_eq!(
            def.preferred_for_source(Some("av1")),
            VideoCodecChoice::H264
        );

        assert_eq!(
            ALL_ENCODERS.preferred_for_source(Some("av1")),
            VideoCodecChoice::Av1
        );
        assert_eq!(
            ALL_ENCODERS.preferred_for_source(Some("hevc")),
            VideoCodecChoice::Hevc
        );
        assert_eq!(
            ALL_ENCODERS.preferred_for_source(Some("h264")),
            VideoCodecChoice::H264
        );
        assert_eq!(
            ALL_ENCODERS.preferred_for_source(Some("vp9")),
            VideoCodecChoice::H264
        );
    }

    #[test]
    fn resolution_options_filter_and_normalize_by_source_height() {
        assert_eq!(
            ResolutionCap::options_for(2160),
            vec![
                ResolutionCap::Source,
                ResolutionCap::P1440,
                ResolutionCap::P1080,
                ResolutionCap::P720,
                ResolutionCap::P480
            ]
        );
        assert_eq!(
            ResolutionCap::options_for(1440),
            vec![
                ResolutionCap::Source,
                ResolutionCap::P1080,
                ResolutionCap::P720,
                ResolutionCap::P480
            ]
        );
        assert_eq!(
            ResolutionCap::options_for(720),
            vec![ResolutionCap::Source, ResolutionCap::P480]
        );
        assert_eq!(ResolutionCap::options_for(480), vec![ResolutionCap::Source]);
        assert_eq!(ResolutionCap::P1080.normalized(720), ResolutionCap::Source);
        assert_eq!(ResolutionCap::P720.normalized(1080), ResolutionCap::P720);
    }

    #[test]
    fn export_choices_resolve_for_the_source_and_the_machine() {
        let all = AvailableEncoders {
            h264_mf: true,
            hevc_mf: true,
            av1_mf: true,
        };
        let h264_only = AvailableEncoders::default();
        let untouched = ExportChoices::default();
        assert_eq!(untouched.mode, ExportMode::Lossless);
        assert_eq!(untouched.resolve(None, 0, all), TranscodeConfig::default());

        let codec = |picked, source, encoders| {
            ExportChoices {
                codec: picked,
                ..untouched
            }
            .resolve(source, 1080, encoders)
            .codec
        };
        let (h264, hevc, av1) = (
            VideoCodecChoice::H264,
            VideoCodecChoice::Hevc,
            VideoCodecChoice::Av1,
        );
        assert_eq!(codec(None, Some("hevc"), all), hevc);
        assert_eq!(codec(None, Some("hevc"), h264_only), h264);
        assert_eq!(codec(Some(h264), Some("hevc"), all), h264);
        assert_eq!(codec(Some(av1), Some("hevc"), all), av1);
        assert_eq!(codec(Some(av1), Some("hevc"), h264_only), h264);

        let picked = ExportChoices {
            mode: ExportMode::Transcode,
            codec: Some(hevc),
            quality: QualityLevel::Compact,
            size_limit_mb: NonZeroU32::new(25),
            max_resolution: ResolutionCap::P1080,
            max_fps: FrameRateCap::Fps30,
            audio: TranscodeAudioMode::Mute,
        };
        let large = TranscodeConfig {
            codec: hevc,
            quality: QualityLevel::Compact,
            size_limit_mb: NonZeroU32::new(25),
            max_resolution: ResolutionCap::P1080,
            max_fps: FrameRateCap::Fps30,
            audio: TranscodeAudioMode::Mute,
        };
        assert_eq!(picked.resolve(Some("h264"), 2160, all), large);
        assert_eq!(
            picked.resolve(Some("h264"), 720, all),
            TranscodeConfig {
                max_resolution: ResolutionCap::Source,
                ..large
            }
        );
    }

    #[test]
    fn filename_suffix_reflects_normalized_effective_settings() {
        let base = TranscodeConfig::default();
        assert_eq!(
            base.filename_suffix(1080, ALL_ENCODERS, ExportSpeed::Normal),
            "-h264"
        );
        assert_eq!(
            base.filename_suffix(
                1080,
                AvailableEncoders {
                    h264_mf: false,
                    hevc_mf: false,
                    av1_mf: false
                },
                ExportSpeed::Normal
            ),
            "-mpeg4"
        );

        let av1 = TranscodeConfig {
            codec: VideoCodecChoice::Av1,
            ..Default::default()
        };
        assert_eq!(
            av1.filename_suffix(1440, ALL_ENCODERS, ExportSpeed::Normal),
            "-av1"
        );
        assert_eq!(
            av1.filename_suffix(1440, ALL_ENCODERS, ExportSpeed::Double),
            "-av1-2x"
        );

        let sized_h264 = TranscodeConfig {
            size_limit_mb: NonZeroU32::new(20),
            ..Default::default()
        };
        assert_eq!(
            sized_h264.filename_suffix(1080, ALL_ENCODERS, ExportSpeed::Normal),
            "-20mb"
        );

        let sized_av1 = TranscodeConfig {
            codec: VideoCodecChoice::Av1,
            size_limit_mb: NonZeroU32::new(20),
            ..Default::default()
        };
        assert_eq!(
            sized_av1.filename_suffix(1440, ALL_ENCODERS, ExportSpeed::Normal),
            "-20mb-av1"
        );

        // No-op 1080p cap on 720p source normalizes to Source -> never claims -1080p.
        let noop_cap = TranscodeConfig {
            max_resolution: ResolutionCap::P1080,
            ..Default::default()
        };
        assert_eq!(
            noop_cap.filename_suffix(720, ALL_ENCODERS, ExportSpeed::Normal),
            "-h264"
        );
        assert_eq!(
            noop_cap.filename_suffix(1440, ALL_ENCODERS, ExportSpeed::Normal),
            "-1080p"
        );
    }

    #[test]
    fn plan_transcode_quality_and_target_size_math() {
        let cfg = TranscodeConfig::default(); // H264 High Source Auto
        let plan = plan_transcode(
            cfg,
            6.6,
            1280,
            720,
            true,
            Some("aac"),
            ExportSpeed::Normal,
            ALL_ENCODERS,
        )
        .expect("quality plan");
        assert!(!plan.h264_fallback);
        assert!(!plan.fit_reduced_height);
        assert!(!plan.fit_reduced_fps);
        assert_eq!(plan.audio, ResolvedAudioPlan::Passthru);
        assert_eq!(plan.max_height, 720);
        assert_eq!(plan.est_bytes, 6_603_300);
        assert_eq!(
            plan.rate_control,
            ResolvedRateControl::Quality {
                mf_quality: 85,
                fallback_kbps: 4267
            }
        );
        let software = plan_transcode(
            cfg,
            6.6,
            1280,
            720,
            true,
            Some("aac"),
            ExportSpeed::Normal,
            AvailableEncoders {
                h264_mf: false,
                ..ALL_ENCODERS
            },
        )
        .unwrap();
        assert_eq!(software.est_bytes, 3_688_575);

        // 5:00 @ 1080p under 10 MB H.264 steps down to 480p 30fps, AAC 64k.
        let tight = TranscodeConfig {
            size_limit_mb: NonZeroU32::new(10),
            ..Default::default()
        };
        let plan_tight = plan_transcode(
            tight,
            300.0,
            1920,
            1080,
            true,
            Some("aac"),
            ExportSpeed::Normal,
            ALL_ENCODERS,
        )
        .expect("tight 10mb plan");
        assert_eq!(plan_tight.max_height, 480);
        assert_eq!(plan_tight.max_fps, 30);
        assert!(plan_tight.fit_reduced_height);
        assert!(plan_tight.fit_reduced_fps);
        assert_eq!(plan_tight.audio, ResolvedAudioPlan::EncodeAac { kbps: 64 });
        assert!(plan_tight.est_bytes <= 10_000_000);

        // 12:00 @ 10 MB exceeds floor and suggests 20 MB.
        let err = plan_transcode(
            tight,
            720.0,
            1920,
            1080,
            true,
            Some("aac"),
            ExportSpeed::Normal,
            ALL_ENCODERS,
        )
        .expect_err("too long for 10 MB");
        match err {
            PlanError::TooLongForLimit {
                limit_mb,
                max_duration_sec,
            } => {
                assert_eq!(limit_mb, 10);
                assert!((max_duration_sec - 415.27).abs() < 1.0);
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(smallest_fitting_limit_mb(720.0, true), Some(20));

        // AV1 efficiency holds 1080p at moderate bitrate where H.264 drops to 720p30.
        let av1_20 = TranscodeConfig {
            codec: VideoCodecChoice::Av1,
            size_limit_mb: NonZeroU32::new(20),
            ..Default::default()
        };
        let plan_av1 = plan_transcode(
            av1_20,
            121.0,
            1920,
            1080,
            true,
            Some("aac"),
            ExportSpeed::Normal,
            ALL_ENCODERS,
        )
        .expect("av1 20mb plan");
        assert_eq!(plan_av1.max_height, 1080);

        // Speed != 1x forces AAC encode instead of passthru; Mute stays muted.
        let speed_plan = plan_transcode(
            cfg,
            10.0,
            1920,
            1080,
            true,
            Some("aac"),
            ExportSpeed::Double,
            ALL_ENCODERS,
        )
        .expect("2x plan");
        assert_eq!(speed_plan.audio, ResolvedAudioPlan::EncodeAac { kbps: 160 });

        // Missing h264_mf sets h264_fallback = true.
        let sw_plan = plan_transcode(
            cfg,
            10.0,
            1920,
            1080,
            true,
            Some("aac"),
            ExportSpeed::Normal,
            AvailableEncoders {
                h264_mf: false,
                hevc_mf: false,
                av1_mf: false,
            },
        )
        .expect("sw fallback plan");
        assert!(sw_plan.h264_fallback);
    }

    #[test]
    fn a_height_is_raised_only_until_the_shorter_side_can_be_encoded() {
        assert_eq!(encodable_height(480, 1920, 1080), 480);
        assert_eq!(encodable_height(240, 1080, 1920), 286, "160.9 px wide");
        assert_eq!(encodable_height(480, 270, 1080), 640);
        assert_eq!(encodable_height(720, 270, 1080), 720);
        assert_eq!(encodable_height(480, 160, 1080), 1080);
        assert_eq!(encodable_height(240, 1920, 200), 200);
        assert_eq!(encodable_height(480, 100, 1080), 1080);
        assert_eq!(encodable_height(96, 128, 96), 96);
        assert_eq!(encodable_height(480, 101, 1081), 1080);
        assert_eq!(encodable_height(480, 0, 0), 480);
    }

    #[test]
    fn plans_for_thin_pictures_stay_wide_enough_to_encode() {
        let plan = |config, seconds, width, height| {
            plan_transcode(
                config,
                seconds,
                width,
                height,
                true,
                Some("aac"),
                ExportSpeed::Normal,
                ALL_ENCODERS,
            )
            .unwrap()
        };
        let capped = TranscodeConfig {
            max_resolution: ResolutionCap::P480,
            ..Default::default()
        };
        assert_eq!(plan(capped, 10.0, 270, 1080).max_height, 640);
        assert_eq!(plan(capped, 10.0, 608, 1080).max_height, 480);

        let tight = TranscodeConfig {
            size_limit_mb: NonZeroU32::new(10),
            ..Default::default()
        };
        let strip = plan(tight, 300.0, 270, 1080);
        assert_eq!(strip.max_height, 640);
        assert!(strip.fit_reduced_height);
        let thinnest = plan(tight, 300.0, 160, 1080);
        assert_eq!(thinnest.max_height, 1080);
        assert!(!thinnest.fit_reduced_height);
    }

    #[test]
    fn plan_transcode_steps_down_auto_passthru_to_aac_on_long_500mb_clips() {
        let cfg_500 = TranscodeConfig {
            size_limit_mb: NonZeroU32::new(500),
            audio: TranscodeAudioMode::AutoPassthru,
            ..Default::default()
        };

        let long_plan = plan_transcode(
            cfg_500,
            15_000.0,
            1920,
            1080,
            true,
            Some("aac"),
            ExportSpeed::Normal,
            ALL_ENCODERS,
        )
        .expect("250-minute clip must fit inside 500 MB by stepping down audio");
        assert!(matches!(
            long_plan.audio,
            ResolvedAudioPlan::EncodeAac { .. }
        ));
        assert!(long_plan.est_bytes <= 500_000_000);

        let short_plan = plan_transcode(
            cfg_500,
            1_000.0,
            1920,
            1080,
            true,
            Some("aac"),
            ExportSpeed::Normal,
            ALL_ENCODERS,
        )
        .expect("1000s clip fits 500 MB with passthru");
        assert_eq!(short_plan.audio, ResolvedAudioPlan::Passthru);

        let max_500 = max_duration_for_limit_sec(500, true);
        let over_limit = max_500 + 1.0;
        let err = plan_transcode(
            cfg_500,
            over_limit,
            1920,
            1080,
            true,
            Some("aac"),
            ExportSpeed::Normal,
            ALL_ENCODERS,
        )
        .expect_err("clip exceeding max_duration_for_limit_sec(500, true) must fail");
        assert!(matches!(
            err,
            PlanError::TooLongForLimit { limit_mb: 500, .. }
        ));
        let suggested = smallest_fitting_limit_mb(over_limit, true);
        assert_ne!(suggested, Some(500));
        assert_eq!(suggested, Some(1000));
    }
}
