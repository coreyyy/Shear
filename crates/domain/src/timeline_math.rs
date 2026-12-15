//! Pure, deterministic math for timeline viewport zooming, scrolling, ruler tick layout,
//! fixed-aspect multi-resolution filmstrip LOD tile addressing, pixel-invariant magnetic
//! pin snapping, trimmer/ruler hit testing, edge auto-scroll, macro pin/edge navigation,
//! EDL preview playback stepping, and non-overlapping segment placement.

use std::cmp::Reverse;

use crate::index::{GopKind, MediaIndex};
use crate::time::FrameIndex;

pub const MAX_TIMELINE_ZOOM: f64 = 64.0;
pub const MIN_TIMELINE_ZOOM: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimelineViewport {
    pub zoom: f64,
    pub scroll_norm: f64,
}

impl Default for TimelineViewport {
    fn default() -> Self {
        Self {
            zoom: MIN_TIMELINE_ZOOM,
            scroll_norm: 0.0,
        }
    }
}

impl TimelineViewport {
    #[must_use]
    pub fn visible_window(&self) -> (f64, f64) {
        let span = self.visible_span();
        let max_start = (1.0 - span).max(0.0);
        let start = self.scroll_norm.clamp(0.0, max_start);
        (start, (start + span).min(1.0))
    }

    #[must_use]
    pub fn visible_span(&self) -> f64 {
        (1.0 / self.zoom.clamp(MIN_TIMELINE_ZOOM, MAX_TIMELINE_ZOOM))
            .clamp(1.0 / MAX_TIMELINE_ZOOM, 1.0)
    }

    pub fn reset(&mut self) {
        self.zoom = MIN_TIMELINE_ZOOM;
        self.scroll_norm = 0.0;
    }

    /// Zooms by `factor` while keeping the normalized media point under `rel_x` (`0.0..=1.0`)
    /// pinned to the exact same screen fraction.
    pub fn zoom_at(&mut self, factor: f64, rel_x: f64) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let rel = rel_x.clamp(0.0, 1.0);
        let (old_start, _) = self.visible_window();
        let old_span = self.visible_span();
        let anchor_norm = (old_start + rel * old_span).clamp(0.0, 1.0);

        self.zoom = (self.zoom * factor).clamp(MIN_TIMELINE_ZOOM, MAX_TIMELINE_ZOOM);
        let new_span = self.visible_span();
        self.scroll_norm = (anchor_norm - rel * new_span).clamp(0.0, (1.0 - new_span).max(0.0));
    }

    /// Pans horizontally by a fraction of the current visible viewport width.
    pub fn pan_by_viewport_frac(&mut self, delta_viewport_frac: f64) {
        let span = self.visible_span();
        let max_start = (1.0 - span).max(0.0);
        self.scroll_norm = (self.scroll_norm + delta_viewport_frac * span).clamp(0.0, max_start);
    }

    /// Sets the left edge directly in normalized media coordinates (`0.0..=1.0 - span`).
    pub fn set_scroll_norm(&mut self, new_start: f64) {
        let span = self.visible_span();
        let max_start = (1.0 - span).max(0.0);
        self.scroll_norm = new_start.clamp(0.0, max_start);
    }

    /// Resizes the visible window directly (used by interactive overview scrollbar edge handles).
    pub fn set_window_edges(&mut self, start_norm: f64, end_norm: f64) {
        let min_span = 1.0 / MAX_TIMELINE_ZOOM;
        let mut s = start_norm.clamp(0.0, 1.0 - min_span);
        let mut e = end_norm.clamp(min_span, 1.0);
        if e - s < min_span {
            e = (s + min_span).min(1.0);
            s = (e - min_span).max(0.0);
        }
        let span = (e - s).clamp(min_span, 1.0);
        self.zoom = (1.0 / span).clamp(MIN_TIMELINE_ZOOM, MAX_TIMELINE_ZOOM);
        let clamped_span = self.visible_span();
        self.scroll_norm = s.clamp(0.0, (1.0 - clamped_span).max(0.0));
    }

    /// Smoothly page-turns when the playhead walks outside the zoomed viewport.
    pub fn ensure_norm_visible(&mut self, norm: f64) -> bool {
        if self.zoom <= 1.001 {
            return false;
        }
        let (vis_s, vis_e) = self.visible_window();
        let span = self.visible_span();
        let n = norm.clamp(0.0, 1.0);
        if n >= vis_s && n <= vis_e {
            return false;
        }
        let new_start = if n > vis_e {
            n - span * 0.15
        } else {
            n - span * 0.85
        };
        let clamped = new_start.clamp(0.0, (1.0 - span).max(0.0));
        if (clamped - self.scroll_norm).abs() > 1e-6 {
            self.scroll_norm = clamped;
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RulerTick {
    pub time_sec: f64,
    pub is_major: bool,
    pub label: Option<String>,
}

const RULER_STEPS: [(f64, usize); 22] = [
    (0.05, 5),
    (0.1, 2),
    (0.2, 4),
    (0.5, 5),
    (1.0, 5),
    (2.0, 4),
    (5.0, 5),
    (10.0, 5),
    (15.0, 3),
    (30.0, 6),
    (60.0, 4),
    (120.0, 4),
    (300.0, 5),
    (600.0, 5),
    (900.0, 3),
    (1800.0, 3),
    (3600.0, 4),
    (7200.0, 4),
    (14400.0, 4),
    (21600.0, 6),
    (43200.0, 4),
    (86400.0, 4),
];

/// Formats a ruler major-tick timestamp matching the current zoom step precision.
#[must_use]
pub fn format_adaptive_ruler_label(seconds: f64, major_step_sec: f64, duration_sec: f64) -> String {
    let clamped = if seconds.is_finite() && seconds > 0.0 {
        seconds
    } else {
        0.0
    };
    if major_step_sec < 0.1 {
        let total_cs = (clamped * 100.0).round() as u64;
        let cs = total_cs % 100;
        let total_s = total_cs / 100;
        let s = total_s % 60;
        let m = (total_s / 60) % 60;
        let h = total_s / 3600;
        if h > 0 {
            format!("{h}:{m:02}:{s:02}.{cs:02}")
        } else {
            format!("{m:02}:{s:02}.{cs:02}")
        }
    } else if major_step_sec < 1.0 {
        let total_ds = (clamped * 10.0).round() as u64;
        let ds = total_ds % 10;
        let total_s = total_ds / 10;
        let s = total_s % 60;
        let m = (total_s / 60) % 60;
        let h = total_s / 3600;
        if h > 0 {
            format!("{h}:{m:02}:{s:02}.{ds}")
        } else {
            format!("{m:02}:{s:02}.{ds}")
        }
    } else {
        let total_s = clamped.round() as u64;
        let s = total_s % 60;
        let m = (total_s / 60) % 60;
        let h = total_s / 3600;
        if duration_sec >= 3600.0 || h > 0 {
            format!("{h}:{m:02}:{s:02}")
        } else {
            format!("{m:02}:{s:02}")
        }
    }
}

/// Computes world-time-anchored major and minor ruler ticks for the visible viewport.
/// Labels never duplicate and slide smoothly as the viewport pans or zooms.
#[must_use]
pub fn compute_ruler_ticks(
    vis_start_sec: f64,
    vis_end_sec: f64,
    duration_sec: f64,
    width_px: f32,
) -> Vec<RulerTick> {
    if duration_sec <= 0.0 || width_px <= 16.0 || vis_end_sec <= vis_start_sec {
        return Vec::new();
    }
    let vis_span_sec = (vis_end_sec - vis_start_sec).max(1e-6);
    let px_per_sec = f64::from(width_px) / vis_span_sec;
    if !px_per_sec.is_finite() || px_per_sec <= 0.0 {
        return Vec::new();
    }
    let min_major_px = 88.0;

    let (mut major_step, subdivisions) = RULER_STEPS
        .iter()
        .copied()
        .find(|&(step, _)| step * px_per_sec >= min_major_px)
        .unwrap_or((86400.0, 4));
    while major_step * px_per_sec < min_major_px && major_step < 1e12 {
        major_step *= 2.0;
    }

    let minor_step = major_step / (subdivisions as f64);
    let first_k = (vis_start_sec / minor_step).floor().max(0.0) as u64;
    let last_k = (vis_end_sec.min(duration_sec) / minor_step).ceil().max(0.0) as u64;

    let mut ticks = Vec::with_capacity(((last_k.saturating_sub(first_k)) as usize + 1).min(512));
    for k in first_k..=last_k {
        let t = (k as f64) * minor_step;
        if t < vis_start_sec - 1e-6 || t > vis_end_sec + 1e-6 || t > duration_sec + 1e-6 {
            continue;
        }
        let is_major = k.is_multiple_of(subdivisions as u64);
        let label = is_major.then(|| format_adaptive_ruler_label(t, major_step, duration_sec));
        ticks.push(RulerTick {
            time_sec: t.min(duration_sec),
            is_major,
            label,
        });
    }
    ticks
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RulerKeyframeTick {
    pub time_sec: f64,
    pub is_open_gop: bool,
}

/// Computes visible keyframe ruler ticks for the zoomed viewport window `[vis_start_norm, vis_end_norm]`.
///
/// Returns an empty list for degenerate viewports, audio-only/all-intra streams
/// (`keyframes.len() * 2 >= frame_count`), or when visible keyframes are denser than
/// one tick per 10 px on average.
#[must_use]
pub fn compute_ruler_keyframe_ticks(
    index: &MediaIndex,
    vis_start_norm: f64,
    vis_end_norm: f64,
    width_px: f32,
) -> Vec<RulerKeyframeTick> {
    const EPS_SEC: f64 = 1e-6;

    if !width_px.is_finite()
        || width_px <= 1.0
        || !vis_start_norm.is_finite()
        || !vis_end_norm.is_finite()
    {
        return Vec::new();
    }

    let vis_start = vis_start_norm.clamp(0.0, 1.0);
    let vis_end = vis_end_norm.clamp(0.0, 1.0);
    if vis_end <= vis_start {
        return Vec::new();
    }

    let duration_sec = index.duration.to_seconds();
    if !duration_sec.is_finite() || duration_sec <= 0.0 {
        return Vec::new();
    }

    let keyframes = index.keyframes();
    if keyframes.len().saturating_mul(2) >= index.frame_count() {
        return Vec::new();
    }

    let vis_start_sec = vis_start * duration_sec;
    let vis_end_sec = vis_end * duration_sec;
    let kf_time_sec = |kf: FrameIndex| -> f64 { index.boundary_timeline_sec(kf) };

    let first = keyframes.partition_point(|&kf| kf_time_sec(kf) < vis_start_sec - EPS_SEC);
    let last_excl = keyframes.partition_point(|&kf| kf_time_sec(kf) <= vis_end_sec + EPS_SEC);
    if last_excl <= first {
        return Vec::new();
    }

    let visible = &keyframes[first..last_excl];
    let max_ticks = (width_px / 10.0) as usize;
    if visible.len() > max_ticks {
        return Vec::new();
    }

    visible
        .iter()
        .filter_map(|&kf| {
            let entry = index.frame(kf)?;
            Some(RulerKeyframeTick {
                time_sec: index.boundary_timeline_sec(kf),
                is_open_gop: entry.gop_kind == GopKind::OpenGopWithLeadingFrames,
            })
        })
        .collect()
}

/// Multi-resolution filmstrip tile address keyed by quantized zoom level-of-detail (`lod`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ThumbKey {
    pub lod: u8,
    pub tile_idx: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilmstripLayout {
    pub lod: u8,
    pub base_tiles: usize,
    pub total_tiles: usize,
    pub first_tile: usize,
    pub last_tile_excl: usize,
    pub tile_width_px: f32,
}

impl FilmstripLayout {
    /// Center media timestamp (seconds) represented by `tile_idx` at this LOD.
    #[must_use]
    pub fn tile_center_sec(&self, tile_idx: usize, duration_sec: f64) -> f64 {
        if self.total_tiles == 0 || duration_sec <= 0.0 {
            return 0.0;
        }
        let norm = ((tile_idx as f64) + 0.5) / (self.total_tiles as f64);
        (norm * duration_sec).clamp(0.0, (duration_sec - 0.01).max(0.0))
    }

    /// Returns `true` when tile spacing is finer than the file's average GOP length,
    /// requiring exact-frame decoding instead of keyframe-only thumbnail skipping.
    #[must_use]
    pub fn needs_exact_decode(&self, duration_sec: f64, keyframe_count: usize) -> bool {
        if self.total_tiles == 0 || duration_sec <= 0.0 {
            return false;
        }
        let tile_step_sec = duration_sec / (self.total_tiles as f64);
        let avg_gop_sec = duration_sec / (keyframe_count.max(1) as f64);
        tile_step_sec < avg_gop_sec * 1.15
    }
}

/// Computes fixed-aspect, non-stretching filmstrip tile layout for the active viewport.
///
/// Quantizing `lod = floor(log2(zoom))` guarantees `total_tiles = base_tiles * 2^lod`, so each
/// tile's on-screen width always stays within `[0.5x, 2.0x)` of its natural video aspect ratio
/// instead of stretching static thumbnails across the viewport when zoomed in.
#[must_use]
pub fn compute_filmstrip_layout(
    vis_start: f64,
    vis_end: f64,
    width_px: f32,
    strip_h_px: f32,
    video_aspect: f32,
) -> FilmstripLayout {
    let w = width_px.max(120.0);
    let h = strip_h_px.clamp(20.0, 64.0);
    let aspect = if video_aspect.is_finite() && video_aspect > 0.2 {
        video_aspect.clamp(0.75, 2.4)
    } else {
        16.0 / 9.0
    };
    let target_tile_w = (h * aspect).clamp(52.0, 96.0);
    let base_tiles = ((w / target_tile_w).ceil() as usize).clamp(8, 28);

    let vis_span = (vis_end - vis_start).clamp(1.0 / MAX_TIMELINE_ZOOM, 1.0);
    let zoom = (1.0 / vis_span).clamp(MIN_TIMELINE_ZOOM, MAX_TIMELINE_ZOOM);
    let lod = (zoom.log2().round().clamp(0.0, 6.0)) as u8;
    let total_tiles = base_tiles.saturating_mul(1usize << lod);

    let first_tile = ((vis_start * total_tiles as f64).floor().max(0.0) as usize)
        .min(total_tiles.saturating_sub(1));
    let last_tile_excl = ((vis_end * total_tiles as f64).ceil().max(1.0) as usize).min(total_tiles);
    let tile_width_px = ((w as f64 / vis_span) / (total_tiles as f64)) as f32;

    FilmstripLayout {
        lod,
        base_tiles,
        total_tiles,
        first_tile,
        last_tile_excl: last_tile_excl.max(first_tile + 1).min(total_tiles),
        tile_width_px,
    }
}

/// Hit-test target on the timeline ruler strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RulerHit {
    Pin(usize),
    Scrub,
}

/// Hit-tests user-placed diamond pins along the ruler strip.
///
/// Returns `RulerHit::Pin(idx)` for the closest finite pin within `<= hit_radius_px`
/// (breaking ties deterministically in favor of the lower index), or `RulerHit::Scrub`
/// otherwise.
#[must_use]
pub fn hit_test_ruler(mx: f32, pins_px: &[f32], hit_radius_px: f32) -> RulerHit {
    if !mx.is_finite() || !hit_radius_px.is_finite() || hit_radius_px <= 0.0 {
        return RulerHit::Scrub;
    }

    let mut best: Option<(f32, usize)> = None;
    for (idx, &pin_x) in pins_px.iter().enumerate() {
        if !pin_x.is_finite() {
            continue;
        }
        let dist = (mx - pin_x).abs();
        if dist <= hit_radius_px && best.is_none_or(|(best_dist, _)| dist < best_dist) {
            best = Some((dist, idx));
        }
    }

    match best {
        Some((_, idx)) => RulerHit::Pin(idx),
        None => RulerHit::Scrub,
    }
}

/// Simplified hit-test target on the clip trimmer lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrimmerHit {
    TrimStart(usize),
    TrimEnd(usize),
    ClipBody(usize),
    Outside,
}

fn find_touching_seams(
    clips_px: &[(f32, f32)],
    idx: usize,
    sx: f32,
    ex: f32,
) -> (Option<f32>, Option<f32>) {
    const TOUCH_TOL_PX: f32 = 2.0;

    let mut left_touch: Option<(f32, f32)> = None;
    let mut right_touch: Option<(f32, f32)> = None;

    for (other_idx, &(os, oe)) in clips_px.iter().enumerate() {
        if other_idx == idx || !os.is_finite() || !oe.is_finite() || oe < os {
            continue;
        }

        if os < sx && (oe < ex || sx >= oe) {
            let gap = (sx - oe).abs();
            if gap <= TOUCH_TOL_PX && left_touch.is_none_or(|(best_gap, _)| gap < best_gap) {
                left_touch = Some((gap, (oe + sx) * 0.5));
            }
        }

        if sx < os && (ex < oe || os >= ex) {
            let gap = (ex - os).abs();
            if gap <= TOUCH_TOL_PX && right_touch.is_none_or(|(best_gap, _)| gap < best_gap) {
                right_touch = Some((gap, (ex + os) * 0.5));
            }
        }
    }

    (
        left_touch.map(|(_, seam)| seam),
        right_touch.map(|(_, seam)| seam),
    )
}

/// Hit-tests clip trim handles and clip bodies on the simplified trimmer lane.
///
/// Free edges receive 8px outward Fitts's-Law padding and up to 16px inward reach (`24px` total),
/// safely clamped to `<= half_clip_width` so handles never cross on tight clips. Touching post-Split
/// edges have zero outward bleed across the seam (`mx < seam` hits the left clip's `TrimEnd`,
/// `mx >= seam` hits the right clip's `TrimStart`), regardless of `active_idx`.
#[must_use]
pub fn hit_test_trimmer(mx: f32, clips_px: &[(f32, f32)], active_idx: usize) -> TrimmerHit {
    const OUTWARD_FREE: f32 = 8.0;
    const ACTIVE_HANDLE_BIAS_PX: f32 = 1.5;

    if !mx.is_finite() || clips_px.is_empty() {
        return TrimmerHit::Outside;
    }

    let mut best_handle: Option<(f32, TrimmerHit)> = None;
    for (idx, &(sx, ex)) in clips_px.iter().enumerate() {
        if !sx.is_finite() || !ex.is_finite() || ex < sx {
            continue;
        }

        let (left_touching, right_touching) = find_touching_seams(clips_px, idx, sx, ex);
        if left_touching.is_some_and(|seam| mx < seam)
            || right_touching.is_some_and(|seam| mx >= seam)
        {
            continue;
        }

        let clip_w = ex - sx;
        let inward = (clip_w * 0.40).clamp(3.0, 16.0).min(clip_w * 0.5);
        let left_min = left_touching.unwrap_or(sx - OUTWARD_FREE);
        let left_max = (sx + inward).min(ex);
        let right_min = (ex - inward).max(sx);
        let right_max = right_touching.unwrap_or(ex + OUTWARD_FREE);

        let hit_left = mx >= left_min && mx <= left_max;
        let hit_right = mx >= right_min
            && if right_touching.is_some() {
                mx < right_max
            } else {
                mx <= right_max
            };

        let candidate = match (hit_left, hit_right) {
            (true, true) => {
                let mid = (sx + ex) * 0.5;
                if mx <= mid {
                    Some((TrimmerHit::TrimStart(idx), (mx - sx).abs()))
                } else {
                    Some((TrimmerHit::TrimEnd(idx), (mx - ex).abs()))
                }
            }
            (true, false) => Some((TrimmerHit::TrimStart(idx), (mx - sx).abs())),
            (false, true) => Some((TrimmerHit::TrimEnd(idx), (mx - ex).abs())),
            (false, false) => None,
        };

        if let Some((hit, dist)) = candidate {
            let score = dist
                - if idx == active_idx {
                    ACTIVE_HANDLE_BIAS_PX
                } else {
                    0.0
                };
            if best_handle.is_none_or(|(best_score, _)| score < best_score) {
                best_handle = Some((score, hit));
            }
        }
    }

    if let Some((_, hit)) = best_handle {
        return hit;
    }

    if let Some(&(sx, ex)) = clips_px.get(active_idx)
        && sx.is_finite()
        && ex.is_finite()
        && ex >= sx
        && mx >= sx
        && mx <= ex
    {
        return TrimmerHit::ClipBody(active_idx);
    }

    if let Some((idx, _)) = clips_px.iter().enumerate().find(|&(idx, &(sx, ex))| {
        idx != active_idx && sx.is_finite() && ex.is_finite() && ex >= sx && mx >= sx && mx <= ex
    }) {
        return TrimmerHit::ClipBody(idx);
    }

    TrimmerHit::Outside
}

/// Magnetic snap target kind for pixel-invariant trimmer snapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinSnapKind {
    Pin,
    Keyframe,
    Playhead,
    Chapter,
}

