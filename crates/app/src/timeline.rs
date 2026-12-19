use std::sync::Arc;

use gpui::{
    App, BorderStyle, Bounds, BoxShadow, ClickEvent, ContentMask, Corners, Edges, Element,
    FillOptions, FillRule, FontWeight, Hsla, LineCap, LineJoin, MouseButton, Path, PathBuilder,
    PathStyle, Pixels, RenderImage, StrokeOptions, Window, canvas, div, fill, pattern_slash, point,
    prelude::*, px, quad, size,
};
use shear_domain::{
    FilmstripLayout, PinSnapKind, RulerKeyframeTick, RulerTick, SafeCutRange, TimelineViewport,
    TrimmerHit, compute_ruler_ticks,
};
use shear_media::indexer::IndexedMedia;

use crate::icons::{Glyph, icon};
use crate::theme::Theme;
use crate::ui_kit::{format_duration_compact, format_timecode};

pub const RULER_HEIGHT: f32 = 32.0;
pub const OVERVIEW_SCROLLBAR_HEIGHT: f32 = 24.0;
pub const OVERVIEW_TRACK_INSET_X: f32 = 8.0;
pub const OVERVIEW_MIN_TRACK_WIDTH: f32 = 24.0;
pub const OVERVIEW_MIN_THUMB_WIDTH: f32 = 28.0;
pub const NOTICEABLE_PREROLL_SEC: f64 = 0.15;
pub const EXACT_BOUNDARY_EPS_SEC: f64 = 0.0005;
const OVERRUN_TAG_MIN_HATCH_PX: f32 = 20.0;
const PLAYHEAD_SHIELD_EDGE_PAD: f32 = 6.5;
const PLAYHEAD_PIN_LOCK_RADIUS_PX: f32 = 6.0;
const RULER_LABEL_OFFSET_X: f32 = 3.0;
const RULER_LABEL_CHAR_PX: f32 = 6.35;
const RULER_LABEL_RIGHT_PAD_PX: f32 = 4.0;
const TRIM_HANDLE_EDGE_VISIBILITY_PX: f32 = 4.0;
const OVERRUN_TAG_EDGE_MARGIN_PX: f32 = 4.0;
const OVERRUN_CHIP_GAP_PX: f32 = 2.0;
const OVERRUN_HANDLE_GAP_PX: f32 = 2.0;
const OVERRUN_TAG_GAP_PX: f32 = 3.0;

#[must_use]
pub fn format_shift_delta(seconds: f64) -> String {
    let s = if seconds.is_finite() && seconds > 0.0 {
        seconds
    } else {
        0.0
    };
    if s > EXACT_BOUNDARY_EPS_SEC && s <= NOTICEABLE_PREROLL_SEC {
        format!("{}ms", (s * 1000.0).round() as u64)
    } else {
        format!("{s:.1}s")
    }
}

pub type RulerActionHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollbarPart {
    Thumb,
    LeftEdge,
    RightEdge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveHudTone {
    Neutral,
    Snapped,
    PinDrag,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverviewTrackGeometry {
    pub track_x0: f32,
    pub track_w: f32,
    pub thumb_x: f32,
    pub thumb_w: f32,
    pub is_zoomed: bool,
}

/// Computes horizontal track and viewport-thumb geometry for the overview minimap so
/// rendering and pointer hit-testing share `OVERVIEW_TRACK_INSET_X`.
#[must_use]
pub fn compute_overview_track_geometry(
    x0: f32,
    w: f32,
    viewport: TimelineViewport,
) -> Option<OverviewTrackGeometry> {
    if !x0.is_finite() || !w.is_finite() || w <= 1.0 {
        return None;
    }
    let inset = OVERVIEW_TRACK_INSET_X.min(((w - OVERVIEW_MIN_TRACK_WIDTH) * 0.5).max(0.0));
    let track_x0 = x0 + inset;
    let track_w = (w - inset * 2.0).max(1.0);
    let (vis_start, vis_end) = viewport.visible_window();
    let vis_span = (vis_end - vis_start).max(1e-6);
    let is_zoomed = vis_span < 0.995;
    let thumb_w =
        ((vis_span as f32) * track_w).clamp(OVERVIEW_MIN_THUMB_WIDTH.min(track_w), track_w);
    let max_x = (track_x0 + track_w - thumb_w).max(track_x0);
    let thumb_x = (track_x0 + (vis_start as f32) * track_w).clamp(track_x0, max_x);
    Some(OverviewTrackGeometry {
        track_x0,
        track_w,
        thumb_x,
        thumb_w,
        is_zoomed,
    })
}

#[derive(Clone)]
pub struct TimelinePalette {
    pub bg: Hsla,
    pub overview_bg: Hsla,
    pub border_faint: Hsla,
    pub ruler_major: Hsla,
    pub ruler_minor: Hsla,
    pub ruler_keyframe_idr: Hsla,
    pub ruler_keyframe_open_gop: Hsla,
    pub waveform_peak_active: Hsla,
    pub waveform_peak_idle: Hsla,
    pub waveform_peak_stroke_active: Hsla,
    pub waveform_peak_stroke_idle: Hsla,
    pub waveform_rms_active: Hsla,
    pub waveform_rms_idle: Hsla,
    pub wave_center_active: Hsla,
    pub wave_center_idle: Hsla,
    pub trim_wash: Hsla,
    pub trim_inactive: Hsla,
    pub handle_active: Hsla,
    pub handle_hover: Hsla,
    pub handle_inactive: Hsla,
    pub handle_inactive_hover: Hsla,
    pub handle_shadow: Hsla,
    pub grip_recess: Hsla,
    pub discard_mask: Hsla,
    pub preroll_wash: Hsla,
    pub preroll_hatch: Hsla,
    pub preroll_edge: Hsla,
    pub accent_strong: Hsla,
    pub marker_pin: Hsla,
    pub pin_drag_bg: Hsla,
    pub snap_active: Hsla,
    pub ghost_playhead: Hsla,
    pub playhead_outline: Hsla,
    pub playhead_halo: Hsla,
    pub chip_bg: Hsla,
    pub chip_border_active: Hsla,
    pub chip_border_inactive: Hsla,
    pub overview_rail: Hsla,
    pub overview_segment: Hsla,
    pub overview_segment_zoomed: Hsla,
    pub overview_lens_backing: Hsla,
    pub overview_lens_bg: Hsla,
    pub overview_lens_hot: Hsla,
    pub overview_lens_border: Hsla,
    pub overview_lens_border_hot: Hsla,
    pub overview_grip_idle: Hsla,
    pub overview_lens_fit_hover_bg: Hsla,
    pub overview_lens_fit_hover_border: Hsla,
    pub overview_grip_fit_hover: Hsla,
    pub marker_outline: Hsla,
}

impl TimelinePalette {
    #[must_use]
    pub fn from_theme(theme: &Theme) -> Self {
        Self {
            bg: theme.bg,
            overview_bg: theme.overview_bg,
            border_faint: theme.border_faint,
            ruler_major: theme.ink(0.53),
            ruler_minor: theme.track,
            ruler_keyframe_idr: theme.keyframe,
            ruler_keyframe_open_gop: theme.warning,
            waveform_peak_active: theme.bg.blend(theme.ink(0.49)),
            waveform_peak_idle: theme.bg.blend(theme.ink(0.40)),
            waveform_peak_stroke_active: theme.ink(0.30),
            waveform_peak_stroke_idle: theme.ink(0.23),
            waveform_rms_active: theme.waveform_active(),
            waveform_rms_idle: theme.waveform_idle(),
            wave_center_active: theme.wave_center,
            wave_center_idle: theme.control_outline,
            trim_wash: theme.trim_wash(),
            trim_inactive: theme.ink(0.03),
            handle_active: theme.handle_active,
            handle_hover: theme.handle_hover,
            handle_inactive: theme.handle_inactive,
            handle_inactive_hover: theme.handle_inactive_hover,
            handle_shadow: theme.scrim(0.42),
            grip_recess: theme.grip_recess,
            discard_mask: theme.discard_mask(),
            preroll_wash: theme.warning.opacity(0.09),
            preroll_hatch: theme.warning.opacity(0.55),
            preroll_edge: theme.warning.opacity(0.82),
            accent_strong: theme.accent_strong,
            marker_pin: theme.marker_pin,
            pin_drag_bg: theme.pin_drag_bg,
            snap_active: theme.snap_active,
            ghost_playhead: theme.text_faint,
            playhead_outline: theme.scrim(0.55),
            playhead_halo: theme.bg,
            chip_bg: theme.chip_bg,
            chip_border_active: theme.ink(0.14),
            chip_border_inactive: theme.ink(0.10),
            overview_rail: theme.track,
            overview_segment: theme.accent_strong,
            overview_segment_zoomed: theme.switch_on,
            overview_lens_backing: theme.surface.opacity(0.08),
            overview_lens_bg: theme.ink(0.09),
            overview_lens_hot: theme.ink(0.14),
            overview_lens_border: theme.text_faint,
            overview_lens_border_hot: theme.text_muted,
            overview_grip_idle: theme.text_muted,
            overview_lens_fit_hover_bg: theme.ink(0.10),
            overview_lens_fit_hover_border: theme.text_faint,
            overview_grip_fit_hover: theme.text_muted,
            marker_outline: theme.bg.opacity(0.85),
        }
    }
}

/// Pro-NLE hybrid power-dB transfer curve mapping linear amplitude `[0.0, 1.0]`
/// into normalized waveform lane height `[0.0, 1.0]` with realistic crest headroom.
#[must_use]
pub fn shape_waveform_db(amp: f32) -> f32 {
    let a = amp.abs().clamp(0.0, 1.0);
    if !a.is_finite() || a < 0.001 {
        0.0
    } else {
        let power = a.powf(0.55) * 0.82;
        let db = ((20.0 * a.log10() + 42.0) / 42.0).clamp(0.0, 1.0) * 0.18;
        (power + db).clamp(0.0, 1.0)
    }
}

#[must_use]
fn clamp_ruler_playhead_cx(x0: f32, bw: f32, ph_rel: f32) -> f32 {
    let min_x = x0 + PLAYHEAD_SHIELD_EDGE_PAD;
    let max_x = (x0 + bw - PLAYHEAD_SHIELD_EDGE_PAD).max(min_x);
    (x0 + ph_rel * bw).clamp(min_x, max_x)
}

#[must_use]
fn clamp_ruler_pin_cx(raw_x: f32, w: f32, size_px: f32) -> f32 {
    let half = size_px * 0.5;
    raw_x.clamp(half, (w - half).max(half))
}

#[must_use]
fn trim_handle_visible(raw_x: f32, x0: f32, w: f32) -> bool {
    raw_x >= x0 - TRIM_HANDLE_EDGE_VISIBILITY_PX && raw_x <= x0 + w + TRIM_HANDLE_EDGE_VISIBILITY_PX
}

#[must_use]
fn compute_major_ruler_labels(
    ticks: &[RulerTick],
    dur: f64,
    vis_start: f64,
    vis_span: f64,
    w: f32,
) -> Vec<(f32, String)> {
    let safe_dur = dur.max(1e-6);
    let safe_span = vis_span.max(1e-6);
    let mut prev_right = f32::NEG_INFINITY;
    let mut labels = Vec::new();
    for t in ticks {
        let Some(label) = t.label.as_ref() else {
            continue;
        };
        let norm = (t.time_sec / safe_dur).clamp(0.0, 1.0);
        let rel = ((norm - vis_start) / safe_span) as f32;
        let x = rel * w;
        let placed_x = x.max(4.0);
        let label_left = placed_x + RULER_LABEL_OFFSET_X;
        let label_w = label.chars().count() as f32 * RULER_LABEL_CHAR_PX;
        let label_right = label_left + label_w;
        if x >= -2.0
            && label_right + RULER_LABEL_RIGHT_PAD_PX <= w
            && label_left >= prev_right + RULER_LABEL_RIGHT_PAD_PX
        {
            prev_right = label_right;
            labels.push((placed_x, label.clone()));
        }
    }
    labels
}

#[derive(Clone, Copy)]
struct RulerSpan {
    dur: f64,
    vis_start: f64,
    vis_span: f64,
    width_px: f32,
}

#[must_use]
fn compute_ruler_pin_markers(
    data: &RulerBarData<'_>,
    span: RulerSpan,
    ph_cx_local: Option<f32>,
) -> (Vec<(f32, f32, Hsla)>, bool) {
    if span.dur <= 0.0 {
        return (Vec::new(), false);
    }
    let safe_span = span.vis_span.max(1e-6);
    let mut playhead_on_pin = false;
    let markers = data
        .pins_sec
        .iter()
        .enumerate()
        .filter_map(|(idx, &pin_sec)| {
            let norm = (pin_sec / span.dur).clamp(0.0, 1.0);
            let rel = ((norm - span.vis_start) / safe_span) as f32;
            let x = rel * span.width_px;
            if x < -0.5 || x > span.width_px + 0.5 {
                return None;
            }
            let is_snapped = data
                .active_snap
                .is_some_and(|(s, k)| k == PinSnapKind::Pin && (s - pin_sec).abs() < 1e-3);
            let is_hot = data.hovered_pin == Some(idx) || data.dragging_pin == Some(idx);
            let (size_px, col) = if is_snapped {
                (12.0, data.theme.snap_active)
            } else if is_hot {
                (11.5, data.theme.pin_bright)
            } else {
                (10.0, data.theme.marker_pin)
            };
            let pin_cx = clamp_ruler_pin_cx(x, span.width_px, size_px);
            if ph_cx_local.is_some_and(|cx| (pin_cx - cx).abs() <= PLAYHEAD_PIN_LOCK_RADIUS_PX) {
                playhead_on_pin = true;
                return None;
            }
            Some((pin_cx, size_px, col))
        })
        .collect();
    (markers, playhead_on_pin)
}

fn build_playhead_shield_path(
    mut builder: PathBuilder,
    cx: f32,
    top: f32,
    shoulder_y: f32,
    tip_y: f32,
) -> Option<Path> {
    let hw = 5.5_f32;
    let r = 2.0_f32;
    builder.move_to(point(px(cx - hw + r), px(top)));
    builder.line_to(point(px(cx + hw - r), px(top)));
    builder.curve_to(point(px(cx + hw), px(top + r)), point(px(cx + hw), px(top)));
    builder.line_to(point(px(cx + hw), px(shoulder_y)));
    builder.line_to(point(px(cx), px(tip_y)));
    builder.line_to(point(px(cx - hw), px(shoulder_y)));
    builder.line_to(point(px(cx - hw), px(top + r)));
    builder.curve_to(point(px(cx - hw + r), px(top)), point(px(cx - hw), px(top)));
    builder.close();
    builder.build().ok()
}

fn paint_preroll_margin(
    window: &mut Window,
    x_start: f32,
    x_end: f32,
    y0: f32,
    h: f32,
    outer_edge_x: Option<f32>,
    pal: &TimelinePalette,
) {
    if x_end <= x_start {
        return;
    }
    let rect = Bounds::new(point(px(x_start), px(y0)), size(px(x_end - x_start), px(h)));
    window.paint_quad(fill(rect, pal.preroll_wash));
    window.paint_quad(fill(rect, pattern_slash(pal.preroll_hatch, 1.5, 6.0)));
    if let Some(edge_x) = outer_edge_x {
        window.paint_quad(fill(
            Bounds::new(point(px(edge_x), px(y0)), size(px(1.0), px(h))),
            pal.preroll_edge,
        ));
    }
}

fn paint_handle_grips(window: &mut Window, bar_x: f32, bar_w: f32, y0: f32, h: f32, color: Hsla) {
    let grip_h = 16.0_f32.min((h - 14.0).max(8.0));
    let grip_y = y0 + (h - grip_h) * 0.5;
    let grip_w = 1.5_f32;
    let radii = Corners::all(px(grip_w * 0.5));

    if bar_w >= 9.5 {
        let pair_w = grip_w * 2.0 + 2.0;
        let gx0 = bar_x + (bar_w - pair_w) * 0.5;
        for offset in [0.0_f32, grip_w + 2.0] {
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(px(gx0 + offset), px(grip_y)),
                        size(px(grip_w), px(grip_h)),
                    ),
                    color,
                )
                .corner_radii(radii),
            );
        }
    } else if bar_w >= 6.5 {
        let gx = bar_x + (bar_w - grip_w) * 0.5;
        window.paint_quad(
            fill(
                Bounds::new(point(px(gx), px(grip_y)), size(px(grip_w), px(grip_h))),
                color,
            )
            .corner_radii(radii),
        );
    }
}

fn adaptive_handle_width(clip_w: f32, is_active: bool) -> f32 {
    let max_cap_w = (clip_w * 0.5).max(3.0);
    let target = if is_active {
        if clip_w >= 48.0 {
            10.0
        } else {
            (clip_w * 0.22).clamp(6.0, 10.0)
        }
    } else if clip_w >= 48.0 {
        8.0
    } else {
        (clip_w * 0.18).clamp(5.0, 8.0)
    };
    target.min(max_cap_w)
}

#[must_use]
fn format_short_tc(seconds: f64) -> String {
    let s = if seconds.is_finite() && seconds > 0.0 {
        seconds
    } else {
        0.0
    };
    let tenths_total = (s * 10.0).round() as u64;
    let tenths = tenths_total % 10;
    let total_s = tenths_total / 10;
    let sec = total_s % 60;
    let min = (total_s / 60) % 60;
    let hr = total_s / 3600;
    if hr > 0 {
        format!("{hr}:{min:02}:{sec:02}")
    } else {
        format!("{min:02}:{sec:02}.{tenths}")
    }
}

#[must_use]
fn intervals_overlap(a: (f32, f32), b: (f32, f32)) -> bool {
    a.1 > b.0 && a.0 < b.1
}

