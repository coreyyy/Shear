use crate::container::{CompatibilityFix, CompatibilityIssue, ContainerFormat, IssueSeverity};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PlaybackSpeed {
    Half,
    #[default]
    Normal,
    OneHalf,
    Double,
    Quad,
}

impl PlaybackSpeed {
    pub const ALL: [Self; 5] = [
        Self::Half,
        Self::Normal,
        Self::OneHalf,
        Self::Double,
        Self::Quad,
    ];

    #[must_use]
    pub const fn rate(self) -> f64 {
        match self {
            Self::Half => 0.5,
            Self::Normal => 1.0,
            Self::OneHalf => 1.5,
            Self::Double => 2.0,
            Self::Quad => 4.0,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Half => "0.5x",
            Self::Normal => "1x",
            Self::OneHalf => "1.5x",
            Self::Double => "2x",
            Self::Quad => "4x",
        }
    }

    #[must_use]
    pub const fn is_default(self) -> bool {
        matches!(self, Self::Normal)
    }

    #[must_use]
    pub const fn step_faster(self) -> Self {
        match self {
            Self::Half => Self::Normal,
            Self::Normal => Self::OneHalf,
            Self::OneHalf => Self::Double,
            Self::Double | Self::Quad => Self::Quad,
        }
    }

    #[must_use]
    pub const fn step_slower(self) -> Self {
        match self {
            Self::Half | Self::Normal => Self::Half,
            Self::OneHalf => Self::Normal,
            Self::Double => Self::OneHalf,
            Self::Quad => Self::Double,
        }
    }

