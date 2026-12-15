use std::fmt;

use crate::time::{FrameIndex, StreamIndex};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainError {
    InvalidTimebase {
        num: i32,
        den: i32,
    },
    EmptyFrameIndex,
    NoKeyframesInMedia,
    InvalidRequestedRange {
        start: FrameIndex,
        end: FrameIndex,
    },
    StartFrameOutOfBounds {
        start: FrameIndex,
        frame_count: usize,
    },
    RangeBeforeFirstKeyframe {
        end: FrameIndex,
        first_keyframe: FrameIndex,
    },
    EmptyExportSegments,
    EmptyEnabledStreams,
    UnknownStream(StreamIndex),
    EmptySourcePath,
    EmptyOutputPath,
    NewFileMatchesSource,
    InvalidAudioPacketDuration {
        ticks: i64,
    },
    InvalidWaveCap,
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTimebase { num, den } => {
                write!(
                    f,
                    "timebase must have positive numerator and denominator, got {num}/{den}"
                )
            }
            Self::EmptyFrameIndex => write!(f, "media index must contain at least one frame"),
            Self::NoKeyframesInMedia => write!(f, "media index must contain at least one keyframe"),
            Self::InvalidRequestedRange { start, end } => {
                write!(
                    f,
                    "requested cut range must satisfy start < end, got [{}..{})",
                    start.0, end.0
                )
            }
            Self::StartFrameOutOfBounds { start, frame_count } => {
                write!(
                    f,
                    "cut start frame {} exceeds media frame count {}",
                    start.0, frame_count
                )
            }
            Self::RangeBeforeFirstKeyframe {
                end,
                first_keyframe,
            } => {
                write!(
                    f,
                    "cut end frame {} does not extend past the first keyframe {}",
                    end.0, first_keyframe.0
                )
            }
            Self::EmptyExportSegments => write!(f, "export plan requires at least one segment"),
            Self::EmptyEnabledStreams => {
                write!(f, "export plan requires at least one enabled stream")
            }
            Self::UnknownStream(idx) => write!(f, "stream index {} does not exist in media", idx.0),
            Self::EmptySourcePath => write!(f, "export source path cannot be empty"),
            Self::EmptyOutputPath => write!(f, "export output path cannot be empty"),
            Self::NewFileMatchesSource => {
                write!(
                    f,
                    "OutputPolicy::NewFile cannot target the source file path; use ReplaceExisting explicitly"
                )
            }
            Self::InvalidAudioPacketDuration { ticks } => {
                write!(f, "audio packet duration must be positive, got {ticks}")
            }
            Self::InvalidWaveCap => {
                write!(f, "waveform memory cap must hold at least one PeakSample")
            }
        }
    }
}

impl std::error::Error for DomainError {}