#[must_use]
fn filter_unoccluded_labels(
    labels: Vec<(f32, String)>,
    occluded: &[(f32, f32)],
) -> Vec<(f32, String)> {
    if occluded.is_empty() {
        return labels;
    }
    labels
        .into_iter()
        .filter(|(lx, text)| {
            let lbl_l = *lx + RULER_LABEL_OFFSET_X;
            let lbl_w = (text.chars().count() as f32 * RULER_LABEL_CHAR_PX).max(50.0);
            let lbl_span = (lbl_l, lbl_l + lbl_w);
            !occluded.iter().any(|&occ| intervals_overlap(lbl_span, occ))
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OffscreenSide {
    Left,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
struct OffscreenPlayheadSpec {
    side: OffscreenSide,
    left_x: f32,
    est_w: f32,
    text: String,
}

fn compute_offscreen_playhead_pill(
    dur: f64,
    playhead_sec: f64,
    vis_start: f64,
    vis_end: f64,
    width_px: f32,
) -> Option<OffscreenPlayheadSpec> {
    let vis_span = (vis_end - vis_start).max(1e-6);
    if dur <= 0.0 || vis_span >= 0.995 {
        return None;
    }
    let ph_norm = (playhead_sec / dur).clamp(0.0, 1.0);
    let side = if ph_norm < vis_start {
        OffscreenSide::Left
    } else if ph_norm > vis_end {
        OffscreenSide::Right
    } else {
        return None;
    };
    let short_tc = format_short_tc(playhead_sec);
    let text = match side {
        OffscreenSide::Left => format!("← {short_tc}"),
        OffscreenSide::Right => format!("{short_tc} →"),
    };
    let est_w = (text.chars().count() as f32 * 6.4 + 18.0).min((width_px - 16.0).max(48.0));
    let left_x = match side {
        OffscreenSide::Left => 8.0,
        OffscreenSide::Right => (width_px - est_w - 8.0).max(8.0),
    };
    Some(OffscreenPlayheadSpec {
        side,
        left_x,
        est_w,
        text,
    })
}

pub struct RulerBarData<'a> {
    pub theme: &'a Theme,
    pub viewport: TimelineViewport,
    pub duration_sec: f64,
    pub playhead_sec: f64,
    pub hover_sec: Option<f64>,
    pub width_px: f32,
    pub pins_sec: Vec<f64>,
    pub keyframe_ticks: Vec<RulerKeyframeTick>,
    pub hovered_pin: Option<usize>,
    pub dragging_pin: Option<usize>,
    /// `(anchor_x_px, label, tone)`
    pub live_hud: Option<(f32, String, LiveHudTone)>,
    pub active_snap: Option<(f64, PinSnapKind)>,
    pub on_recenter_playhead: Option<RulerActionHandler>,
}

#[derive(Clone)]
pub struct TimelineRenderData {
    pub duration_sec: f64,
    pub playhead_sec: f64,
    pub hover_sec: Option<f64>,
    pub viewport: TimelineViewport,
    pub filmstrip: FilmstripLayout,
    pub kept_segments: Vec<SafeCutRange>,
    pub show_keyframe_shift: bool,
    pub active_segment: usize,
    pub hovered_hit: TrimmerHit,
    pub active_drag_hit: Option<TrimmerHit>,
    pub active_snap: Option<(f64, PinSnapKind)>,
    pub width_px: f32,
    pub pins_sec: Vec<f64>,
    pub media: Option<Arc<IndexedMedia>>,
    pub waveform_bars: Arc<Vec<(f32, f32, f32)>>,
    pub visible_tiles: Vec<(usize, Arc<RenderImage>)>,
    pub palette: TimelinePalette,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct RulerKeyframeTickGeom {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    is_open_gop: bool,
}

#[must_use]
fn compute_ruler_keyframe_tick_rects(
    keyframe_ticks: &[RulerKeyframeTick],
    dur: f64,
    vis_start: f64,
    vis_span: f64,
    bounds_origin: (f32, f32),
    bounds_size: (f32, f32),
) -> Vec<RulerKeyframeTickGeom> {
    let (x0, y0) = bounds_origin;
    let (bw, bh) = bounds_size;
    if keyframe_ticks.is_empty()
        || !dur.is_finite()
        || dur <= 0.0
        || !vis_start.is_finite()
        || !vis_span.is_finite()
        || vis_span <= 0.0
        || !x0.is_finite()
        || !y0.is_finite()
        || !bw.is_finite()
        || !bh.is_finite()
        || bw <= 0.0
        || bh <= 0.0
    {
        return Vec::new();
    }

    let mut rects = Vec::with_capacity(keyframe_ticks.len());
    for tick in keyframe_ticks {
        if !tick.time_sec.is_finite() {
            continue;
        }
        let norm = tick.time_sec / dur;
        let rel = ((norm - vis_start) / vis_span) as f32;
        if !(-0.005..=1.005).contains(&rel) {
            continue;
        }
        let (width, height) = if tick.is_open_gop {
            (1.5_f32, 5.0_f32.min(bh))
        } else {
            (1.0_f32, 4.5_f32.min(bh))
        };
        rects.push(RulerKeyframeTickGeom {
            x: x0 + rel * bw,
            y: y0 + bh - height,
            width,
            height,
            is_open_gop: tick.is_open_gop,
        });
    }
    rects
}

/// Renders the split-band timeline ruler with ticks, pins, playhead cap, and live HUD pills.
pub fn render_ruler_bar(data: RulerBarData<'_>) -> impl IntoElement {
    let theme = data.theme;
    let pal = TimelinePalette::from_theme(theme);
    let (vis_start, vis_end) = data.viewport.visible_window();
    let vis_span = (vis_end - vis_start).max(1e-6);
    let dur = data.duration_sec.max(0.0);
    let w = data.width_px.max(120.0);

    let ticks: Vec<RulerTick> = if dur > 0.0 {
        compute_ruler_ticks(vis_start * dur, vis_end * dur, dur, w)
    } else {
        Vec::new()
    };

    let raw_major_labels = compute_major_ruler_labels(&ticks, dur, vis_start, vis_span, w);

    let ph_norm = if dur > 0.0 {
        (data.playhead_sec / dur).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let ph_cx_local = if dur > 0.0 {
        let ph_rel = ((ph_norm - vis_start) / vis_span) as f32;
        (-0.01..=1.01)
            .contains(&ph_rel)
            .then(|| clamp_ruler_playhead_cx(0.0, w, ph_rel))
    } else {
        None
    };

    let span = RulerSpan {
        dur,
        vis_start,
        vis_span,
        width_px: w,
    };
    let (pin_markers, playhead_on_pin) = compute_ruler_pin_markers(&data, span, ph_cx_local);

    let ticks_for_canvas = ticks;
    let keyframe_ticks_for_canvas = data.keyframe_ticks;
    let hover_norm = if data.live_hud.is_none() && data.hovered_pin.is_none() {
        data.hover_sec
            .and_then(|s| (dur > 0.0).then_some((s / dur).clamp(0.0, 1.0)))
    } else {
        None
    };
    let snap_for_canvas = data
        .active_snap
        .and_then(|(s, _)| (dur > 0.0).then_some((s / dur).clamp(0.0, 1.0)));

    let mut offscreen_spec =
        compute_offscreen_playhead_pill(dur, data.playhead_sec, vis_start, vis_end, w);
    let mut occluded_ranges: Vec<(f32, f32)> = Vec::with_capacity(2);

    const LIVE_HUD_OCCLUSION_PAD_PX: f32 = 22.0;
    let overlay_pill = if let Some((anchor_x, text, tone)) = data.live_hud {
        let est_w = (text.chars().count() as f32 * 6.8 + 20.0).min((w - 12.0).max(48.0));
        let left_x = (anchor_x - est_w * 0.5).clamp(6.0, (w - est_w - 6.0).max(6.0));
        let hud_occ = (
            left_x - LIVE_HUD_OCCLUSION_PAD_PX,
            left_x + est_w + LIVE_HUD_OCCLUSION_PAD_PX,
        );
        occluded_ranges.push(hud_occ);

        if let Some(off) = &offscreen_spec
            && intervals_overlap((off.left_x, off.left_x + off.est_w), hud_occ)
        {
            offscreen_spec = None;
        }

        let (pill_bg, pill_border, pill_fg, pill_weight) = match tone {
            LiveHudTone::Neutral => (
                theme.surface_raised,
                theme.border_strong,
                theme.text,
                FontWeight::NORMAL,
            ),
            LiveHudTone::Snapped => (
                theme.surface_raised,
                theme.snap_active,
                theme.text,
                FontWeight::MEDIUM,
            ),
            LiveHudTone::PinDrag => (
                pal.pin_drag_bg,
                theme.pin_bright,
                theme.pin_bright,
                FontWeight::SEMIBOLD,
            ),
        };
        Some(
            div()
                .absolute()
                .left(px(left_x))
                .top(px(1.0))
                .h(px(17.0))
                .px(px(7.5))
                .rounded(px(4.5))
                .bg(pill_bg)
                .border_1()
                .border_color(pill_border)
                .shadow(theme.shadow_elevated())
                .flex()
                .items_center()
                .font_family(theme.font_mono.clone())
                .font_weight(pill_weight)
                .text_size(px(Theme::TEXT_XS))
                .text_color(pill_fg)
                .whitespace_nowrap()
                .child(text),
        )
    } else if let Some(h_sec) = data.hover_sec.filter(|_| dur > 0.0) {
        let h_norm = (h_sec / dur).clamp(0.0, 1.0);
        let hx = (((h_norm - vis_start) / vis_span) as f32) * w;
        if (-1.0..=w + 1.0).contains(&hx) {
            let text = format_timecode(h_sec);
            let pill_w = (text.chars().count() as f32 * 6.4 + 14.0).min((w - 12.0).max(48.0));
            let max_left = (w - pill_w - 6.0).max(6.0);
            let right_x = (hx + 8.0).clamp(6.0, max_left);
            let left_cand = (hx - pill_w - 8.0).clamp(6.0, max_left);
            let preferred_right = hx + 8.0 + pill_w <= w - 6.0;
            let mut left_x = if preferred_right { right_x } else { left_cand };

            let mut collides_offscreen = false;
            if let Some(off) = &offscreen_spec {
                let off_occ = (off.left_x - 6.0, off.left_x + off.est_w + 6.0);
                if intervals_overlap((left_x, left_x + pill_w), off_occ) {
                    let alt_x = if preferred_right { left_cand } else { right_x };
                    if !intervals_overlap((alt_x, alt_x + pill_w), off_occ) {
                        left_x = alt_x;
                    } else {
                        collides_offscreen = true;
                    }
                }
            }

            if collides_offscreen {
                None
            } else {
                occluded_ranges.push((left_x - 8.0, left_x + pill_w + 8.0));
                Some(
                    div()
                        .absolute()
                        .left(px(left_x))
                        .top(px(1.0))
                        .h(px(17.0))
                        .px(px(6.0))
                        .rounded(px(4.5))
                        .bg(theme.surface_raised)
                        .border_1()
                        .border_color(theme.border_strong)
                        .shadow(theme.shadow_elevated())
                        .flex()
                        .items_center()
                        .font_family(theme.font_mono.clone())
                        .text_size(px(Theme::TEXT_XS))
                        .text_color(theme.text_muted)
                        .whitespace_nowrap()
                        .child(text),
                )
            }
        } else {
            None
        }
    } else {
        None
    };

    if let Some(off) = &offscreen_spec {
        occluded_ranges.push((off.left_x - 8.0, off.left_x + off.est_w + 8.0));
    }

    let major_labels = filter_unoccluded_labels(raw_major_labels, &occluded_ranges);

    let offscreen_pill = offscreen_spec.map(|off| {
        let hover_bg = theme.element_hover;
        let press_bg = theme.element_active;
        let hover_border = theme.ring;
        let focus = theme.focus_ring_inset_shadows();
        let mut pill = div()
            .id("ruler-offscreen-playhead")
            .debug_selector(|| "ruler-offscreen-playhead".into())
            .tab_index(0)
            .focus_visible(move |s| s.shadow(focus.clone()))
            .absolute()
            .top(px(2.0))
            .h(px(20.0))
            .px(px(8.0))
            .rounded(px(4.0))
            .bg(theme.surface_raised)
            .border_1()
            .border_color(theme.border_strong)
            .shadow(theme.shadow_elevated())
            .flex()
            .items_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg).border_color(hover_border))
            .active(move |s| s.bg(press_bg).border_color(hover_border))
            .font_family(theme.font_mono.clone())
            .text_size(px(Theme::TEXT_XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.text)
            .whitespace_nowrap()
            .child(off.text);
        pill = match off.side {
            OffscreenSide::Left => pill.left(px(8.0)),
            OffscreenSide::Right => pill.right(px(8.0)),
        };
        if let Some(handler) = data.on_recenter_playhead {
            pill = pill
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(handler);
        }
        pill
    });

    let pal_bg = pal.clone();
    let pal_playhead = pal;

    div()
        .h(px(RULER_HEIGHT))
        .w_full()
        .relative()
        .overflow_hidden()
        .border_b_1()
        .border_color(theme.border_faint)
        .bg(theme.surface_card.opacity(0.65))
        .child(
            canvas(
                move |bounds, _, _| bounds,
                move |bounds: Bounds<Pixels>, _, window: &mut Window, _| {
                    let x0 = f32::from(bounds.origin.x);
                    let y0 = f32::from(bounds.origin.y);
                    let bw = f32::from(bounds.size.width).max(1.0);
                    let bh = f32::from(bounds.size.height).max(1.0);

                    if dur > 0.0 {
                        for tick in &ticks_for_canvas {
                            let norm = (tick.time_sec / dur).clamp(0.0, 1.0);
                            let rel = ((norm - vis_start) / vis_span) as f32;
                            if !(-0.01..=1.01).contains(&rel) {
                                continue;
                            }
                            let tx = x0 + rel * bw;
                            let (th, col) = if tick.is_major {
                                (6.0, pal_bg.ruler_major)
                            } else {
                                (4.0, pal_bg.ruler_minor)
                            };
                            window.paint_quad(fill(
                                Bounds::new(point(px(tx), px(y0 + bh - th)), size(px(1.0), px(th))),
                                col,
                            ));
                        }

                        for kf in compute_ruler_keyframe_tick_rects(
                            &keyframe_ticks_for_canvas,
                            dur,
                            vis_start,
                            vis_span,
                            (x0, y0),
                            (bw, bh),
                        ) {
                            let col = if kf.is_open_gop {
                                pal_bg.ruler_keyframe_open_gop
                            } else {
                                pal_bg.ruler_keyframe_idr
                            };
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(px(kf.x), px(kf.y)),
                                    size(px(kf.width), px(kf.height)),
                                ),
                                col,
                            ));
                        }

                        // Silent chromatic snap guide line in ruler
                        if let Some(sn) = snap_for_canvas {
                            let rel = ((sn - vis_start) / vis_span) as f32;
                            if (0.0..=1.0).contains(&rel) {
                                let sx = x0 + rel * bw;
                                window.paint_quad(fill(
                                    Bounds::new(point(px(sx - 1.0), px(y0)), size(px(2.0), px(bh))),
                                    pal_bg.snap_active,
                                ));
                            }
                        }

                        // Passive ghost hover tick in ruler
                        if let Some(hn) = hover_norm {
                            let rel = ((hn - vis_start) / vis_span) as f32;
                            if (0.0..=1.0).contains(&rel) {
                                let hx = x0 + rel * bw;
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(hx), px(y0 + 2.0)),
                                        size(px(1.0), px((bh - 2.0).max(1.0))),
                                    ),
                                    pal_bg.ghost_playhead,
                                ));
                            }
                        }
                    }
                },
            )
            .size_full(),
        )
        .children(major_labels.into_iter().map(|(x, label)| {
            div()
                .absolute()
                .left(px(x + RULER_LABEL_OFFSET_X))
                .top(px(2.0))
                .line_height(px(12.0))
                .font_family(theme.font_mono.clone())
                .text_size(px(Theme::TEXT_XS))
                .text_color(theme.text_faint)
                .whitespace_nowrap()
                .child(label)
        }))
        .children(pin_markers.into_iter().map(|(pin_x, size_px, col)| {
            div()
                .absolute()
                .left(px(pin_x - size_px * 0.5))
                .bottom(px(1.5))
                .size(px(size_px))
                .flex()
                .items_center()
                .justify_center()
                .child(icon(Glyph::DiamondFilled, size_px, col))
        }))
        // Overlay canvas mounted AFTER pin_markers so the playhead shield always leads in Z-order
        // and rings itself in teal whenever seated on a pin.
        .child(
            canvas(
                move |bounds, _, _| bounds,
                move |bounds: Bounds<Pixels>, _, window: &mut Window, _| {
                    if dur <= 0.0 {
                        return;
                    }
                    let ph_rel = ((ph_norm - vis_start) / vis_span) as f32;
                    if !(-0.01..=1.01).contains(&ph_rel) {
                        return;
                    }
                    let x0 = f32::from(bounds.origin.x);
                    let y0 = f32::from(bounds.origin.y);
                    let bw = f32::from(bounds.size.width).max(1.0);
                    let bh = f32::from(bounds.size.height).max(1.0);

                    let cx = clamp_ruler_playhead_cx(x0, bw, ph_rel);
                    let top = (y0 + bh - 10.5).max(y0 + 19.5);
                    let shoulder_y = (top + 5.0).min(y0 + bh - 3.5);
                    let tip_y = y0 + bh - 0.5;

                    let outline_w = if playhead_on_pin { 3.0 } else { 2.0 };
                    let stroke_builder = PathBuilder::stroke(px(outline_w)).with_style(
                        PathStyle::Stroke(StrokeOptions {
                            line_width: outline_w,
                            line_cap: LineCap::Round,
                            line_join: LineJoin::Round,
                            miter_limit: 4.0,
                        }),
                    );
                    if let Some(outline) =
                        build_playhead_shield_path(stroke_builder, cx, top, shoulder_y, tip_y)
                    {
                        window.paint_path(outline, pal_playhead.playhead_outline);
                    }
                    if let Some(shield) =
                        build_playhead_shield_path(PathBuilder::fill(), cx, top, shoulder_y, tip_y)
                    {
                        window.paint_path(shield, pal_playhead.accent_strong);
                    }
                    if playhead_on_pin {
                        let ring_builder = PathBuilder::stroke(px(1.5)).with_style(
                            PathStyle::Stroke(StrokeOptions {
                                line_width: 1.5,
                                line_cap: LineCap::Round,
                                line_join: LineJoin::Round,
                                miter_limit: 4.0,
                            }),
                        );
                        if let Some(lock_ring) =
                            build_playhead_shield_path(ring_builder, cx, top, shoulder_y, tip_y)
                        {
                            window.paint_path(lock_ring, pal_playhead.marker_pin);
                        }
                    }
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(cx - 0.75), px(shoulder_y)),
                            size(px(1.5), px((y0 + bh - shoulder_y).max(1.0))),
                        ),
                        pal_playhead.accent_strong,
                    ));
                },
            )
            .absolute()
            .inset_0(),
        )
        .when_some(offscreen_pill, |el, pill| el.child(pill))
        .when_some(overlay_pill, |el, pill| el.child(pill))
}

