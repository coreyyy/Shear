use std::cmp::Ordering;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::error::DomainError;
use crate::index::{GopKind, MediaIndex};
use crate::path_identity::paths_collide;
use crate::time::{FrameIndex, Pts, StreamIndex, div_round_half_away};

/// Validated half-open presentation frame range `[start, end)` with `start < end`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RequestedRange {
    start: FrameIndex,
    end: FrameIndex,
}

impl RequestedRange {
    pub const fn new(start: FrameIndex, end: FrameIndex) -> Result<Self, DomainError> {
        if start.0 >= end.0 {
            return Err(DomainError::InvalidRequestedRange { start, end });
        }
        Ok(Self { start, end })
    }

    #[must_use]
    pub const fn start(self) -> FrameIndex {
        self.start
    }

    #[must_use]
    pub const fn end(self) -> FrameIndex {
        self.end
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CutWarning {
    StartSnappedEarlier {
        requested: FrameIndex,
        effective: FrameIndex,
    },
    StartSnappedLater {
        requested: FrameIndex,
        effective: FrameIndex,
    },
    StartSnappedPastOpenGop {
        open_gop_keyframe: FrameIndex,
        safe_closed_keyframe: FrameIndex,
    },
    StartsOnOpenGopNoEarlierClosed {
        keyframe: FrameIndex,
    },
    EndSnappedToKeyframe {
        requested: FrameIndex,
        effective: FrameIndex,
    },
    RangeClampedToMediaEnd {
        requested_end: FrameIndex,
        clamped_end: FrameIndex,
    },
    NonZeroStreamStartTime {
        start_ticks: i64,
    },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SafeCutRange {
    pub requested: RequestedRange,
    pub effective_start: FrameIndex,
    pub effective_end: FrameIndex,
    pub warnings: Vec<CutWarning>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CutMode {
    /// v1 lossless stream copy aligned to clean GOP boundaries.
    KeyframeAligned,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum OutputPolicy {
    /// Default non-destructive path (e.g., `<stem>-cut.<ext>`).
    NewFile(PathBuf),
    /// Explicit user opt-in atomic replacement.
    ReplaceExisting(PathBuf),
}

impl OutputPolicy {
    #[must_use]
    pub fn path(&self) -> &PathBuf {
        match self {
            Self::NewFile(p) | Self::ReplaceExisting(p) => p,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ExportOutputJob {
    pub segments: Vec<SafeCutRange>,
    pub output: OutputPolicy,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ExportPlan {
    pub source_path: PathBuf,
    pub mode: CutMode,
    pub segments: Vec<SafeCutRange>,
    pub merge_segments: bool,
    pub enabled_streams: Vec<StreamIndex>,
    pub output: OutputPolicy,
}

/// Derives a deterministic 1-based numbered split-export output path from `base`,
/// preserving parent directory, dots inside the stem, and the exact extension (if any).
#[must_use]
pub fn split_segment_output_path(base: &Path, index_1based: usize, total: usize) -> PathBuf {
    let width = total.to_string().len().max(2);
    let mut name = match base.file_stem() {
        Some(stem) if !stem.is_empty() => stem.to_os_string(),
        _ => OsString::from("output"),
    };
    name.push(format!("-{index_1based:0width$}"));
    if let Some(ext) = base.extension()
        && !ext.is_empty()
    {
        name.push(".");
        name.push(ext);
    }
    match base.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(name),
        _ => PathBuf::from(name),
    }
}

/// Every file an export of `files` outputs writes: `base` itself, or one numbered path per file.
#[must_use]
pub fn export_output_paths(base: &Path, files: usize) -> Vec<PathBuf> {
    if files > 1 {
        (1..=files)
            .map(|i| split_segment_output_path(base, i, files))
            .collect()
    } else {
        vec![base.to_path_buf()]
    }
}

impl ExportPlan {
    #[must_use]
    pub fn is_multi_file(&self) -> bool {
        !self.merge_segments && self.segments.len() > 1
    }

    /// Expands this plan into the concrete per-file export jobs:
    /// - 1 job containing all segments, under the plan's policy, when merged or single-segment
    /// - `N` single-segment jobs with numbered paths when split across multiple segments. Each
    ///   is a new file: permission to replace the base path covers no other path.
    #[must_use]
    pub fn output_jobs(&self) -> Vec<ExportOutputJob> {
        if !self.is_multi_file() {
            return vec![ExportOutputJob {
                segments: self.segments.clone(),
                output: self.output.clone(),
            }];
        }

        let paths = export_output_paths(self.output.path(), self.segments.len());
        self.segments
            .iter()
            .zip(paths)
            .map(|(seg, path)| ExportOutputJob {
                segments: vec![seg.clone()],
                output: OutputPolicy::NewFile(path),
            })
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AudioCutWindow {
    pub segment_idx: usize,
    pub start_packet: i64,
    pub end_packet: i64,
    pub packet_count: u64,
    pub residual_drift_ticks: i64,
}

/// Resolves a user-requested `[start, end)` range into a guaranteed decodable GOP-aligned cut span,
/// emitting explicit warnings for non-keyframe snaps, Open-GOP CRA/RASL anchors, and non-zero start times.
pub fn resolve_safe_cut(
    index: &MediaIndex,
    req: RequestedRange,
) -> Result<SafeCutRange, DomainError> {
    let frame_count = index.frame_count();
    if req.start.0 >= frame_count {
        return Err(DomainError::StartFrameOutOfBounds {
            start: req.start,
            frame_count,
        });
    }

    let mut warnings = Vec::new();
    if index.start_time.ticks != 0 {
        warnings.push(CutWarning::NonZeroStreamStartTime {
            start_ticks: index.start_time.ticks,
        });
    }

    let clamped_end = if req.end.0 > frame_count {
        let clamped = FrameIndex(frame_count);
        warnings.push(CutWarning::RangeClampedToMediaEnd {
            requested_end: req.end,
            clamped_end: clamped,
        });
        clamped
    } else {
        req.end
    };
    let first_keyframe = index.keyframes()[0];
    if clamped_end <= first_keyframe {
        return Err(DomainError::RangeBeforeFirstKeyframe {
            end: clamped_end,
            first_keyframe,
        });
    }

    let start_frame = index.frame(req.start).expect("start bounds checked");
    let safe_kf_entry = index
        .keyframe_frame(start_frame.safe_prev_kf)
        .expect("safe_prev_kf valid");
    let effective_start = safe_kf_entry.index;

    // Detect if there is an Open-GOP keyframe at or between `effective_start` and `req.start`.
    let nearest_any_kf_pos = index.keyframes().partition_point(|&kf| kf <= req.start);
    let nearest_any_kf = if nearest_any_kf_pos > 0 {
        index.keyframes()[nearest_any_kf_pos - 1]
    } else {
        index.keyframes()[0]
    };
    let nearest_any_entry = index.frame(nearest_any_kf).expect("keyframe valid");

    match effective_start.cmp(&req.start) {
        Ordering::Less => warnings.push(CutWarning::StartSnappedEarlier {
            requested: req.start,
            effective: effective_start,
        }),
        Ordering::Greater => warnings.push(CutWarning::StartSnappedLater {
            requested: req.start,
            effective: effective_start,
        }),
        Ordering::Equal => {}
    }

    if nearest_any_entry.gop_kind == GopKind::OpenGopWithLeadingFrames {
        if safe_kf_entry.gop_kind == GopKind::ClosedRandomAccess && effective_start < nearest_any_kf
        {
            warnings.push(CutWarning::StartSnappedPastOpenGop {
                open_gop_keyframe: nearest_any_kf,
                safe_closed_keyframe: effective_start,
            });
        } else if safe_kf_entry.gop_kind == GopKind::OpenGopWithLeadingFrames {
            warnings.push(CutWarning::StartsOnOpenGopNoEarlierClosed {
                keyframe: effective_start,
            });
        }
    }

    // End boundary: keep exact end of stream, or snap forward to the next keyframe boundary
    // so multi-segment merges never leave dangling B-frame references.
    let effective_end = if clamped_end.0 == frame_count {
        clamped_end
    } else {
        let pos = index.keyframes().partition_point(|&kf| kf < clamped_end);
        let snapped = index
            .keyframes()
            .get(pos)
            .copied()
            .unwrap_or(FrameIndex(frame_count));
        if snapped != clamped_end {
            warnings.push(CutWarning::EndSnappedToKeyframe {
                requested: clamped_end,
                effective: snapped,
            });
        }
        snapped
    };

    debug_assert!(effective_start < effective_end);

    Ok(SafeCutRange {
        requested: req,
        effective_start,
        effective_end,
        warnings,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CutEdge {
    Start,
    End,
}

/// Returns every exact lossless GOP boundary frame valid for `edge`, matching `resolve_safe_cut`.
#[must_use]
pub fn lossless_edge_snap_frames(index: &MediaIndex, edge: CutEdge) -> Vec<FrameIndex> {
    let frame_count = index.frame_count();
    let keyframes = index.keyframes();
    if frame_count == 0 || keyframes.is_empty() {
        return Vec::new();
    }
    match edge {
        CutEdge::Start => keyframes
            .iter()
            .copied()
            .filter(|&kf| {
                index.frame(kf).is_some_and(|f| {
                    index
                        .keyframe_frame(f.safe_prev_kf)
                        .is_some_and(|safe| safe.index == kf)
                })
            })
            .collect(),
        CutEdge::End => {
            let first_keyframe = keyframes[0];
            let eof = FrameIndex(frame_count);
            let mut targets: Vec<FrameIndex> = keyframes
                .iter()
                .copied()
                .filter(|&kf| kf > first_keyframe)
                .collect();
            if targets.last().copied() != Some(eof) {
                targets.push(eof);
            }
            targets
        }
    }
}

/// Snaps `req` to the exact lossless GOP cut boundaries resolved by `resolve_safe_cut`
/// without crossing `[min_start, max_end]` or clamping onto non-keyframe neighbor bounds.
///
/// Each edge moves to its lossless boundary only when that boundary stays within
/// `[min_start, max_end]`; blocked edges remain unchanged. Returns `None` when
/// `min_start >= max_end`, `req` cannot be resolved, the result would collapse, or
/// neither edge can move.
#[must_use]
pub fn align_range_to_lossless_boundaries(
    index: &MediaIndex,
    req: RequestedRange,
    min_start: FrameIndex,
    max_end: FrameIndex,
) -> Option<RequestedRange> {
    if min_start >= max_end {
        return None;
    }
    let safe = resolve_safe_cut(index, req).ok()?;
    let aligned_start = if safe.effective_start >= min_start {
        safe.effective_start
    } else {
        req.start()
    };
    let aligned_end = if safe.effective_end <= max_end {
        safe.effective_end
    } else {
        req.end()
    };
    if aligned_start >= aligned_end {
        return None;
    }
    if aligned_start == req.start() && aligned_end == req.end() {
        return None;
    }
    RequestedRange::new(aligned_start, aligned_end).ok()
}

/// Plans per-segment audio packet windows with a running error accumulator so multi-segment merges
/// stay bounded within half an audio packet instead of drifting monotonically.
pub fn plan_audio_drift(
    index: &MediaIndex,
    segments: &[SafeCutRange],
    audio_pkt_duration: Pts,
) -> Result<Vec<AudioCutWindow>, DomainError> {
    if audio_pkt_duration.ticks <= 0 {
        return Err(DomainError::InvalidAudioPacketDuration {
            ticks: audio_pkt_duration.ticks,
        });
    }

    let audio_tb = audio_pkt_duration.timebase;
    let pkt_ticks = i128::from(audio_pkt_duration.ticks);
    let mut drift_ticks: i128 = 0;
    let mut windows = Vec::with_capacity(segments.len());

    for (segment_idx, seg) in segments.iter().enumerate() {
        let start_pts = index.boundary_pts(seg.effective_start).rescale_to(audio_tb);
        let end_pts = index.boundary_pts(seg.effective_end).rescale_to(audio_tb);
        let desired_ticks = i128::from(end_pts.ticks) - i128::from(start_pts.ticks);

        let start_packet = div_round_half_away(i128::from(start_pts.ticks), pkt_ticks) as i64;
        let adjusted_ticks = desired_ticks + drift_ticks;
        let pkt_count_i128 = div_round_half_away(adjusted_ticks, pkt_ticks).max(0);
        let actual_ticks = pkt_count_i128 * pkt_ticks;
        drift_ticks = adjusted_ticks - actual_ticks;

        let packet_count = pkt_count_i128 as u64;
        let end_packet = start_packet.saturating_add(pkt_count_i128 as i64);

        windows.push(AudioCutWindow {
            segment_idx,
            start_packet,
            end_packet,
            packet_count,
            residual_drift_ticks: drift_ticks as i64,
        });
    }

    Ok(windows)
}

/// Single choke point validating inputs and constructing a safe `ExportPlan`.
pub fn build_export_plan(
    index: &MediaIndex,
    source_path: PathBuf,
    mode: CutMode,
    requested_segments: &[RequestedRange],
    merge_segments: bool,
    enabled_streams: Vec<StreamIndex>,
    output: OutputPolicy,
) -> Result<ExportPlan, DomainError> {
    if source_path.as_os_str().is_empty() {
        return Err(DomainError::EmptySourcePath);
    }
    if output.path().as_os_str().is_empty() {
        return Err(DomainError::EmptyOutputPath);
    }
    if let OutputPolicy::NewFile(dest) = &output
        && paths_collide(dest, &source_path)
    {
        return Err(DomainError::NewFileMatchesSource);
    }
    if requested_segments.is_empty() {
        return Err(DomainError::EmptyExportSegments);
    }
    if !merge_segments && requested_segments.len() > 1 {
        let total = requested_segments.len();
        if paths_collide(output.path(), &source_path)
            || (1..=total).any(|i| {
                paths_collide(
                    &split_segment_output_path(output.path(), i, total),
                    &source_path,
                )
            })
        {
            return Err(DomainError::NewFileMatchesSource);
        }
    }
    if enabled_streams.is_empty() {
        return Err(DomainError::EmptyEnabledStreams);
    }
    for &stream in &enabled_streams {
        if !index.has_stream(stream) {
            return Err(DomainError::UnknownStream(stream));
        }
    }

    let mut segments = Vec::with_capacity(requested_segments.len());
    for &req in requested_segments {
        segments.push(resolve_safe_cut(index, req)?);
    }

    Ok(ExportPlan {
        source_path,
        mode,
        segments,
        merge_segments,
        enabled_streams,
        output,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{RawFrameInput, StreamInfo, StreamKind};
    use crate::time::Timebase;

    fn make_index(raw: Vec<RawFrameInput>, start_ticks: i64, tb: Timebase) -> MediaIndex {
        let total = raw.iter().map(|f| f.duration_ticks).sum();
        let streams = vec![
            StreamInfo {
                index: StreamIndex(0),
                kind: StreamKind::Video,
                codec_name: "hevc".to_owned(),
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
                kind: StreamKind::Audio,
                codec_name: "aac".to_owned(),
                timebase: Timebase::new(1, 48_000).unwrap(),
                sample_rate: Some(48_000),
                channels: Some(2),
                bits_per_sample: None,
                sample_format: None,
                picture: None,
                language: Some("eng".to_owned()),
                title: None,
                default_enabled: true,
                is_telemetry: false,
            },
        ];
        MediaIndex::from_raw(
            StreamIndex(0),
            tb,
            Pts::new(start_ticks, tb),
            Pts::new(total, tb),
            streams,
            raw,
        )
        .unwrap()
    }

    #[test]
    fn snaps_open_gop_cra_back_to_preceding_closed_idr() {
        let tb = Timebase::new(1, 1000).unwrap();
        let raw = vec![
            RawFrameInput {
                pts_ticks: 0,
                duration_ticks: 33,
                is_keyframe: true,
                gop_kind: GopKind::ClosedRandomAccess,
            },
            RawFrameInput {
                pts_ticks: 33,
                duration_ticks: 33,
                is_keyframe: false,
                gop_kind: GopKind::Unknown,
            },
            RawFrameInput {
                pts_ticks: 66,
                duration_ticks: 34,
                is_keyframe: true,
                gop_kind: GopKind::OpenGopWithLeadingFrames,
            },
            RawFrameInput {
                pts_ticks: 100,
                duration_ticks: 33,
                is_keyframe: false,
                gop_kind: GopKind::Unknown,
            },
            RawFrameInput {
                pts_ticks: 133,
                duration_ticks: 33,
                is_keyframe: true,
                gop_kind: GopKind::ClosedRandomAccess,
            },
            RawFrameInput {
                pts_ticks: 166,
                duration_ticks: 34,
                is_keyframe: false,
                gop_kind: GopKind::Unknown,
            },
        ];
        let idx = make_index(raw, 0, tb);

        // User picks the HEVC CRA Open-GOP frame 2 through frame 4.
        let req = RequestedRange::new(FrameIndex(2), FrameIndex(4)).unwrap();
        let safe = resolve_safe_cut(&idx, req).unwrap();
        assert_eq!(safe.effective_start, FrameIndex(0));
        assert_eq!(safe.effective_end, FrameIndex(4));
        assert!(
            safe.warnings
                .contains(&CutWarning::StartSnappedPastOpenGop {
                    open_gop_keyframe: FrameIndex(2),
                    safe_closed_keyframe: FrameIndex(0),
                })
        );
    }

    #[test]
    fn warns_when_media_begins_on_open_gop_with_no_earlier_closed_idr() {
        let tb = Timebase::new(1, 1000).unwrap();
        let raw = vec![
            RawFrameInput {
                pts_ticks: 100,
                duration_ticks: 40,
                is_keyframe: true,
                gop_kind: GopKind::OpenGopWithLeadingFrames,
            },
            RawFrameInput {
                pts_ticks: 140,
                duration_ticks: 40,
                is_keyframe: false,
                gop_kind: GopKind::Unknown,
            },
        ];
        let idx = make_index(raw, 100, tb);
        let req = RequestedRange::new(FrameIndex(0), FrameIndex(2)).unwrap();
        let safe = resolve_safe_cut(&idx, req).unwrap();
        assert_eq!(safe.effective_start, FrameIndex(0));
        assert_eq!(safe.effective_end, FrameIndex(2));
        assert!(
            safe.warnings
                .contains(&CutWarning::StartsOnOpenGopNoEarlierClosed {
                    keyframe: FrameIndex(0),
                })
        );
        assert!(
            safe.warnings
                .contains(&CutWarning::NonZeroStreamStartTime { start_ticks: 100 })
        );
    }

    #[test]
    fn rejects_ranges_before_first_keyframe_and_snaps_crossing_ranges_to_it() {
        let tb = Timebase::new(1, 1000).unwrap();
        let raw: Vec<RawFrameInput> = (0..6)
            .map(|i| {
                let key = i == 2 || i == 4;
                RawFrameInput {
                    pts_ticks: i * 33,
                    duration_ticks: 33,
                    is_keyframe: key,
                    gop_kind: if key {
                        GopKind::ClosedRandomAccess
                    } else {
                        GopKind::Unknown
                    },
                }
            })
            .collect();
        let idx = make_index(raw, 0, tb);

        let prefix = RequestedRange::new(FrameIndex(0), FrameIndex(2)).unwrap();
        assert_eq!(
            resolve_safe_cut(&idx, prefix).unwrap_err(),
            DomainError::RangeBeforeFirstKeyframe {
                end: FrameIndex(2),
                first_keyframe: FrameIndex(2),
            }
        );

        let crossing = RequestedRange::new(FrameIndex(1), FrameIndex(3)).unwrap();
        let safe = resolve_safe_cut(&idx, crossing).unwrap();
        assert_eq!(safe.effective_start, FrameIndex(2));
        assert_eq!(safe.effective_end, FrameIndex(4));
        assert!(safe.warnings.contains(&CutWarning::StartSnappedLater {
            requested: FrameIndex(1),
            effective: FrameIndex(2),
        }));
        assert!(
            !safe
                .warnings
                .iter()
                .any(|w| matches!(w, CutWarning::StartSnappedEarlier { .. }))
        );
    }

    #[test]
    fn resolve_safe_cut_emits_start_snapped_later_past_leading_undecodable_frames() {
        let tb = Timebase::new(1, 1000).unwrap();
        let raw: Vec<RawFrameInput> = (0..6)
            .map(|i| {
                let key = i == 3;
                RawFrameInput {
                    pts_ticks: i * 33,
                    duration_ticks: 33,
                    is_keyframe: key,
                    gop_kind: if key {
                        GopKind::ClosedRandomAccess
                    } else {
                        GopKind::Unknown
                    },
                }
            })
            .collect();
        let idx = make_index(raw, 0, tb);

        let forward = RequestedRange::new(FrameIndex(1), FrameIndex(6)).unwrap();
        let safe_forward = resolve_safe_cut(&idx, forward).unwrap();
        assert_eq!(safe_forward.effective_start, FrameIndex(3));
        assert_eq!(safe_forward.effective_end, FrameIndex(6));
        assert!(
            safe_forward
                .warnings
                .contains(&CutWarning::StartSnappedLater {
                    requested: FrameIndex(1),
                    effective: FrameIndex(3),
                })
        );
        assert!(
            !safe_forward
                .warnings
                .iter()
                .any(|w| matches!(w, CutWarning::StartSnappedEarlier { .. }))
        );

        let backward = RequestedRange::new(FrameIndex(4), FrameIndex(6)).unwrap();
        let safe_backward = resolve_safe_cut(&idx, backward).unwrap();
        assert_eq!(safe_backward.effective_start, FrameIndex(3));
        assert_eq!(safe_backward.effective_end, FrameIndex(6));
        assert!(
            safe_backward
                .warnings
                .contains(&CutWarning::StartSnappedEarlier {
                    requested: FrameIndex(4),
                    effective: FrameIndex(3),
                })
        );
        assert!(
            !safe_backward
                .warnings
                .iter()
                .any(|w| matches!(w, CutWarning::StartSnappedLater { .. }))
        );

        let exact = RequestedRange::new(FrameIndex(3), FrameIndex(6)).unwrap();
        let safe_exact = resolve_safe_cut(&idx, exact).unwrap();
        assert!(!safe_exact.warnings.iter().any(|w| matches!(
            w,
            CutWarning::StartSnappedEarlier { .. } | CutWarning::StartSnappedLater { .. }
        )));
    }

    #[test]
    fn audio_drift_stays_bounded_within_half_packet_across_100_vfr_segments() {
        // 48 kHz AAC has 1024 samples per packet (21.333... ms).
        // 29.97 fps video frames have 1001/30000 s duration, which never divides 1024/48000 evenly.
        let video_tb = Timebase::new(1001, 30_000).unwrap();
        let audio_tb = Timebase::new(1, 48_000).unwrap();
        let audio_pkt = Pts::new(1024, audio_tb);

        // Build 200 single-frame keyframes with alternating VFR durations (1 tick, 2 ticks).
        let raw: Vec<RawFrameInput> = (0..200)
            .scan(0i64, |acc, i| {
                let dur = if i % 3 == 0 { 2 } else { 1 };
                let pts = *acc;
                *acc += dur;
                Some(RawFrameInput {
                    pts_ticks: pts,
                    duration_ticks: dur,
                    is_keyframe: true,
                    gop_kind: GopKind::ClosedRandomAccess,
                })
            })
            .collect();
        let idx = make_index(raw, 0, video_tb);

        let segs: Vec<SafeCutRange> = (0..100)
            .map(|i| {
                let req = RequestedRange::new(FrameIndex(i * 2), FrameIndex(i * 2 + 2)).unwrap();
                resolve_safe_cut(&idx, req).unwrap()
            })
            .collect();

        let windows = plan_audio_drift(&idx, &segs, audio_pkt).unwrap();
        assert_eq!(windows.len(), 100);
        for w in &windows {
            assert!(
                w.residual_drift_ticks.abs() <= 512,
                "drift {} exceeded half an AAC packet (512 ticks)",
                w.residual_drift_ticks
            );
        }

        // Verify cumulative audio duration matches total video duration within half a packet.
        let total_audio_ticks: i128 = windows
            .iter()
            .map(|w| i128::from(w.packet_count) * 1024)
            .sum();
        let total_video_ticks: i128 = segs
            .iter()
            .map(|s| {
                let st = idx
                    .boundary_pts(s.effective_start)
                    .rescale_to(audio_tb)
                    .ticks;
                let en = idx.boundary_pts(s.effective_end).rescale_to(audio_tb).ticks;
                i128::from(en - st)
            })
            .sum();
        assert!((total_audio_ticks - total_video_ticks).abs() <= 512);
    }

    #[test]
    fn build_export_plan_blocks_accidental_in_place_overwrite() {
        let tb = Timebase::new(1, 1000).unwrap();
        let raw = vec![
            RawFrameInput {
                pts_ticks: 0,
                duration_ticks: 33,
                is_keyframe: true,
                gop_kind: GopKind::ClosedRandomAccess,
            },
            RawFrameInput {
                pts_ticks: 33,
                duration_ticks: 33,
                is_keyframe: true,
                gop_kind: GopKind::ClosedRandomAccess,
            },
        ];
        let idx = make_index(raw, 0, tb);
        let req = RequestedRange::new(FrameIndex(0), FrameIndex(1)).unwrap();

        let err = build_export_plan(
            &idx,
            PathBuf::from("C:/clips/input.mp4"),
            CutMode::KeyframeAligned,
            &[req],
            false,
            vec![StreamIndex(0)],
            OutputPolicy::NewFile(PathBuf::from("C:/clips/input.mp4")),
        )
        .unwrap_err();
        assert_eq!(err, DomainError::NewFileMatchesSource);

        let ok = build_export_plan(
            &idx,
            PathBuf::from("C:/clips/input.mp4"),
            CutMode::KeyframeAligned,
            &[req],
            false,
            vec![StreamIndex(0), StreamIndex(1)],
            OutputPolicy::NewFile(PathBuf::from("C:/clips/input-cut.mp4")),
        );
        assert!(ok.is_ok());
    }

    #[test]
    fn build_export_plan_rejects_every_alias_of_the_source_file() {
        use crate::path_identity::test_support::{long_folder, relative_to_cwd};
        let tb = Timebase::new(1, 1000).unwrap();
        let raw: Vec<RawFrameInput> = (0..4)
            .map(|i| RawFrameInput {
                pts_ticks: i * 33,
                duration_ticks: 33,
                is_keyframe: true,
                gop_kind: GopKind::ClosedRandomAccess,
            })
            .collect();
        let idx = make_index(raw, 0, tb);
        let seg1 = RequestedRange::new(FrameIndex(0), FrameIndex(2)).unwrap();
        let seg2 = RequestedRange::new(FrameIndex(2), FrameIndex(4)).unwrap();
        let (_root, folder) = long_folder();
        // The source is also the second split output of `clip.mp4`.
        let source = folder.join("clip-02.mp4");
        std::fs::write(&source, b"source").unwrap();
        let hardlink = folder.join("linked-02.mp4");
        std::fs::hard_link(&source, &hardlink).unwrap();
        let mut folders = vec![("relative", relative_to_cwd(&folder))];
        #[cfg(windows)]
        if let Some(short) = crate::path_identity::test_support::short_path(&folder) {
            folders.push(("8.3", short));
        }
        let plan = |dest: PathBuf, segments: &[RequestedRange]| {
            build_export_plan(
                &idx,
                source.clone(),
                CutMode::KeyframeAligned,
                segments,
                false,
                vec![StreamIndex(0)],
                OutputPolicy::NewFile(dest),
            )
        };
        for (kind, alias) in &folders {
            assert_eq!(
                plan(alias.join("clip-02.mp4"), &[seg1]).unwrap_err(),
                DomainError::NewFileMatchesSource,
                "{kind}"
            );
            assert_eq!(
                plan(alias.join("clip.mp4"), &[seg1, seg2]).unwrap_err(),
                DomainError::NewFileMatchesSource,
                "{kind} split"
            );
        }
        assert_eq!(
            plan(hardlink.clone(), &[seg1]).unwrap_err(),
            DomainError::NewFileMatchesSource
        );
        assert_eq!(
            plan(folder.join("linked.mp4"), &[seg1, seg2]).unwrap_err(),
            DomainError::NewFileMatchesSource
        );
        assert!(plan(folder.join("clip-cut.mp4"), &[seg1]).is_ok());
        assert!(plan(folder.join("other.mp4"), &[seg1, seg2]).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn build_export_plan_rejects_case_different_source_paths_on_windows() {
        let tb = Timebase::new(1, 1000).unwrap();
        let raw: Vec<RawFrameInput> = (0..4)
            .map(|i| RawFrameInput {
                pts_ticks: i * 33,
                duration_ticks: 33,
                is_keyframe: true,
                gop_kind: GopKind::ClosedRandomAccess,
            })
            .collect();
        let idx = make_index(raw, 0, tb);
        let seg1 = RequestedRange::new(FrameIndex(0), FrameIndex(2)).unwrap();
        let seg2 = RequestedRange::new(FrameIndex(2), FrameIndex(4)).unwrap();

        let single = build_export_plan(
            &idx,
            PathBuf::from("C:/clips/input.mp4"),
            CutMode::KeyframeAligned,
            &[seg1],
            false,
            vec![StreamIndex(0)],
            OutputPolicy::NewFile(PathBuf::from("C:/Clips/INPUT.mp4")),
        );
        assert_eq!(single.unwrap_err(), DomainError::NewFileMatchesSource);

        let split = build_export_plan(
            &idx,
            PathBuf::from("C:/clips/clip-02.mp4"),
            CutMode::KeyframeAligned,
            &[seg1, seg2],
            false,
            vec![StreamIndex(0)],
            OutputPolicy::NewFile(PathBuf::from("C:/clips/CLIP.mp4")),
        );
        assert_eq!(split.unwrap_err(), DomainError::NewFileMatchesSource);

        let single_collisions = [
            (r"C:\clips\café.mp4", r"C:\clips\CAFÉ.mp4"),
            (r"\\?\C:\clips\a.mp4", r"C:\clips\a.mp4"),
            (r"\\?\UNC\srv\share\a.mp4", r"\\srv\share\a.mp4"),
            (r"C:\clips\a.mp4", r"C:\clips\sub\..\a.mp4"),
        ];
        for (src, dest) in single_collisions {
            let err = build_export_plan(
                &idx,
                PathBuf::from(src),
                CutMode::KeyframeAligned,
                &[seg1],
                false,
                vec![StreamIndex(0)],
                OutputPolicy::NewFile(PathBuf::from(dest)),
            )
            .unwrap_err();
            assert_eq!(
                err,
                DomainError::NewFileMatchesSource,
                "single collision not rejected: src={src} dest={dest}"
            );
        }

        let split_collisions = [
            (r"C:\clips\été-02.mp4", r"C:\clips\ÉTÉ.mp4"),
            (r"\\?\C:\clips\a-02.mp4", r"C:\clips\a.mp4"),
            (r"\\?\UNC\srv\share\a-02.mp4", r"\\srv\share\a.mp4"),
            (r"C:\clips\a-02.mp4", r"C:\clips\sub\..\a.mp4"),
        ];
        for (src, base) in split_collisions {
            let err = build_export_plan(
                &idx,
                PathBuf::from(src),
                CutMode::KeyframeAligned,
                &[seg1, seg2],
                false,
                vec![StreamIndex(0)],
                OutputPolicy::NewFile(PathBuf::from(base)),
            )
            .unwrap_err();
            assert_eq!(
                err,
                DomainError::NewFileMatchesSource,
                "split collision not rejected: src={src} base={base}"
            );
        }
    }

    #[test]
    fn split_segment_output_path_formats_padded_names_and_preserves_dots() {
        assert_eq!(
            split_segment_output_path(Path::new("C:/clips/clip-cut.mp4"), 1, 2),
            PathBuf::from("C:/clips/clip-cut-01.mp4")
        );
        assert_eq!(
            split_segment_output_path(Path::new("C:/clips/clip-cut.mp4"), 2, 2),
            PathBuf::from("C:/clips/clip-cut-02.mp4")
        );
        assert_eq!(
            split_segment_output_path(Path::new("C:/clips/clip-cut.mp4"), 1, 12),
            PathBuf::from("C:/clips/clip-cut-01.mp4")
        );
        assert_eq!(
            split_segment_output_path(Path::new("C:/clips/clip-cut.mp4"), 12, 12),
            PathBuf::from("C:/clips/clip-cut-12.mp4")
        );
        assert_eq!(
            split_segment_output_path(Path::new("C:/clips/clip-cut.mp4"), 1, 100),
            PathBuf::from("C:/clips/clip-cut-001.mp4")
        );
        assert_eq!(
            split_segment_output_path(Path::new("C:/clips/clip-cut.mp4"), 100, 100),
            PathBuf::from("C:/clips/clip-cut-100.mp4")
        );
        assert_eq!(
            split_segment_output_path(Path::new("C:/clips/2026.12.10.take.1-cut.mkv"), 3, 5),
            PathBuf::from("C:/clips/2026.12.10.take.1-cut-03.mkv")
        );
        assert_eq!(
            split_segment_output_path(Path::new("clip-cut"), 2, 3),
            PathBuf::from("clip-cut-02")
        );
    }

    #[test]
    fn output_jobs_splits_only_when_unmerged_and_multiple_segments() {
        let tb = Timebase::new(1, 1000).unwrap();
        let raw: Vec<RawFrameInput> = (0..6)
            .map(|i| RawFrameInput {
                pts_ticks: i * 33,
                duration_ticks: 33,
                is_keyframe: true,
                gop_kind: GopKind::ClosedRandomAccess,
            })
            .collect();
        let idx = make_index(raw, 0, tb);
        let seg1 = RequestedRange::new(FrameIndex(0), FrameIndex(2)).unwrap();
        let seg2 = RequestedRange::new(FrameIndex(2), FrameIndex(4)).unwrap();
        let seg3 = RequestedRange::new(FrameIndex(4), FrameIndex(6)).unwrap();

        // Merged multi-segment -> single job.
        let merged = build_export_plan(
            &idx,
            PathBuf::from("C:/clips/src.mp4"),
            CutMode::KeyframeAligned,
            &[seg1, seg2, seg3],
            true,
            vec![StreamIndex(0)],
            OutputPolicy::NewFile(PathBuf::from("C:/clips/src-cut.mp4")),
        )
        .unwrap();
        assert!(!merged.is_multi_file());
        let merged_jobs = merged.output_jobs();
        assert_eq!(merged_jobs.len(), 1);
        assert_eq!(merged_jobs[0].segments.len(), 3);
        assert_eq!(
            merged_jobs[0].output,
            OutputPolicy::NewFile(PathBuf::from("C:/clips/src-cut.mp4"))
        );

        // Unmerged single segment -> single job (no -01 suffix).
        let single = build_export_plan(
            &idx,
            PathBuf::from("C:/clips/src.mp4"),
            CutMode::KeyframeAligned,
            &[seg1],
            false,
            vec![StreamIndex(0)],
            OutputPolicy::NewFile(PathBuf::from("C:/clips/src-cut.mp4")),
        )
        .unwrap();
        assert!(!single.is_multi_file());
        let single_jobs = single.output_jobs();
        assert_eq!(single_jobs.len(), 1);
        assert_eq!(single_jobs[0].segments.len(), 1);
        assert_eq!(
            single_jobs[0].output,
            OutputPolicy::NewFile(PathBuf::from("C:/clips/src-cut.mp4"))
        );

        // Unmerged 3 segments -> 3 distinct numbered single-segment jobs.
        let split = build_export_plan(
            &idx,
            PathBuf::from("C:/clips/src.mp4"),
            CutMode::KeyframeAligned,
            &[seg1, seg2, seg3],
            false,
            vec![StreamIndex(0)],
            OutputPolicy::NewFile(PathBuf::from("C:/clips/src-cut.mp4")),
        )
        .unwrap();
        assert!(split.is_multi_file());
        let split_jobs = split.output_jobs();
        assert_eq!(split_jobs.len(), 3);
        assert_eq!(
            split_jobs[0].output,
            OutputPolicy::NewFile(PathBuf::from("C:/clips/src-cut-01.mp4"))
        );
        assert_eq!(
            split_jobs[1].output,
            OutputPolicy::NewFile(PathBuf::from("C:/clips/src-cut-02.mp4"))
        );
        assert_eq!(
            split_jobs[2].output,
            OutputPolicy::NewFile(PathBuf::from("C:/clips/src-cut-03.mp4"))
        );
        assert_eq!(split_jobs[0].segments.len(), 1);
        assert_eq!(split_jobs[0].segments[0].effective_start, FrameIndex(0));
        assert_eq!(split_jobs[1].segments[0].effective_start, FrameIndex(2));
        assert_eq!(split_jobs[2].segments[0].effective_start, FrameIndex(4));

        let authorized_base = ExportPlan {
            output: OutputPolicy::ReplaceExisting(split.output.path().clone()),
            ..split
        };
        assert_eq!(authorized_base.output_jobs(), split_jobs);

        // Split mode refuses replacing source file directly or via derived split path.
        let err_base = build_export_plan(
            &idx,
            PathBuf::from("C:/clips/src.mp4"),
            CutMode::KeyframeAligned,
            &[seg1, seg2],
            false,
            vec![StreamIndex(0)],
            OutputPolicy::ReplaceExisting(PathBuf::from("C:/clips/src.mp4")),
        )
        .unwrap_err();
        assert_eq!(err_base, DomainError::NewFileMatchesSource);

        let err_collision = build_export_plan(
            &idx,
            PathBuf::from("C:/clips/src-01.mp4"),
            CutMode::KeyframeAligned,
            &[seg1, seg2],
            false,
            vec![StreamIndex(0)],
            OutputPolicy::NewFile(PathBuf::from("C:/clips/src.mp4")),
        )
        .unwrap_err();
        assert_eq!(err_collision, DomainError::NewFileMatchesSource);
    }

    #[test]
    fn align_range_to_lossless_boundaries_snaps_clamps_and_detects_already_aligned() {
        let tb = Timebase::new(1, 10).unwrap();
        let raw: Vec<RawFrameInput> = (0..30)
            .map(|i| RawFrameInput {
                pts_ticks: i,
                duration_ticks: 1,
                is_keyframe: i % 10 == 0,
                gop_kind: match i {
                    0 | 10 => GopKind::ClosedRandomAccess,
                    20 => GopKind::OpenGopWithLeadingFrames,
                    _ => GopKind::Unknown,
                },
            })
            .collect();
        let idx = make_index(raw, 0, tb);

        let unaligned = RequestedRange::new(FrameIndex(3), FrameIndex(14)).unwrap();
        assert_eq!(
            align_range_to_lossless_boundaries(&idx, unaligned, FrameIndex(0), FrameIndex(30)),
            Some(RequestedRange::new(FrameIndex(0), FrameIndex(20)).unwrap())
        );

        let aligned = RequestedRange::new(FrameIndex(0), FrameIndex(10)).unwrap();
        assert_eq!(
            align_range_to_lossless_boundaries(&idx, aligned, FrameIndex(0), FrameIndex(30)),
            None
        );

        let on_open_gop = RequestedRange::new(FrameIndex(20), FrameIndex(30)).unwrap();
        assert_eq!(
            align_range_to_lossless_boundaries(&idx, on_open_gop, FrameIndex(0), FrameIndex(30)),
            Some(RequestedRange::new(FrameIndex(10), FrameIndex(30)).unwrap())
        );

        assert_eq!(
            align_range_to_lossless_boundaries(&idx, unaligned, FrameIndex(2), FrameIndex(18)),
            None
        );
        assert_eq!(
            align_range_to_lossless_boundaries(&idx, unaligned, FrameIndex(2), FrameIndex(30)),
            Some(RequestedRange::new(FrameIndex(3), FrameIndex(20)).unwrap())
        );
        assert_eq!(
            align_range_to_lossless_boundaries(&idx, unaligned, FrameIndex(0), FrameIndex(18)),
            Some(RequestedRange::new(FrameIndex(0), FrameIndex(14)).unwrap())
        );
        assert_eq!(
            align_range_to_lossless_boundaries(&idx, on_open_gop, FrameIndex(20), FrameIndex(30)),
            None
        );
        assert_eq!(
            align_range_to_lossless_boundaries(&idx, unaligned, FrameIndex(25), FrameIndex(20)),
            None
        );
        assert_eq!(
            align_range_to_lossless_boundaries(&idx, unaligned, FrameIndex(10), FrameIndex(10)),
            None
        );
        let oob = RequestedRange::new(FrameIndex(30), FrameIndex(35)).unwrap();
        assert_eq!(
            align_range_to_lossless_boundaries(&idx, oob, FrameIndex(0), FrameIndex(35)),
            None
        );
    }

    #[test]
    fn lossless_edge_snap_frames_matches_resolve_safe_cut_for_closed_open_gop_and_leading_frames() {
        let tb = Timebase::new(1, 10).unwrap();

        let closed_raw: Vec<RawFrameInput> = (0..30)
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
        let closed = make_index(closed_raw, 0, tb);
        let closed_starts = lossless_edge_snap_frames(&closed, CutEdge::Start);
        let closed_ends = lossless_edge_snap_frames(&closed, CutEdge::End);
        assert_eq!(
            closed_starts,
            vec![FrameIndex(0), FrameIndex(10), FrameIndex(20)]
        );
        assert_eq!(
            closed_ends,
            vec![FrameIndex(10), FrameIndex(20), FrameIndex(30)]
        );
        for &s in &closed_starts {
            for &e in &closed_ends {
                if s < e {
                    let safe = resolve_safe_cut(&closed, RequestedRange::new(s, e).unwrap())
                        .expect("snap pair must resolve");
                    assert_eq!((safe.effective_start, safe.effective_end), (s, e));
                }
            }
        }

        let mixed_raw: Vec<RawFrameInput> = (0..30)
            .map(|i| RawFrameInput {
                pts_ticks: i,
                duration_ticks: 1,
                is_keyframe: i % 10 == 0,
                gop_kind: match i {
                    0 | 20 => GopKind::ClosedRandomAccess,
                    10 => GopKind::OpenGopWithLeadingFrames,
                    _ => GopKind::Unknown,
                },
            })
            .collect();
        let mixed = make_index(mixed_raw, 0, tb);
        let mixed_starts = lossless_edge_snap_frames(&mixed, CutEdge::Start);
        let mixed_ends = lossless_edge_snap_frames(&mixed, CutEdge::End);
        assert_eq!(mixed_starts, vec![FrameIndex(0), FrameIndex(20)]);
        assert_eq!(
            mixed_ends,
            vec![FrameIndex(10), FrameIndex(20), FrameIndex(30)]
        );
        for &s in &mixed_starts {
            for &e in &mixed_ends {
                if s < e {
                    let safe = resolve_safe_cut(&mixed, RequestedRange::new(s, e).unwrap())
                        .expect("mixed snap pair must resolve");
                    assert_eq!((safe.effective_start, safe.effective_end), (s, e));
                }
            }
        }

        let open_first_raw: Vec<RawFrameInput> = (0..40)
            .map(|i| RawFrameInput {
                pts_ticks: i,
                duration_ticks: 1,
                is_keyframe: i % 10 == 0,
                gop_kind: match i {
                    0 | 30 => GopKind::OpenGopWithLeadingFrames,
                    10 | 20 => GopKind::ClosedRandomAccess,
                    _ => GopKind::Unknown,
                },
            })
            .collect();
        let open_first = make_index(open_first_raw, 0, tb);
        assert_eq!(
            lossless_edge_snap_frames(&open_first, CutEdge::Start),
            vec![FrameIndex(0), FrameIndex(10), FrameIndex(20)]
        );
        assert_eq!(
            lossless_edge_snap_frames(&open_first, CutEdge::End),
            vec![
                FrameIndex(10),
                FrameIndex(20),
                FrameIndex(30),
                FrameIndex(40)
            ]
        );

        let leading_raw: Vec<RawFrameInput> = (0..20)
            .map(|i| RawFrameInput {
                pts_ticks: i,
                duration_ticks: 1,
                is_keyframe: i == 3 || i == 13,
                gop_kind: if i == 3 || i == 13 {
                    GopKind::ClosedRandomAccess
                } else {
                    GopKind::Unknown
                },
            })
            .collect();
        let leading = make_index(leading_raw, 0, tb);
        let leading_starts = lossless_edge_snap_frames(&leading, CutEdge::Start);
        let leading_ends = lossless_edge_snap_frames(&leading, CutEdge::End);
        assert_eq!(leading_starts, vec![FrameIndex(3), FrameIndex(13)]);
        assert_eq!(leading_ends, vec![FrameIndex(13), FrameIndex(20)]);
        for &s in &leading_starts {
            for &e in &leading_ends {
                if s < e {
                    let safe = resolve_safe_cut(&leading, RequestedRange::new(s, e).unwrap())
                        .expect("leading-frame snap pair must resolve");
                    assert_eq!((safe.effective_start, safe.effective_end), (s, e));
                }
            }
        }
    }
}
