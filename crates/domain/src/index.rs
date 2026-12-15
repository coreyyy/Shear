use crate::error::DomainError;
use crate::time::{FrameIndex, KeyframeIndex, Pts, StreamIndex, Timebase};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GopKind {
    /// H.264 IDR, HEVC IDR_W_RADL / IDR_N_LP, AV1 KEY_FRAME.
    ClosedRandomAccess,
    /// HEVC CRA with RASL leading pictures, H.264 Recovery Point SEI.
    OpenGopWithLeadingFrames,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StreamKind {
    Video,
    Audio,
    Subtitle,
    Data,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct StreamInfo {
    pub index: StreamIndex,
    pub kind: StreamKind,
    pub codec_name: String,
    pub timebase: Timebase,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    /// Bits of each sample that lossless audio keeps; `None` for lossy audio and other streams.
    pub bits_per_sample: Option<u16>,
    /// FFmpeg's name for the samples an audio stream decodes to, such as `s16` or `fltp`.
    pub sample_format: Option<String>,
    /// A video stream's picture; `None` for other streams.
    pub picture: Option<VideoPicture>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default_enabled: bool,
    pub is_telemetry: bool,
}

/// A video stream's picture, as its probe describes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VideoPicture {
    /// Coded size in pixels, 0 when unknown.
    pub width: u32,
    pub height: u32,
    /// FFmpeg's name for its pixel format, such as `yuv420p10le`.
    pub pixel_format: Option<String>,
    /// The clockwise turn its display matrix asks for, in degrees.
    pub rotation_deg: i32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ChapterInfo {
    pub start_us: i64,
    pub end_us: i64,
    pub title: Option<String>,
}

/// Raw packet/frame summary supplied by the demuxer in arbitrary decode order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RawFrameInput {
    pub pts_ticks: i64,
    pub duration_ticks: i64,
    pub is_keyframe: bool,
    pub gop_kind: GopKind,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FrameEntry {
    pub index: FrameIndex,
    pub pts: Pts,
    pub duration_ticks: i64,
    pub is_keyframe: bool,
    pub gop_kind: GopKind,
    /// Nearest preceding ClosedRandomAccess keyframe (or nearest preceding keyframe if none is closed).
    /// Leading frames before the first keyframe point at the first keyframe, which follows them.
    pub safe_prev_kf: KeyframeIndex,
    /// Nearest succeeding keyframe (or the final keyframe if after the last keyframe).
    pub safe_next_kf: KeyframeIndex,
}

/// Validated, presentation-order frame and keyframe index for a single media asset.
#[derive(Clone, Debug)]
pub struct MediaIndex {
    pub primary_video_stream: StreamIndex,
    pub video_timebase: Timebase,
    pub start_time: Pts,
    pub duration: Pts,
    pub streams: Vec<StreamInfo>,
    pub chapters: Vec<ChapterInfo>,
    frames: Vec<FrameEntry>,
    keyframes: Vec<FrameIndex>,
}

impl MediaIndex {
    pub fn from_raw(
        primary_video_stream: StreamIndex,
        video_timebase: Timebase,
        start_time: Pts,
        duration: Pts,
        streams: Vec<StreamInfo>,
        mut raw_frames: Vec<RawFrameInput>,
    ) -> Result<Self, DomainError> {
        if raw_frames.is_empty() {
            return Err(DomainError::EmptyFrameIndex);
        }

        // Normalize decode-order (DTS) input into strict presentation order (PTS).
        raw_frames.sort_by_key(|f| f.pts_ticks);

        let mut keyframes = Vec::new();
        for (i, raw) in raw_frames.iter().enumerate() {
            if raw.is_keyframe {
                keyframes.push(FrameIndex(i));
            }
        }
        if keyframes.is_empty() {
            return Err(DomainError::NoKeyframesInMedia);
        }

        let n = raw_frames.len();
        // Forward pass: compute `safe_prev_kf` (preferring ClosedRandomAccess over OpenGop).
        let mut prev_kfs = vec![KeyframeIndex(0); n];
        let mut last_closed_kf: Option<KeyframeIndex> = None;
        let mut last_any_kf: Option<KeyframeIndex> = None;
        let mut kf_cursor = 0usize;

        for (i, raw) in raw_frames.iter().enumerate() {
            if kf_cursor < keyframes.len() && keyframes[kf_cursor].0 == i {
                let ki = KeyframeIndex(kf_cursor);
                last_any_kf = Some(ki);
                if raw.gop_kind == GopKind::ClosedRandomAccess {
                    last_closed_kf = Some(ki);
                }
                kf_cursor += 1;
            }
            prev_kfs[i] = last_closed_kf.or(last_any_kf).unwrap_or(KeyframeIndex(0));
        }

        // Backward pass: compute `safe_next_kf` (nearest keyframe strictly after `i`, or last keyframe).
        let mut next_kfs = vec![KeyframeIndex(keyframes.len() - 1); n];
        let mut next_kf = KeyframeIndex(keyframes.len() - 1);
        let mut kf_rev = keyframes.len();
        for i in (0..n).rev() {
            next_kfs[i] = next_kf;
            if kf_rev > 0 && keyframes[kf_rev - 1].0 == i {
                kf_rev -= 1;
                next_kf = KeyframeIndex(kf_rev);
            }
        }

        let frames = raw_frames
            .into_iter()
            .enumerate()
            .map(|(i, raw)| FrameEntry {
                index: FrameIndex(i),
                pts: Pts::new(raw.pts_ticks, video_timebase),
                duration_ticks: raw.duration_ticks.max(0),
                is_keyframe: raw.is_keyframe,
                gop_kind: raw.gop_kind,
                safe_prev_kf: prev_kfs[i],
                safe_next_kf: next_kfs[i],
            })
            .collect();

        Ok(Self {
            primary_video_stream,
            video_timebase,
            start_time,
            duration,
            streams,
            chapters: Vec::new(),
            frames,
            keyframes,
        })
    }

    #[must_use]
    pub fn with_chapters(mut self, chapters: Vec<ChapterInfo>) -> Self {
        self.chapters = chapters;
        self
    }

    #[must_use]
    pub fn frames(&self) -> &[FrameEntry] {
        &self.frames
    }

    #[must_use]
    pub fn keyframes(&self) -> &[FrameIndex] {
        &self.keyframes
    }

    #[must_use]
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    #[must_use]
    pub fn keyframe_count(&self) -> usize {
        self.keyframes.len()
    }

    #[must_use]
    pub fn frame(&self, idx: FrameIndex) -> Option<&FrameEntry> {
        self.frames.get(idx.0)
    }

    #[must_use]
    pub fn keyframe_frame(&self, ki: KeyframeIndex) -> Option<&FrameEntry> {
        self.keyframes.get(ki.0).and_then(|&fi| self.frame(fi))
    }

    #[must_use]
    pub fn has_stream(&self, idx: StreamIndex) -> bool {
        self.streams.iter().any(|s| s.index == idx)
    }

    /// Returns `true` when the primary timeline stream is a video track (as opposed to an
    /// audio-only asset where the primary timeline stream is audio).
    #[must_use]
    pub fn has_primary_video(&self) -> bool {
        self.streams
            .iter()
            .any(|s| s.index == self.primary_video_stream && s.kind == StreamKind::Video)
    }

    /// Returns the 1-based ordinal of `stream` among `StreamKind::Audio` entries in `self.streams`,
    /// matching `libmpv`'s 1-based `aid` property independent of interleaved non-audio streams.
    #[must_use]
    pub fn audio_track_ordinal(&self, stream: StreamIndex) -> Option<usize> {
        self.streams
            .iter()
            .filter(|s| s.kind == StreamKind::Audio)
            .position(|s| s.index == stream)
            .map(|pos| pos + 1)
    }

    /// Returns the `StreamIndex` of the first `StreamKind::Audio` entry, if any.
    #[must_use]
    pub fn first_audio_stream(&self) -> Option<StreamIndex> {
        self.streams
            .iter()
            .find(|s| s.kind == StreamKind::Audio)
            .map(|s| s.index)
    }

    /// Binary searches presentation-order frames for the last frame with `pts.ticks <= target_ticks`.
    #[must_use]
    pub fn frame_at_or_before_pts(&self, target_ticks: i64) -> FrameIndex {
        let pos = self.frames.partition_point(|f| f.pts.ticks <= target_ticks);
        FrameIndex(pos.saturating_sub(1))
    }

    /// Exact presentation-order stepping (Mode A), clamped to `[0, frame_count - 1]`.
    #[must_use]
    pub fn step_frame(&self, current: FrameIndex, delta: isize) -> FrameIndex {
        let max_idx = self.frames.len().saturating_sub(1);
        let next = if delta >= 0 {
            current.0.saturating_add(delta as usize).min(max_idx)
        } else {
            current.0.saturating_sub(delta.unsigned_abs())
        };
        FrameIndex(next)
    }

    /// Jumps to the previous or next keyframe from `current`.
    #[must_use]
    pub fn step_keyframe(&self, current: FrameIndex, forward: bool) -> FrameIndex {
        if forward {
            let pos = self.keyframes.partition_point(|&kf| kf <= current);
            self.keyframes
                .get(pos)
                .copied()
                .unwrap_or(*self.keyframes.last().expect("non-empty keyframes"))
        } else {
            let pos = self.keyframes.partition_point(|&kf| kf < current);
            if pos == 0 {
                self.keyframes[0]
            } else {
                self.keyframes[pos - 1]
            }
        }
    }

    /// Computes presentation timestamp of the exclusive end boundary `end_frame`
    /// (`end_frame == frame_count()` returns last frame's `pts + duration_ticks`).
    #[must_use]
    pub fn boundary_pts(&self, boundary: FrameIndex) -> Pts {
        if let Some(f) = self.frames.get(boundary.0) {
            f.pts
        } else {
            let last = self.frames.last().expect("non-empty frames");
            Pts::new(
                last.pts.ticks.saturating_add(last.duration_ticks),
                self.video_timebase,
            )
        }
    }

    fn timeline_origin_pts(&self) -> Pts {
        self.frames.first().map_or(self.start_time, |f| f.pts)
    }

    /// Returns the 0-based timeline position in seconds for `boundary`, rebasing on
    /// the first indexed frame PTS so non-zero container start offsets align with
    /// `0.0 .. self.duration.to_seconds()`.
    #[must_use]
    pub fn boundary_timeline_sec(&self, boundary: FrameIndex) -> f64 {
        (self.boundary_pts(boundary).to_seconds() - self.timeline_origin_pts().to_seconds())
            .max(0.0)
    }

    /// Binary searches presentation-order frames for the last frame at or before
    /// 0-based timeline position `timeline_sec`.
    #[must_use]
    pub fn frame_at_or_before_timeline_sec(&self, timeline_sec: f64) -> FrameIndex {
        let offset_ticks = (timeline_sec / self.video_timebase.as_f64()).round() as i64;
        let target_ticks = self
            .timeline_origin_pts()
            .ticks
            .saturating_add(offset_ticks);
        self.frame_at_or_before_pts(target_ticks)
    }
}

/// Converts container chapters into non-empty half-open presentation frame ranges
/// `(start_frame, end_frame, title)`.
///
/// Open-ended chapters (`end_us <= start_us`) fall back to the next chapter's start timestamp
/// or the end of media; degenerate or out-of-range entries (`start >= end`) are skipped.
#[must_use]
pub fn chapters_to_frame_ranges(
    index: &MediaIndex,
) -> Vec<(FrameIndex, FrameIndex, Option<String>)> {
    let frames = index.frames();
    let frame_count = frames.len();
    if frame_count == 0 || index.chapters.is_empty() {
        return Vec::new();
    }
    let us_tb = Timebase::new(1, 1_000_000).expect("microsecond timebase valid");
    let frame_pts_us = |f: &FrameEntry| -> i64 { f.pts.rescale_to(us_tb).ticks };

    let mut out = Vec::with_capacity(index.chapters.len());
    for (i, ch) in index.chapters.iter().enumerate() {
        let start_pos = frames.partition_point(|f| frame_pts_us(f) < ch.start_us);
        if start_pos >= frame_count {
            continue;
        }
        let end_pos = if ch.end_us > ch.start_us {
            frames.partition_point(|f| frame_pts_us(f) < ch.end_us)
        } else if let Some(next_ch) = index.chapters.get(i + 1) {
            frames.partition_point(|f| frame_pts_us(f) < next_ch.start_us)
        } else {
            frame_count
        };
        if start_pos < end_pos {
            out.push((FrameIndex(start_pos), FrameIndex(end_pos), ch.title.clone()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_stream(tb: Timebase) -> Vec<StreamInfo> {
        vec![StreamInfo {
            index: StreamIndex(0),
            kind: StreamKind::Video,
            codec_name: "h264".to_owned(),
            timebase: tb,
            sample_rate: None,
            channels: None,
            bits_per_sample: None,
            sample_format: None,
            picture: None,
            language: None,
            title: None,
            default_enabled: true,
            is_telemetry: false,
        }]
    }

    #[test]
    fn normalizes_b_frame_dts_order_into_presentation_order() {
        let tb = Timebase::new(1, 30_000).unwrap();
        // Typical I-P-B-B decode order: PTS 0, 3000, 1000, 2000
        let raw = vec![
            RawFrameInput {
                pts_ticks: 0,
                duration_ticks: 1000,
                is_keyframe: true,
                gop_kind: GopKind::ClosedRandomAccess,
            },
            RawFrameInput {
                pts_ticks: 3000,
                duration_ticks: 1000,
                is_keyframe: false,
                gop_kind: GopKind::Unknown,
            },
            RawFrameInput {
                pts_ticks: 1000,
                duration_ticks: 1000,
                is_keyframe: false,
                gop_kind: GopKind::Unknown,
            },
            RawFrameInput {
                pts_ticks: 2000,
                duration_ticks: 1000,
                is_keyframe: false,
                gop_kind: GopKind::Unknown,
            },
            RawFrameInput {
                pts_ticks: 4000,
                duration_ticks: 1000,
                is_keyframe: true,
                gop_kind: GopKind::ClosedRandomAccess,
            },
        ];
        let idx = MediaIndex::from_raw(
            StreamIndex(0),
            tb,
            Pts::new(0, tb),
            Pts::new(5000, tb),
            sample_stream(tb),
            raw,
        )
        .unwrap();

        let pts_seq: Vec<i64> = idx.frames().iter().map(|f| f.pts.ticks).collect();
        assert_eq!(pts_seq, vec![0, 1000, 2000, 3000, 4000]);
        assert_eq!(idx.keyframes(), &[FrameIndex(0), FrameIndex(4)]);
        assert_eq!(idx.frame_at_or_before_pts(2500), FrameIndex(2));
        assert_eq!(idx.step_frame(FrameIndex(2), -1), FrameIndex(1));
        assert_eq!(idx.step_frame(FrameIndex(0), -5), FrameIndex(0));
        assert_eq!(idx.step_keyframe(FrameIndex(2), true), FrameIndex(4));
        assert_eq!(idx.step_keyframe(FrameIndex(4), false), FrameIndex(0));
    }

    #[test]
    fn rejects_empty_or_keyframeless_inputs() {
        let tb = Timebase::new(1, 1000).unwrap();
        assert_eq!(
            MediaIndex::from_raw(
                StreamIndex(0),
                tb,
                Pts::new(0, tb),
                Pts::new(0, tb),
                sample_stream(tb),
                vec![]
            )
            .unwrap_err(),
            DomainError::EmptyFrameIndex
        );
        let no_kf = vec![RawFrameInput {
            pts_ticks: 0,
            duration_ticks: 33,
            is_keyframe: false,
            gop_kind: GopKind::Unknown,
        }];
        assert_eq!(
            MediaIndex::from_raw(
                StreamIndex(0),
                tb,
                Pts::new(0, tb),
                Pts::new(33, tb),
                sample_stream(tb),
                no_kf
            )
            .unwrap_err(),
            DomainError::NoKeyframesInMedia
        );
    }

    #[test]
    fn audio_track_ordinal_ignores_non_audio_streams() {
        let tb = Timebase::new(1, 1000).unwrap();
        let audio_tb = Timebase::new(1, 48_000).unwrap();
        let streams = vec![
            StreamInfo {
                index: StreamIndex(0),
                kind: StreamKind::Video,
                codec_name: "h264".to_owned(),
                timebase: tb,
                sample_rate: None,
                channels: None,
                bits_per_sample: None,
                sample_format: None,
                picture: None,
                language: None,
                title: None,
                default_enabled: true,
                is_telemetry: false,
            },
            StreamInfo {
                index: StreamIndex(1),
                kind: StreamKind::Subtitle,
                codec_name: "subrip".to_owned(),
                timebase: tb,
                sample_rate: None,
                channels: None,
                bits_per_sample: None,
                sample_format: None,
                picture: None,
                language: Some("eng".to_owned()),
                title: None,
                default_enabled: true,
                is_telemetry: false,
            },
            StreamInfo {
                index: StreamIndex(2),
                kind: StreamKind::Audio,
                codec_name: "aac".to_owned(),
                timebase: audio_tb,
                sample_rate: Some(48_000),
                channels: Some(2),
                bits_per_sample: None,
                sample_format: None,
                picture: None,
                language: Some("eng".to_owned()),
                title: Some("Game".to_owned()),
                default_enabled: true,
                is_telemetry: false,
            },
            StreamInfo {
                index: StreamIndex(3),
                kind: StreamKind::Data,
                codec_name: "bin_data".to_owned(),
                timebase: tb,
                sample_rate: None,
                channels: None,
                bits_per_sample: None,
                sample_format: None,
                picture: None,
                language: None,
                title: None,
                default_enabled: false,
                is_telemetry: false,
            },
            StreamInfo {
                index: StreamIndex(4),
                kind: StreamKind::Audio,
                codec_name: "aac".to_owned(),
                timebase: audio_tb,
                sample_rate: Some(48_000),
                channels: Some(1),
                bits_per_sample: None,
                sample_format: None,
                picture: None,
                language: None,
                title: Some("Mic".to_owned()),
                default_enabled: true,
                is_telemetry: false,
            },
        ];
        let raw = vec![RawFrameInput {
            pts_ticks: 0,
            duration_ticks: 33,
            is_keyframe: true,
            gop_kind: GopKind::ClosedRandomAccess,
        }];
        let idx = MediaIndex::from_raw(
            StreamIndex(0),
            tb,
            Pts::new(0, tb),
            Pts::new(33, tb),
            streams,
            raw.clone(),
        )
        .unwrap();

        assert_eq!(idx.first_audio_stream(), Some(StreamIndex(2)));
        assert_eq!(idx.audio_track_ordinal(StreamIndex(0)), None);
        assert_eq!(idx.audio_track_ordinal(StreamIndex(1)), None);
        assert_eq!(idx.audio_track_ordinal(StreamIndex(2)), Some(1));
        assert_eq!(idx.audio_track_ordinal(StreamIndex(3)), None);
        assert_eq!(idx.audio_track_ordinal(StreamIndex(4)), Some(2));
        assert_eq!(idx.audio_track_ordinal(StreamIndex(99)), None);

        let video_only = MediaIndex::from_raw(
            StreamIndex(0),
            tb,
            Pts::new(0, tb),
            Pts::new(33, tb),
            sample_stream(tb),
            raw,
        )
        .unwrap();
        assert_eq!(video_only.first_audio_stream(), None);
        assert_eq!(video_only.audio_track_ordinal(StreamIndex(0)), None);
    }

    fn sample_nine_sec_index(chapters: Vec<ChapterInfo>) -> MediaIndex {
        let tb = Timebase::new(1, 10).unwrap();
        // 90 frames at 10 fps -> 9.0 seconds (pts 0.0s .. 8.9s).
        let raw: Vec<RawFrameInput> = (0..90)
            .map(|i| RawFrameInput {
                pts_ticks: i,
                duration_ticks: 1,
                is_keyframe: i % 10 == 0,
                gop_kind: if i % 10 == 0 {
                    GopKind::ClosedRandomAccess
                } else {
                    GopKind::Unknown
                },
            })
            .collect();
        MediaIndex::from_raw(
            StreamIndex(0),
            tb,
            Pts::new(0, tb),
            Pts::new(90, tb),
            sample_stream(tb),
            raw,
        )
        .unwrap()
        .with_chapters(chapters)
    }

    #[test]
    fn chapters_to_frame_ranges_maps_standard_three_chapter_clip() {
        let idx = sample_nine_sec_index(vec![
            ChapterInfo {
                start_us: 0,
                end_us: 3_000_000,
                title: Some("Intro".to_owned()),
            },
            ChapterInfo {
                start_us: 3_000_000,
                end_us: 6_000_000,
                title: Some("Middle".to_owned()),
            },
            ChapterInfo {
                start_us: 6_000_000,
                end_us: 9_000_000,
                title: Some("Outro".to_owned()),
            },
        ]);

        let ranges = chapters_to_frame_ranges(&idx);
        assert_eq!(
            ranges,
            vec![
                (FrameIndex(0), FrameIndex(30), Some("Intro".to_owned())),
                (FrameIndex(30), FrameIndex(60), Some("Middle".to_owned())),
                (FrameIndex(60), FrameIndex(90), Some("Outro".to_owned())),
            ]
        );
    }

    #[test]
    fn chapters_to_frame_ranges_handles_zero_length_fallback_to_next_or_eof() {
        let idx = sample_nine_sec_index(vec![
            ChapterInfo {
                start_us: 0,
                end_us: 0,
                title: Some("Part 1".to_owned()),
            },
            ChapterInfo {
                start_us: 2_500_000,
                end_us: 2_500_000,
                title: None,
            },
            ChapterInfo {
                start_us: 7_000_000,
                end_us: 7_000_000,
                title: Some("Finale".to_owned()),
            },
        ]);

        let ranges = chapters_to_frame_ranges(&idx);
        assert_eq!(
            ranges,
            vec![
                (FrameIndex(0), FrameIndex(25), Some("Part 1".to_owned())),
                (FrameIndex(25), FrameIndex(70), None),
                (FrameIndex(70), FrameIndex(90), Some("Finale".to_owned())),
            ]
        );
    }

    #[test]
    fn chapters_to_frame_ranges_skips_degenerate_and_out_of_range_entries() {
        let idx = sample_nine_sec_index(vec![
            // Duplicate zero-length timestamp before next chapter at identical start -> empty.
            ChapterInfo {
                start_us: 1_000_000,
                end_us: 1_000_000,
                title: Some("Dup".to_owned()),
            },
            // Sub-frame window strictly between frame 10 (1.0s) and frame 11 (1.1s) -> empty.
            ChapterInfo {
                start_us: 1_010_000,
                end_us: 1_050_000,
                title: Some("BetweenFrames".to_owned()),
            },
            // Valid middle chapter.
            ChapterInfo {
                start_us: 2_000_000,
                end_us: 4_000_000,
                title: Some("Valid".to_owned()),
            },
            // Starts past end of media -> skipped.
            ChapterInfo {
                start_us: 12_000_000,
                end_us: 15_000_000,
                title: Some("PastEnd".to_owned()),
            },
        ]);

        let ranges = chapters_to_frame_ranges(&idx);
        // "Dup" uses next chapter's start (1.01s -> frame 11) so [10, 11) is 1 valid frame;
        // "BetweenFrames" maps to [11, 11) and is skipped; "PastEnd" is past frame_count and skipped.
        assert_eq!(
            ranges,
            vec![
                (FrameIndex(10), FrameIndex(11), Some("Dup".to_owned())),
                (FrameIndex(20), FrameIndex(40), Some("Valid".to_owned())),
            ]
        );

        // Identical duplicate timestamps on adjacent zero-length chapters produce empty first entry.
        let dup_same = sample_nine_sec_index(vec![
            ChapterInfo {
                start_us: 1_000_000,
                end_us: 1_000_000,
                title: Some("ZeroSame".to_owned()),
            },
            ChapterInfo {
                start_us: 1_000_000,
                end_us: 3_000_000,
                title: Some("Kept".to_owned()),
            },
        ]);
        assert_eq!(
            chapters_to_frame_ranges(&dup_same),
            vec![(FrameIndex(10), FrameIndex(30), Some("Kept".to_owned()))]
        );
    }

    #[test]
    fn boundary_timeline_sec_rebases_nonzero_container_start_time() {
        let tb = Timebase::new(1, 10).unwrap();
        let raw: Vec<RawFrameInput> = (0..60)
            .map(|i| RawFrameInput {
                pts_ticks: 100 + i as i64,
                duration_ticks: 1,
                is_keyframe: i % 10 == 0,
                gop_kind: GopKind::ClosedRandomAccess,
            })
            .collect();
        let idx = MediaIndex::from_raw(
            StreamIndex(0),
            tb,
            Pts::new(100, tb),
            Pts::new(60, tb),
            vec![],
            raw,
        )
        .unwrap();

        assert!((idx.boundary_timeline_sec(FrameIndex(0)) - 0.0).abs() < 1e-9);
        assert!((idx.boundary_timeline_sec(FrameIndex(25)) - 2.5).abs() < 1e-9);
        assert!((idx.boundary_timeline_sec(FrameIndex(60)) - 6.0).abs() < 1e-9);
        assert_eq!(idx.frame_at_or_before_timeline_sec(0.0), FrameIndex(0));
        assert_eq!(idx.frame_at_or_before_timeline_sec(2.5), FrameIndex(25));
        assert_eq!(idx.frame_at_or_before_timeline_sec(5.9), FrameIndex(59));

        let pre_start_raw: Vec<RawFrameInput> = (0..10)
            .map(|i| RawFrameInput {
                pts_ticks: 95 + i as i64,
                duration_ticks: 1,
                is_keyframe: i == 5,
                gop_kind: GopKind::ClosedRandomAccess,
            })
            .collect();
        let pre_start_idx = MediaIndex::from_raw(
            StreamIndex(0),
            tb,
            Pts::new(100, tb),
            Pts::new(10, tb),
            vec![],
            pre_start_raw,
        )
        .unwrap();
        assert!((pre_start_idx.boundary_timeline_sec(FrameIndex(0)) - 0.0).abs() < 1e-9);
        assert!((pre_start_idx.boundary_timeline_sec(FrameIndex(5)) - 0.5).abs() < 1e-9);
        assert_eq!(
            pre_start_idx.frame_at_or_before_timeline_sec(0.0),
            FrameIndex(0)
        );
        assert_eq!(
            pre_start_idx.frame_at_or_before_timeline_sec(0.3),
            FrameIndex(3)
        );
    }
}
