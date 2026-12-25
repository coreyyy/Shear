pub mod container;
pub mod crop;
pub mod error;
pub mod index;
pub mod merge;
pub mod path_identity;
pub mod planner;
pub mod speed;
pub mod time;
pub mod timeline_math;
pub mod transcode;
pub mod undo;
pub mod waveform;

pub use container::{
    CompatibilityFix, CompatibilityIssue, ContainerFormat, IssueSeverity,
    check_export_compatibility, check_lossless_export_compatibility, effective_export_streams,
};
pub use crop::{Crop, CropAspect, CropHandle, CropRatio, CropRect, DragRules, Edge, PictureArea};
pub use error::DomainError;
pub use index::{
    ChapterInfo, FrameEntry, GopKind, MediaIndex, RawFrameInput, StreamInfo, StreamKind,
    VideoPicture, chapters_to_frame_ranges,
};
pub use merge::{
    MergeAudioStream, MergeClipEntry, MergeCompatibility, MergeVideoStream,
    check_merge_compatibility, merge_output_label, merge_uses_lossless_flac_reencode,
    suggest_merge_container, suggested_merge_output_path,
};
pub use path_identity::{
    absolute_long_path, paths_collide, resolve_path_identity, same_physical_file,
};
pub use planner::{
    AudioCutWindow, CutEdge, CutMode, CutWarning, ExportOutputJob, ExportPlan, OutputPolicy,
    RequestedRange, SafeCutRange, align_range_to_lossless_boundaries, build_export_plan,
    export_output_paths, lossless_edge_snap_frames, plan_audio_drift, resolve_safe_cut,
    split_segment_output_path,
};
pub use speed::{ExportSpeed, PlaybackSpeed, SpeedAudioPolicy, check_speed_export_compatibility};
pub use time::{FrameIndex, JobGen, KeyframeIndex, Pts, StreamIndex, Timebase};
pub use timeline_math::{
    FilmstripLayout, MAX_TIMELINE_ZOOM, MIN_TIMELINE_ZOOM, PinSnapConfig, PinSnapKind,
    PinSnapResult, PreviewAction, RulerHit, RulerKeyframeTick, RulerTick, SnapTargets, ThumbKey,
    TimelineViewport, TrimmerHit, compute_edge_autoscroll_delta, compute_filmstrip_layout,
    compute_ruler_keyframe_ticks, compute_ruler_ticks, find_adjacent_nav_frame,
    format_adaptive_ruler_label, hit_test_ruler, hit_test_trimmer, plan_new_segment_at,
    resolve_pixel_snap, step_preview_playback, step_preview_playback_from,
};
pub use transcode::{
    AvailableEncoders, CutAccuracy, ExportChoices, ExportMode, FrameRateCap, MIN_ENCODED_SIDE,
    PlanError, QualityLevel, RateControlMode, ResolutionCap, ResolvedAudioPlan,
    ResolvedRateControl, SIZE_LIMIT_LADDER_MB, TranscodeAudioMode, TranscodeConfig, TranscodePlan,
    VideoCodecChoice, can_passthru_audio_in_mp4, encodable_height, max_duration_for_limit_sec,
    plan_transcode, smallest_fitting_limit_mb,
};
pub use undo::UndoStack;
pub use waveform::{DEFAULT_WAVEFORM_CAP_BYTES, PeakPyramid, PeakSample};