#[derive(Clone, Debug, PartialEq)]
struct ClipChipSpec {
    left_px: f32,
    is_active: bool,
    text: String,
    compact: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct PlacedClipChip {
    left_px: f32,
    text: String,
    compact: bool,
}

#[must_use]
fn estimate_clip_chip_width(text: &str) -> f32 {
    text.chars().count() as f32 * 6.5 + 15.0
}

#[must_use]
fn estimate_compact_clip_chip_width(text: &str) -> f32 {
    (text.chars().count() as f32 * 6.5 + 10.0).max(14.0)
}

#[must_use]
fn try_place_clip_chip(
    text: String,
    min_left: f32,
    max_right: f32,
    playhead_x: Option<f32>,
) -> Option<PlacedClipChip> {
    let inner_w = max_right - min_left;
    let chip_w = estimate_clip_chip_width(&text);
    if inner_w <= 0.0 || chip_w > inner_w {
        return None;
    }
    let Some(ph_x) = playhead_x else {
        return Some(PlacedClipChip {
            left_px: min_left,
            text,
            compact: false,
        });
    };
    let collision_band = (ph_x - 5.0, ph_x + 5.0);
    if !intervals_overlap((min_left, min_left + chip_w), collision_band) {
        return Some(PlacedClipChip {
            left_px: min_left,
            text,
            compact: false,
        });
    }
    let clearance = 7.0_f32;
    let avail_left = (ph_x - clearance) - min_left;
    let avail_right = max_right - (ph_x + clearance);
    let left_cand = (avail_left >= chip_w).then_some(min_left);
    let right_cand = (avail_right >= chip_w).then_some(ph_x + clearance);
    let placed_x = if avail_right >= avail_left {
        right_cand.or(left_cand)
    } else {
        left_cand.or(right_cand)
    };
    placed_x.map(|left_px| PlacedClipChip {
        left_px,
        text,
        compact: false,
    })
}

#[must_use]
fn try_place_compact_clip_chip(
    text: String,
    min_left: f32,
    max_right: f32,
    playhead_x: Option<f32>,
) -> Option<PlacedClipChip> {
    let inner_w = max_right - min_left;
    let chip_w = estimate_compact_clip_chip_width(&text);
    if inner_w <= 0.0 || chip_w > inner_w {
        return None;
    }
    let left_px = min_left + (inner_w - chip_w) * 0.5;
    if let Some(ph_x) = playhead_x
        && intervals_overlap((left_px, left_px + chip_w), (ph_x - 5.0, ph_x + 5.0))
    {
        return None;
    }
    Some(PlacedClipChip {
        left_px,
        text,
        compact: true,
    })
}

#[must_use]
fn select_clip_chip(
    idx: usize,
    multi: bool,
    clip_dur: f64,
    min_left: f32,
    max_right: f32,
    compact_bounds: (f32, f32),
    playhead_x: Option<f32>,
) -> Option<PlacedClipChip> {
    let dur_label = format_duration_compact(clip_dur);
    let candidates: Vec<String> = if multi {
        vec![
            format!("Clip {} · {dur_label}", idx + 1),
            format!("Clip {}", idx + 1),
            format!("#{}", idx + 1),
        ]
    } else {
        vec![dur_label]
    };
    for label in candidates {
        if let Some(placed) = try_place_clip_chip(label, min_left, max_right, playhead_x) {
            return Some(placed);
        }
    }
    if multi {
        let (compact_min_left, compact_max_right) = compact_bounds;
        for label in [format!("#{}", idx + 1), format!("{}", idx + 1)] {
            if let Some(placed) =
                try_place_compact_clip_chip(label, compact_min_left, compact_max_right, playhead_x)
            {
                return Some(placed);
            }
        }
    }
    None
}

fn compute_clip_chips(data: &TimelineRenderData, playhead_x: Option<f32>) -> Vec<ClipChipSpec> {
    let Some(media) = &data.media else {
        return Vec::new();
    };
    if data.duration_sec <= 0.0 || media.index.frame_count() == 0 {
        return Vec::new();
    }
    let w = data.width_px.max(1.0);
    let (vis_start, vis_end) = data.viewport.visible_window();
    let vis_span = (vis_end - vis_start).max(1e-6);
    let dur = data.duration_sec.max(1e-6);
    let time_to_x_rel = |sec: f64| -> f32 {
        let norm = (sec / dur).clamp(0.0, 1.0);
        (((norm - vis_start) / vis_span) as f32) * w
    };

    let multi = data.kept_segments.len() > 1;
    let mut chips = Vec::with_capacity(data.kept_segments.len());
    for (idx, seg) in data.kept_segments.iter().enumerate() {
        let req_s = media.index.boundary_timeline_sec(seg.requested.start());
        let req_e = media.index.boundary_timeline_sec(seg.requested.end());
        let sx_raw = time_to_x_rel(req_s);
        let ex_raw = time_to_x_rel(req_e);
        if ex_raw <= 0.0 || sx_raw >= w {
            continue;
        }
        let sx = sx_raw.clamp(0.0, w);
        let ex = ex_raw.clamp(0.0, w);
        let clip_w = (ex - sx).max(0.0);
        let is_active = idx == data.active_segment;
        let show_left = trim_handle_visible(sx_raw, 0.0, w);
        let show_right = trim_handle_visible(ex_raw, 0.0, w);
        let handle_pad_l = if show_left { 14.0 } else { 6.0 };
        let handle_pad_r = if show_right { 14.0 } else { 6.0 };
        let min_left = sx + handle_pad_l;
        let max_right = ex - handle_pad_r;
        let handle_w = adaptive_handle_width(clip_w, is_active);
        let compact_min_left = sx + if show_left { handle_w + 1.0 } else { 3.0 };
        let compact_max_right = ex - if show_right { handle_w + 1.0 } else { 3.0 };
        let clip_dur = (req_e - req_s).max(0.0);

        let Some(placed) = select_clip_chip(
            idx,
            multi,
            clip_dur,
            min_left,
            max_right,
            (compact_min_left, compact_max_right),
            playhead_x,
        ) else {
            continue;
        };

        chips.push(ClipChipSpec {
            left_px: placed.left_px,
            is_active,
            text: placed.text,
            compact: placed.compact,
        });
    }
    chips
}

#[derive(Clone, Debug, PartialEq)]
struct OverrunTagSpec {
    left_px: f32,
    text: String,
    compact: bool,
}

#[must_use]
fn clip_chip_span(chip: &ClipChipSpec) -> (f32, f32) {
    let width = if chip.compact {
        estimate_compact_clip_chip_width(&chip.text)
    } else {
        estimate_clip_chip_width(&chip.text)
    };
    (chip.left_px, chip.left_px + width)
}

#[must_use]
fn estimate_overrun_tag_width(text: &str, compact: bool) -> f32 {
    let pad = if compact { 6.0 } else { 10.0 };
    text.chars().count() as f32 * RULER_LABEL_CHAR_PX + pad
}

#[must_use]
fn collect_timeline_lane_occlusions(
    data: &TimelineRenderData,
    chips: &[ClipChipSpec],
) -> Vec<(f32, f32)> {
    let mut occluded = Vec::with_capacity(chips.len() + data.kept_segments.len() * 2);
    for chip in chips {
        let (l, r) = clip_chip_span(chip);
        occluded.push((l - OVERRUN_CHIP_GAP_PX, r + OVERRUN_CHIP_GAP_PX));
    }
    let Some(media) = &data.media else {
        return occluded;
    };
    if data.duration_sec <= 0.0 || media.index.frame_count() == 0 {
        return occluded;
    }
    let w = data.width_px.max(1.0);
    let (vis_start, vis_end) = data.viewport.visible_window();
    let vis_span = (vis_end - vis_start).max(1e-6);
    let dur = data.duration_sec.max(1e-6);
    let time_to_x_rel = |sec: f64| -> f32 {
        let norm = (sec / dur).clamp(0.0, 1.0);
        (((norm - vis_start) / vis_span) as f32) * w
    };
    for (idx, seg) in data.kept_segments.iter().enumerate() {
        let req_s = media.index.boundary_timeline_sec(seg.requested.start());
        let req_e = media.index.boundary_timeline_sec(seg.requested.end());
        let sx_raw = time_to_x_rel(req_s);
        let ex_raw = time_to_x_rel(req_e);
        if ex_raw < -12.0 || sx_raw > w + 12.0 {
            continue;
        }
        let sx = sx_raw.clamp(0.0, w);
        let ex = ex_raw.clamp(0.0, w);
        let clip_w = ex - sx;
        if clip_w <= 0.0 {
            continue;
        }
        let is_active = idx == data.active_segment;
        let cap_w = adaptive_handle_width(clip_w, is_active);
        if trim_handle_visible(sx_raw, 0.0, w) {
            occluded.push((
                sx - OVERRUN_HANDLE_GAP_PX,
                sx + cap_w + OVERRUN_HANDLE_GAP_PX,
            ));
        }
        if trim_handle_visible(ex_raw, 0.0, w) {
            occluded.push((
                ex - cap_w - OVERRUN_HANDLE_GAP_PX,
                ex + OVERRUN_HANDLE_GAP_PX,
            ));
        }
    }
    occluded
}

#[must_use]
fn try_place_overrun_tag(
    hx0: f32,
    hx1: f32,
    is_tail: bool,
    viewport_w: f32,
    delta_sec: f64,
    playhead_x: Option<f32>,
    occluded: &[(f32, f32)],
) -> Option<OverrunTagSpec> {
    let hatch_w = hx1 - hx0;
    if !hatch_w.is_finite() || hatch_w < OVERRUN_TAG_MIN_HATCH_PX {
        return None;
    }
    let text = format!("+{}", format_shift_delta(delta_sec));
    let wide_w = estimate_overrun_tag_width(&text, false);
    let compact_w = estimate_overrun_tag_width(&text, true);
    let ph_band = playhead_x.map(|ph_x| (ph_x - 5.0, ph_x + 5.0));

    let inside_tiers: [(bool, f32, f32); 2] = [(false, wide_w, 2.0), (true, compact_w, 1.0)];

    let mut blocked_only_by_playhead = false;
    for (compact, tag_w, inset) in inside_tiers {
        if hatch_w < tag_w + 2.0 * inset {
            continue;
        }
        let min_l = (hx0 + inset).max(OVERRUN_TAG_EDGE_MARGIN_PX);
        let max_r = (hx1 - inset).min(viewport_w - OVERRUN_TAG_EDGE_MARGIN_PX);
        if max_r - min_l < tag_w {
            continue;
        }
        let centered = (hx0 + (hatch_w - tag_w) * 0.5).clamp(min_l, max_r - tag_w);
        let mut candidates = Vec::with_capacity(8 + occluded.len() * 2);
        candidates.push(centered);
        if let Some(ph_x) = playhead_x {
            let clearance = 6.0_f32;
            let avail_left = (ph_x - clearance) - min_l;
            let avail_right = max_r - (ph_x + clearance);
            if avail_right >= avail_left {
                candidates.push(ph_x + clearance);
                candidates.push(min_l);
            } else {
                candidates.push(min_l);
                candidates.push(ph_x + clearance);
            }
        }
        for &(occ_l, occ_r) in occluded {
            if intervals_overlap((min_l, max_r), (occ_l, occ_r)) {
                candidates.push(occ_r);
                candidates.push(occ_l - tag_w);
            }
        }
        candidates.push(min_l);
        candidates.push(max_r - tag_w);

        for cand in candidates {
            if cand < min_l || cand + tag_w > max_r {
                continue;
            }
            let span = (cand, cand + tag_w);
            if occluded.iter().any(|&occ| intervals_overlap(span, occ)) {
                continue;
            }
            if ph_band.is_some_and(|band| intervals_overlap(span, band)) {
                blocked_only_by_playhead = true;
                continue;
            }
            return Some(OverrunTagSpec {
                left_px: cand,
                text,
                compact,
            });
        }
    }

    if blocked_only_by_playhead {
        return None;
    }

    let tag_w = compact_w;
    let left_px = if is_tail {
        hx1 + 4.0
    } else {
        hx0 - tag_w - 4.0
    };
    if left_px < OVERRUN_TAG_EDGE_MARGIN_PX
        || left_px + tag_w > viewport_w - OVERRUN_TAG_EDGE_MARGIN_PX
    {
        return None;
    }
    let span = (left_px, left_px + tag_w);
    if ph_band.is_some_and(|band| intervals_overlap(span, band)) {
        return None;
    }
    if occluded.iter().any(|&occ| intervals_overlap(span, occ)) {
        return None;
    }
    Some(OverrunTagSpec {
        left_px,
        text,
        compact: true,
    })
}

fn compute_overrun_tags(
    data: &TimelineRenderData,
    playhead_x: Option<f32>,
    chips: &[ClipChipSpec],
) -> Vec<OverrunTagSpec> {
    if !data.show_keyframe_shift || data.duration_sec <= 0.0 {
        return Vec::new();
    }
    let Some(media) = &data.media else {
        return Vec::new();
    };
    if media.index.frame_count() == 0 {
        return Vec::new();
    }
    let w = data.width_px.max(1.0);
    let (vis_start, vis_end) = data.viewport.visible_window();
    let vis_span = (vis_end - vis_start).max(1e-6);
    let dur = data.duration_sec.max(1e-6);
    let time_to_x_rel = |sec: f64| -> f32 {
        let norm = (sec / dur).clamp(0.0, 1.0);
        (((norm - vis_start) / vis_span) as f32) * w
    };

    let mut occluded = collect_timeline_lane_occlusions(data, chips);
    let mut tags = Vec::new();
    for seg in &data.kept_segments {
        let req_s = media.index.boundary_timeline_sec(seg.requested.start());
        let req_e = media.index.boundary_timeline_sec(seg.requested.end());
        let eff_s = media.index.boundary_timeline_sec(seg.effective_start);
        let eff_e = media.index.boundary_timeline_sec(seg.effective_end);

        let pre_roll = req_s - eff_s;
        if pre_roll > NOTICEABLE_PREROLL_SEC {
            let sx_raw = time_to_x_rel(eff_s);
            let rx_raw = time_to_x_rel(req_s);
            if rx_raw > 0.0 && sx_raw < w {
                let hx0 = sx_raw.clamp(0.0, w);
                let hx1 = rx_raw.clamp(0.0, w);
                if let Some(tag) =
                    try_place_overrun_tag(hx0, hx1, false, w, pre_roll, playhead_x, &occluded)
                {
                    let tag_w = estimate_overrun_tag_width(&tag.text, tag.compact);
                    occluded.push((
                        tag.left_px - OVERRUN_TAG_GAP_PX,
                        tag.left_px + tag_w + OVERRUN_TAG_GAP_PX,
                    ));
                    tags.push(tag);
                }
            }
        }

        let tail = eff_e - req_e;
        if tail > NOTICEABLE_PREROLL_SEC {
            let rx_raw = time_to_x_rel(req_e);
            let ex_raw = time_to_x_rel(eff_e);
            if ex_raw > 0.0 && rx_raw < w {
                let hx0 = rx_raw.clamp(0.0, w);
                let hx1 = ex_raw.clamp(0.0, w);
                if let Some(tag) =
                    try_place_overrun_tag(hx0, hx1, true, w, tail, playhead_x, &occluded)
                {
                    let tag_w = estimate_overrun_tag_width(&tag.text, tag.compact);
                    occluded.push((
                        tag.left_px - OVERRUN_TAG_GAP_PX,
                        tag.left_px + tag_w + OVERRUN_TAG_GAP_PX,
                    ));
                    tags.push(tag);
                }
            }
        }
    }
    tags
}

#[must_use]
fn partition_waveform_regions(
    x0: f32,
    w: f32,
    kept_px_ranges: &[(f32, f32)],
    has_clips: bool,
) -> Vec<(f32, f32, bool)> {
    let x_end = x0 + w;
    if !has_clips || w <= 0.0 {
        return if w > 0.0 {
            vec![(x0, x_end, true)]
        } else {
            Vec::new()
        };
    }
    let mut out = Vec::with_capacity(kept_px_ranges.len() * 2 + 1);
    let mut cursor = x0;
    for &(sx_raw, ex_raw) in kept_px_ranges {
        let sx = sx_raw.clamp(x0, x_end);
        let ex = ex_raw.clamp(x0, x_end);
        if sx > cursor + 0.01 {
            out.push((cursor, sx, false));
        }
        let seg_start = sx.max(cursor);
        if ex > seg_start + 0.01 {
            out.push((seg_start, ex, true));
        }
        cursor = cursor.max(ex);
    }
    if cursor < x_end - 0.01 {
        out.push((cursor, x_end, false));
    }
    out
}

fn paint_smooth_envelope_fill(window: &mut Window, samples: &[(f32, f32, f32)], color: Hsla) {
    let len = samples.len();
    if len < 2 {
        return;
    }
    let mut idx = 0usize;
    while idx < len {
        while idx < len && (samples[idx].2 - samples[idx].1) <= 0.25 {
            idx += 1;
        }
        if idx >= len {
            break;
        }
        let run_start = idx;
        while idx < len && (samples[idx].2 - samples[idx].1) > 0.25 {
            idx += 1;
        }
        let run_end = idx - 1;
        let s = run_start.saturating_sub(1);
        let e = (run_end + 1).min(len - 1);
        if e <= s {
            continue;
        }

        let mut builder = PathBuilder::fill().with_style(PathStyle::Fill(FillOptions {
            fill_rule: FillRule::NonZero,
        }));
        builder.move_to(point(px(samples[s].0), px(samples[s].1)));
        for k in (s + 1)..e {
            let mid_x = 0.5 * (samples[k].0 + samples[k + 1].0);
            let mid_y = 0.5 * (samples[k].1 + samples[k + 1].1);
            builder.curve_to(
                point(px(mid_x), px(mid_y)),
                point(px(samples[k].0), px(samples[k].1)),
            );
        }
        builder.line_to(point(px(samples[e].0), px(samples[e].1)));
        builder.line_to(point(px(samples[e].0), px(samples[e].2)));
        for k in ((s + 1)..e).rev() {
            let mid_x = 0.5 * (samples[k].0 + samples[k - 1].0);
            let mid_y = 0.5 * (samples[k].2 + samples[k - 1].2);
            builder.curve_to(
                point(px(mid_x), px(mid_y)),
                point(px(samples[k].0), px(samples[k].2)),
            );
        }
        builder.line_to(point(px(samples[s].0), px(samples[s].2)));
        builder.close();
        if let Ok(path) = builder.build() {
            window.paint_path(path, color);
        }
    }
}

fn paint_smooth_contour_stroke(
    window: &mut Window,
    points: &[(f32, f32)],
    baseline_y: f32,
    color: Hsla,
) {
    let len = points.len();
    if len < 2 {
        return;
    }
    let mut idx = 0usize;
    while idx < len {
        while idx < len && (points[idx].1 - baseline_y).abs() <= 0.25 {
            idx += 1;
        }
        if idx >= len {
            break;
        }
        let run_start = idx;
        while idx < len && (points[idx].1 - baseline_y).abs() > 0.25 {
            idx += 1;
        }
        let run_end = idx - 1;
        let s = run_start.saturating_sub(1);
        let e = (run_end + 1).min(len - 1);
        if e <= s {
            continue;
        }

        let mut builder =
            PathBuilder::stroke(px(1.0)).with_style(PathStyle::Stroke(StrokeOptions {
                line_width: 1.0,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
            }));
        builder.move_to(point(px(points[s].0), px(points[s].1)));
        for k in (s + 1)..e {
            let mid_x = 0.5 * (points[k].0 + points[k + 1].0);
            let mid_y = 0.5 * (points[k].1 + points[k + 1].1);
            builder.curve_to(
                point(px(mid_x), px(mid_y)),
                point(px(points[k].0), px(points[k].1)),
            );
        }
        builder.line_to(point(px(points[e].0), px(points[e].1)));
        if let Ok(path) = builder.build() {
            window.paint_path(path, color);
        }
    }
}

fn render_playhead_overlay_canvas(
    duration_sec: f64,
    playhead_sec: f64,
    viewport: TimelineViewport,
    needle_color: Hsla,
    halo_color: Hsla,
) -> impl Element {
    canvas(
        move |bounds, _, _| bounds,
        move |bounds: Bounds<Pixels>, _, window: &mut Window, _| {
            if duration_sec <= 0.0 {
                return;
            }
            let (vis_start, vis_end) = viewport.visible_window();
            let vis_span = (vis_end - vis_start).max(1e-6);
            let ph_norm = (playhead_sec / duration_sec).clamp(0.0, 1.0);
            let ph_rel = ((ph_norm - vis_start) / vis_span) as f32;
            if !(-0.01..=1.01).contains(&ph_rel) {
                return;
            }
            let x0 = f32::from(bounds.origin.x);
            let y0 = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width).max(1.0);
            let h = f32::from(bounds.size.height).max(1.0);
            let cx = (x0 + ph_rel * w).clamp(x0 + 0.75, (x0 + w - 0.75).max(x0 + 0.75));
            window.paint_quad(fill(
                Bounds::new(point(px(cx - 1.75), px(y0)), size(px(3.5), px(h))),
                halo_color,
            ));
            window.paint_quad(fill(
                Bounds::new(point(px(cx - 0.75), px(y0)), size(px(1.5), px(h))),
                needle_color,
            ));
        },
    )
    .absolute()
    .inset_0()
}