/// Screen-pixel capture and hysteresis release radii for magnetic snapping.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PinSnapConfig {
    pub pin_capture_px: f32,
    pub pin_release_px: f32,
    pub keyframe_capture_px: f32,
    pub keyframe_release_px: f32,
    pub playhead_capture_px: f32,
    pub playhead_release_px: f32,
    pub chapter_capture_px: f32,
    pub chapter_release_px: f32,
}

impl Default for PinSnapConfig {
    fn default() -> Self {
        Self {
            pin_capture_px: 14.0,
            pin_release_px: 18.0,
            keyframe_capture_px: 10.0,
            keyframe_release_px: 14.0,
            playhead_capture_px: 7.0,
            playhead_release_px: 10.0,
            chapter_capture_px: 8.0,
            chapter_release_px: 11.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SnapTargets<'a> {
    pub pins_sec: &'a [f64],
    pub keyframes: &'a [(FrameIndex, f64)],
    pub chapters_sec: &'a [f64],
    pub playhead_sec: Option<f64>,
}

/// Result of resolving a pixel-invariant magnetic snap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PinSnapResult {
    pub sec: f64,
    pub kind: Option<PinSnapKind>,
    pub keyframe: Option<FrameIndex>,
}

fn effective_snap_radii(capture_px: f32, release_px: f32) -> (f32, f32) {
    let capture = if capture_px.is_finite() && capture_px > 0.0 {
        capture_px
    } else {
        0.0
    };
    let release = if release_px.is_finite() && release_px > 0.0 {
        release_px.max(capture)
    } else {
        capture
    };
    (capture, release)
}

fn nearest_pixel_candidate(
    values: impl IntoIterator<Item = f64>,
    raw_sec: f64,
    sec_per_px: f64,
    capture_px: f32,
    release_px: f32,
    locked_sec: Option<f64>,
) -> Option<(f32, usize, f64)> {
    const HYSTERESIS_MATCH_EPS_SEC: f64 = 1e-6;
    const TIE_EPS_PX: f32 = 1e-4;

    let (capture, release) = effective_snap_radii(capture_px, release_px);
    if capture <= 0.0 && release <= 0.0 {
        return None;
    }

    let mut best: Option<(f32, bool, usize, f64)> = None;
    for (idx, candidate) in values.into_iter().enumerate() {
        if !candidate.is_finite() {
            continue;
        }
        let is_locked = locked_sec.is_some_and(|prev| {
            prev.is_finite() && (candidate - prev).abs() <= HYSTERESIS_MATCH_EPS_SEC
        });
        let radius = if is_locked { release } else { capture };
        if radius <= 0.0 {
            continue;
        }
        let dist_px = ((candidate - raw_sec).abs() / sec_per_px) as f32;
        if dist_px > radius {
            continue;
        }

        let better = match best {
            None => true,
            Some((best_dist, best_locked, _, _)) => {
                dist_px + TIE_EPS_PX < best_dist
                    || ((dist_px - best_dist).abs() <= TIE_EPS_PX
                        && ((is_locked && !best_locked)
                            || (is_locked == best_locked && dist_px < best_dist)))
            }
        };
        if better {
            best = Some((dist_px, is_locked, idx, candidate));
        }
    }

    best.map(|(dist_px, _, idx, sec)| (dist_px, idx, sec))
}

/// Resolves zoom- and duration-invariant screen-pixel magnetic snapping with hysteresis.
///
/// User-placed `Pin` targets strictly outrank automatic targets (`Keyframe`, `Chapter`, `Playhead`)
/// whenever a pin is within its capture/release radius. Among automatic targets, the closer target
/// in screen pixels wins (breaking ties `Keyframe > Chapter > Playhead`).
#[must_use]
pub fn resolve_pixel_snap(
    raw_sec: f64,
    sec_per_px: f64,
    targets: SnapTargets<'_>,
    prev_snap: Option<(f64, PinSnapKind)>,
    cfg: PinSnapConfig,
) -> PinSnapResult {
    const TIE_EPS_PX: f32 = 1e-4;

    if !raw_sec.is_finite() || !sec_per_px.is_finite() || sec_per_px <= 0.0 {
        return PinSnapResult {
            sec: raw_sec,
            kind: None,
            keyframe: None,
        };
    }

    let locked_for = |kind: PinSnapKind| -> Option<f64> {
        prev_snap.and_then(|(sec, prev_kind)| (prev_kind == kind).then_some(sec))
    };

    if let Some((_, _, pin_sec)) = nearest_pixel_candidate(
        targets.pins_sec.iter().copied(),
        raw_sec,
        sec_per_px,
        cfg.pin_capture_px,
        cfg.pin_release_px,
        locked_for(PinSnapKind::Pin),
    ) {
        return PinSnapResult {
            sec: pin_sec,
            kind: Some(PinSnapKind::Pin),
            keyframe: None,
        };
    }

    let best_keyframe = nearest_pixel_candidate(
        targets.keyframes.iter().map(|&(_, sec)| sec),
        raw_sec,
        sec_per_px,
        cfg.keyframe_capture_px,
        cfg.keyframe_release_px,
        locked_for(PinSnapKind::Keyframe),
    );
    let best_chapter = nearest_pixel_candidate(
        targets.chapters_sec.iter().copied(),
        raw_sec,
        sec_per_px,
        cfg.chapter_capture_px,
        cfg.chapter_release_px,
        locked_for(PinSnapKind::Chapter),
    );
    let best_playhead = nearest_pixel_candidate(
        targets.playhead_sec,
        raw_sec,
        sec_per_px,
        cfg.playhead_capture_px,
        cfg.playhead_release_px,
        locked_for(PinSnapKind::Playhead),
    );

    let mut best: Option<(f32, usize, f64, PinSnapKind)> = None;
    for (candidate, kind) in [
        (best_keyframe, PinSnapKind::Keyframe),
        (best_chapter, PinSnapKind::Chapter),
        (best_playhead, PinSnapKind::Playhead),
    ] {
        if let Some((dist_px, idx, sec)) = candidate
            && best.is_none_or(|(best_dist, _, _, _)| dist_px + TIE_EPS_PX < best_dist)
        {
            best = Some((dist_px, idx, sec, kind));
        }
    }

    match best {
        Some((_, idx, sec, kind)) => PinSnapResult {
            sec,
            kind: Some(kind),
            keyframe: (kind == PinSnapKind::Keyframe).then(|| targets.keyframes[idx].0),
        },
        None => PinSnapResult {
            sec: raw_sec,
            kind: None,
            keyframe: None,
        },
    }
}

/// Computes a viewport normalized scroll delta (`[-max_step, +max_step]`) when dragging
/// near or past the left/right `edge_zone_px` margin of a zoomed timeline.
#[must_use]
pub fn compute_edge_autoscroll_delta(
    mx: f32,
    x0: f32,
    width: f32,
    edge_zone_px: f32,
    visible_span: f64,
) -> f64 {
    if !mx.is_finite()
        || !x0.is_finite()
        || !width.is_finite()
        || !edge_zone_px.is_finite()
        || !visible_span.is_finite()
        || visible_span <= 0.0
        || visible_span >= 0.999
        || width <= 1.0
        || edge_zone_px <= 0.0
    {
        return 0.0;
    }
    let zone = edge_zone_px.min(width * 0.5);
    let left_bound = x0 + zone;
    let right_bound = x0 + width - zone;

    if mx < left_bound {
        let depth = f64::from(((left_bound - mx) / zone).clamp(0.0, 2.0));
        -visible_span * 0.018 * depth
    } else if mx > right_bound {
        let depth = f64::from(((mx - right_bound) / zone).clamp(0.0, 2.0));
        visible_span * 0.018 * depth
    } else {
        0.0
    }
}

/// Finds the next (`forward == true`) or previous (`forward == false`) navigation stop
/// frame across timeline bounds (`0`, `frame_count - 1`), user pins, and clip boundaries.
#[must_use]
pub fn find_adjacent_nav_frame(
    current: FrameIndex,
    forward: bool,
    pins: &[FrameIndex],
    clip_edges: &[(FrameIndex, FrameIndex)],
    frame_count: usize,
) -> FrameIndex {
    if frame_count == 0 {
        return FrameIndex(0);
    }
    let last_frame = FrameIndex(frame_count - 1);

    let mut stops = Vec::with_capacity(2 + pins.len() + clip_edges.len() * 2);
    stops.push(FrameIndex(0));
    stops.push(last_frame);
    for &pin in pins {
        stops.push(pin.min(last_frame));
    }
    for &(start, end) in clip_edges {
        stops.push(start.min(last_frame));
        stops.push(end.min(last_frame));
    }
    stops.sort_unstable();
    stops.dedup();

    if forward {
        let idx = stops.partition_point(|&stop| stop <= current);
        stops.get(idx).copied().unwrap_or(last_frame)
    } else {
        let idx = stops.partition_point(|&stop| stop < current);
        idx.checked_sub(1).map_or(FrameIndex(0), |prev| stops[prev])
    }
}

/// Action emitted by the EDL / program preview playback state machine on each tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PreviewAction {
    /// Continue normal playback within the current kept span.
    Continue,
    /// Seamlessly seek playback to the start of the next kept span (skipping a discarded gap).
    JumpTo(f64),
    /// Reached the end of the final kept span (with loop off) -> pause cleanly at this timestamp.
    StopAt(f64),
}