    #[must_use]
    pub const fn cycle_next(self) -> Self {
        match self {
            Self::Normal => Self::OneHalf,
            Self::OneHalf => Self::Double,
            Self::Double => Self::Quad,
            Self::Quad => Self::Half,
            Self::Half => Self::Normal,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ExportSpeed {
    Half,
    #[default]
    Normal,
    Double,
    Quad,
    Octuple,
}

impl ExportSpeed {
    pub const ALL: [Self; 5] = [
        Self::Half,
        Self::Normal,
        Self::Double,
        Self::Quad,
        Self::Octuple,
    ];

    #[must_use]
    pub const fn rational(self) -> (i32, i32) {
        match self {
            Self::Half => (1, 2),
            Self::Normal => (1, 1),
            Self::Double => (2, 1),
            Self::Quad => (4, 1),
            Self::Octuple => (8, 1),
        }
    }

    #[must_use]
    pub const fn rate(self) -> f64 {
        match self {
            Self::Half => 0.5,
            Self::Normal => 1.0,
            Self::Double => 2.0,
            Self::Quad => 4.0,
            Self::Octuple => 8.0,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Half => "0.5x",
            Self::Normal => "1x",
            Self::Double => "2x",
            Self::Quad => "4x",
            Self::Octuple => "8x",
        }
    }

    #[must_use]
    pub const fn is_default(self) -> bool {
        matches!(self, Self::Normal)
    }

    #[must_use]
    pub fn scaled_duration(self, duration_sec: f64) -> f64 {
        if !duration_sec.is_finite() || duration_sec <= 0.0 {
            return 0.0;
        }
        duration_sec / self.rate()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SpeedAudioPolicy {
    #[default]
    PitchPreserved,
    Mute,
}

const fn supports_speed_audio_encode(container: ContainerFormat) -> bool {
    matches!(
        container,
        ContainerFormat::Mp4
            | ContainerFormat::Mov
            | ContainerFormat::Mkv
            | ContainerFormat::M4a
            | ContainerFormat::Flac
            | ContainerFormat::Wav
    )
}

/// Validates whether speed-changed export is compatible with `container`, `audio_policy`,
/// and the active stream mix under our LGPL FFmpeg encoder set.
#[must_use]
pub fn check_speed_export_compatibility(
    container: ContainerFormat,
    speed: ExportSpeed,
    audio_policy: SpeedAudioPolicy,
    has_video: bool,
    has_audio: bool,
) -> Option<CompatibilityIssue> {
    if speed.is_default() {
        return None;
    }

    if !has_video && audio_policy == SpeedAudioPolicy::Mute {
        return Some(CompatibilityIssue {
            severity: IssueSeverity::Error,
            message: "Cannot mute audio-only export.".to_owned(),
            fix: None,
            fix_label: None,
        });
    }

    if has_audio
        && audio_policy == SpeedAudioPolicy::PitchPreserved
        && !supports_speed_audio_encode(container)
    {
        let suggested = if has_video {
            ContainerFormat::Mkv
        } else {
            ContainerFormat::M4a
        };
        let message = if has_video {
            format!(
                "{} cannot re-encode speed-changed audio; switch to {} or mute audio.",
                container.label(),
                suggested.label()
            )
        } else {
            format!(
                "{} cannot re-encode speed-changed audio; switch to {}.",
                container.label(),
                suggested.label()
            )
        };
        return Some(CompatibilityIssue {
            severity: IssueSeverity::Error,
            message,
            fix: Some(CompatibilityFix::SwitchContainer(suggested)),
            fix_label: Some(format!("Use {}", suggested.label())),
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_speed_rates_labels_and_stepping_clamps() {
        assert_eq!(PlaybackSpeed::default(), PlaybackSpeed::Normal);
        assert!(PlaybackSpeed::Normal.is_default());
        for s in PlaybackSpeed::ALL {
            assert_eq!(s.is_default(), s == PlaybackSpeed::Normal);
        }

        let expected = [
            (PlaybackSpeed::Half, 0.5, "0.5x"),
            (PlaybackSpeed::Normal, 1.0, "1x"),
            (PlaybackSpeed::OneHalf, 1.5, "1.5x"),
            (PlaybackSpeed::Double, 2.0, "2x"),
            (PlaybackSpeed::Quad, 4.0, "4x"),
        ];
        for (speed, rate, label) in expected {
            assert_eq!(speed.rate(), rate);
            assert_eq!(speed.label(), label);
        }

        assert_eq!(PlaybackSpeed::Half.step_slower(), PlaybackSpeed::Half);
        assert_eq!(PlaybackSpeed::Normal.step_slower(), PlaybackSpeed::Half);
        assert_eq!(PlaybackSpeed::OneHalf.step_slower(), PlaybackSpeed::Normal);
        assert_eq!(PlaybackSpeed::Double.step_slower(), PlaybackSpeed::OneHalf);
        assert_eq!(PlaybackSpeed::Quad.step_slower(), PlaybackSpeed::Double);

        assert_eq!(PlaybackSpeed::Half.step_faster(), PlaybackSpeed::Normal);
        assert_eq!(PlaybackSpeed::Normal.step_faster(), PlaybackSpeed::OneHalf);
        assert_eq!(PlaybackSpeed::OneHalf.step_faster(), PlaybackSpeed::Double);
        assert_eq!(PlaybackSpeed::Double.step_faster(), PlaybackSpeed::Quad);
        assert_eq!(PlaybackSpeed::Quad.step_faster(), PlaybackSpeed::Quad);
    }

    #[test]
    fn playback_speed_cycle_next_loops_in_ux_order() {
        let mut cur = PlaybackSpeed::Normal;
        let mut visited = Vec::new();
        for _ in 0..5 {
            visited.push(cur);
            cur = cur.cycle_next();
        }
        assert_eq!(
            visited,
            vec![
                PlaybackSpeed::Normal,
                PlaybackSpeed::OneHalf,
                PlaybackSpeed::Double,
                PlaybackSpeed::Quad,
                PlaybackSpeed::Half,
            ]
        );
        assert_eq!(cur, PlaybackSpeed::Normal);
    }

    #[test]
    fn export_speed_rationals_rates_and_scaled_duration() {
        assert_eq!(ExportSpeed::default(), ExportSpeed::Normal);
        let expected = [
            (ExportSpeed::Half, (1, 2), 0.5, "0.5x"),
            (ExportSpeed::Normal, (1, 1), 1.0, "1x"),
            (ExportSpeed::Double, (2, 1), 2.0, "2x"),
            (ExportSpeed::Quad, (4, 1), 4.0, "4x"),
            (ExportSpeed::Octuple, (8, 1), 8.0, "8x"),
        ];
        for (speed, rational, rate, label) in expected {
            assert_eq!(speed.rational(), rational);
            assert_eq!(speed.rate(), rate);
            assert_eq!(speed.label(), label);
            assert_eq!(speed.is_default(), speed == ExportSpeed::Normal);
            assert!((f64::from(rational.0) / f64::from(rational.1) - rate).abs() < 1e-12);
        }

        assert!((ExportSpeed::Half.scaled_duration(10.0) - 20.0).abs() < 1e-12);
        assert!((ExportSpeed::Normal.scaled_duration(10.0) - 10.0).abs() < 1e-12);
        assert!((ExportSpeed::Double.scaled_duration(10.0) - 5.0).abs() < 1e-12);
        assert!((ExportSpeed::Quad.scaled_duration(10.0) - 2.5).abs() < 1e-12);
        assert!((ExportSpeed::Octuple.scaled_duration(16.0) - 2.0).abs() < 1e-12);

        for invalid in [0.0, -5.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(ExportSpeed::Double.scaled_duration(invalid), 0.0);
        }
    }

    #[test]
    fn speed_export_compatibility_checks_mute_and_lgpl_audio_containers() {
        assert_eq!(
            check_speed_export_compatibility(
                ContainerFormat::Mp3,
                ExportSpeed::Normal,
                SpeedAudioPolicy::Mute,
                false,
                true,
            ),
            None
        );

        let mute_audio_only = check_speed_export_compatibility(
            ContainerFormat::M4a,
            ExportSpeed::Double,
            SpeedAudioPolicy::Mute,
            false,
            true,
        )
        .expect("muting audio-only export must error");
        assert_eq!(mute_audio_only.severity, IssueSeverity::Error);
        assert_eq!(mute_audio_only.fix, None);

        assert_eq!(
            check_speed_export_compatibility(
                ContainerFormat::Webm,
                ExportSpeed::Double,
                SpeedAudioPolicy::Mute,
                true,
                true,
            ),
            None
        );

        assert_eq!(
            check_speed_export_compatibility(
                ContainerFormat::Webm,
                ExportSpeed::Quad,
                SpeedAudioPolicy::PitchPreserved,
                true,
                false,
            ),
            None
        );

        for supported in [
            ContainerFormat::Mp4,
            ContainerFormat::Mov,
            ContainerFormat::Mkv,
            ContainerFormat::M4a,
            ContainerFormat::Flac,
            ContainerFormat::Wav,
        ] {
            assert_eq!(
                check_speed_export_compatibility(
                    supported,
                    ExportSpeed::Double,
                    SpeedAudioPolicy::PitchPreserved,
                    !supported.is_audio_only(),
                    true,
                ),
                None,
                "expected {supported:?} to support speed audio re-encode"
            );
        }

        for unsupported in [
            ContainerFormat::Mp3,
            ContainerFormat::Webm,
            ContainerFormat::Opus,
        ] {
            let vid_issue = check_speed_export_compatibility(
                unsupported,
                ExportSpeed::Half,
                SpeedAudioPolicy::PitchPreserved,
                true,
                true,
            )
            .expect("video speed export in unsupported container must error");
            assert_eq!(vid_issue.severity, IssueSeverity::Error);
            assert_eq!(
                vid_issue.fix,
                Some(CompatibilityFix::SwitchContainer(ContainerFormat::Mkv))
            );
            assert_eq!(vid_issue.fix_label.as_deref(), Some("Use MKV"));

            let aud_issue = check_speed_export_compatibility(
                unsupported,
                ExportSpeed::Octuple,
                SpeedAudioPolicy::PitchPreserved,
                false,
                true,
            )
            .expect("audio-only speed export in unsupported container must error");
            assert_eq!(aud_issue.severity, IssueSeverity::Error);
            assert_eq!(
                aud_issue.fix,
                Some(CompatibilityFix::SwitchContainer(ContainerFormat::M4a))
            );
            assert_eq!(aud_issue.fix_label.as_deref(), Some("Use M4A"));
        }
    }
}