/// Renders the clip trimmer lane: filmstrip, dB-scaled continuous vector Peak+RMS waveform,
/// preroll hatch, trim handles, clip chips, and top-layered playhead needle.
pub fn render_timeline_lane(theme: &Theme, data: TimelineRenderData) -> impl IntoElement {
    let playhead_x = if data.duration_sec > 0.0 {
        let (vis_start, vis_end) = data.viewport.visible_window();
        let vis_span = (vis_end - vis_start).max(1e-6);
        let ph_norm = (data.playhead_sec / data.duration_sec).clamp(0.0, 1.0);
        let ph_rel = ((ph_norm - vis_start) / vis_span) as f32;
        (-0.01..=1.01).contains(&ph_rel).then(|| {
            let w = data.width_px.max(1.0);
            (ph_rel * w).clamp(0.75, (w - 0.75).max(0.75))
        })
    } else {
        None
    };
    let chips = compute_clip_chips(&data, playhead_x);
    let overrun_tags = compute_overrun_tags(&data, playhead_x, &chips);
    let font_mono = theme.font_mono.clone();
    let overrun_font_mono = theme.font_mono.clone();
    let chip_bg = data.palette.chip_bg;
    let chip_border_active = data.palette.chip_border_active;
    let chip_border_inactive = data.palette.chip_border_inactive;
    let overrun_border = data.palette.preroll_edge;
    let overrun_fg = theme.warning_muted;
    let text_active = theme.text;
    let text_muted = theme.text_muted;

    let playhead_overlay = (data.duration_sec > 0.0).then(|| {
        render_playhead_overlay_canvas(
            data.duration_sec,
            data.playhead_sec,
            data.viewport,
            theme.text,
            data.palette.playhead_halo,
        )
    });

    div()
        .size_full()
        .relative()
        .child(render_timeline_canvas(data))
        .children(chips.into_iter().map(move |chip| {
            div()
                .absolute()
                .left(px(chip.left_px))
                .top(px(6.0))
                .px(px(if chip.compact { 4.0 } else { 6.0 }))
                .py(px(2.0))
                .rounded(px(4.0))
                .bg(chip_bg)
                .border_1()
                .border_color(if chip.is_active {
                    chip_border_active
                } else {
                    chip_border_inactive
                })
                .font_family(font_mono.clone())
                .text_size(px(Theme::TEXT_XS))
                .font_weight(if chip.is_active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if chip.is_active {
                    text_active
                } else {
                    text_muted
                })
                .whitespace_nowrap()
                .child(chip.text)
        }))
        .children(overrun_tags.into_iter().map(move |tag| {
            div()
                .absolute()
                .left(px(tag.left_px))
                .top(px(6.0))
                .px(px(if tag.compact { 2.0 } else { 4.0 }))
                .py(px(2.0))
                .rounded(px(Theme::control_radius()))
                .bg(chip_bg)
                .border_1()
                .border_color(overrun_border)
                .font_family(overrun_font_mono.clone())
                .text_size(px(Theme::TEXT_XS))
                .font_weight(FontWeight::MEDIUM)
                .text_color(overrun_fg)
                .whitespace_nowrap()
                .child(tag.text)
        }))
        .when_some(playhead_overlay, |el, ph| el.child(ph))
}

pub fn render_timeline_canvas(data: TimelineRenderData) -> impl Element {
    canvas(
        move |bounds, _window, _cx| bounds,
        move |bounds: Bounds<Pixels>, _pre, window: &mut Window, _cx| {
            let x0 = f32::from(bounds.origin.x);
            let y0 = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width).max(1.0);
            let h = f32::from(bounds.size.height).max(1.0);
            let pal = &data.palette;

            // Quiet cinema timeline well
            window.paint_quad(fill(bounds, pal.bg));

            if data.duration_sec <= 0.0 {
                return;
            }

            let has_thumbs = !data.visible_tiles.is_empty();
            let thumb_h = if has_thumbs {
                (h * 0.48).clamp(24.0, 52.0).round()
            } else {
                0.0
            };
            let wave_y = y0 + thumb_h;
            let wave_h = (h - thumb_h).max(18.0);

            let (vis_start, vis_end) = data.viewport.visible_window();
            let vis_span = (vis_end - vis_start).max(1e-6);
            let dur = data.duration_sec.max(1e-6);

            let time_to_x = |sec: f64| -> f32 {
                let norm = (sec / dur).clamp(0.0, 1.0);
                let rel = ((norm - vis_start) / vis_span) as f32;
                x0 + rel * w
            };

            let index_opt = data
                .media
                .as_ref()
                .map(|m| &m.index)
                .filter(|idx| idx.frame_count() > 0);

            struct ClipSpan {
                req_s: f64,
                req_e: f64,
                eff_s: f64,
                eff_e: f64,
                is_active: bool,
                seg_idx: usize,
            }
            let clip_spans: Vec<ClipSpan> = if let Some(index) = index_opt {
                data.kept_segments
                    .iter()
                    .enumerate()
                    .map(|(i, seg)| ClipSpan {
                        req_s: index.boundary_timeline_sec(seg.requested.start()),
                        req_e: index.boundary_timeline_sec(seg.requested.end()),
                        eff_s: index.boundary_timeline_sec(seg.effective_start),
                        eff_e: index.boundary_timeline_sec(seg.effective_end),
                        is_active: i == data.active_segment,
                        seg_idx: i,
                    })
                    .collect()
            } else {
                Vec::new()
            };

            if has_thumbs && data.filmstrip.total_tiles > 0 {
                let total_tiles = data.filmstrip.total_tiles as f64;
                let film_clip_bounds = Bounds::new(point(px(x0), px(y0)), size(px(w), px(thumb_h)));
                window.with_content_mask(
                    Some(ContentMask {
                        bounds: film_clip_bounds,
                    }),
                    |window| {
                        for (tile_idx, img) in &data.visible_tiles {
                            let norm_l = (*tile_idx as f64) / total_tiles;
                            let norm_r = ((*tile_idx + 1) as f64) / total_tiles;
                            if norm_r < vis_start || norm_l > vis_end {
                                continue;
                            }
                            let sx = (x0 + (((norm_l - vis_start) / vis_span) as f32) * w).floor();
                            let ex = (x0 + (((norm_r - vis_start) / vis_span) as f32) * w).ceil();
                            let sw = (ex - sx).max(1.0);
                            let img_bounds = Bounds::new(
                                point(px(sx), px(y0)),
                                size(px(sw), px(thumb_h.max(1.0))),
                            );
                            let _ = window.paint_image(
                                film_clip_bounds,
                                img_bounds,
                                Corners::default(),
                                Arc::clone(img),
                                0,
                                false,
                            );
                        }
                    },
                );
                window.paint_quad(fill(
                    Bounds::new(point(px(x0), px(wave_y)), size(px(w), px(1.0))),
                    pal.border_faint,
                ));
            }

            let axis_y = (wave_y + wave_h * 0.5).floor();
            let wave_mid = axis_y + 0.5;
            let half_h = (wave_h * 0.44).max(6.0);

            let kept_px_ranges: Vec<(f32, f32)> = {
                let mut v: Vec<(f32, f32)> = clip_spans
                    .iter()
                    .map(|c| {
                        (
                            time_to_x(c.req_s).clamp(x0, x0 + w),
                            time_to_x(c.req_e).clamp(x0, x0 + w),
                        )
                    })
                    .filter(|(sx, ex)| ex > sx)
                    .collect();
                v.sort_by(|a, b| a.0.total_cmp(&b.0));
                v
            };

            let wave_clip_y = if has_thumbs { wave_y + 1.0 } else { wave_y };
            let wave_clip_h = (y0 + h - wave_clip_y).max(1.0);
            let regions =
                partition_waveform_regions(x0, w, &kept_px_ranges, !clip_spans.is_empty());
            let n = data.waveform_bars.len();

            for (rx0, rx1, is_kept) in regions {
                let rw = (rx1 - rx0).max(0.0);
                if rw <= 0.0 {
                    continue;
                }
                let region_bounds = Bounds::new(
                    point(px(rx0), px(wave_clip_y)),
                    size(px(rw), px(wave_clip_h)),
                );
                let (peak_fill_col, peak_stroke_col, rms_fill_col, center_col) = if is_kept {
                    (
                        pal.waveform_peak_active,
                        pal.waveform_peak_stroke_active,
                        pal.waveform_rms_active,
                        pal.wave_center_active,
                    )
                } else {
                    (
                        pal.waveform_peak_idle,
                        pal.waveform_peak_stroke_idle,
                        pal.waveform_rms_idle,
                        pal.wave_center_idle,
                    )
                };

                window.with_content_mask(
                    Some(ContentMask {
                        bounds: region_bounds,
                    }),
                    |window| {
                        // Only silence should expose the zero line through the envelope.
                        window.paint_quad(fill(
                            Bounds::new(point(px(rx0), px(axis_y)), size(px(rw), px(1.0))),
                            center_col,
                        ));
                        if n >= 2 && w > 1.0 {
                            let step_x = w / ((n - 1) as f32);
                            let i_start = (((rx0 - x0) / step_x).floor() as isize - 1)
                                .clamp(0, (n - 1) as isize)
                                as usize;
                            let i_end = (((rx1 - x0) / step_x).ceil() as isize + 1)
                                .clamp(0, (n - 1) as isize)
                                as usize;
                            let cap = i_end.saturating_sub(i_start) + 1;
                            let mut peak_env = Vec::with_capacity(cap);
                            let mut peak_top_pts = Vec::with_capacity(cap);
                            let mut peak_bot_pts = Vec::with_capacity(cap);
                            let mut rms_env = Vec::with_capacity(cap);

                            for i in i_start..=i_end {
                                let (mn, mx, rms) = data.waveform_bars[i];
                                let px_x = x0 + (i as f32) * step_x;
                                let peak_up = shape_waveform_db(mx.max(0.0));
                                let peak_dn = shape_waveform_db((-mn).max(0.0));
                                let peak_norm = peak_up.max(peak_dn);
                                let rms_norm = shape_waveform_db(rms).min(peak_norm);

                                let p_top = wave_mid - peak_up * half_h;
                                let p_bot = wave_mid + peak_dn * half_h;
                                let r_top = (wave_mid - rms_norm * half_h).max(p_top);
                                let r_bot = (wave_mid + rms_norm * half_h).min(p_bot);

                                peak_env.push((px_x, p_top, p_bot));
                                peak_top_pts.push((px_x, p_top));
                                peak_bot_pts.push((px_x, p_bot));
                                rms_env.push((px_x, r_top, r_bot));
                            }

                            paint_smooth_envelope_fill(window, &peak_env, peak_fill_col);
                            paint_smooth_contour_stroke(
                                window,
                                &peak_top_pts,
                                wave_mid,
                                peak_stroke_col,
                            );
                            paint_smooth_contour_stroke(
                                window,
                                &peak_bot_pts,
                                wave_mid,
                                peak_stroke_col,
                            );
                            paint_smooth_envelope_fill(window, &rms_env, rms_fill_col);
                        }
                    },
                );
            }

            if !clip_spans.is_empty() {
                if has_thumbs && thumb_h > 0.0 {
                    let mut cursor = x0;
                    for &(sx, ex) in &kept_px_ranges {
                        if sx > cursor {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(px(cursor), px(y0)),
                                    size(px(sx - cursor), px(thumb_h)),
                                ),
                                pal.discard_mask,
                            ));
                        }
                        cursor = cursor.max(ex);
                    }
                    if cursor < x0 + w {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(px(cursor), px(y0)),
                                size(px((x0 + w) - cursor), px(thumb_h)),
                            ),
                            pal.discard_mask,
                        ));
                    }
                }

                if data.show_keyframe_shift {
                    let margin_h = if has_thumbs { thumb_h } else { h };
                    for span in &clip_spans {
                        let (req_s, req_e, eff_s, eff_e) =
                            (span.req_s, span.req_e, span.eff_s, span.eff_e);
                        if req_s - eff_s > NOTICEABLE_PREROLL_SEC {
                            let sx_raw = time_to_x(eff_s);
                            let rx_raw = time_to_x(req_s);
                            if rx_raw >= x0 && sx_raw <= x0 + w {
                                let sx = sx_raw.clamp(x0, x0 + w);
                                let rx = rx_raw.clamp(x0, x0 + w);
                                let outer =
                                    (sx_raw >= x0 - 1.0 && sx_raw <= x0 + w + 1.0).then_some(sx);
                                paint_preroll_margin(window, sx, rx, y0, margin_h, outer, pal);
                            }
                        }

                        if eff_e - req_e > NOTICEABLE_PREROLL_SEC {
                            let rx_raw = time_to_x(req_e);
                            let ex_raw = time_to_x(eff_e);
                            if ex_raw >= x0 && rx_raw <= x0 + w {
                                let rx = rx_raw.clamp(x0, x0 + w);
                                let ex = ex_raw.clamp(x0, x0 + w);
                                let outer = (ex_raw >= x0 - 1.0 && ex_raw <= x0 + w + 1.0)
                                    .then_some((ex - 1.0).max(x0));
                                paint_preroll_margin(window, rx, ex, y0, margin_h, outer, pal);
                            }
                        }
                    }
                }
            }

            for &pin_sec in &data.pins_sec {
                let is_snapped = data
                    .active_snap
                    .is_some_and(|(s, k)| k == PinSnapKind::Pin && (s - pin_sec).abs() < 1e-3);
                if is_snapped {
                    continue;
                }
                let mx = time_to_x(pin_sec);
                if mx < x0 - 1.0 || mx > x0 + w + 1.0 {
                    continue;
                }
                window.paint_quad(fill(
                    Bounds::new(point(px(mx.round() - 1.0), px(y0)), size(px(3.0), px(h))),
                    pal.marker_outline,
                ));
                window.paint_quad(fill(
                    Bounds::new(point(px(mx.round()), px(y0)), size(px(1.0), px(h))),
                    pal.marker_pin,
                ));
            }

            if !clip_spans.is_empty() {
                let raw_px: Vec<(f32, f32)> = clip_spans
                    .iter()
                    .map(|c| (time_to_x(c.req_s), time_to_x(c.req_e)))
                    .collect();
                let is_snapped = data.active_snap.is_some();

                for pass_active in [false, true] {
                    for span in &clip_spans {
                        let (req_s, req_e, is_active, seg_idx) =
                            (span.req_s, span.req_e, span.is_active, span.seg_idx);
                        if is_active != pass_active {
                            continue;
                        }
                        let sx_raw = time_to_x(req_s);
                        let ex_raw = time_to_x(req_e);
                        if ex_raw < x0 - 12.0 || sx_raw > x0 + w + 12.0 {
                            continue;
                        }
                        let sx = sx_raw.clamp(x0, x0 + w);
                        let ex = ex_raw.clamp(x0, x0 + w);
                        let clip_w = ex - sx;
                        if clip_w <= 0.0 {
                            continue;
                        }

                        let left_dragging = matches!(
                            data.active_drag_hit,
                            Some(TrimmerHit::TrimStart(i)) if i == seg_idx
                        );
                        let right_dragging = matches!(
                            data.active_drag_hit,
                            Some(TrimmerHit::TrimEnd(i)) if i == seg_idx
                        );
                        let left_hot = left_dragging
                            || matches!(data.hovered_hit, TrimmerHit::TrimStart(i) if i == seg_idx);
                        let right_hot = right_dragging
                            || matches!(data.hovered_hit, TrimmerHit::TrimEnd(i) if i == seg_idx);

                        let left_touches = raw_px.iter().enumerate().any(|(j, &(os, oe))| {
                            j != seg_idx && os < sx_raw && (sx_raw - oe).abs() <= 2.0
                        });
                        let right_touches = raw_px.iter().enumerate().any(|(j, &(os, oe))| {
                            j != seg_idx
                                && sx_raw < os
                                && oe > ex_raw - 1.0
                                && (ex_raw - os).abs() <= 2.0
                        });

                        let show_left = trim_handle_visible(sx_raw, x0, w);
                        let show_right = trim_handle_visible(ex_raw, x0, w);
                        let cap_w = adaptive_handle_width(clip_w, is_active);
                        let lw = if show_left { cap_w } else { 0.0 };
                        let rw = if show_right { cap_w } else { 0.0 };

                        // Inset interior wash between handles so rounded outer corners stay clean.
                        let wash_l = (sx + lw).min(ex);
                        let wash_r = (ex - rw).max(wash_l);
                        if wash_r > wash_l {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(px(wash_l), px(y0)),
                                    size(px(wash_r - wash_l), px(h)),
                                ),
                                if is_active {
                                    pal.trim_wash
                                } else {
                                    pal.trim_inactive
                                },
                            ));
                        }

                        let rail_h = if is_active { 1.5 } else { 1.0 };
                        let rail_col = if is_active {
                            pal.handle_active
                        } else {
                            pal.handle_inactive
                        };
                        let rail_l = if show_left { sx + lw - 1.0 } else { sx };
                        let rail_r = if show_right { ex - rw + 1.0 } else { ex };
                        if rail_r > rail_l {
                            if has_thumbs {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(rail_l), px(y0 + rail_h)),
                                        size(px(rail_r - rail_l), px(1.0)),
                                    ),
                                    pal.bg,
                                ));
                            }
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(px(rail_l), px(y0)),
                                    size(px(rail_r - rail_l), px(rail_h)),
                                ),
                                rail_col,
                            ));
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(px(rail_l), px(y0 + h - rail_h)),
                                    size(px(rail_r - rail_l), px(rail_h)),
                                ),
                                rail_col,
                            ));
                        }

                        // Separate handles from arbitrary footage and the waveform beneath them.
                        for (x, width) in [(sx, lw), (ex - rw, rw)] {
                            if width > 0.0 {
                                let left = (x - 1.0).max(x0);
                                let right = (x + width + 1.0).min(x0 + w);
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(left), px(y0 + rail_h)),
                                        size(px(right - left), px(h - 2.0 * rail_h)),
                                    ),
                                    pal.bg,
                                ));
                            }
                        }
                        if show_left {
                            let left_col = if left_dragging && is_snapped {
                                pal.snap_active
                            } else if is_active && left_hot {
                                pal.handle_hover
                            } else if is_active {
                                pal.handle_active
                            } else if left_hot {
                                pal.handle_inactive_hover
                            } else {
                                pal.handle_inactive
                            };
                            let r_out = if left_touches {
                                px(1.0)
                            } else {
                                px(5.0_f32.min(lw * 0.5))
                            };
                            let left_bounds =
                                Bounds::new(point(px(sx), px(y0)), size(px(lw), px(h)));
                            let left_radii = Corners {
                                top_left: r_out,
                                bottom_left: r_out,
                                top_right: px(1.0),
                                bottom_right: px(1.0),
                            };
                            if is_active {
                                window.paint_drop_shadows(
                                    left_bounds,
                                    left_radii,
                                    &[BoxShadow::new(px(1.5), px(0.0), pal.handle_shadow)
                                        .blur_radius(px(4.0))],
                                );
                            }
                            window.paint_quad(fill(left_bounds, left_col).corner_radii(left_radii));
                            paint_handle_grips(window, sx, lw, y0, h, pal.grip_recess);
                        }

                        if show_right {
                            let right_col = if right_dragging && is_snapped {
                                pal.snap_active
                            } else if is_active && right_hot {
                                pal.handle_hover
                            } else if is_active {
                                pal.handle_active
                            } else if right_hot {
                                pal.handle_inactive_hover
                            } else {
                                pal.handle_inactive
                            };
                            let rx_bar = (ex - rw).max(x0);
                            let r_out = if right_touches {
                                px(1.0)
                            } else {
                                px(5.0_f32.min(rw * 0.5))
                            };
                            let right_bounds =
                                Bounds::new(point(px(rx_bar), px(y0)), size(px(rw), px(h)));
                            let right_radii = Corners {
                                top_left: px(1.0),
                                bottom_left: px(1.0),
                                top_right: r_out,
                                bottom_right: r_out,
                            };
                            if is_active {
                                window.paint_drop_shadows(
                                    right_bounds,
                                    right_radii,
                                    &[BoxShadow::new(px(-1.5), px(0.0), pal.handle_shadow)
                                        .blur_radius(px(4.0))],
                                );
                            }
                            window.paint_quad(
                                fill(right_bounds, right_col).corner_radii(right_radii),
                            );
                            paint_handle_grips(window, rx_bar, rw, y0, h, pal.grip_recess);
                        }
                    }
                }

                // Crisp 1.5px dark divider at every touching post-Split seam
                for (a, &(sa, ea)) in raw_px.iter().enumerate() {
                    for (b, &(sb, eb)) in raw_px.iter().enumerate() {
                        if a == b || sa + ea >= sb + eb {
                            continue;
                        }
                        if (ea - sb).abs() <= 2.0 {
                            let seam_x = (ea + sb) * 0.5;
                            if seam_x >= x0 && seam_x <= x0 + w {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(seam_x - 0.75), px(y0)),
                                        size(px(1.5), px(h)),
                                    ),
                                    pal.bg,
                                ));
                            }
                        }
                    }
                }
            }

            // 6. Active magnetic snap lock line (solid 2px sky cyan)
            if let Some((snap_sec, _)) = data.active_snap {
                let sx = time_to_x(snap_sec);
                if sx >= x0 && sx <= x0 + w {
                    window.paint_quad(fill(
                        Bounds::new(point(px(sx - 2.0), px(y0)), size(px(4.0), px(h))),
                        pal.marker_outline,
                    ));
                    window.paint_quad(fill(
                        Bounds::new(point(px(sx - 1.0), px(y0)), size(px(2.0), px(h))),
                        pal.snap_active,
                    ));
                }
            }

            // 7. Passive hover skimming 1px ghost playhead (suppressed while dragging a handle)
            if data.active_drag_hit.is_none()
                && let Some(h_sec) = data.hover_sec
            {
                let hx = time_to_x(h_sec);
                if hx >= x0 && hx <= x0 + w {
                    window.paint_quad(fill(
                        Bounds::new(point(px(hx - 1.0), px(y0)), size(px(3.0), px(h))),
                        pal.marker_outline,
                    ));
                    window.paint_quad(fill(
                        Bounds::new(point(px(hx), px(y0)), size(px(1.0), px(h))),
                        pal.ghost_playhead,
                    ));
                }
            }
        },
    )
    .size_full()
}