const PREVIEW_END_EPS: f64 = 0.035;
const PREVIEW_TOUCH_EPS: f64 = 1e-9;

fn valid_preview_spans(kept_spans_sec: &[(f64, f64)]) -> Vec<(usize, (f64, f64))> {
    kept_spans_sec
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, (s, e))| s.is_finite() && e.is_finite() && e > s)
        .collect()
}

fn advance_from_finished_span(
    mut pos: usize,
    playhead_sec: f64,
    valid: &[(usize, (f64, f64))],
    loop_enabled: bool,
) -> (usize, PreviewAction) {
    while let Some(&(next_orig, (next_s, next_e))) = valid.get(pos + 1) {
        if (valid[pos].1.1 - next_s).abs() <= PREVIEW_TOUCH_EPS {
            if playhead_sec < next_e - PREVIEW_END_EPS {
                return (next_orig, PreviewAction::Continue);
            }
            pos += 1;
        } else {
            break;
        }
    }

    match valid.get(pos + 1) {
        Some(&(next_orig, (next_s, _))) => (next_orig, PreviewAction::JumpTo(next_s)),
        None if loop_enabled => (valid[0].0, PreviewAction::JumpTo(valid[0].1.0)),
        None => (valid[pos].0, PreviewAction::StopAt(valid[pos].1.1)),
    }
}

fn step_preview_playback_stateless(
    playhead_sec: f64,
    valid: &[(usize, (f64, f64))],
    loop_enabled: bool,
) -> (usize, PreviewAction) {
    if let Some((pos, _)) = valid
        .iter()
        .enumerate()
        .filter(|&(_, &(_, (s, e)))| {
            playhead_sec >= s && playhead_sec >= e - PREVIEW_END_EPS && playhead_sec <= e
        })
        .min_by(|(_, (_, (_, a))), (_, (_, (_, b)))| a.total_cmp(b))
    {
        return advance_from_finished_span(pos, playhead_sec, valid, loop_enabled);
    }

    if let Some(&(orig_idx, _)) = valid.iter().find(|&&(_, (s, e))| {
        playhead_sec >= s - PREVIEW_END_EPS && playhead_sec < e - PREVIEW_END_EPS
    }) {
        return (orig_idx, PreviewAction::Continue);
    }

    let Some((finished_pos, _)) = valid
        .iter()
        .enumerate()
        .filter(|&(_, &(_, (_, e)))| playhead_sec >= e - PREVIEW_END_EPS)
        .max_by(|(_, (_, (_, a))), (_, (_, (_, b)))| a.total_cmp(b))
    else {
        return (valid[0].0, PreviewAction::JumpTo(valid[0].1.0));
    };

    advance_from_finished_span(finished_pos, playhead_sec, valid, loop_enabled)
}

/// Advances the EDL / program preview playback state machine for the current `playhead_sec`.
///
/// `kept_spans_sec` lists `(effective_start_sec, effective_end_sec)` kept intervals in playback
/// (edit) order, which need not ascend in time. Spans must be disjoint for out-of-order spans to
/// be tracked. Degenerate (`end <= start` or non-finite) spans are ignored; adjacent touching spans
/// in edit order transition seamlessly with `PreviewAction::Continue` and zero spurious seeks.
#[must_use]
pub fn step_preview_playback(
    playhead_sec: f64,
    kept_spans_sec: &[(f64, f64)],
    loop_enabled: bool,
) -> PreviewAction {
    if !playhead_sec.is_finite() {
        return PreviewAction::Continue;
    }

    let valid = valid_preview_spans(kept_spans_sec);
    if valid.is_empty() {
        return PreviewAction::Continue;
    }

    step_preview_playback_stateless(playhead_sec, &valid, loop_enabled).1
}

/// Advances the EDL / program preview playback state machine from `active_span_idx` (an edit-order
/// index into `kept_spans_sec`), returning `(next_active_span_idx, action)`.
///
/// Tracking `active_span_idx` disambiguates exact shared boundaries on reordered touching spans,
/// such as `[(2.0, 4.0), (0.0, 2.0)]` at `t == 2.0`.
#[must_use]
pub fn step_preview_playback_from(
    active_span_idx: usize,
    playhead_sec: f64,
    kept_spans_sec: &[(f64, f64)],
    loop_enabled: bool,
) -> (usize, PreviewAction) {
    if !playhead_sec.is_finite() {
        return (active_span_idx, PreviewAction::Continue);
    }

    let valid = valid_preview_spans(kept_spans_sec);
    if valid.is_empty() {
        return (active_span_idx, PreviewAction::Continue);
    }

    let Some(pos) = valid
        .iter()
        .position(|&(orig_idx, _)| orig_idx == active_span_idx)
    else {
        return step_preview_playback_stateless(playhead_sec, &valid, loop_enabled);
    };

    let (cur_orig, (cur_s, cur_e)) = valid[pos];
    if playhead_sec >= cur_s - PREVIEW_END_EPS && playhead_sec < cur_e - PREVIEW_END_EPS {
        return (cur_orig, PreviewAction::Continue);
    }
    if playhead_sec < cur_s - PREVIEW_END_EPS {
        return (cur_orig, PreviewAction::JumpTo(cur_s));
    }

    advance_from_finished_span(pos, playhead_sec, &valid, loop_enabled)
}