pub struct OverviewScrollbarData {
    pub palette: TimelinePalette,
    pub viewport: TimelineViewport,
    pub duration_sec: f64,
    pub playhead_sec: f64,
    pub kept_segments: Vec<SafeCutRange>,
    pub pins_sec: Vec<f64>,
    pub media: Option<Arc<IndexedMedia>>,
    pub hovered_part: Option<ScrollbarPart>,
    pub dragging_part: Option<ScrollbarPart>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverviewPlayheadBounds {
    pub thumb_y: f32,
    pub thumb_h: f32,
    pub mid_y: f32,
    pub stem_cx: f32,
    pub halo_top: f32,
    pub halo_h: f32,
    pub stem_top: f32,
    pub stem_h: f32,
}

#[must_use]
pub fn compute_overview_playhead_bounds(
    y0: f32,
    h: f32,
    geom: OverviewTrackGeometry,
    ph_x: f32,
) -> OverviewPlayheadBounds {
    let inner_y0 = y0 + 1.0;
    let inner_h = (h - 1.0).max(1.0);
    let thumb_h = 16.0_f32.min((inner_h - 6.0).max(6.0));
    let thumb_y = inner_y0 + ((inner_h - thumb_h) * 0.5).floor().max(3.0);
    let mid_y = thumb_y + thumb_h * 0.5;

    let (target_stem_h, target_halo_h) = if geom.is_zoomed {
        (10.0_f32, 12.0_f32)
    } else {
        (8.0_f32, 10.0_f32)
    };
    let max_halo_h = (thumb_h - 4.0).max(2.0).min(thumb_h);
    let halo_h = target_halo_h.min(max_halo_h);
    let stem_h = target_stem_h.min((halo_h - 2.0).max(2.0)).min(halo_h);
    let halo_top = (mid_y - halo_h * 0.5).clamp(thumb_y, thumb_y + thumb_h - halo_h);
    let stem_top = (mid_y - stem_h * 0.5).clamp(thumb_y, thumb_y + thumb_h - stem_h);

    let track_min = geom.track_x0 + 1.75;
    let track_max = (geom.track_x0 + geom.track_w - 1.75).max(track_min);
    let stem_cx = ph_x.clamp(track_min, track_max);

    OverviewPlayheadBounds {
        thumb_y,
        thumb_h,
        mid_y,
        stem_cx,
        halo_top,
        halo_h,
        stem_top,
        stem_h,
    }
}

#[must_use]
pub fn should_draw_overview_grip(grip_x: f32, grip_w: f32, stem_cx: f32, edge_hot: bool) -> bool {
    edge_hot || (stem_cx - (grip_x + grip_w * 0.5)).abs() >= 6.5
}

fn track_x(sec: f64, dur: f64, (track_x0, track_w): (f32, f32)) -> f32 {
    track_x0 + ((sec / dur).clamp(0.0, 1.0) as f32) * track_w
}

/// Horizontal `(x, width)` spans of the requested kept ranges on a full-duration track.
fn kept_segment_spans(
    media: &IndexedMedia,
    kept_segments: &[SafeCutRange],
    dur: f64,
    track: (f32, f32),
) -> Vec<(f32, f32)> {
    let track_end = track.0 + track.1;
    kept_segments
        .iter()
        .filter_map(|seg| {
            let sx = track_x(
                media.index.boundary_timeline_sec(seg.requested.start()),
                dur,
                track,
            );
            let ex = track_x(
                media.index.boundary_timeline_sec(seg.requested.end()),
                dur,
                track,
            );
            let sw = (ex - sx).max(3.0).min((track_end - sx).max(0.0));
            (sw > 0.0).then_some((sx, sw))
        })
        .collect()
}

fn paint_track_bar(window: &mut Window, x: f32, w: f32, mid_y: f32, h: f32, color: Hsla) {
    window.paint_quad(
        fill(
            Bounds::new(point(px(x), px(mid_y - h * 0.5)), size(px(w), px(h))),
            color,
        )
        .corner_radii(Corners::all(px(h * 0.5))),
    );
}

/// A pin dot of diameter `d` with a one-pixel outline, kept inside the track.
fn paint_pin_dot(
    window: &mut Window,
    palette: &TimelinePalette,
    pin_x: f32,
    (track_x0, track_w): (f32, f32),
    mid_y: f32,
    d: f32,
    ring: f32,
) {
    let r = d * 0.5;
    let dot_x = (pin_x - r).clamp(track_x0, (track_x0 + track_w - d).max(track_x0));
    window.paint_quad(
        fill(
            Bounds::new(
                point(px(dot_x - ring), px(mid_y - r - ring)),
                size(px(d + ring * 2.0), px(d + ring * 2.0)),
            ),
            palette.marker_outline,
        )
        .corner_radii(Corners::all(px(r + ring))),
    );
    window.paint_quad(
        fill(
            Bounds::new(point(px(dot_x), px(mid_y - r)), size(px(d), px(d))),
            palette.marker_pin.opacity(0.95),
        )
        .corner_radii(Corners::all(px(r))),
    );
}

/// Edit state for the full screen seek bar: what the main timeline marks, read-only.
#[derive(Clone)]
pub struct SeekTrackData {
    pub palette: TimelinePalette,
    pub duration_sec: f64,
    pub playhead_sec: f64,
    pub kept_segments: Vec<SafeCutRange>,
    pub active_segment: usize,
    pub pins_sec: Vec<f64>,
    /// Empty unless keyframe snapping applies, by the same rule trims use.
    pub keyframe_ticks: Vec<RulerKeyframeTick>,
    pub media: Option<Arc<IndexedMedia>>,
    pub hovered: bool,
}

/// Seek bar geometry, computed apart from painting so tests can read what the bar shows.
#[derive(Clone, Debug, PartialEq)]
pub struct SeekTrackMarks {
    pub rail_h: f32,
    /// `(x, width)` of each kept range.
    pub kept: Vec<(f32, f32)>,
    /// In and out points: `(x, is_active_segment)`.
    pub edges: Vec<(f32, bool)>,
    pub pins: Vec<f32>,
    pub keyframes: Vec<(f32, bool)>,
    pub playhead_x: f32,
}

pub const SEEK_RAIL_HEIGHT: f32 = 6.0;
pub const SEEK_RAIL_HEIGHT_HOVER: f32 = 12.0;

#[must_use]
pub fn compute_seek_track_marks(data: &SeekTrackData, track: (f32, f32)) -> SeekTrackMarks {
    let dur = data.duration_sec.max(1e-6);
    let rail_h = if data.hovered {
        SEEK_RAIL_HEIGHT_HOVER
    } else {
        SEEK_RAIL_HEIGHT
    };
    let mut marks = SeekTrackMarks {
        rail_h,
        kept: Vec::new(),
        edges: Vec::new(),
        pins: data
            .pins_sec
            .iter()
            .map(|&sec| track_x(sec, dur, track))
            .collect(),
        keyframes: data
            .keyframe_ticks
            .iter()
            .filter(|tick| tick.time_sec.is_finite())
            .map(|tick| (track_x(tick.time_sec, dur, track), tick.is_open_gop))
            .collect(),
        playhead_x: track_x(data.playhead_sec, dur, track),
    };
    if let Some(m) = &data.media {
        marks.kept = kept_segment_spans(m, &data.kept_segments, dur, track);
        for (idx, seg) in data.kept_segments.iter().enumerate() {
            let active = idx == data.active_segment;
            for frame in [seg.requested.start(), seg.requested.end()] {
                let x = track_x(m.index.boundary_timeline_sec(frame), dur, track);
                marks.edges.push((x, active));
            }
        }
    }
    marks
}

/// The full screen seek bar, drawn to read at a glance over any footage: a dark backing, the
/// removed parts dim, each kept range a solid block in the timeline's accent, in and out points
/// as clip-edge brackets in the trim handle colours, pins with a ring, and keyframe ticks that
/// cross the rail more quietly than the brackets.
pub fn render_seek_track_canvas(data: SeekTrackData) -> impl Element {
    canvas(
        move |bounds, _, _| bounds,
        move |bounds: Bounds<Pixels>, _, window: &mut Window, _| {
            let x0 = f32::from(bounds.origin.x);
            let w = f32::from(bounds.size.width).max(1.0);
            let mid_y = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
            if data.duration_sec <= 0.0 {
                return;
            }
            let palette = &data.palette;
            let track = (x0, w);
            let marks = compute_seek_track_marks(&data, track);
            let rail_h = marks.rail_h;

            // Contrast over bright footage: a dark backing, then the removed parts dim on it.
            paint_track_bar(
                window,
                x0 - 2.0,
                w + 4.0,
                mid_y,
                rail_h + 4.0,
                palette.discard_mask,
            );
            paint_track_bar(
                window,
                x0,
                w,
                mid_y,
                rail_h,
                palette.overview_rail.opacity(0.45),
            );
            // Each kept range is its own block; a dark seam keeps touching ranges apart.
            for &(sx, sw) in &marks.kept {
                paint_track_bar(window, sx, sw, mid_y, rail_h, palette.accent_strong);
                for edge_x in [sx, sx + sw] {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(edge_x - 1.0), px(mid_y - rail_h * 0.5)),
                            size(px(2.0), px(rail_h)),
                        ),
                        palette.discard_mask,
                    ));
                }
            }
            let tick_h = rail_h + 10.0;
            for &(kx, is_open_gop) in &marks.keyframes {
                let col = if is_open_gop {
                    palette.ruler_keyframe_open_gop
                } else {
                    palette.ruler_keyframe_idr
                };
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(kx - 1.5), px(mid_y - tick_h * 0.5)),
                        size(px(3.0), px(tick_h)),
                    ),
                    palette.discard_mask,
                ));
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(kx - 0.75), px(mid_y - tick_h * 0.5 + 1.0)),
                        size(px(1.5), px(tick_h - 2.0)),
                    ),
                    col,
                ));
            }
            // In and out points: brackets twice the rail's height, feet pointing into the clip.
            let bracket_h = rail_h * 2.0 + 4.0;
            let top = mid_y - bracket_h * 0.5;
            for (i, &(ex, active)) in marks.edges.iter().enumerate() {
                let col = if active {
                    palette.handle_active
                } else {
                    palette.handle_inactive
                };
                let inward = if i % 2 == 0 { 1.0 } else { -1.0 };
                let foot_x = if inward > 0.0 { ex } else { ex - 6.0 };
                for (bx, by, bw, bh) in [
                    (ex - 1.5, top, 3.0, bracket_h),
                    (foot_x, top, 6.0, 3.0),
                    (foot_x, top + bracket_h - 3.0, 6.0, 3.0),
                ] {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(bx - 1.0), px(by - 1.0)),
                            size(px(bw + 2.0), px(bh + 2.0)),
                        ),
                        palette.handle_shadow,
                    ));
                }
                for (bx, by, bw, bh) in [
                    (ex - 1.5, top, 3.0, bracket_h),
                    (foot_x, top, 6.0, 3.0),
                    (foot_x, top + bracket_h - 3.0, 6.0, 3.0),
                ] {
                    window.paint_quad(fill(
                        Bounds::new(point(px(bx), px(by)), size(px(bw), px(bh))),
                        col,
                    ));
                }
            }
            for &pin_x in &marks.pins {
                paint_pin_dot(window, palette, pin_x, track, mid_y, 11.0, 2.0);
            }
            let knob = if data.hovered { 22.0_f32 } else { 18.0 };
            let kx = (marks.playhead_x - knob * 0.5).clamp(x0 - knob * 0.5, x0 + w - knob * 0.5);
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(px(kx - 2.0), px(mid_y - knob * 0.5 - 2.0)),
                        size(px(knob + 4.0), px(knob + 4.0)),
                    ),
                    palette.discard_mask,
                )
                .corner_radii(Corners::all(px(knob * 0.5 + 2.0))),
            );
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(px(kx), px(mid_y - knob * 0.5)),
                        size(px(knob), px(knob)),
                    ),
                    palette.handle_hover,
                )
                .corner_radii(Corners::all(px(knob * 0.5))),
            );
        },
    )
    .size_full()
}

/// Renders the `OVERVIEW_SCROLLBAR_HEIGHT` overview minimap canvas (segments, pins, viewport lens, playhead).
pub fn render_overview_scrollbar_canvas(data: OverviewScrollbarData) -> impl Element {
    let OverviewScrollbarData {
        palette,
        viewport,
        duration_sec,
        playhead_sec,
        kept_segments,
        pins_sec,
        media,
        hovered_part,
        dragging_part,
    } = data;
    canvas(
        move |bounds, _, _| bounds,
        move |bounds: Bounds<Pixels>, _, window: &mut Window, _| {
            let x0 = f32::from(bounds.origin.x);
            let y0 = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width).max(1.0);
            let h = f32::from(bounds.size.height).max(1.0);

            window.paint_quad(fill(bounds, palette.overview_bg));
            window.paint_quad(fill(
                Bounds::new(point(px(x0), px(y0)), size(px(w), px(1.0))),
                palette.border_faint,
            ));

            if duration_sec <= 0.0 {
                return;
            }

            let Some(geom) = compute_overview_track_geometry(x0, w, viewport) else {
                return;
            };
            let dur = duration_sec.max(1e-6);
            let track_x0 = geom.track_x0;
            let track_w = geom.track_w;
            let ph_x = track_x0 + ((playhead_sec / dur).clamp(0.0, 1.0) as f32) * track_w;
            let ph_geom = compute_overview_playhead_bounds(y0, h, geom, ph_x);
            let thumb_h = ph_geom.thumb_h;
            let thumb_y = ph_geom.thumb_y;
            let mid_y = ph_geom.mid_y;

            window.paint_quad(
                fill(
                    Bounds::new(
                        point(px(track_x0), px(mid_y - 1.0)),
                        size(px(track_w), px(2.0)),
                    ),
                    palette.overview_rail,
                )
                .corner_radii(Corners::all(px(1.0))),
            );

            let track = (track_x0, track_w);
            if let Some(m) = &media {
                let (seg_h, seg_col) = if geom.is_zoomed {
                    (3.5_f32, palette.overview_segment_zoomed)
                } else {
                    (5.0_f32, palette.overview_segment)
                };
                for (sx, sw) in kept_segment_spans(m, &kept_segments, dur, track) {
                    paint_track_bar(window, sx, sw, mid_y, seg_h, seg_col);
                }
            }

            for &pin_sec in &pins_sec {
                paint_pin_dot(
                    window,
                    &palette,
                    track_x(pin_sec, dur, track),
                    track,
                    mid_y,
                    5.0,
                    1.0,
                );
            }

            let thumb_hot = hovered_part.is_some() || dragging_part.is_some();
            let left_hot = hovered_part == Some(ScrollbarPart::LeftEdge)
                || dragging_part == Some(ScrollbarPart::LeftEdge);
            let right_hot = hovered_part == Some(ScrollbarPart::RightEdge)
                || dragging_part == Some(ScrollbarPart::RightEdge);

            if geom.is_zoomed || thumb_hot {
                let thumb_r = Corners::all(px(thumb_h * 0.5));
                let thumb_bounds = Bounds::new(
                    point(px(geom.thumb_x), px(thumb_y)),
                    size(px(geom.thumb_w), px(thumb_h)),
                );

                let (thumb_bg, thumb_border, grip_idle) = if geom.is_zoomed {
                    (
                        if thumb_hot {
                            palette.overview_lens_hot
                        } else {
                            palette.overview_lens_bg
                        },
                        if thumb_hot {
                            palette.overview_lens_border_hot
                        } else {
                            palette.overview_lens_border
                        },
                        palette.overview_grip_idle,
                    )
                } else {
                    (
                        palette.overview_lens_fit_hover_bg,
                        palette.overview_lens_fit_hover_border,
                        palette.overview_grip_fit_hover,
                    )
                };

                if geom.is_zoomed {
                    window.paint_quad(
                        fill(thumb_bounds, palette.overview_lens_backing).corner_radii(thumb_r),
                    );
                }

                window.paint_quad(quad(
                    thumb_bounds,
                    thumb_r,
                    thumb_bg,
                    Edges::all(px(1.0)),
                    thumb_border,
                    BorderStyle::Solid,
                ));

                if geom.thumb_w >= 20.0 {
                    let grip_w = 2.0_f32;
                    let grip_h = 7.0_f32.min((thumb_h - 4.0).max(4.0));
                    let grip_y = thumb_y + (thumb_h - grip_h) * 0.5;
                    let grip_r = Corners::all(px(1.0));
                    let left_gx = geom.thumb_x + 4.5;
                    let right_gx = geom.thumb_x + geom.thumb_w - 4.5 - grip_w;
                    for (gx, hot) in [(left_gx, left_hot), (right_gx, right_hot)] {
                        if !should_draw_overview_grip(gx, grip_w, ph_geom.stem_cx, hot) {
                            continue;
                        }
                        window.paint_quad(
                            fill(
                                Bounds::new(
                                    point(px(gx - 1.0), px(grip_y - 1.0)),
                                    size(px(grip_w + 2.0), px(grip_h + 2.0)),
                                ),
                                palette.marker_outline,
                            )
                            .corner_radii(Corners::all(px(2.0))),
                        );
                        window.paint_quad(
                            fill(
                                Bounds::new(
                                    point(px(gx), px(grip_y)),
                                    size(px(grip_w), px(grip_h)),
                                ),
                                if hot {
                                    palette.accent_strong
                                } else {
                                    grip_idle
                                },
                            )
                            .corner_radii(grip_r),
                        );
                    }
                }
            }

            let stem_cx = ph_geom.stem_cx;
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(px(stem_cx - 1.75), px(ph_geom.halo_top)),
                        size(px(3.5), px(ph_geom.halo_h)),
                    ),
                    palette.marker_outline,
                )
                .corner_radii(Corners::all(px(1.75))),
            );
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(px(stem_cx - 0.75), px(ph_geom.stem_top)),
                        size(px(1.5), px(ph_geom.stem_h)),
                    ),
                    palette.accent_strong,
                )
                .corner_radii(Corners::all(px(0.75))),
            );
        },
    )
    .size_full()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use shear_domain::{
        FrameIndex, GopKind, MediaIndex, Pts, RawFrameInput, RequestedRange, StreamIndex,
        StreamInfo, StreamKind, Timebase,
    };

    fn synthetic_indexed_media(frame_count: usize, fps: i32) -> Arc<IndexedMedia> {
        let tb = Timebase::new(1, fps).expect("valid tb");
        let frames: Vec<RawFrameInput> = (0..frame_count)
            .map(|i| {
                let is_kf = i % (fps as usize) == 0;
                RawFrameInput {
                    pts_ticks: i as i64,
                    duration_ticks: 1,
                    is_keyframe: is_kf,
                    gop_kind: if is_kf {
                        GopKind::ClosedRandomAccess
                    } else {
                        GopKind::Unknown
                    },
                }
            })
            .collect();
        let streams = vec![StreamInfo {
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
        }];
        let index = MediaIndex::from_raw(
            StreamIndex(0),
            tb,
            Pts::new(0, tb),
            Pts::new(frame_count as i64, tb),
            streams,
            frames,
        )
        .expect("index");
        Arc::new(IndexedMedia {
            path: PathBuf::from("synthetic.mp4"),
            index,
            video_width: 1920,
            video_height: 1080,
            rotation_deg: 0,
            is_hdr: false,
            is_full_scan: true,
            cover_art: None,
        })
    }

    #[test]
    fn overview_track_geometry_applies_8px_inset_and_fit_state() {
        let vp_fit = TimelineViewport::default();
        let g = compute_overview_track_geometry(100.0, 800.0, vp_fit).expect("valid");
        assert_eq!(g.track_x0, 108.0);
        assert_eq!(g.track_w, 784.0);
        assert_eq!(g.thumb_x, 108.0);
        assert_eq!(g.thumb_w, 784.0);
        assert!(!g.is_zoomed);

        let vp_zoom = TimelineViewport {
            zoom: 4.0,
            scroll_norm: 0.25,
        };
        let gz = compute_overview_track_geometry(100.0, 800.0, vp_zoom).expect("valid");
        assert!(gz.is_zoomed);
        assert!((gz.thumb_w - 196.0).abs() < 0.01);
        assert!((gz.thumb_x - (108.0 + 196.0)).abs() < 0.01);
    }

    #[test]
    fn waveform_db_shaping_scales_perceptually_and_zeroes_silence() {
        assert_eq!(shape_waveform_db(f32::NAN), 0.0);
        assert_eq!(shape_waveform_db(0.0), 0.0);
        assert_eq!(shape_waveform_db(1e-4), 0.0);
        assert_eq!(shape_waveform_db(0.0009), 0.0);
        assert!((shape_waveform_db(1.0) - 1.0).abs() < 1e-6);
        assert!((shape_waveform_db(-1.0) - 1.0).abs() < 1e-6);
        let neg12 = shape_waveform_db(0.25);
        assert!(
            (0.38..=0.58).contains(&neg12),
            "-12 dBFS should leave clear dynamic headroom -> {neg12}"
        );
        let neg6 = shape_waveform_db(0.5);
        assert!(neg6 > 0.62 && neg6 < 0.78, "-6 dBFS -> {neg6}");
        let neg2 = shape_waveform_db(0.8);
        assert!(neg2 > 0.82 && neg2 < 0.94, "-2 dBFS -> {neg2}");
        let neg20 = shape_waveform_db(0.1);
        assert!(neg20 > 0.25 && neg20 < 0.40, "-20 dBFS -> {neg20}");
        assert!(neg20 < neg12 && neg12 < neg6 && neg6 < neg2 && neg2 < shape_waveform_db(1.0));
    }

    #[test]
    fn ruler_playhead_clamps_symmetrically_at_both_edges() {
        let left = clamp_ruler_playhead_cx(100.0, 800.0, 0.0);
        let right = clamp_ruler_playhead_cx(100.0, 800.0, 1.0);
        assert!((left - 106.5).abs() < 1e-4);
        assert!((right - 893.5).abs() < 1e-4);
        let mid = clamp_ruler_playhead_cx(100.0, 800.0, 0.5);
        assert!((mid - 500.0).abs() < 1e-4);
    }

    #[test]
    fn clip_chip_moves_clear_of_overlapping_playhead() {
        let media = synthetic_indexed_media(300, 30);
        let seg = RequestedRange::new(FrameIndex(60), FrameIndex(240)).unwrap();
        let safe = SafeCutRange {
            requested: seg,
            effective_start: seg.start(),
            effective_end: seg.end(),
            warnings: Vec::new(),
        };
        let theme = Theme::dark();
        let data = TimelineRenderData {
            duration_sec: 10.0,
            playhead_sec: 2.2,
            hover_sec: None,
            viewport: TimelineViewport::default(),
            filmstrip: FilmstripLayout {
                lod: 0,
                base_tiles: 0,
                total_tiles: 0,
                first_tile: 0,
                last_tile_excl: 0,
                tile_width_px: 0.0,
            },
            kept_segments: vec![safe],
            active_segment: 0,
            hovered_hit: TrimmerHit::Outside,
            active_drag_hit: None,
            active_snap: None,
            width_px: 1000.0,
            pins_sec: Vec::new(),
            media: Some(media),
            waveform_bars: Arc::new(Vec::new()),
            visible_tiles: Vec::new(),
            palette: TimelinePalette::from_theme(&theme),
            show_keyframe_shift: true,
        };

        let clear = compute_clip_chips(&data, None);
        assert_eq!(clear.len(), 1);
        assert!((clear[0].left_px - 214.0).abs() < 0.5);

        let shifted = compute_clip_chips(&data, Some(230.0));
        assert_eq!(shifted.len(), 1);
        assert!(
            shifted[0].left_px >= 237.0 - 0.1,
            "chip should shift right of playhead 230px, got {}",
            shifted[0].left_px
        );

        let far = compute_clip_chips(&data, Some(600.0));
        assert_eq!(far.len(), 1);
        assert!((far[0].left_px - 214.0).abs() < 0.5);
    }

    #[test]
    fn ruler_label_suppression_removes_colliding_labels_only() {
        let labels = vec![
            (10.0, "00:00".to_owned()),
            (160.0, "00:02".to_owned()),
            (320.0, "00:04".to_owned()),
        ];
        let kept = filter_unoccluded_labels(labels, &[(140.0, 240.0)]);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].1, "00:00");
        assert_eq!(kept[1].1, "00:04");

        let lane_w = 1250.0_f32;
        let anchor_x = (4.8 / 12.0) * lane_w;
        let hud_text = "In 00:04.800 · 5.5s";
        let est_w = hud_text.chars().count() as f32 * 6.8 + 20.0;
        let left_x = anchor_x - est_w * 0.5;
        let hud_occ = (left_x - 22.0, left_x + est_w + 22.0);
        let ruler_labels: Vec<(f32, String)> = (0..=11)
            .map(|s| ((s as f32 / 12.0) * lane_w, format!("00:{s:02}")))
            .collect();
        let visible: Vec<String> = filter_unoccluded_labels(ruler_labels, &[hud_occ])
            .into_iter()
            .map(|(_, l)| l)
            .collect();
        assert!(!visible.contains(&"00:04".to_owned()));
        assert!(!visible.contains(&"00:05".to_owned()));
        assert!(visible.contains(&"00:03".to_owned()));
        assert!(visible.contains(&"00:06".to_owned()));
    }

    #[test]
    fn offscreen_playhead_pill_triggers_only_when_zoomed_and_outside_window() {
        assert_eq!(
            compute_offscreen_playhead_pill(10.0, 0.0, 0.0, 1.0, 800.0),
            None
        );
        assert_eq!(
            compute_offscreen_playhead_pill(10.0, 5.0, 0.4, 0.7, 800.0),
            None
        );
        let left = compute_offscreen_playhead_pill(10.0, 2.5, 0.4, 0.7, 800.0).expect("left");
        assert_eq!(left.side, OffscreenSide::Left);
        assert_eq!(left.text, "← 00:02.5");
        let right = compute_offscreen_playhead_pill(10.0, 8.5, 0.4, 0.7, 800.0).expect("right");
        assert_eq!(right.side, OffscreenSide::Right);
        assert_eq!(right.text, "00:08.5 →");
    }

    #[test]
    fn clip_chip_label_falls_back_to_compact_index_on_narrow_clips() {
        assert_eq!(
            select_clip_chip(2, true, 1.4, 14.0, 140.0, (10.0, 144.0), None).map(|c| c.text),
            Some("Clip 3 · 1.4s".to_owned())
        );
        assert_eq!(
            select_clip_chip(2, true, 1.4, 14.0, 84.0, (10.0, 88.0), None).map(|c| c.text),
            Some("Clip 3".to_owned())
        );
        assert_eq!(
            select_clip_chip(2, true, 1.4, 14.0, 48.0, (10.0, 52.0), None)
                .map(|c| (c.text, c.compact)),
            Some(("#3".to_owned(), false))
        );
        assert_eq!(
            select_clip_chip(2, true, 1.4, 14.0, 34.0, (14.0, 34.0), None)
                .map(|c| (c.text, c.compact)),
            Some(("3".to_owned(), true))
        );
        assert_eq!(
            select_clip_chip(2, true, 1.4, 14.0, 26.0, (14.0, 26.0), None),
            None
        );
        assert_eq!(
            select_clip_chip(0, false, 6.6, 14.0, 120.0, (14.0, 120.0), None).map(|c| c.text),
            Some("6.6s".to_owned())
        );
        assert_eq!(
            select_clip_chip(0, false, 6.6, 14.0, 62.0, (14.0, 62.0), None).map(|c| c.text),
            Some("6.6s".to_owned())
        );
        assert_eq!(
            select_clip_chip(0, false, 6.6, 14.0, 48.0, (14.0, 48.0), None),
            None
        );
    }

    #[test]
    fn narrow_145px_clip_at_65pct_playhead_never_collides_with_needle() {
        let media = synthetic_indexed_media(360, 30);
        let seg1 = RequestedRange::new(FrameIndex(15), FrameIndex(60)).unwrap();
        let seg2 = RequestedRange::new(FrameIndex(120), FrameIndex(207)).unwrap();
        let make_safe = |r: RequestedRange| SafeCutRange {
            requested: r,
            effective_start: r.start(),
            effective_end: r.end(),
            warnings: Vec::new(),
        };
        let theme = Theme::dark();
        let lane_w = 600.0_f32;
        let clip_l = (4.0 / 12.0) as f32 * lane_w;
        let clip_r = (6.9 / 12.0) as f32 * lane_w;
        let ph_x = clip_l + (clip_r - clip_l) * 0.65;
        let ph_sec = (ph_x / lane_w) as f64 * 12.0;

        let data = TimelineRenderData {
            duration_sec: 12.0,
            playhead_sec: ph_sec,
            hover_sec: None,
            viewport: TimelineViewport::default(),
            filmstrip: FilmstripLayout {
                lod: 0,
                base_tiles: 0,
                total_tiles: 0,
                first_tile: 0,
                last_tile_excl: 0,
                tile_width_px: 0.0,
            },
            kept_segments: vec![make_safe(seg1), make_safe(seg2)],
            active_segment: 1,
            hovered_hit: TrimmerHit::Outside,
            active_drag_hit: None,
            active_snap: None,
            width_px: lane_w,
            pins_sec: Vec::new(),
            media: Some(media),
            waveform_bars: Arc::new(Vec::new()),
            visible_tiles: Vec::new(),
            palette: TimelinePalette::from_theme(&theme),
            show_keyframe_shift: true,
        };

        let chips = compute_clip_chips(&data, Some(ph_x));
        let clip2 = chips
            .iter()
            .find(|c| c.is_active)
            .expect("short label 'Clip 2' should fit cleanly left of playhead");
        assert_eq!(clip2.text, "Clip 2");
        let chip_w = estimate_clip_chip_width(&clip2.text);
        let chip_span = (clip2.left_px, clip2.left_px + chip_w);
        assert!(
            !intervals_overlap(chip_span, (ph_x - 5.0, ph_x + 5.0)),
            "chip [{:.1}, {:.1}] must never collide with playhead band [{:.1}, {:.1}]",
            chip_span.0,
            chip_span.1,
            ph_x - 5.0,
            ph_x + 5.0
        );
        assert!(chip_span.0 >= clip_l + 14.0 - 0.1);
        assert!(chip_span.1 <= ph_x - 5.0);

        let omitted = select_clip_chip(1, true, 1.0, 214.0, 268.0, (209.0, 273.0), Some(241.0));
        assert_eq!(omitted, None);
    }

    #[test]
    fn narrow_half_second_third_clip_renders_compact_index_at_1280_and_960() {
        let media = synthetic_indexed_media(360, 30);
        let seg1 = RequestedRange::new(FrameIndex(60), FrameIndex(150)).unwrap();
        let seg2 = RequestedRange::new(FrameIndex(180), FrameIndex(240)).unwrap();
        let seg3 = RequestedRange::new(FrameIndex(315), FrameIndex(330)).unwrap();
        let make_safe = |r: RequestedRange| SafeCutRange {
            requested: r,
            effective_start: r.start(),
            effective_end: r.end(),
            warnings: Vec::new(),
        };
        let theme = Theme::dark();

        for (lane_w, active_seg) in [
            (1252.0_f32, 0),
            (1200.0_f32, 2),
            (932.0_f32, 0),
            (912.0_f32, 2),
        ] {
            let clip3_l = (10.5 / 12.0) as f32 * lane_w;
            let clip3_r = (11.0 / 12.0) as f32 * lane_w;
            let clip3_w = clip3_r - clip3_l;
            let handle_w = adaptive_handle_width(clip3_w, active_seg == 2);
            let ph_sec = 7.0;
            let ph_x = (ph_sec / 12.0) as f32 * lane_w;

            let data = TimelineRenderData {
                duration_sec: 12.0,
                playhead_sec: ph_sec,
                hover_sec: None,
                viewport: TimelineViewport::default(),
                filmstrip: FilmstripLayout {
                    lod: 0,
                    base_tiles: 0,
                    total_tiles: 0,
                    first_tile: 0,
                    last_tile_excl: 0,
                    tile_width_px: 0.0,
                },
                kept_segments: vec![make_safe(seg1), make_safe(seg2), make_safe(seg3)],
                active_segment: active_seg,
                hovered_hit: TrimmerHit::Outside,
                active_drag_hit: None,
                active_snap: None,
                width_px: lane_w,
                pins_sec: Vec::new(),
                media: Some(Arc::clone(&media)),
                waveform_bars: Arc::new(Vec::new()),
                visible_tiles: Vec::new(),
                palette: TimelinePalette::from_theme(&theme),
                show_keyframe_shift: true,
            };

            let chips = compute_clip_chips(&data, Some(ph_x));
            assert_eq!(
                chips.len(),
                3,
                "all 3 clips must be labeled at lane width {lane_w}px"
            );
            let chip3 = &chips[2];
            assert!(
                matches!(chip3.text.as_str(), "#3" | "3"),
                "Clip 3 at {lane_w}px should display '#3' or '3', got {:?}",
                chip3.text
            );
            assert!(chip3.compact);
            let chip_w = estimate_compact_clip_chip_width(&chip3.text);
            assert!(
                chip3.left_px >= clip3_l + handle_w + 0.5,
                "Clip 3 chip left {:.1} must clear left handle {:.1} at {lane_w}px",
                chip3.left_px,
                clip3_l + handle_w
            );
            assert!(
                chip3.left_px + chip_w <= clip3_r - handle_w - 0.5,
                "Clip 3 chip right {:.1} must clear right handle {:.1} at {lane_w}px",
                chip3.left_px + chip_w,
                clip3_r - handle_w
            );

            let mid_x = 0.5 * (clip3_l + clip3_r);
            let collided = compute_clip_chips(&data, Some(mid_x));
            assert_eq!(
                collided.len(),
                2,
                "Clip 3 chip must yield when playhead needle crosses its center at {lane_w}px"
            );
        }
    }

    #[test]
    fn clip_chip_formats_minute_scale_duration_with_shared_compact_formatter() {
        let media = synthetic_indexed_media(120, 1);
        let seg1 = RequestedRange::new(FrameIndex(15), FrameIndex(90)).unwrap();
        let seg2 = RequestedRange::new(FrameIndex(90), FrameIndex(120)).unwrap();
        let safe1 = SafeCutRange {
            requested: seg1,
            effective_start: seg1.start(),
            effective_end: seg1.end(),
            warnings: Vec::new(),
        };
        let safe2 = SafeCutRange {
            requested: seg2,
            effective_start: seg2.start(),
            effective_end: seg2.end(),
            warnings: Vec::new(),
        };
        let theme = Theme::dark();
        let mut data = TimelineRenderData {
            duration_sec: 120.0,
            playhead_sec: 0.0,
            hover_sec: None,
            viewport: TimelineViewport::default(),
            filmstrip: FilmstripLayout {
                lod: 0,
                base_tiles: 0,
                total_tiles: 0,
                first_tile: 0,
                last_tile_excl: 0,
                tile_width_px: 0.0,
            },
            kept_segments: vec![safe1.clone()],
            active_segment: 0,
            hovered_hit: TrimmerHit::Outside,
            active_drag_hit: None,
            active_snap: None,
            width_px: 1000.0,
            pins_sec: Vec::new(),
            media: Some(media),
            waveform_bars: Arc::new(Vec::new()),
            visible_tiles: Vec::new(),
            palette: TimelinePalette::from_theme(&theme),
            show_keyframe_shift: true,
        };

        let single = compute_clip_chips(&data, None);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].text, "1m 15s");

        data.kept_segments = vec![safe1, safe2];
        let multi = compute_clip_chips(&data, None);
        assert_eq!(multi.len(), 2);
        assert_eq!(multi[0].text, "Clip 1 · 1m 15s");
        assert_eq!(multi[1].text, "Clip 2 · 30.0s");
    }

    #[test]
    fn waveform_regions_partition_kept_and_discarded_without_gaps_or_overlap() {
        let regions =
            partition_waveform_regions(100.0, 500.0, &[(150.0, 260.0), (380.0, 520.0)], true);
        assert_eq!(
            regions,
            vec![
                (100.0, 150.0, false),
                (150.0, 260.0, true),
                (260.0, 380.0, false),
                (380.0, 520.0, true),
                (520.0, 600.0, false),
            ]
        );
        assert_eq!(
            partition_waveform_regions(0.0, 400.0, &[], false),
            vec![(0.0, 400.0, true)]
        );
    }

    #[test]
    fn adaptive_handle_widths_slim_gracefully_on_tight_clips() {
        assert_eq!(adaptive_handle_width(120.0, true), 10.0);
        assert_eq!(adaptive_handle_width(120.0, false), 8.0);
        assert_eq!(adaptive_handle_width(24.0, true), 6.0);
        assert_eq!(adaptive_handle_width(24.0, false), 5.0);
        assert_eq!(adaptive_handle_width(8.0, true), 4.0);
    }

    #[test]
    fn ruler_keyframe_ticks_empty_and_degenerate_inputs_produce_no_geometry() {
        assert!(
            compute_ruler_keyframe_tick_rects(&[], 20.0, 0.0, 1.0, (0.0, 0.0), (800.0, 32.0))
                .is_empty()
        );
        let sample = [RulerKeyframeTick {
            time_sec: 2.0,
            is_open_gop: false,
        }];
        assert!(
            compute_ruler_keyframe_tick_rects(&sample, 0.0, 0.0, 1.0, (0.0, 0.0), (800.0, 32.0))
                .is_empty()
        );
        assert!(
            compute_ruler_keyframe_tick_rects(&sample, -5.0, 0.0, 1.0, (0.0, 0.0), (800.0, 32.0))
                .is_empty()
        );
        assert!(
            compute_ruler_keyframe_tick_rects(&sample, 20.0, 0.0, 0.0, (0.0, 0.0), (800.0, 32.0))
                .is_empty()
        );
        assert!(
            compute_ruler_keyframe_tick_rects(&sample, 20.0, 0.0, 1.0, (0.0, 0.0), (0.0, 32.0))
                .is_empty()
        );
    }

    #[test]
    fn ruler_keyframe_ticks_map_idr_and_open_gop_to_exact_pixel_geometry() {
        let ticks = [
            RulerKeyframeTick {
                time_sec: 5.0,
                is_open_gop: false,
            },
            RulerKeyframeTick {
                time_sec: 10.0,
                is_open_gop: false,
            },
            RulerKeyframeTick {
                time_sec: 12.5,
                is_open_gop: true,
            },
            RulerKeyframeTick {
                time_sec: 15.0,
                is_open_gop: false,
            },
        ];

        let rects =
            compute_ruler_keyframe_tick_rects(&ticks, 20.0, 0.25, 0.5, (40.0, 12.0), (800.0, 32.0));
        assert_eq!(
            rects,
            vec![
                RulerKeyframeTickGeom {
                    x: 40.0,
                    y: 39.5,
                    width: 1.0,
                    height: 4.5,
                    is_open_gop: false,
                },
                RulerKeyframeTickGeom {
                    x: 440.0,
                    y: 39.5,
                    width: 1.0,
                    height: 4.5,
                    is_open_gop: false,
                },
                RulerKeyframeTickGeom {
                    x: 640.0,
                    y: 39.0,
                    width: 1.5,
                    height: 5.0,
                    is_open_gop: true,
                },
                RulerKeyframeTickGeom {
                    x: 840.0,
                    y: 39.5,
                    width: 1.0,
                    height: 4.5,
                    is_open_gop: false,
                },
            ]
        );
    }

    #[test]
    fn ruler_keyframe_ticks_cull_offscreen_and_non_finite_positions() {
        let ticks = [
            RulerKeyframeTick {
                time_sec: -2.0,
                is_open_gop: false,
            },
            RulerKeyframeTick {
                time_sec: 4.9,
                is_open_gop: false,
            },
            RulerKeyframeTick {
                time_sec: 4.96,
                is_open_gop: false,
            },
            RulerKeyframeTick {
                time_sec: f64::NAN,
                is_open_gop: true,
            },
            RulerKeyframeTick {
                time_sec: f64::INFINITY,
                is_open_gop: false,
            },
            RulerKeyframeTick {
                time_sec: 10.0,
                is_open_gop: true,
            },
            RulerKeyframeTick {
                time_sec: 15.04,
                is_open_gop: false,
            },
            RulerKeyframeTick {
                time_sec: 15.1,
                is_open_gop: false,
            },
            RulerKeyframeTick {
                time_sec: 25.0,
                is_open_gop: true,
            },
        ];

        let rects =
            compute_ruler_keyframe_tick_rects(&ticks, 20.0, 0.25, 0.5, (0.0, 0.0), (1000.0, 32.0));
        assert_eq!(rects.len(), 3);
        assert!((rects[0].x - (-4.0)).abs() < 1e-3);
        assert!(!rects[0].is_open_gop);
        assert!((rects[1].x - 500.0).abs() < 1e-3);
        assert!(rects[1].is_open_gop);
        assert!((rects[2].x - 1004.0).abs() < 1e-3);
        assert!(!rects[2].is_open_gop);
    }

    #[test]
    fn timeline_palette_initializes_distinct_keyframe_tick_tokens() {
        let theme = Theme::dark();
        let pal = TimelinePalette::from_theme(&theme);
        assert!(pal.ruler_keyframe_idr.a > 0.0);
        assert!(pal.ruler_keyframe_open_gop.a > 0.0);
        assert_ne!(pal.ruler_keyframe_idr, pal.ruler_keyframe_open_gop);
    }

    #[test]
    fn overrun_tags_appear_on_wide_lossless_hatches_and_suppress_when_narrow_or_reencode() {
        let media = synthetic_indexed_media(360, 30);
        // Requested 4.0s..10.6s, effective 4.0s..11.0s => +0.4s tail overrun (same as trim.png).
        let seg = RequestedRange::new(FrameIndex(120), FrameIndex(318)).unwrap();
        let safe = SafeCutRange {
            requested: seg,
            effective_start: FrameIndex(120),
            effective_end: FrameIndex(330),
            warnings: Vec::new(),
        };
        let theme = Theme::dark();
        let mut data = TimelineRenderData {
            duration_sec: 12.0,
            playhead_sec: 8.3,
            hover_sec: None,
            viewport: TimelineViewport::default(),
            filmstrip: FilmstripLayout {
                lod: 0,
                base_tiles: 0,
                total_tiles: 0,
                first_tile: 0,
                last_tile_excl: 0,
                tile_width_px: 0.0,
            },
            kept_segments: vec![safe],
            active_segment: 0,
            hovered_hit: TrimmerHit::Outside,
            active_drag_hit: None,
            active_snap: None,
            width_px: 1252.0,
            pins_sec: Vec::new(),
            media: Some(media),
            waveform_bars: Arc::new(Vec::new()),
            visible_tiles: Vec::new(),
            palette: TimelinePalette::from_theme(&theme),
            show_keyframe_shift: true,
        };

        let ph_x = (8.3 / 12.0) as f32 * 1252.0;
        let chips = compute_clip_chips(&data, Some(ph_x));
        let tags = compute_overrun_tags(&data, Some(ph_x), &chips);
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].text, "+0.4s");
        let hatch_l = (10.6 / 12.0) as f32 * 1252.0;
        let hatch_r = (11.0 / 12.0) as f32 * 1252.0;
        assert!(tags[0].left_px >= hatch_l && tags[0].left_px < hatch_r);

        // Re-encode mode hides overrun tags.
        data.show_keyframe_shift = false;
        assert!(compute_overrun_tags(&data, Some(ph_x), &chips).is_empty());

        data.show_keyframe_shift = true;
        data.width_px = 932.0;
        let compact_hatch_l = (10.6 / 12.0) as f32 * 932.0;
        let compact_hatch_r = (11.0 / 12.0) as f32 * 932.0;
        let compact_ph_x = (8.3 / 12.0) as f32 * 932.0;
        let compact_chips = compute_clip_chips(&data, Some(compact_ph_x));
        let compact_tags = compute_overrun_tags(&data, Some(compact_ph_x), &compact_chips);
        assert_eq!(compact_tags.len(), 1);
        assert_eq!(compact_tags[0].text, "+0.4s");
        assert!(compact_tags[0].compact);
        let compact_tag_w = estimate_overrun_tag_width("+0.4s", true);
        assert!(
            (compact_tags[0].left_px - (compact_hatch_r + 4.0)).abs() < 1e-3,
            "expected outside right placement at {}, got {}",
            compact_hatch_r + 4.0,
            compact_tags[0].left_px
        );
        assert!(compact_tags[0].left_px > compact_hatch_r);
        assert!(compact_tags[0].left_px > compact_hatch_l);
        assert!(compact_tags[0].left_px + compact_tag_w <= 932.0 - 4.0);

        // Outside tail tag yields cleanly when the playhead overlaps its outside slot.
        let outside_mid = compact_tags[0].left_px + compact_tag_w * 0.5;
        let outside_chips = compute_clip_chips(&data, Some(outside_mid));
        assert!(compute_overrun_tags(&data, Some(outside_mid), &outside_chips).is_empty());

        // Narrow pre-roll hatch (~31px at 960px) places compact tag cleanly outside to the left of the hatch.
        let preroll_tag = try_place_overrun_tag(200.0, 231.0, false, 932.0, 0.4, Some(400.0), &[])
            .expect("narrow preroll places outside left");
        assert!(preroll_tag.compact);
        assert!((preroll_tag.left_px - (200.0 - compact_tag_w - 4.0)).abs() < 1e-3);
        assert!(preroll_tag.left_px + compact_tag_w < 200.0);

        // Genuinely narrow hatch (< 20px) suppresses cleanly.
        data.width_px = 540.0;
        let narrow_chips = compute_clip_chips(&data, None);
        assert!(compute_overrun_tags(&data, None, &narrow_chips).is_empty());

        // Pre-roll + tail both emit tags when wide enough, and playhead collision yields cleanly.
        data.width_px = 1252.0;
        data.kept_segments[0].effective_start = FrameIndex(90); // +1.0s pre-roll
        let both_chips = compute_clip_chips(&data, Some(ph_x));
        let both = compute_overrun_tags(&data, Some(ph_x), &both_chips);
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].text, "+1.0s");
        assert_eq!(both[1].text, "+0.4s");

        // Playhead centered on tight 41.7px tail hatch suppresses that tag cleanly.
        let tail_mid = 0.5 * (hatch_l + hatch_r);
        let tail_chips = compute_clip_chips(&data, Some(tail_mid));
        let collided = compute_overrun_tags(&data, Some(tail_mid), &tail_chips);
        assert_eq!(collided.len(), 1);
        assert_eq!(collided[0].text, "+1.0s");
    }

    #[test]
    fn overview_playhead_stays_strictly_inside_scrollbar_thumb_bounds() {
        let unzoomed_geom = OverviewTrackGeometry {
            track_x0: 14.0,
            track_w: 1224.0,
            thumb_x: 14.0,
            thumb_w: 1224.0,
            is_zoomed: false,
        };
        let zoomed_geom = OverviewTrackGeometry {
            track_x0: 14.0,
            track_w: 1224.0,
            thumb_x: 680.0,
            thumb_w: 360.0,
            is_zoomed: true,
        };

        // Unzoomed: sleek 8px stem / 10px halo centered on the overview track.
        let unzoomed =
            compute_overview_playhead_bounds(0.0, OVERVIEW_SCROLLBAR_HEIGHT, unzoomed_geom, 400.0);
        assert_eq!(unzoomed.stem_h, 8.0);
        assert_eq!(unzoomed.halo_h, 10.0);
        assert_eq!(unzoomed.stem_cx, 400.0);

        // Zoomed vertical bounds stay strictly inside thumb_y + 2..thumb_bottom - 2 across heights.
        for (y0, h) in [
            (0.0_f32, OVERVIEW_SCROLLBAR_HEIGHT),
            (100.0_f32, OVERVIEW_SCROLLBAR_HEIGHT),
            (0.0_f32, 36.0_f32),
            (0.0_f32, 14.0_f32),
        ] {
            let g = compute_overview_playhead_bounds(y0, h, zoomed_geom, 800.0);
            let thumb_bottom = g.thumb_y + g.thumb_h;
            if (g.thumb_h - 16.0).abs() < 1e-4 {
                assert_eq!(g.stem_h, 10.0);
                assert_eq!(g.halo_h, 12.0);
            }
            assert!(
                g.stem_top >= g.thumb_y + 2.0 - 1e-4,
                "stem_top {} escaped thumb interior top {} for h={h}",
                g.stem_top,
                g.thumb_y + 2.0
            );
            assert!(
                g.stem_top + g.stem_h <= thumb_bottom - 2.0 + 1e-4,
                "stem_bottom {} escaped thumb interior bottom {} for h={h}",
                g.stem_top + g.stem_h,
                thumb_bottom - 2.0
            );
            assert!(
                g.halo_top >= g.thumb_y + 2.0 - 1e-4,
                "halo_top {} escaped thumb interior top {} for h={h}",
                g.halo_top,
                g.thumb_y + 2.0
            );
            assert!(
                g.halo_top + g.halo_h <= thumb_bottom - 2.0 + 1e-4,
                "halo_bottom {} escaped thumb interior bottom {} for h={h}",
                g.halo_top + g.halo_h,
                thumb_bottom - 2.0
            );
            assert!(g.stem_h >= 2.0);
        }

        // Playhead stays at its exact true timestamp (zero horizontal distortion), while colliding grips yield.
        let left_gx = zoomed_geom.thumb_x + 4.5;
        let right_gx = zoomed_geom.thumb_x + zoomed_geom.thumb_w - 6.5;

        let near_left =
            compute_overview_playhead_bounds(0.0, OVERVIEW_SCROLLBAR_HEIGHT, zoomed_geom, 681.0);
        assert_eq!(near_left.stem_cx, 681.0);
        assert!(!should_draw_overview_grip(
            left_gx,
            2.0,
            near_left.stem_cx,
            false
        ));
        assert!(should_draw_overview_grip(
            left_gx,
            2.0,
            near_left.stem_cx,
            true
        ));
        assert!(should_draw_overview_grip(
            right_gx,
            2.0,
            near_left.stem_cx,
            false
        ));

        let near_right =
            compute_overview_playhead_bounds(0.0, OVERVIEW_SCROLLBAR_HEIGHT, zoomed_geom, 1039.0);
        assert_eq!(near_right.stem_cx, 1039.0);
        assert!(!should_draw_overview_grip(
            right_gx,
            2.0,
            near_right.stem_cx,
            false
        ));
        assert!(should_draw_overview_grip(
            right_gx,
            2.0,
            near_right.stem_cx,
            true
        ));
        assert!(should_draw_overview_grip(
            left_gx,
            2.0,
            near_right.stem_cx,
            false
        ));

        let narrow_geom = OverviewTrackGeometry {
            track_x0: 14.0,
            track_w: 1224.0,
            thumb_x: 500.0,
            thumb_w: 24.0,
            is_zoomed: true,
        };
        let narrow_left =
            compute_overview_playhead_bounds(0.0, OVERVIEW_SCROLLBAR_HEIGHT, narrow_geom, 502.0);
        assert_eq!(narrow_left.stem_cx, 502.0);

        let interior =
            compute_overview_playhead_bounds(0.0, OVERVIEW_SCROLLBAR_HEIGHT, zoomed_geom, 850.0);
        assert_eq!(interior.stem_cx, 850.0);
        assert!(should_draw_overview_grip(
            left_gx,
            2.0,
            interior.stem_cx,
            false
        ));
        assert!(should_draw_overview_grip(
            right_gx,
            2.0,
            interior.stem_cx,
            false
        ));

        // Playhead outside the zoomed thumb stays at its true overview position.
        let outside_left =
            compute_overview_playhead_bounds(0.0, OVERVIEW_SCROLLBAR_HEIGHT, zoomed_geom, 200.0);
        assert_eq!(outside_left.stem_cx, 200.0);
        let outside_right =
            compute_overview_playhead_bounds(0.0, OVERVIEW_SCROLLBAR_HEIGHT, zoomed_geom, 1180.0);
        assert_eq!(outside_right.stem_cx, 1180.0);
    }

    #[test]
    fn ruler_major_labels_cutoff_prevents_right_edge_clipping_when_zoomed_or_long_duration() {
        for (dur, vis_start, vis_end, w) in [
            (12.0_f64, 0.4_f64, 0.5_f64, 932.0_f32),
            (12.0, 0.4, 0.5, 1252.0),
            (7200.0, 0.0, 1.0, 932.0),
            (7200.0, 0.5, 0.5005, 932.0),
            (7200.0, 0.5, 0.5005, 1252.0),
            (360_000.0, 0.0, 1.0, 932.0),
            (360_000.0, 0.9999, 1.0, 932.0),
        ] {
            let vis_span = (vis_end - vis_start).max(1e-6);
            let ticks = compute_ruler_ticks(vis_start * dur, vis_end * dur, dur, w);
            let labels = compute_major_ruler_labels(&ticks, dur, vis_start, vis_span, w);
            for (x, label) in &labels {
                let right =
                    *x + RULER_LABEL_OFFSET_X + label.chars().count() as f32 * RULER_LABEL_CHAR_PX;
                assert!(
                    right <= w - RULER_LABEL_RIGHT_PAD_PX + 1e-3,
                    "label {label:?} at x={x:.2} overflows ruler width {w} (right={right:.2})"
                );
            }
        }

        let synthetic_ticks = [
            RulerTick {
                time_sec: 9.57,
                is_major: true,
                label: Some("00:05.5".to_owned()),
            },
            RulerTick {
                time_sec: 9.55,
                is_major: true,
                label: Some("00:05.25".to_owned()),
            },
            RulerTick {
                time_sec: 9.57,
                is_major: true,
                label: Some("1:00:00".to_owned()),
            },
            RulerTick {
                time_sec: 9.50,
                is_major: true,
                label: Some("1:00:00.25".to_owned()),
            },
        ];
        let admitted = compute_major_ruler_labels(&synthetic_ticks, 10.0, 0.0, 1.0, 1000.0);
        assert!(
            admitted.is_empty(),
            "wide labels near right edge must be excluded instead of clipping, got {admitted:?}"
        );

        let safe_tick = [RulerTick {
            time_sec: 9.20,
            is_major: true,
            label: Some("1:00:00.25".to_owned()),
        }];
        let kept = compute_major_ruler_labels(&safe_tick, 10.0, 0.0, 1.0, 1000.0);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].1, "1:00:00.25");
    }

    #[test]
    fn ruler_major_labels_never_overlap_for_hundred_hour_sources() {
        for (dur, w) in [
            (360_120.0_f64, 934.0_f32),
            (360_120.0, 1254.0),
            (3_600_000.0, 934.0),
            (3_600_000.0, 1254.0),
        ] {
            let ticks = compute_ruler_ticks(0.0, dur, dur, w);
            let labels = compute_major_ruler_labels(&ticks, dur, 0.0, 1.0, w);
            assert!(
                labels.len() >= 4,
                "expected readable major labels for {dur}s at {w}px, got {labels:?}"
            );
            for pair in labels.windows(2) {
                let left_a = pair[0].0 + RULER_LABEL_OFFSET_X;
                let right_a = left_a + pair[0].1.chars().count() as f32 * RULER_LABEL_CHAR_PX;
                let left_b = pair[1].0 + RULER_LABEL_OFFSET_X;
                let right_b = left_b + pair[1].1.chars().count() as f32 * RULER_LABEL_CHAR_PX;
                assert!(
                    right_a + RULER_LABEL_RIGHT_PAD_PX <= left_b + 1e-3,
                    "labels {:?} ({left_a:.2}..{right_a:.2}) and {:?} ({left_b:.2}..{right_b:.2}) overlap at {w}px",
                    pair[0].1,
                    pair[1].1
                );
                assert!(right_b + RULER_LABEL_RIGHT_PAD_PX <= w + 1e-3);
            }
        }
    }

    #[test]
    fn overrun_tags_never_collide_with_clip_chips_trim_handles_or_neighbor_tags() {
        assert!(estimate_overrun_tag_width("+0.4s", true) >= 5.0 * 6.30 + 6.0);
        assert!(estimate_overrun_tag_width("+0.4s", false) >= 5.0 * 6.30 + 10.0);

        let media = synthetic_indexed_media(360, 30);
        let seg1 = SafeCutRange {
            requested: RequestedRange::new(FrameIndex(0), FrameIndex(180)).unwrap(),
            effective_start: FrameIndex(0),
            effective_end: FrameIndex(192),
            warnings: Vec::new(),
        };
        let seg2 = SafeCutRange {
            requested: RequestedRange::new(FrameIndex(180), FrameIndex(360)).unwrap(),
            effective_start: FrameIndex(168),
            effective_end: FrameIndex(360),
            warnings: Vec::new(),
        };
        let theme = Theme::dark();
        for width_px in [932.0_f32, 1252.0_f32] {
            let data = TimelineRenderData {
                duration_sec: 12.0,
                playhead_sec: 0.0,
                hover_sec: None,
                viewport: TimelineViewport::default(),
                filmstrip: FilmstripLayout {
                    lod: 0,
                    base_tiles: 0,
                    total_tiles: 0,
                    first_tile: 0,
                    last_tile_excl: 0,
                    tile_width_px: 0.0,
                },
                kept_segments: vec![seg1.clone(), seg2.clone()],
                active_segment: 0,
                hovered_hit: TrimmerHit::Outside,
                active_drag_hit: None,
                active_snap: None,
                width_px,
                pins_sec: Vec::new(),
                media: Some(Arc::clone(&media)),
                waveform_bars: Arc::new(Vec::new()),
                visible_tiles: Vec::new(),
                palette: TimelinePalette::from_theme(&theme),
                show_keyframe_shift: true,
            };
            let chips = compute_clip_chips(&data, None);
            let tags = compute_overrun_tags(&data, None, &chips);
            let occlusions = collect_timeline_lane_occlusions(&data, &chips);
            for (i, tag) in tags.iter().enumerate() {
                let tag_w = estimate_overrun_tag_width(&tag.text, tag.compact);
                let span = (tag.left_px, tag.left_px + tag_w);
                assert!(
                    span.0 >= OVERRUN_TAG_EDGE_MARGIN_PX
                        && span.1 <= width_px - OVERRUN_TAG_EDGE_MARGIN_PX,
                    "tag {tag:?} out of bounds at width {width_px}"
                );
                for &occ in &occlusions {
                    assert!(
                        !intervals_overlap(span, occ),
                        "tag {tag:?} span {span:?} collides with chip/handle occlusion {occ:?} at width {width_px}"
                    );
                }
                for other in &tags[i + 1..] {
                    let other_w = estimate_overrun_tag_width(&other.text, other.compact);
                    let other_span = (
                        other.left_px - OVERRUN_TAG_GAP_PX,
                        other.left_px + other_w + OVERRUN_TAG_GAP_PX,
                    );
                    assert!(
                        !intervals_overlap(span, other_span),
                        "tags {tag:?} and {other:?} collide at width {width_px}"
                    );
                }
            }
        }

        let nearby_seg1 = SafeCutRange {
            requested: RequestedRange::new(FrameIndex(0), FrameIndex(150)).unwrap(),
            effective_start: FrameIndex(0),
            effective_end: FrameIndex(162),
            warnings: Vec::new(),
        };
        let nearby_seg2 = SafeCutRange {
            requested: RequestedRange::new(FrameIndex(180), FrameIndex(360)).unwrap(),
            effective_start: FrameIndex(168),
            effective_end: FrameIndex(360),
            warnings: Vec::new(),
        };
        let nearby_data = TimelineRenderData {
            duration_sec: 12.0,
            playhead_sec: 0.0,
            hover_sec: None,
            viewport: TimelineViewport::default(),
            filmstrip: FilmstripLayout {
                lod: 0,
                base_tiles: 0,
                total_tiles: 0,
                first_tile: 0,
                last_tile_excl: 0,
                tile_width_px: 0.0,
            },
            kept_segments: vec![nearby_seg1, nearby_seg2],
            active_segment: 0,
            hovered_hit: TrimmerHit::Outside,
            active_drag_hit: None,
            active_snap: None,
            width_px: 932.0,
            pins_sec: Vec::new(),
            media: Some(media),
            waveform_bars: Arc::new(Vec::new()),
            visible_tiles: Vec::new(),
            palette: TimelinePalette::from_theme(&theme),
            show_keyframe_shift: true,
        };
        let nearby_chips = compute_clip_chips(&nearby_data, None);
        let nearby_tags = compute_overrun_tags(&nearby_data, None, &nearby_chips);
        let nearby_occlusions = collect_timeline_lane_occlusions(&nearby_data, &nearby_chips);
        for (i, tag) in nearby_tags.iter().enumerate() {
            let tag_w = estimate_overrun_tag_width(&tag.text, tag.compact);
            let span = (tag.left_px, tag.left_px + tag_w);
            for &occ in &nearby_occlusions {
                assert!(!intervals_overlap(span, occ));
            }
            for other in &nearby_tags[i + 1..] {
                let other_w = estimate_overrun_tag_width(&other.text, other.compact);
                let other_span = (
                    other.left_px - OVERRUN_TAG_GAP_PX,
                    other.left_px + other_w + OVERRUN_TAG_GAP_PX,
                );
                assert!(!intervals_overlap(span, other_span));
            }
        }
    }

    #[test]
    fn clip_chip_handle_padding_matches_draw_threshold_in_edge_band() {
        assert!(trim_handle_visible(-4.0, 0.0, 1000.0));
        assert!(trim_handle_visible(-3.0, 0.0, 1000.0));
        assert!(!trim_handle_visible(-4.5, 0.0, 1000.0));
        assert!(trim_handle_visible(1003.0, 0.0, 1000.0));
        assert!(trim_handle_visible(1004.0, 0.0, 1000.0));
        assert!(!trim_handle_visible(1004.5, 0.0, 1000.0));

        let media = synthetic_indexed_media(1000, 10);
        let seg_left_band = SafeCutRange {
            requested: RequestedRange::new(FrameIndex(97), FrameIndex(300)).unwrap(),
            effective_start: FrameIndex(97),
            effective_end: FrameIndex(300),
            warnings: Vec::new(),
        };
        let seg_right_band = SafeCutRange {
            requested: RequestedRange::new(FrameIndex(560), FrameIndex(603)).unwrap(),
            effective_start: FrameIndex(560),
            effective_end: FrameIndex(603),
            warnings: Vec::new(),
        };
        let theme = Theme::dark();
        let viewport = TimelineViewport {
            zoom: 2.0,
            scroll_norm: 0.1,
        };
        let data = TimelineRenderData {
            duration_sec: 100.0,
            playhead_sec: 50.0,
            hover_sec: None,
            viewport,
            filmstrip: FilmstripLayout {
                lod: 0,
                base_tiles: 0,
                total_tiles: 0,
                first_tile: 0,
                last_tile_excl: 0,
                tile_width_px: 0.0,
            },
            kept_segments: vec![seg_left_band, seg_right_band],
            active_segment: 0,
            hovered_hit: TrimmerHit::Outside,
            active_drag_hit: None,
            active_snap: None,
            width_px: 500.0,
            pins_sec: Vec::new(),
            media: Some(media),
            waveform_bars: Arc::new(Vec::new()),
            visible_tiles: Vec::new(),
            palette: TimelinePalette::from_theme(&theme),
            show_keyframe_shift: false,
        };
        let chips = compute_clip_chips(&data, None);
        assert_eq!(chips.len(), 2);
        let left_handle_w = adaptive_handle_width(200.0, true);
        assert!(
            chips[0].left_px >= left_handle_w + 1.0,
            "left edge-band chip {} overlaps drawn handle {left_handle_w}",
            chips[0].left_px
        );
        let right_handle_w = adaptive_handle_width(40.0, false);
        let (_, chip1_right) = clip_chip_span(&chips[1]);
        assert!(
            chip1_right <= 500.0 - right_handle_w - 1.0,
            "right edge-band chip right {chip1_right} overlaps drawn handle {}",
            500.0 - right_handle_w
        );
    }

    #[test]
    fn ruler_pin_markers_clamp_inside_bounds_at_timeline_endpoints_and_cull_offscreen() {
        let theme = Theme::dark();
        let w = 932.0_f32;
        let base_data = |pins_sec: Vec<f64>| RulerBarData {
            theme: &theme,
            viewport: TimelineViewport::default(),
            duration_sec: 10.0,
            playhead_sec: 0.0,
            hover_sec: None,
            width_px: w,
            pins_sec,
            keyframe_ticks: Vec::new(),
            hovered_pin: None,
            dragging_pin: None,
            live_hud: None,
            active_snap: None,
            on_recenter_playhead: None,
        };
        let full_span = RulerSpan {
            dur: 10.0,
            vis_start: 0.0,
            vis_span: 1.0,
            width_px: w,
        };

        let (normal, locked) =
            compute_ruler_pin_markers(&base_data(vec![0.0, 5.0, 10.0]), full_span, None);
        assert!(!locked);
        assert_eq!(normal.len(), 3);
        for &(cx, size_px, _) in &normal {
            assert!(cx - size_px * 0.5 >= 0.0);
            assert!(cx + size_px * 0.5 <= w);
        }
        assert!((normal[0].0 - 5.0).abs() < 1e-3);
        assert!((normal[1].0 - w * 0.5).abs() < 1e-3);
        assert!((normal[2].0 - (w - 5.0)).abs() < 1e-3);

        let hot_snapped_data = RulerBarData {
            active_snap: Some((10.0, PinSnapKind::Pin)),
            hovered_pin: Some(0),
            ..base_data(vec![0.0, 10.0])
        };
        let (hot_snapped, _) = compute_ruler_pin_markers(&hot_snapped_data, full_span, None);
        assert_eq!(hot_snapped.len(), 2);
        assert!((hot_snapped[0].0 - 5.75).abs() < 1e-3);
        assert!((hot_snapped[1].0 - (w - 6.0)).abs() < 1e-3);
        for &(cx, size_px, _) in &hot_snapped {
            assert!(cx - size_px * 0.5 >= 0.0);
            assert!(cx + size_px * 0.5 <= w);
        }

        let (zoomed, _) = compute_ruler_pin_markers(
            &base_data(vec![0.0, 5.0, 10.0]),
            RulerSpan {
                vis_start: 0.25,
                vis_span: 0.5,
                ..full_span
            },
            None,
        );
        assert_eq!(zoomed.len(), 1);
        assert!((zoomed[0].0 - w * 0.5).abs() < 1e-3);
    }
}