/// Plans a clean, non-overlapping `(start, end)` segment inside a free gap of `[0, frame_count)`.
///
/// Returns `None` when `frame_count == 0` or `existing_ranges` already cover `[0, frame_count)`.
#[must_use]
pub fn plan_new_segment_at(
    anchor_frame: FrameIndex,
    frame_count: usize,
    existing_ranges: &[(FrameIndex, FrameIndex)],
) -> Option<(FrameIndex, FrameIndex)> {
    if frame_count == 0 {
        return None;
    }

    let mut occupied: Vec<(usize, usize)> = existing_ranges
        .iter()
        .filter_map(|&(s, e)| {
            let start = s.0.min(frame_count);
            let end = e.0.min(frame_count);
            (start < end).then_some((start, end))
        })
        .collect();
    occupied.sort_unstable();

    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(occupied.len());
    for (start, end) in occupied {
        if let Some((_, last_end)) = merged.last_mut()
            && start <= *last_end
        {
            *last_end = (*last_end).max(end);
        } else {
            merged.push((start, end));
        }
    }

    let mut gaps: Vec<(usize, usize)> = Vec::with_capacity(merged.len() + 1);
    let mut cursor = 0usize;
    for (occ_start, occ_end) in merged {
        if cursor < occ_start {
            gaps.push((cursor, occ_start));
        }
        cursor = cursor.max(occ_end);
    }
    if cursor < frame_count {
        gaps.push((cursor, frame_count));
    }
    if gaps.is_empty() {
        return None;
    }

    let default_len = (frame_count / 5).max(15).min(frame_count);
    let anchor = anchor_frame.0;

    if let Some(&(g_s, g_e)) = gaps
        .iter()
        .find(|&&(g_s, g_e)| anchor >= g_s && anchor < g_e)
    {
        let start = if g_e - anchor >= 2 {
            anchor
        } else {
            g_e.saturating_sub(2).max(g_s)
        };
        let end = start.saturating_add(default_len).min(g_e);
        return Some((FrameIndex(start), FrameIndex(end)));
    }

    let (g_s, g_e) = gaps
        .iter()
        .copied()
        .find(|&(g_s, _)| g_s >= anchor)
        .or_else(|| {
            gaps.iter()
                .copied()
                .max_by_key(|&(g_s, g_e)| (g_e - g_s, Reverse(g_s)))
        })?;
    let end = g_s.saturating_add(default_len).min(g_e);
    Some((FrameIndex(g_s), FrameIndex(end)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::waveform::{DEFAULT_WAVEFORM_CAP_BYTES, PeakPyramid, PeakSample};

    #[test]
    fn viewport_zoom_at_pins_anchor_and_edge_resize_clamps() {
        let mut vp = TimelineViewport::default();
        vp.zoom_at(4.0, 0.25);
        let (s, e) = vp.visible_window();
        let anchor_after = s + 0.25 * (e - s);
        assert!((anchor_after - 0.25).abs() < 1e-6);
        assert!((vp.zoom - 4.0).abs() < 1e-6);

        vp.set_window_edges(0.20, 0.45);
        let (s2, e2) = vp.visible_window();
        assert!((s2 - 0.20).abs() < 1e-6);
        assert!((e2 - 0.45).abs() < 1e-6);

        // Auto page-turn keeps out-of-view playhead visible.
        assert!(vp.ensure_norm_visible(0.75));
        let (s3, e3) = vp.visible_window();
        assert!(0.75 >= s3 && 0.75 <= e3);
    }

    #[test]
    fn ruler_ticks_never_emit_duplicate_labels_when_zoomed_in() {
        let ticks = compute_ruler_ticks(4.0, 5.5, 10.0, 1200.0);
        let labels: Vec<&str> = ticks.iter().filter_map(|t| t.label.as_deref()).collect();
        assert!(labels.len() >= 5);
        for w in labels.windows(2) {
            assert_ne!(w[0], w[1], "duplicate adjacent ruler labels: {:?}", labels);
        }
        // Sub-second precision must appear for 1.5s visible window across 1200px.
        assert!(labels.iter().any(|l| l.contains('.')));
    }

    #[test]
    fn ruler_ticks_space_multi_hour_and_multi_day_sources_without_crowding() {
        for (duration_sec, width_px) in [
            (360_120.0_f64, 934.0_f32),
            (360_120.0, 1254.0),
            (3_600_000.0, 934.0),
            (3_600_000.0, 1254.0),
        ] {
            let ticks = compute_ruler_ticks(0.0, duration_sec, duration_sec, width_px);
            let majors: Vec<&RulerTick> = ticks.iter().filter(|t| t.is_major).collect();
            assert!(
                majors.len() >= 4,
                "expected at least 4 major ticks for {duration_sec}s at {width_px}px, got {}",
                majors.len()
            );
            let px_per_sec = f64::from(width_px) / duration_sec;
            for pair in majors.windows(2) {
                let gap_px = (pair[1].time_sec - pair[0].time_sec) * px_per_sec;
                assert!(
                    gap_px >= 88.0 - 1e-6,
                    "major ticks {:?} and {:?} spaced by {gap_px:.2}px (< 88px) for {duration_sec}s at {width_px}px",
                    pair[0].label,
                    pair[1].label
                );
                assert_ne!(pair[0].label, pair[1].label);
            }
        }
    }

    #[test]
    fn filmstrip_lod_scales_tile_density_without_stretching_tiles() {
        let lod0 = compute_filmstrip_layout(0.0, 1.0, 1200.0, 40.0, 16.0 / 9.0);
        let lod2 = compute_filmstrip_layout(0.25, 0.50, 1200.0, 40.0, 16.0 / 9.0);
        let lod4 = compute_filmstrip_layout(0.30, 0.3625, 1200.0, 40.0, 16.0 / 9.0);

        assert_eq!(lod0.lod, 0);
        assert_eq!(lod2.lod, 2);
        assert_eq!(lod4.lod, 4);
        assert_eq!(lod2.total_tiles, lod0.total_tiles * 4);
        assert_eq!(lod4.total_tiles, lod0.total_tiles * 16);
        // Rendered tile width stays nearly constant across 1x -> 4x -> 16x zoom!
        assert!((lod0.tile_width_px - lod2.tile_width_px).abs() < 1.0);
        assert!((lod0.tile_width_px - lod4.tile_width_px).abs() < 1.0);
        // Intermediate 6x zoom rounds to LOD 3 instead of stretching LOD 2 by 1.5x.
        let lod6x = compute_filmstrip_layout(0.30, 0.30 + 1.0 / 6.0, 1200.0, 40.0, 16.0 / 9.0);
        assert_eq!(lod6x.lod, 3);
        assert!(lod6x.tile_width_px <= lod0.tile_width_px * 1.42);
        // Exact frame decode activates when zoomed inside GOP spacing.
        assert!(lod2.needs_exact_decode(10.0, 5));
    }

    #[test]
    fn continuous_waveform_sampling_keeps_full_resolution_at_high_zoom() {
        let mut pyr = PeakPyramid::with_cap_bytes(DEFAULT_WAVEFORM_CAP_BYTES).unwrap();
        let peaks: Vec<PeakSample> = (0..1000)
            .map(|i| {
                let v = ((i as f32 * 0.1).sin() * 24000.0) as i16;
                let a = v.abs();
                PeakSample {
                    min: -a,
                    max: a,
                    rms: ((f32::from(a) * std::f32::consts::FRAC_1_SQRT_2).round() as u16),
                }
            })
            .collect();
        pyr.push_base_peaks(&peaks);

        // Even zoomed to 64x (only ~15 base bins visible), sampling 400 bars returns 400 smooth columns.
        let bars = pyr.sample_continuous(0.2, 0.2 + 1.0 / 64.0, 400);
        assert_eq!(bars.len(), 400);
        assert!(
            bars.iter()
                .any(|&(_, mx, rms)| mx > 0.2 && rms > 0.1 && rms <= mx)
        );
    }

    #[test]
    fn edge_autoscroll_pans_proportionally_only_when_zoomed_near_edges() {
        // Unzoomed timeline never auto-scrolls.
        assert_eq!(
            compute_edge_autoscroll_delta(50.0, 100.0, 1000.0, 40.0, 1.0),
            0.0
        );
        assert_eq!(
            compute_edge_autoscroll_delta(1150.0, 100.0, 1000.0, 40.0, 0.999),
            0.0
        );

        // Strictly inside safe interior or exactly on inner edge returns 0.
        assert_eq!(
            compute_edge_autoscroll_delta(500.0, 100.0, 1000.0, 40.0, 0.25),
            0.0
        );
        assert_eq!(
            compute_edge_autoscroll_delta(140.0, 100.0, 1000.0, 40.0, 0.25),
            0.0
        );
        assert_eq!(
            compute_edge_autoscroll_delta(1060.0, 100.0, 1000.0, 40.0, 0.25),
            0.0
        );

        // Proportional panning inside left/right zones and clamped at depth = 2.0 past outer edge.
        let left_half = compute_edge_autoscroll_delta(120.0, 100.0, 1000.0, 40.0, 0.25);
        assert!((left_half - (-0.25 * 0.018 * 0.5)).abs() < 1e-9);

        let left_clamped = compute_edge_autoscroll_delta(0.0, 100.0, 1000.0, 40.0, 0.25);
        assert!((left_clamped - (-0.25 * 0.018 * 2.0)).abs() < 1e-9);

        let right_half = compute_edge_autoscroll_delta(1080.0, 100.0, 1000.0, 40.0, 0.25);
        assert!((right_half - (0.25 * 0.018 * 0.5)).abs() < 1e-9);

        let right_clamped = compute_edge_autoscroll_delta(1300.0, 100.0, 1000.0, 40.0, 0.25);
        assert!((right_clamped - (0.25 * 0.018 * 2.0)).abs() < 1e-9);

        // Degenerate geometry guards.
        assert_eq!(
            compute_edge_autoscroll_delta(50.0, 100.0, 1.0, 40.0, 0.25),
            0.0
        );
        assert_eq!(
            compute_edge_autoscroll_delta(50.0, 100.0, 1000.0, 0.0, 0.25),
            0.0
        );
    }

    #[test]
    fn hit_test_ruler_picks_nearest_pin_tie_breaks_and_guards_non_finite() {
        let pins = [100.0, 110.0, 250.0];

        // Nearest finite pin within <= hit_radius_px wins, including exact boundary.
        assert_eq!(hit_test_ruler(100.0, &pins, 8.0), RulerHit::Pin(0));
        assert_eq!(hit_test_ruler(92.0, &pins, 8.0), RulerHit::Pin(0));
        assert_eq!(hit_test_ruler(106.0, &pins, 8.0), RulerHit::Pin(1));
        assert_eq!(hit_test_ruler(258.0, &pins, 8.0), RulerHit::Pin(2));

        // Outside radius or empty pins returns Scrub.
        assert_eq!(hit_test_ruler(91.9, &pins, 8.0), RulerHit::Scrub);
        assert_eq!(hit_test_ruler(180.0, &pins, 8.0), RulerHit::Scrub);
        assert_eq!(hit_test_ruler(100.0, &[], 8.0), RulerHit::Scrub);

        // Exact distance tie breaks deterministically in favor of the lower index.
        assert_eq!(hit_test_ruler(105.0, &pins, 8.0), RulerHit::Pin(0));
        assert_eq!(
            hit_test_ruler(100.0, &[100.0, 100.0], 8.0),
            RulerHit::Pin(0)
        );

        // Non-finite pins are skipped while valid pins remain hittable.
        let mixed = [f32::NAN, f32::INFINITY, 200.0, f32::NEG_INFINITY];
        assert_eq!(hit_test_ruler(203.0, &mixed, 8.0), RulerHit::Pin(2));

        // Invalid mx or radius returns Scrub.
        assert_eq!(hit_test_ruler(f32::NAN, &pins, 8.0), RulerHit::Scrub);
        assert_eq!(hit_test_ruler(f32::INFINITY, &pins, 8.0), RulerHit::Scrub);
        assert_eq!(hit_test_ruler(100.0, &pins, 0.0), RulerHit::Scrub);
        assert_eq!(hit_test_ruler(100.0, &pins, -4.0), RulerHit::Scrub);
        assert_eq!(hit_test_ruler(100.0, &pins, f32::NAN), RulerHit::Scrub);
        assert_eq!(hit_test_ruler(100.0, &pins, f32::INFINITY), RulerHit::Scrub);
    }

    #[test]
    fn hit_test_trimmer_standalone_clip_handles_body_and_outside() {
        let clips = [(100.0, 400.0)];

        assert_eq!(hit_test_trimmer(91.9, &clips, 0), TrimmerHit::Outside);
        assert_eq!(hit_test_trimmer(92.0, &clips, 0), TrimmerHit::TrimStart(0));
        assert_eq!(hit_test_trimmer(100.0, &clips, 0), TrimmerHit::TrimStart(0));
        assert_eq!(hit_test_trimmer(116.0, &clips, 0), TrimmerHit::TrimStart(0));

        // Interior body sits strictly between the inward handle zones.
        assert_eq!(hit_test_trimmer(116.5, &clips, 0), TrimmerHit::ClipBody(0));
        assert_eq!(hit_test_trimmer(250.0, &clips, 0), TrimmerHit::ClipBody(0));
        assert_eq!(hit_test_trimmer(383.5, &clips, 0), TrimmerHit::ClipBody(0));

        assert_eq!(hit_test_trimmer(384.0, &clips, 0), TrimmerHit::TrimEnd(0));
        assert_eq!(hit_test_trimmer(400.0, &clips, 0), TrimmerHit::TrimEnd(0));
        assert_eq!(hit_test_trimmer(408.0, &clips, 0), TrimmerHit::TrimEnd(0));
        assert_eq!(hit_test_trimmer(408.1, &clips, 0), TrimmerHit::Outside);

        // Degenerate inputs return Outside.
        assert_eq!(hit_test_trimmer(f32::NAN, &clips, 0), TrimmerHit::Outside);
        assert_eq!(hit_test_trimmer(200.0, &[], 0), TrimmerHit::Outside);
    }

    #[test]
    fn hit_test_trimmer_disambiguates_touching_post_split_clips_without_active_theft() {
        let clips = [(100.0, 400.0), (400.0, 700.0)];

        for active_idx in [0, 1] {
            // Left of touching seam strictly hits Clip 0's TrimEnd regardless of active_idx.
            assert_eq!(
                hit_test_trimmer(399.0, &clips, active_idx),
                TrimmerHit::TrimEnd(0),
                "active_idx={active_idx}"
            );
            assert_eq!(
                hit_test_trimmer(384.0, &clips, active_idx),
                TrimmerHit::TrimEnd(0),
                "active_idx={active_idx}"
            );

            // At and right of touching seam strictly hits Clip 1's TrimStart regardless of active_idx.
            assert_eq!(
                hit_test_trimmer(400.0, &clips, active_idx),
                TrimmerHit::TrimStart(1),
                "active_idx={active_idx}"
            );
            assert_eq!(
                hit_test_trimmer(401.0, &clips, active_idx),
                TrimmerHit::TrimStart(1),
                "active_idx={active_idx}"
            );
            assert_eq!(
                hit_test_trimmer(416.0, &clips, active_idx),
                TrimmerHit::TrimStart(1),
                "active_idx={active_idx}"
            );

            assert_eq!(
                hit_test_trimmer(383.0, &clips, active_idx),
                TrimmerHit::ClipBody(0),
                "active_idx={active_idx}"
            );
            assert_eq!(
                hit_test_trimmer(417.0, &clips, active_idx),
                TrimmerHit::ClipBody(1),
                "active_idx={active_idx}"
            );

            assert_eq!(
                hit_test_trimmer(92.0, &clips, active_idx),
                TrimmerHit::TrimStart(0)
            );
            assert_eq!(
                hit_test_trimmer(708.0, &clips, active_idx),
                TrimmerHit::TrimEnd(1)
            );
        }

        // Near-touching clips within <= 2px quantization gap partition cleanly at seam midpoint.
        let near_touch = [(100.0, 399.5), (400.5, 700.0)];
        for active_idx in [0, 1] {
            assert_eq!(
                hit_test_trimmer(399.9, &near_touch, active_idx),
                TrimmerHit::TrimEnd(0)
            );
            assert_eq!(
                hit_test_trimmer(400.0, &near_touch, active_idx),
                TrimmerHit::TrimStart(1)
            );
            assert_eq!(
                hit_test_trimmer(400.1, &near_touch, active_idx),
                TrimmerHit::TrimStart(1)
            );
        }
    }

    #[test]
    fn hit_test_trimmer_handles_narrow_clips_and_non_touching_active_tie_break() {
        // 10px wide zoomed-out clip: left handle zone hits TrimStart, right hits TrimEnd.
        let clip_10px = [(100.0, 110.0)];
        assert_eq!(
            hit_test_trimmer(92.0, &clip_10px, 0),
            TrimmerHit::TrimStart(0)
        );
        assert_eq!(
            hit_test_trimmer(100.0, &clip_10px, 0),
            TrimmerHit::TrimStart(0)
        );
        assert_eq!(
            hit_test_trimmer(102.0, &clip_10px, 0),
            TrimmerHit::TrimStart(0)
        );
        assert_eq!(
            hit_test_trimmer(104.0, &clip_10px, 0),
            TrimmerHit::TrimStart(0)
        );
        assert_eq!(
            hit_test_trimmer(105.0, &clip_10px, 0),
            TrimmerHit::ClipBody(0)
        );
        assert_eq!(
            hit_test_trimmer(106.0, &clip_10px, 0),
            TrimmerHit::TrimEnd(0)
        );
        assert_eq!(
            hit_test_trimmer(108.0, &clip_10px, 0),
            TrimmerHit::TrimEnd(0)
        );
        assert_eq!(
            hit_test_trimmer(110.0, &clip_10px, 0),
            TrimmerHit::TrimEnd(0)
        );
        assert_eq!(
            hit_test_trimmer(118.0, &clip_10px, 0),
            TrimmerHit::TrimEnd(0)
        );

        let clip_24px = [(100.0, 124.0)];
        assert_eq!(
            hit_test_trimmer(92.0, &clip_24px, 0),
            TrimmerHit::TrimStart(0)
        );
        assert_eq!(
            hit_test_trimmer(109.5, &clip_24px, 0),
            TrimmerHit::TrimStart(0)
        );
        assert_eq!(
            hit_test_trimmer(112.0, &clip_24px, 0),
            TrimmerHit::ClipBody(0)
        );
        assert_eq!(
            hit_test_trimmer(114.5, &clip_24px, 0),
            TrimmerHit::TrimEnd(0)
        );
        assert_eq!(
            hit_test_trimmer(132.0, &clip_24px, 0),
            TrimmerHit::TrimEnd(0)
        );

        // Very narrow clips where inward zones meet/overlap split cleanly at midpoint.
        for clip in [[(100.0, 106.0)], [(100.0, 104.0)], [(100.0, 102.0)]] {
            let mid = (clip[0].0 + clip[0].1) * 0.5;
            assert_eq!(
                hit_test_trimmer(clip[0].0, &clip, 0),
                TrimmerHit::TrimStart(0)
            );
            assert_eq!(hit_test_trimmer(mid, &clip, 0), TrimmerHit::TrimStart(0));
            assert_eq!(
                hit_test_trimmer(mid + 0.1, &clip, 0),
                TrimmerHit::TrimEnd(0)
            );
            assert_eq!(
                hit_test_trimmer(clip[0].1, &clip, 0),
                TrimmerHit::TrimEnd(0)
            );
        }

        // Narrow touching clips never bleed across their shared seam.
        let narrow_touch = [(100.0, 104.0), (104.0, 108.0)];
        for active_idx in [0, 1] {
            assert_eq!(
                hit_test_trimmer(103.5, &narrow_touch, active_idx),
                TrimmerHit::TrimEnd(0)
            );
            assert_eq!(
                hit_test_trimmer(104.0, &narrow_touch, active_idx),
                TrimmerHit::TrimStart(1)
            );
            assert_eq!(
                hit_test_trimmer(104.5, &narrow_touch, active_idx),
                TrimmerHit::TrimStart(1)
            );
        }

        // Non-touching gap applies small 1.5px active tie-break in the gap without stealing interior.
        let gapped = [(100.0, 200.0), (205.0, 300.0)];
        assert_eq!(hit_test_trimmer(202.5, &gapped, 0), TrimmerHit::TrimEnd(0));
        assert_eq!(
            hit_test_trimmer(202.5, &gapped, 1),
            TrimmerHit::TrimStart(1)
        );
        assert_eq!(
            hit_test_trimmer(205.0, &gapped, 0),
            TrimmerHit::TrimStart(1)
        );

        // Overlapping clip bodies prefer active_idx, else first containing clip.
        let overlapping = [(100.0, 400.0), (200.0, 500.0)];
        assert_eq!(
            hit_test_trimmer(300.0, &overlapping, 0),
            TrimmerHit::ClipBody(0)
        );
        assert_eq!(
            hit_test_trimmer(300.0, &overlapping, 1),
            TrimmerHit::ClipBody(1)
        );
        assert_eq!(
            hit_test_trimmer(300.0, &overlapping, 9),
            TrimmerHit::ClipBody(0)
        );
    }

    #[test]
    fn resolve_pixel_snap_is_invariant_across_durations_and_zoom_levels() {
        let cfg = PinSnapConfig::default();
        let timeline_width_px = 900.0;

        for duration_sec in [10.0_f64, 60.0, 7200.0] {
            let pin = duration_sec * 0.5;
            let pins = [pin];
            let targets = SnapTargets {
                pins_sec: &pins,
                ..SnapTargets::default()
            };
            for zoom in [1.0_f64, 8.0, 64.0] {
                let sec_per_px = (duration_sec / zoom) / timeline_width_px;

                for sign in [-1.0_f64, 1.0] {
                    // 13px away captures fresh Pin (within 14px capture radius).
                    let at_13 = resolve_pixel_snap(
                        pin + sign * 13.0 * sec_per_px,
                        sec_per_px,
                        targets,
                        None,
                        cfg,
                    );
                    assert_eq!(
                        at_13.kind,
                        Some(PinSnapKind::Pin),
                        "duration={duration_sec} zoom={zoom} sign={sign}"
                    );
                    assert_eq!(at_13.keyframe, None);
                    assert!((at_13.sec - pin).abs() < 1e-12);

                    // 15px away does NOT capture fresh Pin (> 14px).
                    let raw_15 = pin + sign * 15.0 * sec_per_px;
                    let at_15 = resolve_pixel_snap(raw_15, sec_per_px, targets, None, cfg);
                    assert_eq!(
                        at_15.kind, None,
                        "duration={duration_sec} zoom={zoom} sign={sign}"
                    );
                    assert_eq!(at_15.keyframe, None);
                    assert!((at_15.sec - raw_15).abs() < 1e-12);

                    // 17px away STAYS locked via hysteresis when previously snapped to this Pin (<= 18px).
                    let at_17 = resolve_pixel_snap(
                        pin + sign * 17.0 * sec_per_px,
                        sec_per_px,
                        targets,
                        Some((pin, PinSnapKind::Pin)),
                        cfg,
                    );
                    assert_eq!(
                        at_17.kind,
                        Some(PinSnapKind::Pin),
                        "duration={duration_sec} zoom={zoom} sign={sign}"
                    );
                    assert_eq!(at_17.keyframe, None);
                    assert!((at_17.sec - pin).abs() < 1e-12);

                    // 19px away breaks free past hysteresis release radius (> 18px).
                    let raw_19 = pin + sign * 19.0 * sec_per_px;
                    let at_19 = resolve_pixel_snap(
                        raw_19,
                        sec_per_px,
                        targets,
                        Some((pin, PinSnapKind::Pin)),
                        cfg,
                    );
                    assert_eq!(
                        at_19.kind, None,
                        "duration={duration_sec} zoom={zoom} sign={sign}"
                    );
                    assert_eq!(at_19.keyframe, None);
                    assert!((at_19.sec - raw_19).abs() < 1e-12);
                }
            }
        }
    }

    #[test]
    fn resolve_pixel_snap_enforces_pin_priority_playhead_hysteresis_and_stale_lock_cleanup() {
        let cfg = PinSnapConfig::default();
        let sec_per_px = 0.1; // 10px = 1.0s

        // Pin strictly beats a closer Playhead and Chapter whenever inside pin_capture_px (14px).
        let pin = 50.0;
        let playhead = 48.8; // 1px away from raw = 48.7
        let chapter = 48.9; // 2px away from raw = 48.7
        let raw = 48.7; // 13px away from pin
        let pin_targets = SnapTargets {
            pins_sec: &[pin],
            chapters_sec: &[chapter],
            playhead_sec: Some(playhead),
            ..SnapTargets::default()
        };
        let res = resolve_pixel_snap(raw, sec_per_px, pin_targets, None, cfg);
        assert_eq!(res.kind, Some(PinSnapKind::Pin));
        assert_eq!(res.keyframe, None);
        assert!((res.sec - pin).abs() < 1e-12);

        // Pin also takes over cleanly when currently hysteresis-locked to Playhead or Chapter.
        let takeover_from_ph = resolve_pixel_snap(
            raw,
            sec_per_px,
            pin_targets,
            Some((playhead, PinSnapKind::Playhead)),
            cfg,
        );
        assert_eq!(takeover_from_ph.kind, Some(PinSnapKind::Pin));
        assert_eq!(takeover_from_ph.keyframe, None);
        assert!((takeover_from_ph.sec - pin).abs() < 1e-12);

        let takeover_from_ch = resolve_pixel_snap(
            raw,
            sec_per_px,
            pin_targets,
            Some((chapter, PinSnapKind::Chapter)),
            cfg,
        );
        assert_eq!(takeover_from_ch.kind, Some(PinSnapKind::Pin));
        assert_eq!(takeover_from_ch.keyframe, None);
        assert!((takeover_from_ch.sec - pin).abs() < 1e-12);

        // Gentle Playhead snap: captures at 6px, misses at 8px, stays locked at 9px, breaks at 11px.
        let ph = 30.0;
        let ph_targets = SnapTargets {
            playhead_sec: Some(ph),
            ..SnapTargets::default()
        };
        let ph_6 = resolve_pixel_snap(ph + 6.0 * sec_per_px, sec_per_px, ph_targets, None, cfg);
        assert_eq!(ph_6.kind, Some(PinSnapKind::Playhead));
        assert_eq!(ph_6.keyframe, None);
        assert!((ph_6.sec - ph).abs() < 1e-12);

        let ph_8 = resolve_pixel_snap(ph + 8.0 * sec_per_px, sec_per_px, ph_targets, None, cfg);
        assert_eq!(ph_8.kind, None);
        assert_eq!(ph_8.keyframe, None);

        let ph_9_locked = resolve_pixel_snap(
            ph + 9.0 * sec_per_px,
            sec_per_px,
            ph_targets,
            Some((ph, PinSnapKind::Playhead)),
            cfg,
        );
        assert_eq!(ph_9_locked.kind, Some(PinSnapKind::Playhead));
        assert_eq!(ph_9_locked.keyframe, None);
        assert!((ph_9_locked.sec - ph).abs() < 1e-12);

        let ph_11_break = resolve_pixel_snap(
            ph + 11.0 * sec_per_px,
            sec_per_px,
            ph_targets,
            Some((ph, PinSnapKind::Playhead)),
            cfg,
        );
        assert_eq!(ph_11_break.kind, None);
        assert_eq!(ph_11_break.keyframe, None);

        // Between Chapter and Playhead (no Pin in range): closer pixel wins, ties break to Chapter.
        let ch_closer = resolve_pixel_snap(
            20.0,
            sec_per_px,
            SnapTargets {
                chapters_sec: &[20.3],    // 3px
                playhead_sec: Some(19.5), // 5px
                ..SnapTargets::default()
            },
            None,
            cfg,
        );
        assert_eq!(ch_closer.kind, Some(PinSnapKind::Chapter));
        assert_eq!(ch_closer.keyframe, None);

        let ph_closer = resolve_pixel_snap(
            20.0,
            sec_per_px,
            SnapTargets {
                chapters_sec: &[20.6],    // 6px
                playhead_sec: Some(19.7), // 3px
                ..SnapTargets::default()
            },
            None,
            cfg,
        );
        assert_eq!(ph_closer.kind, Some(PinSnapKind::Playhead));
        assert_eq!(ph_closer.keyframe, None);

        let ch_ph_tie = resolve_pixel_snap(
            20.0,
            sec_per_px,
            SnapTargets {
                chapters_sec: &[20.4],    // 4px
                playhead_sec: Some(19.6), // 4px
                ..SnapTargets::default()
            },
            None,
            cfg,
        );
        assert_eq!(ch_ph_tie.kind, Some(PinSnapKind::Chapter));
        assert_eq!(ch_ph_tie.keyframe, None);

        // Chapter hysteresis: captures at 7px, misses at 9px, holds at 10px, breaks at 12px.
        let ch = 40.0;
        let ch_targets = SnapTargets {
            chapters_sec: &[ch],
            ..SnapTargets::default()
        };
        let ch_7 = resolve_pixel_snap(ch + 7.0 * sec_per_px, sec_per_px, ch_targets, None, cfg);
        assert_eq!(ch_7.kind, Some(PinSnapKind::Chapter));
        assert_eq!(ch_7.keyframe, None);

        let ch_9 = resolve_pixel_snap(ch + 9.0 * sec_per_px, sec_per_px, ch_targets, None, cfg);
        assert_eq!(ch_9.kind, None);
        assert_eq!(ch_9.keyframe, None);

        let ch_10 = resolve_pixel_snap(
            ch + 10.0 * sec_per_px,
            sec_per_px,
            ch_targets,
            Some((ch, PinSnapKind::Chapter)),
            cfg,
        );
        assert_eq!(ch_10.kind, Some(PinSnapKind::Chapter));
        assert_eq!(ch_10.keyframe, None);

        let ch_12 = resolve_pixel_snap(
            ch + 12.0 * sec_per_px,
            sec_per_px,
            ch_targets,
            Some((ch, PinSnapKind::Chapter)),
            cfg,
        );
        assert_eq!(ch_12.kind, None);
        assert_eq!(ch_12.keyframe, None);

        // Removed pin never holds a stale hysteresis lock.
        let removed_pin = resolve_pixel_snap(
            pin + 1.0 * sec_per_px,
            sec_per_px,
            SnapTargets::default(),
            Some((pin, PinSnapKind::Pin)),
            cfg,
        );
        assert_eq!(removed_pin.kind, None);
        assert_eq!(removed_pin.keyframe, None);
        assert!((removed_pin.sec - (pin + sec_per_px)).abs() < 1e-12);

        // Guard non-finite raw_sec and invalid sec_per_px.
        let single_pin = SnapTargets {
            pins_sec: &[10.0],
            ..SnapTargets::default()
        };
        let nan_raw = resolve_pixel_snap(f64::NAN, sec_per_px, single_pin, None, cfg);
        assert!(nan_raw.sec.is_nan() && nan_raw.kind.is_none() && nan_raw.keyframe.is_none());
        for bad_sec_per_px in [0.0, -0.1, f64::NAN] {
            let res = resolve_pixel_snap(10.0, bad_sec_per_px, single_pin, None, cfg);
            assert_eq!(res.kind, None);
            assert_eq!(res.keyframe, None);
        }
    }

    #[test]
    fn resolve_pixel_snap_supports_keyframes_with_hysteresis_and_target_priority() {
        let cfg = PinSnapConfig::default();
        let timeline_width_px = 900.0;
        let kf_frame = FrameIndex(120);

        for duration_sec in [10.0_f64, 60.0, 7200.0] {
            let kf = duration_sec * 0.5;
            let kfs = [(kf_frame, kf)];
            let targets = SnapTargets {
                keyframes: &kfs,
                ..SnapTargets::default()
            };
            for zoom in [1.0_f64, 8.0, 64.0] {
                let sec_per_px = (duration_sec / zoom) / timeline_width_px;
                for sign in [-1.0_f64, 1.0] {
                    let at_9 = resolve_pixel_snap(
                        kf + sign * 9.0 * sec_per_px,
                        sec_per_px,
                        targets,
                        None,
                        cfg,
                    );
                    assert_eq!(at_9.kind, Some(PinSnapKind::Keyframe));
                    assert_eq!(at_9.keyframe, Some(kf_frame));
                    assert!((at_9.sec - kf).abs() < 1e-12);

                    let raw_11 = kf + sign * 11.0 * sec_per_px;
                    let at_11 = resolve_pixel_snap(raw_11, sec_per_px, targets, None, cfg);
                    assert_eq!(at_11.kind, None);
                    assert_eq!(at_11.keyframe, None);
                    assert!((at_11.sec - raw_11).abs() < 1e-12);

                    let at_13_locked = resolve_pixel_snap(
                        kf + sign * 13.0 * sec_per_px,
                        sec_per_px,
                        targets,
                        Some((kf, PinSnapKind::Keyframe)),
                        cfg,
                    );
                    assert_eq!(at_13_locked.kind, Some(PinSnapKind::Keyframe));
                    assert_eq!(at_13_locked.keyframe, Some(kf_frame));
                    assert!((at_13_locked.sec - kf).abs() < 1e-12);

                    let raw_15 = kf + sign * 15.0 * sec_per_px;
                    let at_15_break = resolve_pixel_snap(
                        raw_15,
                        sec_per_px,
                        targets,
                        Some((kf, PinSnapKind::Keyframe)),
                        cfg,
                    );
                    assert_eq!(at_15_break.kind, None);
                    assert_eq!(at_15_break.keyframe, None);
                    assert!((at_15_break.sec - raw_15).abs() < 1e-12);
                }
            }
        }

        let sec_per_px = 0.1;
        let pin = 50.0;
        let kf = 48.8;
        let raw = 48.7;
        let pin_wins = resolve_pixel_snap(
            raw,
            sec_per_px,
            SnapTargets {
                pins_sec: &[pin],
                keyframes: &[(FrameIndex(50), kf)],
                ..SnapTargets::default()
            },
            Some((kf, PinSnapKind::Keyframe)),
            cfg,
        );
        assert_eq!(pin_wins.kind, Some(PinSnapKind::Pin));
        assert_eq!(pin_wins.keyframe, None);
        assert!((pin_wins.sec - pin).abs() < 1e-12);

        let kf_wins = resolve_pixel_snap(
            20.0,
            sec_per_px,
            SnapTargets {
                keyframes: &[
                    (FrameIndex(10), 18.0),
                    (FrameIndex(20), 20.2),
                    (FrameIndex(30), 22.0),
                ],
                chapters_sec: &[19.5],
                playhead_sec: Some(20.6),
                ..SnapTargets::default()
            },
            None,
            cfg,
        );
        assert_eq!(kf_wins.kind, Some(PinSnapKind::Keyframe));
        assert_eq!(kf_wins.keyframe, Some(FrameIndex(20)));
        assert!((kf_wins.sec - 20.2).abs() < 1e-12);

        let ch_wins = resolve_pixel_snap(
            20.0,
            sec_per_px,
            SnapTargets {
                keyframes: &[(FrameIndex(19), 19.4)],
                chapters_sec: &[20.2],
                playhead_sec: Some(20.5),
                ..SnapTargets::default()
            },
            None,
            cfg,
        );
        assert_eq!(ch_wins.kind, Some(PinSnapKind::Chapter));
        assert_eq!(ch_wins.keyframe, None);
        assert!((ch_wins.sec - 20.2).abs() < 1e-12);

        let ph_wins = resolve_pixel_snap(
            20.0,
            sec_per_px,
            SnapTargets {
                keyframes: &[(FrameIndex(19), 19.4)],
                chapters_sec: &[20.5],
                playhead_sec: Some(20.2),
                ..SnapTargets::default()
            },
            None,
            cfg,
        );
        assert_eq!(ph_wins.kind, Some(PinSnapKind::Playhead));
        assert_eq!(ph_wins.keyframe, None);
        assert!((ph_wins.sec - 20.2).abs() < 1e-12);

        let kf_ch_tie = resolve_pixel_snap(
            20.0,
            sec_per_px,
            SnapTargets {
                keyframes: &[(FrameIndex(42), 20.4)],
                chapters_sec: &[19.6],
                playhead_sec: Some(19.6),
                ..SnapTargets::default()
            },
            None,
            cfg,
        );
        assert_eq!(kf_ch_tie.kind, Some(PinSnapKind::Keyframe));
        assert_eq!(kf_ch_tie.keyframe, Some(FrameIndex(42)));
        assert!((kf_ch_tie.sec - 20.4).abs() < 1e-12);

        let kf_ph_tie = resolve_pixel_snap(
            20.0,
            sec_per_px,
            SnapTargets {
                keyframes: &[(FrameIndex(42), 20.4)],
                playhead_sec: Some(19.6),
                ..SnapTargets::default()
            },
            None,
            cfg,
        );
        assert_eq!(kf_ph_tie.kind, Some(PinSnapKind::Keyframe));
        assert_eq!(kf_ph_tie.keyframe, Some(FrameIndex(42)));
        assert!((kf_ph_tie.sec - 20.4).abs() < 1e-12);

        let off = resolve_pixel_snap(
            20.0,
            sec_per_px,
            SnapTargets {
                chapters_sec: &[20.5],
                ..SnapTargets::default()
            },
            Some((20.0, PinSnapKind::Keyframe)),
            cfg,
        );
        assert_eq!(off.kind, Some(PinSnapKind::Chapter));
        assert_eq!(off.keyframe, None);
        assert!((off.sec - 20.5).abs() < 1e-12);
    }

    #[test]
    fn find_adjacent_nav_frame_steps_across_pins_clip_edges_and_bounds() {
        let pins = [
            FrameIndex(300),
            FrameIndex(120),
            FrameIndex(300),
            FrameIndex(9999),
        ];
        let clip_edges = [
            (FrameIndex(50), FrameIndex(300)),
            (FrameIndex(300), FrameIndex(450)),
            (FrameIndex(600), FrameIndex(800)),
        ];
        let frame_count = 800;
        let last = FrameIndex(799);

        // Expected sorted, deduplicated stops: [0, 50, 120, 300, 450, 600, 799].
        let expected_stops = [
            FrameIndex(0),
            FrameIndex(50),
            FrameIndex(120),
            FrameIndex(300),
            FrameIndex(450),
            FrameIndex(600),
            last,
        ];

        // Forward sweep visits every stop once and clamps at last_frame.
        let mut cursor = FrameIndex(0);
        for &next_expected in &expected_stops[1..] {
            cursor = find_adjacent_nav_frame(cursor, true, &pins, &clip_edges, frame_count);
            assert_eq!(cursor, next_expected);
        }
        assert_eq!(
            find_adjacent_nav_frame(last, true, &pins, &clip_edges, frame_count),
            last
        );

        // Backward sweep visits every stop in exact reverse and clamps at FrameIndex(0).
        cursor = last;
        for &prev_expected in expected_stops[..expected_stops.len() - 1].iter().rev() {
            cursor = find_adjacent_nav_frame(cursor, false, &pins, &clip_edges, frame_count);
            assert_eq!(cursor, prev_expected);
        }
        assert_eq!(
            find_adjacent_nav_frame(FrameIndex(0), false, &pins, &clip_edges, frame_count),
            FrameIndex(0)
        );

        // Interior frames between stops land on immediate neighbors.
        assert_eq!(
            find_adjacent_nav_frame(FrameIndex(125), true, &pins, &clip_edges, frame_count),
            FrameIndex(300)
        );
        assert_eq!(
            find_adjacent_nav_frame(FrameIndex(125), false, &pins, &clip_edges, frame_count),
            FrameIndex(120)
        );

        // Current frame past last_frame clamps cleanly in both directions.
        assert_eq!(
            find_adjacent_nav_frame(FrameIndex(1200), true, &pins, &clip_edges, frame_count),
            last
        );
        assert_eq!(
            find_adjacent_nav_frame(FrameIndex(1200), false, &pins, &clip_edges, frame_count),
            last
        );

        // No pins or clips steps directly between 0 and last_frame.
        assert_eq!(
            find_adjacent_nav_frame(FrameIndex(0), true, &[], &[], frame_count),
            last
        );
        assert_eq!(
            find_adjacent_nav_frame(last, false, &[], &[], frame_count),
            FrameIndex(0)
        );

        // Degenerate frame counts return FrameIndex(0).
        assert_eq!(
            find_adjacent_nav_frame(FrameIndex(10), true, &pins, &clip_edges, 0),
            FrameIndex(0)
        );
        assert_eq!(
            find_adjacent_nav_frame(FrameIndex(10), false, &pins, &clip_edges, 0),
            FrameIndex(0)
        );
        assert_eq!(
            find_adjacent_nav_frame(FrameIndex(0), true, &[], &[], 1),
            FrameIndex(0)
        );
        assert_eq!(
            find_adjacent_nav_frame(FrameIndex(0), false, &[], &[], 1),
            FrameIndex(0)
        );
    }

    #[test]
    fn step_preview_playback_handles_single_clip_gaps_touching_edges_and_guards() {
        // Single clip: jumps in if before start, continues inside, stops or loops at out-point.
        let single = [(2.0, 5.0)];
        assert_eq!(
            step_preview_playback(0.0, &single, false),
            PreviewAction::JumpTo(2.0)
        );
        assert_eq!(
            step_preview_playback(1.97, &single, false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(3.5, &single, false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(4.96, &single, false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(4.98, &single, false),
            PreviewAction::StopAt(5.0)
        );
        assert_eq!(
            step_preview_playback(4.98, &single, true),
            PreviewAction::JumpTo(2.0)
        );
        assert_eq!(
            step_preview_playback(6.0, &single, false),
            PreviewAction::StopAt(5.0)
        );

        // Multi-clip with discarded gap: seamlessly skips the gap and stops/loops at final end.
        let gapped = [(2.0, 5.0), (8.0, 11.0)];
        assert_eq!(
            step_preview_playback(1.0, &gapped, false),
            PreviewAction::JumpTo(2.0)
        );
        assert_eq!(
            step_preview_playback(3.2, &gapped, false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(4.98, &gapped, false),
            PreviewAction::JumpTo(8.0)
        );
        assert_eq!(
            step_preview_playback(6.5, &gapped, false),
            PreviewAction::JumpTo(8.0)
        );
        assert_eq!(
            step_preview_playback(7.97, &gapped, false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(8.5, &gapped, false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(10.98, &gapped, false),
            PreviewAction::StopAt(11.0)
        );
        assert_eq!(
            step_preview_playback(10.98, &gapped, true),
            PreviewAction::JumpTo(2.0)
        );

        // Touching clips transition across their shared boundary with zero spurious seek.
        let touching = [(0.0, 6.0), (6.0, 12.0)];
        for t in [0.0, 5.95, 5.98, 6.0, 6.02, 6.05, 11.95] {
            assert_eq!(
                step_preview_playback(t, &touching, false),
                PreviewAction::Continue,
                "touching seam must not seek at t={t}"
            );
        }
        assert_eq!(
            step_preview_playback(11.98, &touching, false),
            PreviewAction::StopAt(12.0)
        );
        assert_eq!(
            step_preview_playback(11.98, &touching, true),
            PreviewAction::JumpTo(0.0)
        );

        // Degenerate spans interspersed with valid spans are ignored.
        let noisy = [
            (f64::NAN, 1.0),
            (2.0, 5.0),
            (6.0, 6.0),
            (8.0, 11.0),
            (15.0, 12.0),
        ];
        assert_eq!(
            step_preview_playback(0.5, &noisy, false),
            PreviewAction::JumpTo(2.0)
        );
        assert_eq!(
            step_preview_playback(4.98, &noisy, false),
            PreviewAction::JumpTo(8.0)
        );
        assert_eq!(
            step_preview_playback(10.98, &noisy, false),
            PreviewAction::StopAt(11.0)
        );

        // Empty, all-degenerate, or non-finite playhead returns Continue.
        assert_eq!(
            step_preview_playback(2.0, &[], false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(2.0, &[(3.0, 3.0), (5.0, 2.0), (1.0, f64::INFINITY)], false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(f64::NAN, &gapped, false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(f64::INFINITY, &gapped, true),
            PreviewAction::Continue
        );
    }

    #[test]
    fn step_preview_playback_follows_edit_order_for_reordered_spans() {
        let reordered = [(4.0, 6.0), (0.0, 2.0)];
        assert_eq!(
            step_preview_playback(5.0, &reordered, false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(6.0, &reordered, false),
            PreviewAction::JumpTo(0.0)
        );
        assert_eq!(
            step_preview_playback(1.0, &reordered, false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(1.98, &reordered, false),
            PreviewAction::StopAt(2.0)
        );
        assert_eq!(
            step_preview_playback(1.98, &reordered, true),
            PreviewAction::JumpTo(4.0)
        );
    }

    #[test]
    fn step_preview_playback_handles_reordered_and_ascending_touching_spans() {
        let swapped = [(2.0, 4.0), (0.0, 2.0)];
        assert_eq!(
            step_preview_playback(2.02, &swapped, false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(3.98, &swapped, false),
            PreviewAction::JumpTo(0.0)
        );
        assert_eq!(
            step_preview_playback(4.0, &swapped, false),
            PreviewAction::JumpTo(0.0)
        );
        assert_eq!(
            step_preview_playback(0.0, &swapped, false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(1.96, &swapped, false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(1.98, &swapped, false),
            PreviewAction::StopAt(2.0)
        );
        assert_eq!(
            step_preview_playback(2.0, &swapped, false),
            PreviewAction::StopAt(2.0)
        );
        assert_eq!(
            step_preview_playback(1.98, &swapped, true),
            PreviewAction::JumpTo(2.0)
        );
        assert_eq!(
            step_preview_playback(2.0, &swapped, true),
            PreviewAction::JumpTo(2.0)
        );

        let triple = [(0.0, 2.0), (4.0, 6.0), (2.0, 4.0)];
        assert_eq!(
            step_preview_playback(1.98, &triple, false),
            PreviewAction::JumpTo(4.0)
        );
        assert_eq!(
            step_preview_playback(2.0, &triple, false),
            PreviewAction::JumpTo(4.0)
        );
        assert_eq!(
            step_preview_playback(4.02, &triple, false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(5.98, &triple, false),
            PreviewAction::JumpTo(2.0)
        );
        assert_eq!(
            step_preview_playback(6.0, &triple, false),
            PreviewAction::JumpTo(2.0)
        );
        assert_eq!(
            step_preview_playback(2.02, &triple, false),
            PreviewAction::Continue
        );
        assert_eq!(
            step_preview_playback(3.98, &triple, false),
            PreviewAction::StopAt(4.0)
        );
        assert_eq!(
            step_preview_playback(4.0, &triple, false),
            PreviewAction::StopAt(4.0)
        );
        assert_eq!(
            step_preview_playback(4.0, &triple, true),
            PreviewAction::JumpTo(0.0)
        );

        let ascending = [(0.0, 2.0), (2.0, 4.0)];
        for t in [0.0, 1.95, 1.98, 2.0, 2.02, 3.95] {
            assert_eq!(
                step_preview_playback(t, &ascending, false),
                PreviewAction::Continue,
                "ascending touching spans must continue at t={t}"
            );
        }
        assert_eq!(
            step_preview_playback(3.98, &ascending, false),
            PreviewAction::StopAt(4.0)
        );
        assert_eq!(
            step_preview_playback(4.0, &ascending, true),
            PreviewAction::JumpTo(0.0)
        );
    }

    #[test]
    fn step_preview_playback_from_disambiguates_exact_touching_boundaries() {
        let swapped = [(2.0, 4.0), (0.0, 2.0)];

        assert_eq!(
            step_preview_playback_from(0, 2.0, &swapped, false),
            (0, PreviewAction::Continue)
        );
        assert_eq!(
            step_preview_playback_from(0, 1.98, &swapped, false),
            (0, PreviewAction::Continue)
        );
        assert_eq!(
            step_preview_playback_from(0, 3.98, &swapped, false),
            (1, PreviewAction::JumpTo(0.0))
        );
        assert_eq!(
            step_preview_playback_from(1, 0.0, &swapped, false),
            (1, PreviewAction::Continue)
        );
        assert_eq!(
            step_preview_playback_from(1, 1.98, &swapped, false),
            (1, PreviewAction::StopAt(2.0))
        );
        assert_eq!(
            step_preview_playback_from(1, 2.0, &swapped, false),
            (1, PreviewAction::StopAt(2.0))
        );
        assert_eq!(
            step_preview_playback_from(1, 2.02, &swapped, false),
            (1, PreviewAction::StopAt(2.0))
        );
        assert_eq!(
            step_preview_playback_from(1, 2.0, &swapped, true),
            (0, PreviewAction::JumpTo(2.0))
        );

        let triple = [(0.0, 2.0), (4.0, 6.0), (2.0, 4.0)];
        assert_eq!(
            step_preview_playback_from(0, 2.0, &triple, false),
            (1, PreviewAction::JumpTo(4.0))
        );
        assert_eq!(
            step_preview_playback_from(1, 4.0, &triple, false),
            (1, PreviewAction::Continue)
        );
        assert_eq!(
            step_preview_playback_from(1, 6.0, &triple, false),
            (2, PreviewAction::JumpTo(2.0))
        );
        assert_eq!(
            step_preview_playback_from(2, 2.0, &triple, false),
            (2, PreviewAction::Continue)
        );
        assert_eq!(
            step_preview_playback_from(2, 4.0, &triple, false),
            (2, PreviewAction::StopAt(4.0))
        );
        assert_eq!(
            step_preview_playback_from(2, 4.0, &triple, true),
            (0, PreviewAction::JumpTo(0.0))
        );

        let ascending = [(0.0, 2.0), (2.0, 4.0)];
        assert_eq!(
            step_preview_playback_from(0, 1.98, &ascending, false),
            (1, PreviewAction::Continue)
        );
        assert_eq!(
            step_preview_playback_from(0, 2.0, &ascending, false),
            (1, PreviewAction::Continue)
        );
        assert_eq!(
            step_preview_playback_from(1, 2.0, &ascending, false),
            (1, PreviewAction::Continue)
        );
        assert_eq!(
            step_preview_playback_from(1, 3.98, &ascending, false),
            (1, PreviewAction::StopAt(4.0))
        );

        assert_eq!(
            step_preview_playback_from(9, 1.0, &swapped, false),
            (1, PreviewAction::Continue)
        );
    }

    #[test]
    fn plan_new_segment_at_places_non_overlapping_segments_and_handles_edge_cases() {
        let existing = [
            (FrameIndex(0), FrameIndex(200)),
            (FrameIndex(400), FrameIndex(600)),
        ];

        // Clicking inside a dimmed gap anchors at the clicked frame, capped by the gap's end.
        assert_eq!(
            plan_new_segment_at(FrameIndex(250), 1000, &existing),
            Some((FrameIndex(250), FrameIndex(400)))
        );
        assert_eq!(
            plan_new_segment_at(FrameIndex(650), 1000, &existing),
            Some((FrameIndex(650), FrameIndex(850)))
        );

        // Clicking 1 frame before the next clip inside a wider gap shifts left by 1 frame to keep width >= 2.
        assert_eq!(
            plan_new_segment_at(FrameIndex(399), 1000, &existing),
            Some((FrameIndex(398), FrameIndex(400)))
        );

        // Clicking inside an existing clip picks the first free gap starting >= anchor.
        assert_eq!(
            plan_new_segment_at(FrameIndex(50), 1000, &existing),
            Some((FrameIndex(200), FrameIndex(400)))
        );
        assert_eq!(
            plan_new_segment_at(FrameIndex(500), 1000, &existing),
            Some((FrameIndex(600), FrameIndex(800)))
        );

        // When no free gap starts after anchor, picks the largest free gap anywhere (earliest on tie).
        let tail_occupied = [
            (FrameIndex(100), FrameIndex(200)),
            (FrameIndex(500), FrameIndex(1000)),
        ];
        assert_eq!(
            plan_new_segment_at(FrameIndex(750), 1000, &tail_occupied),
            Some((FrameIndex(200), FrameIndex(400)))
        );
        let tied_gaps = [
            (FrameIndex(100), FrameIndex(200)),
            (FrameIndex(300), FrameIndex(1000)),
        ];
        assert_eq!(
            plan_new_segment_at(FrameIndex(800), 1000, &tied_gaps),
            Some((FrameIndex(0), FrameIndex(100)))
        );

        // Unsorted and overlapping ranges merge cleanly before gap calculation.
        let messy = [
            (FrameIndex(600), FrameIndex(900)),
            (FrameIndex(100), FrameIndex(400)),
            (FrameIndex(300), FrameIndex(650)),
            (FrameIndex(50), FrameIndex(50)), // degenerate
        ];
        let planned = plan_new_segment_at(FrameIndex(500), 1000, &messy).unwrap();
        assert_eq!(planned, (FrameIndex(900), FrameIndex(1000)));
        for &(s, e) in &messy {
            if s < e {
                assert!(planned.1 <= s || planned.0 >= e);
            }
        }

        // Full coverage returns None (single, touching, or overlapping/clamped spans).
        assert_eq!(
            plan_new_segment_at(FrameIndex(50), 1000, &[(FrameIndex(0), FrameIndex(1000))]),
            None
        );
        assert_eq!(
            plan_new_segment_at(
                FrameIndex(50),
                1000,
                &[
                    (FrameIndex(0), FrameIndex(400)),
                    (FrameIndex(400), FrameIndex(1000)),
                ]
            ),
            None
        );
        assert_eq!(
            plan_new_segment_at(
                FrameIndex(50),
                1000,
                &[
                    (FrameIndex(0), FrameIndex(600)),
                    (FrameIndex(500), FrameIndex(1500)),
                ]
            ),
            None
        );

        // Short clips (< 15 frames), 1-frame gaps, 0-frame clips, and out-of-bounds anchors never panic.
        assert_eq!(plan_new_segment_at(FrameIndex(0), 0, &[]), None);
        assert_eq!(
            plan_new_segment_at(FrameIndex(0), 1, &[]),
            Some((FrameIndex(0), FrameIndex(1)))
        );
        assert_eq!(
            plan_new_segment_at(FrameIndex(0), 10, &[]),
            Some((FrameIndex(0), FrameIndex(10)))
        );
        assert_eq!(
            plan_new_segment_at(FrameIndex(0), 50, &[]),
            Some((FrameIndex(0), FrameIndex(15)))
        );
        assert_eq!(
            plan_new_segment_at(
                FrameIndex(49),
                100,
                &[
                    (FrameIndex(0), FrameIndex(49)),
                    (FrameIndex(50), FrameIndex(100)),
                ]
            ),
            Some((FrameIndex(49), FrameIndex(50)))
        );
        assert_eq!(
            plan_new_segment_at(FrameIndex(5000), 1000, &tail_occupied),
            Some((FrameIndex(200), FrameIndex(400)))
        );
    }

    fn sample_keyframe_index(frame_count: usize, gop_step: usize, open_every: usize) -> MediaIndex {
        use crate::index::{RawFrameInput, StreamInfo, StreamKind};
        use crate::time::{Pts, StreamIndex, Timebase};

        let tb = Timebase::new(1, 10).unwrap();
        let raw: Vec<RawFrameInput> = (0..frame_count)
            .map(|i| {
                let is_kf = i.is_multiple_of(gop_step);
                let gop_kind = if !is_kf {
                    GopKind::Unknown
                } else if open_every > 0 && i > 0 && (i / gop_step).is_multiple_of(open_every) {
                    GopKind::OpenGopWithLeadingFrames
                } else {
                    GopKind::ClosedRandomAccess
                };
                RawFrameInput {
                    pts_ticks: i as i64,
                    duration_ticks: 1,
                    is_keyframe: is_kf,
                    gop_kind,
                }
            })
            .collect();
        let streams = vec![StreamInfo {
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
        }];
        MediaIndex::from_raw(
            StreamIndex(0),
            tb,
            Pts::new(0, tb),
            Pts::new(frame_count as i64, tb),
            streams,
            raw,
        )
        .unwrap()
    }

    #[test]
    fn ruler_keyframe_ticks_hide_when_dense_or_all_intra_and_show_open_gop_when_zoomed() {
        let idx = sample_keyframe_index(1000, 10, 3);

        assert!(compute_ruler_keyframe_ticks(&idx, 0.0, 1.0, 500.0).is_empty());

        let full = compute_ruler_keyframe_ticks(&idx, 0.0, 1.0, 1000.0);
        assert_eq!(full.len(), 100);
        assert_eq!(
            full[0],
            RulerKeyframeTick {
                time_sec: 0.0,
                is_open_gop: false
            }
        );
        assert_eq!(
            full[3],
            RulerKeyframeTick {
                time_sec: 3.0,
                is_open_gop: true
            }
        );

        let zoomed = compute_ruler_keyframe_ticks(&idx, 0.20, 0.30, 500.0);
        assert_eq!(zoomed.len(), 11);
        assert!((zoomed.first().unwrap().time_sec - 20.0).abs() < 1e-9);
        assert!((zoomed.last().unwrap().time_sec - 30.0).abs() < 1e-9);
        assert!(zoomed.iter().any(|t| t.is_open_gop));
        assert!(zoomed.iter().any(|t| !t.is_open_gop));

        let all_intra = sample_keyframe_index(100, 1, 0);
        assert!(compute_ruler_keyframe_ticks(&all_intra, 0.0, 1.0, 2000.0).is_empty());
        let every_two = sample_keyframe_index(100, 2, 0);
        assert!(compute_ruler_keyframe_ticks(&every_two, 0.0, 1.0, 2000.0).is_empty());

        assert!(compute_ruler_keyframe_ticks(&idx, 0.0, 1.0, 1.0).is_empty());
        assert!(compute_ruler_keyframe_ticks(&idx, 0.5, 0.5, 1000.0).is_empty());
        assert!(compute_ruler_keyframe_ticks(&idx, f64::NAN, 1.0, 1000.0).is_empty());

        let tb = crate::Timebase::new(1, 10).unwrap();
        let offset_raw: Vec<crate::RawFrameInput> = (0..100)
            .map(|i| crate::RawFrameInput {
                pts_ticks: 100 + i as i64,
                duration_ticks: 1,
                is_keyframe: i % 10 == 0,
                gop_kind: GopKind::ClosedRandomAccess,
            })
            .collect();
        let offset_idx = MediaIndex::from_raw(
            crate::StreamIndex(0),
            tb,
            crate::Pts::new(100, tb),
            crate::Pts::new(100, tb),
            vec![],
            offset_raw,
        )
        .unwrap();
        let offset_ticks = compute_ruler_keyframe_ticks(&offset_idx, 0.0, 1.0, 1000.0);
        assert_eq!(offset_ticks.len(), 10);
        assert!((offset_ticks[0].time_sec - 0.0).abs() < 1e-9);
        assert!((offset_ticks[9].time_sec - 9.0).abs() < 1e-9);
    }
}
