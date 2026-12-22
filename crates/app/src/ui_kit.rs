use gpui::{
    AnimationExt as _, AnyView, App, AppContext, Bounds, Context, Corners, Div, ElementId,
    FontWeight, Hsla, Render, ScrollHandle, SharedString, SpringAnimation, Stateful, Window,
    WindowControlArea, canvas, div, fill, point, prelude::*, px, size, transparent_black,
};

use crate::icons::{Glyph, icon, icon_tinted};
use crate::theme::Theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonStyle {
    Ghost,
    Prominent,
    Secondary,
    Destructive,
    Disabled,
}

#[must_use]
pub fn button(
    id: impl Into<ElementId>,
    theme: &Theme,
    label: impl Into<SharedString>,
    style: ButtonStyle,
) -> Stateful<Div> {
    button_base(id, theme, style, None, label)
}

#[must_use]
pub fn button_with_icon(
    id: impl Into<ElementId>,
    theme: &Theme,
    glyph: Glyph,
    label: impl Into<SharedString>,
    style: ButtonStyle,
) -> Stateful<Div> {
    button_base(id, theme, style, Some(glyph), label)
}

fn button_base(
    id: impl Into<ElementId>,
    theme: &Theme,
    style: ButtonStyle,
    glyph: Option<Glyph>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let focus_ring = theme.focus_ring_shadows();
    let is_disabled = style == ButtonStyle::Disabled;
    let base = div()
        .id(id)
        .h(px(Theme::BUTTON_HEIGHT))
        .px(px(12.0))
        .rounded(px(Theme::button_radius()))
        .border_1()
        .border_color(transparent_black())
        .text_size(px(Theme::TEXT_BASE))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .when(!is_disabled, |el| el.cursor_pointer().tab_index(0))
        .flex_none();

    let (styled, fg, hover_icon_group) = match style {
        ButtonStyle::Prominent => {
            let fg = theme.on_solid;
            let bg = theme.solid;
            let border = theme.solid_border;
            let hover = theme.solid_hover;
            let press = theme.solid_active;
            (
                base.bg(bg)
                    .border_color(border)
                    .text_color(fg)
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(move |s| s.bg(hover))
                    .active(move |s| s.bg(press))
                    .focus_visible(move |s| s.shadow(focus_ring.clone())),
                fg,
                None,
            )
        }
        ButtonStyle::Secondary => {
            let fg = theme.text;
            let hover_bg = theme.card_hover;
            let hover_border = theme.border_strong;
            let press_bg = theme.element_active;
            (
                base.bg(theme.surface_card)
                    .border_color(theme.border)
                    .text_color(fg)
                    .font_weight(FontWeight::MEDIUM)
                    .hover(move |s| s.bg(hover_bg).border_color(hover_border))
                    .active(move |s| s.bg(press_bg).border_color(hover_border))
                    .focus_visible(move |s| s.shadow(focus_ring.clone())),
                fg,
                None,
            )
        }
        ButtonStyle::Ghost => {
            let fg = theme.text_muted;
            let hover_bg = theme.element_hover;
            let press_bg = theme.element_active;
            let hover_fg = theme.text;
            (
                base.group("ui-btn-ghost")
                    .text_color(fg)
                    .font_weight(FontWeight::MEDIUM)
                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                    .active(move |s| s.bg(press_bg).text_color(hover_fg))
                    .focus_visible(move |s| s.shadow(focus_ring.clone())),
                fg,
                Some(("ui-btn-ghost", hover_fg)),
            )
        }
        ButtonStyle::Destructive => {
            let fg = theme.on_danger;
            let bg = theme.danger_strong;
            let hover = theme.danger_strong_hover;
            let press = theme.danger_strong_active;
            (
                base.bg(bg)
                    .text_color(fg)
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(move |s| s.bg(hover))
                    .active(move |s| s.bg(press))
                    .focus_visible(move |s| s.shadow(focus_ring.clone())),
                fg,
                None,
            )
        }
        ButtonStyle::Disabled => {
            let fg = theme.text_faint.opacity(0.65);
            (
                base.bg(theme.surface_card)
                    .border_color(theme.border_faint)
                    .text_color(fg)
                    .font_weight(FontWeight::MEDIUM),
                fg,
                None,
            )
        }
    };

    styled
        .when_some(glyph, |el, g| {
            let svg_el = if let Some((group_name, hover_fg)) = hover_icon_group {
                icon_tinted(g, 13.0, fg, group_name, hover_fg)
            } else {
                icon(g, 13.0, fg)
            };
            el.child(svg_el)
        })
        .child(label.into())
}

#[must_use]
pub fn icon_button(
    id: impl Into<ElementId>,
    theme: &Theme,
    glyph: Glyph,
    active: bool,
    disabled: bool,
) -> Stateful<Div> {
    let fg = if disabled {
        theme.text_faint.opacity(0.45)
    } else if active {
        theme.accent_strong
    } else {
        theme.text_muted
    };
    let hover_bg = theme.element_hover;
    let press_bg = theme.element_active;
    let active_bg = theme.ink(0.10);
    let active_border = theme.control_outline;
    let focus_ring = theme.focus_ring_shadows();
    let svg_el = if !disabled && !active {
        icon_tinted(glyph, 14.0, fg, "ui-icon-btn", theme.text)
    } else {
        icon(glyph, 14.0, fg)
    };

    div()
        .id(id)
        .group("ui-icon-btn")
        .size(px(Theme::BUTTON_HEIGHT))
        .rounded(px(Theme::button_radius()))
        .border_1()
        .border_color(transparent_black())
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .when(!disabled, |el| el.cursor_pointer().tab_index(0))
        .when(active && !disabled, move |el| {
            el.bg(active_bg).border_color(active_border)
        })
        .when(!disabled, move |el| {
            el.hover(move |s| s.bg(hover_bg))
                .active(move |s| s.bg(press_bg))
                .focus_visible(move |s| s.shadow(focus_ring.clone()))
        })
        .child(svg_el)
}

/// Transport button.
#[must_use]
pub fn bar_button(
    id: impl Into<ElementId>,
    theme: &Theme,
    glyph: Glyph,
    diameter: f32,
    active: bool,
    disabled: bool,
) -> Stateful<Div> {
    let fg = if disabled {
        theme.text_faint.opacity(0.45)
    } else if active {
        theme.accent_strong
    } else {
        theme.text_muted
    };
    let hover_bg = theme.element_hover;
    let press_bg = theme.element_active;
    let active_bg = theme.ink(0.10);
    let active_border = theme.control_outline;
    let focus_ring = theme.focus_ring_shadows();
    let svg_el = if !disabled && !active {
        icon_tinted(glyph, diameter * 0.5, fg, "ui-bar-btn", theme.text)
    } else {
        icon(glyph, diameter * 0.5, fg)
    };

    div()
        .id(id)
        .group("ui-bar-btn")
        .flex_none()
        .size(px(diameter))
        .rounded(px(Theme::button_radius()))
        .border_1()
        .border_color(transparent_black())
        .flex()
        .items_center()
        .justify_center()
        .when(!disabled, |el| el.cursor_pointer().tab_index(0))
        .when(active && !disabled, move |el| {
            el.bg(active_bg).border_color(active_border)
        })
        .when(!disabled, move |el| {
            el.hover(move |s| s.bg(hover_bg))
                .active(move |s| s.bg(press_bg))
                .focus_visible(move |s| s.shadow(focus_ring.clone()))
        })
        .child(svg_el)
}

/// Hairline vertical divider for flat toolbars (`1x16px` with `2px` horizontal inset).
#[must_use]
pub fn toolbar_divider(theme: &Theme) -> Div {
    div()
        .flex_none()
        .mx(px(2.0))
        .w(px(1.0))
        .h(px(16.0))
        .bg(theme.border)
}

/// Sentence-case section heading for inspector lists.
#[must_use]
pub fn section_label(theme: &Theme, label: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .text_size(px(Theme::TEXT_BASE))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.text)
        .whitespace_nowrap()
        .child(label.into())
}

/// Underlined text tab for inspector navigation, distinct from segmented value selectors.
#[must_use]
pub fn nav_tab(
    id: impl Into<ElementId>,
    theme: &Theme,
    label: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    let hover = theme.text;
    let press_bg = theme.element_active;
    let focus_ring = theme.focus_ring_shadows();
    div()
        .id(id)
        .relative()
        .flex_none()
        .h_full()
        .px(px(4.0))
        .rounded(px(Theme::control_radius()))
        .flex()
        .items_center()
        .cursor_pointer()
        .tab_index(0)
        .text_size(px(Theme::TEXT_BASE))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if selected {
            theme.text
        } else {
            theme.text_muted
        })
        .when(!selected, move |el| {
            el.hover(move |s| s.text_color(hover))
                .active(move |s| s.bg(press_bg).text_color(hover))
        })
        .focus_visible(move |s| s.shadow(focus_ring.clone()))
        .child(label.into())
        .when(selected, |el| {
            el.child(
                div()
                    .absolute()
                    .left(px(2.0))
                    .right(px(2.0))
                    .bottom_0()
                    .h(px(2.0))
                    .rounded_t(px(2.0))
                    .bg(theme.accent_strong),
            )
        })
}

/// Recessed segmented control track with caller-chosen inset padding (`1px` compact, `2px` default).
#[must_use]
pub fn segmented_track_with_pad(theme: &Theme, pad_px: f32) -> Div {
    div()
        .p(px(pad_px))
        .rounded(px(Theme::button_radius()))
        .bg(theme.input_bg)
        .border_1()
        .border_color(theme.border_faint)
        .flex()
        .items_center()
        .gap(px(pad_px))
}

pub fn selected_segment(item: Stateful<Div>, theme: &Theme) -> Stateful<Div> {
    item.bg(theme.surface_raised)
        .border_1()
        .border_color(theme.control_outline)
        .text_color(theme.text)
}

pub struct SegChoice<T> {
    pub value: T,
    pub label: SharedString,
    pub mono: bool,
    /// Shares out the space left over instead of giving every choice the same width.
    pub fits_label: bool,
    pub enabled: bool,
    pub tip: Option<&'static str>,
}

impl<T> SegChoice<T> {
    #[must_use]
    pub fn new(value: T, label: impl Into<SharedString>) -> Self {
        Self {
            value,
            label: label.into(),
            mono: false,
            fits_label: false,
            enabled: true,
            tip: None,
        }
    }

    #[must_use]
    pub const fn mono(mut self) -> Self {
        self.mono = true;
        self
    }

    #[must_use]
    pub const fn fits_label(mut self) -> Self {
        self.fits_label = true;
        self
    }

    #[must_use]
    pub const fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    #[must_use]
    pub const fn tip(mut self, tip: &'static str) -> Self {
        self.tip = Some(tip);
        self
    }
}

#[allow(clippy::too_many_arguments)]
pub fn segmented_choice<V: 'static, T: Copy + PartialEq + 'static>(
    id_prefix: &'static str,
    theme: &Theme,
    item_h: f32,
    pad_px: f32,
    font_size: f32,
    disabled: bool,
    focus_ring: &[gpui::BoxShadow],
    choices: Vec<SegChoice<T>>,
    selected: Option<T>,
    cx: &mut Context<V>,
    on_pick: impl Fn(&mut V, T, &mut Window, &mut Context<V>) + Copy + 'static,
) -> Div {
    let seg_radius = Theme::inset_radius(Theme::button_radius(), pad_px);
    segmented_track_with_pad(theme, pad_px)
        .w_full()
        .opacity(if disabled { 0.55 } else { 1.0 })
        .children(choices.into_iter().enumerate().map(|(idx, ch)| {
            let sel = selected.is_some_and(|s| s == ch.value);
            let item_disabled = disabled || !ch.enabled;
            let hover_bg = theme.element_hover;
            let press_bg = theme.element_active;
            let hover_fg = theme.text;
            let item_focus = focus_ring.to_vec();
            let val = ch.value;
            div()
                .id((id_prefix, idx))
                .debug_selector(move || format!("{id_prefix}-{idx}"))
                .flex_1()
                .flex_basis(px(0.0))
                .min_w_0()
                .when(ch.fits_label, |el| el.flex_auto().min_w(px(item_h)))
                .h(px(item_h))
                .rounded(px(seg_radius))
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .whitespace_nowrap()
                .when(ch.mono, |el| el.font_family(theme.font_mono.clone()))
                .text_size(px(font_size))
                .font_weight(if sel {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .opacity(if !ch.enabled && !sel { 0.38 } else { 1.0 })
                .when(!item_disabled, move |el| {
                    el.cursor_pointer()
                        .tab_index(0)
                        .focus_visible(move |s| s.shadow(item_focus.clone()))
                })
                .when(sel, |el| selected_segment(el, theme))
                .when(!sel, move |el| {
                    el.text_color(theme.text_muted)
                        .when(!item_disabled, move |e| {
                            e.hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                .active(move |s| s.bg(press_bg).text_color(hover_fg))
                        })
                })
                .when_some(ch.tip, |el, tip| el.tooltip(inspector_tooltip(tip, None)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if !item_disabled {
                        on_pick(this, val, window, cx);
                        cx.notify();
                    }
                }))
                .child(ch.label)
        }))
}

pub const SHEET_LABEL_WIDTH: f32 = 84.0;
pub const SHEET_COL_GAP: f32 = 8.0;

/// Single-line inspector spec-sheet row (`84px` label + `8px` gap + flexible control slot).
#[must_use]
pub fn sheet_row(theme: &Theme, row_h: f32, label: &'static str, control: impl IntoElement) -> Div {
    labeled_row(theme, row_h, SHEET_LABEL_WIDTH, label, control)
}

#[must_use]
pub fn labeled_row(
    theme: &Theme,
    row_h: f32,
    label_w: f32,
    label: &'static str,
    control: impl IntoElement,
) -> Div {
    div()
        .w_full()
        .h(px(row_h))
        .flex()
        .items_center()
        .gap(px(SHEET_COL_GAP))
        .child(
            div()
                .w(px(label_w))
                .flex_none()
                .whitespace_nowrap()
                .text_size(px(Theme::TEXT_SM))
                .text_color(theme.text_muted)
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(control))
}

/// Concentric pill toggle switch with a velocity-preserving spring knob.
#[must_use]
pub fn toggle(
    id: impl Into<ElementId>,
    theme: &Theme,
    on: bool,
    destructive: bool,
) -> Stateful<Div> {
    let id: ElementId = id.into();
    let knob_id: ElementId = (id.clone(), "knob").into();
    let (track_bg, hover_bg, press_bg, border_col, hover_border) = if on {
        if destructive {
            (
                theme.danger_strong,
                theme.danger_strong_hover,
                theme.danger_strong_active,
                transparent_black(),
                transparent_black(),
            )
        } else {
            (
                theme.switch_on,
                theme.switch_on_hover,
                theme.switch_on_active,
                transparent_black(),
                transparent_black(),
            )
        }
    } else {
        (
            theme.surface_raised,
            theme.ink(0.15),
            theme.ink(0.16),
            theme.control_outline,
            theme.text_muted,
        )
    };
    let knob_bg = if !on {
        theme.switch_knob_off
    } else if destructive {
        theme.on_danger
    } else {
        theme.switch_knob_on
    };

    let focus_ring = theme.focus_ring_shadows();

    div()
        .id(id)
        .flex_none()
        .w(px(36.0))
        .h(px(20.0))
        .p(px(2.0))
        .rounded_full()
        .bg(track_bg)
        .border_1()
        .border_color(border_col)
        .flex()
        .items_center()
        .cursor_pointer()
        .tab_index(0)
        .hover(move |s| s.bg(hover_bg).border_color(hover_border))
        .active(move |s| s.bg(press_bg))
        .focus_visible(move |s| s.shadow(focus_ring.clone()))
        .child(
            div()
                .size(px(14.0))
                .flex_none()
                .rounded_full()
                .bg(knob_bg)
                .shadow(theme.shadow_knob())
                .with_spring(
                    knob_id,
                    SpringAnimation::new(Theme::spring_snappy()).to(on),
                    |el, phase| el.ml(phase.interpolate_clamped(px(0.0), px(16.0))),
                ),
        )
}

/// Determinate progress bar (`4px` rounded track).
#[must_use]
pub fn progress_bar(theme: &Theme, fraction: f32) -> Div {
    let frac = fraction.clamp(0.0, 1.0);
    div()
        .w_full()
        .h(px(4.0))
        .rounded_full()
        .bg(theme.track)
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(gpui::relative(frac))
                .rounded_full()
                .bg(theme.accent_strong),
        )
}

fn badge_base(bg: Hsla, fg: Hsla, label: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .px(px(8.0))
        .py(px(2.0))
        .rounded(px(Theme::control_radius()))
        .bg(bg)
        .text_size(px(Theme::TEXT_XS))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .whitespace_nowrap()
        .child(label.into())
}

#[must_use]
pub fn badge(theme: &Theme, label: impl Into<SharedString>) -> Div {
    badge_base(theme.ink(0.08), theme.text_muted, label)
}

#[must_use]
pub fn badge_active(theme: &Theme, label: impl Into<SharedString>) -> Div {
    badge_base(theme.success.opacity(0.15), theme.success_muted, label)
}

#[must_use]
pub fn badge_warn(theme: &Theme, label: impl Into<SharedString>) -> Div {
    badge_base(theme.warning.opacity(0.15), theme.warning_muted, label)
}

/// `<kbd>` keycap pill with optical vertical centering for `,` and `.`.
#[must_use]
pub fn kbd(theme: &Theme, label: impl Into<SharedString>) -> Div {
    let label: SharedString = label.into();
    let is_punct = matches!(label.as_ref(), "," | ".");
    div()
        .flex_none()
        .h(px(16.0))
        .min_w(px(20.0))
        .px(px(4.0))
        .rounded(px(4.0))
        .bg(theme.surface_card)
        .border_1()
        .border_color(theme.border)
        .flex()
        .items_center()
        .justify_center()
        .font_family(theme.font_sans.clone())
        .text_size(px(if is_punct {
            Theme::TEXT_BASE
        } else {
            Theme::TEXT_KBD
        }))
        .font_weight(if is_punct {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .when(is_punct, |el| el.pb(px(4.0)))
        .text_color(theme.text)
        .whitespace_nowrap()
        .child(label)
}

pub const SCROLLBAR_TRACK_INSET: f32 = 4.0;
pub const SCROLLBAR_THUMB_WIDTH: f32 = 4.0;
pub const SCROLLBAR_MIN_THUMB_HEIGHT: f32 = 24.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarGeometry {
    pub thumb_top_px: f32,
    pub thumb_height_px: f32,
    pub track_travel_px: f32,
    pub max_scroll_px: f32,
    pub scrolled_px: f32,
}

/// Computes overlay scrollbar thumb geometry.
/// Returns `None` when the viewport does not overflow (`max_scroll_px <= 1.0`).
#[must_use]
pub fn compute_scrollbar_geometry(
    viewport_height_px: f32,
    max_scroll_px: f32,
    offset_y_px: f32,
) -> Option<ScrollbarGeometry> {
    if !viewport_height_px.is_finite()
        || !max_scroll_px.is_finite()
        || viewport_height_px <= 2.0 * SCROLLBAR_TRACK_INSET + 4.0
        || max_scroll_px <= 1.0
    {
        return None;
    }
    let scrolled_px = (-offset_y_px).clamp(0.0, max_scroll_px);
    let track_h = (viewport_height_px - 2.0 * SCROLLBAR_TRACK_INSET).max(1.0);
    let content_h = viewport_height_px + max_scroll_px;
    let thumb_height_px = (track_h * (viewport_height_px / content_h))
        .clamp(SCROLLBAR_MIN_THUMB_HEIGHT.min(track_h), track_h);
    let track_travel_px = (track_h - thumb_height_px).max(0.0);
    let progress = (scrolled_px / max_scroll_px).clamp(0.0, 1.0);
    let thumb_top_px = SCROLLBAR_TRACK_INSET + progress * track_travel_px;

    Some(ScrollbarGeometry {
        thumb_top_px,
        thumb_height_px,
        track_travel_px,
        max_scroll_px,
        scrolled_px,
    })
}

/// Keep the overflow indicator in the gutter so it never darkens inspector text.
///
/// Must be mounted as a later sibling of the `.track_scroll(&handle)` element inside a shared
/// `.relative()` wrapper so GPUI prepaints the scroll container first.
#[must_use]
pub fn inspector_scroll_chrome(
    theme: &Theme,
    handle: ScrollHandle,
    thumb_active: bool,
) -> impl IntoElement {
    let thumb_color = if thumb_active {
        theme.text_muted
    } else {
        theme.scrollbar_thumb
    };
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(px(8.0))
        .child(
            canvas(
                move |bounds, _, _| {
                    let max_y = f32::from(handle.max_offset().y);
                    let off_y = f32::from(handle.offset().y);
                    compute_scrollbar_geometry(f32::from(bounds.size.height), max_y, off_y)
                },
                move |bounds, geom_opt, window, _| {
                    let Some(g) = geom_opt else {
                        return;
                    };
                    let thumb_x =
                        bounds.origin.x + bounds.size.width - px(SCROLLBAR_THUMB_WIDTH + 2.0);
                    let thumb_bounds = Bounds {
                        origin: point(thumb_x, bounds.origin.y + px(g.thumb_top_px)),
                        size: size(px(SCROLLBAR_THUMB_WIDTH), px(g.thumb_height_px)),
                    };
                    window.paint_quad(
                        fill(thumb_bounds, thumb_color)
                            .corner_radii(Corners::all(px(SCROLLBAR_THUMB_WIDTH * 0.5))),
                    );
                },
            )
            .size_full(),
        )
}

/// Maximum width of a floating tooltip inside the `320px` Row-2 Right Inspector.
/// GPUI flips tooltips leftward when `mouse_x + 1 + w > window_width`, placing the left edge at
/// `mouse_x - w - 1`. Keeping `2 * w + 2 < INSPECTOR_WIDTH` guarantees the tooltip stays 100%
/// inside the Inspector for every pointer coordinate and never touches `ChildVideoHost`.
pub const INSPECTOR_TOOLTIP_MAX_WIDTH: f32 = 148.0;

/// Inline pill used for tooltips and HWND-safe truncated titlebar reveals.
#[must_use]
pub fn inline_pill(theme: &Theme, label: impl Into<SharedString>) -> Div {
    tooltip_pill(theme, label, None, None)
}

fn tooltip_pill(
    theme: &Theme,
    label: impl Into<SharedString>,
    shortcut: Option<SharedString>,
    max_width: Option<f32>,
) -> Div {
    let bounded = max_width.is_some();
    div()
        .flex_none()
        .when(!bounded, |el| el.h(px(26.0)).whitespace_nowrap())
        .when_some(max_width, |el, w| {
            el.min_h(px(26.0))
                .py(px(4.0))
                .max_w(px(w))
                .overflow_hidden()
        })
        .px(px(8.0))
        .rounded(px(Theme::control_radius()))
        .bg(theme.surface_raised)
        .border_1()
        .border_color(theme.border_strong)
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .when(bounded, |el| el.flex_shrink_1().min_w_0())
                .font_family(theme.font_sans.clone())
                .text_size(px(Theme::TEXT_SM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.text)
                .child(label.into()),
        )
        .when_some(shortcut, |el, key| {
            el.child(
                div()
                    .flex_none()
                    .px(px(4.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(theme.input_bg)
                    .border_1()
                    .border_color(theme.border)
                    .font_family(theme.font_sans.clone())
                    .text_size(px(Theme::TEXT_KBD))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text_muted)
                    .whitespace_nowrap()
                    .child(key),
            )
        })
}

struct TooltipView {
    label: SharedString,
    shortcut: Option<SharedString>,
    max_width: Option<f32>,
    over_video: bool,
}

impl Render for TooltipView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let video_theme;
        let theme = if self.over_video {
            video_theme = Theme::over_video();
            &video_theme
        } else {
            Theme::of(cx)
        };
        // Transparent pointer-clearance offset so the visible pill clears the cursor tip while
        // staying strictly inside GPUI-safe Row 2 Right and Row 3 Bottom Deck regions.
        div()
            .when(self.max_width.is_none(), |el| el.pl(px(8.0)))
            .pt(px(16.0))
            .child(
                tooltip_pill(
                    theme,
                    self.label.clone(),
                    self.shortcut.clone(),
                    self.max_width,
                )
                .shadow(theme.shadow_floating()),
            )
    }
}

/// Builds a GPUI `.tooltip(...)` closure for Row 3 Bottom Deck controls.
pub fn tooltip(
    label: impl Into<SharedString>,
    shortcut: Option<&'static str>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    tooltip_view(label, shortcut, None, false)
}

pub fn tooltip_over_video(
    label: impl Into<SharedString>,
    shortcut: Option<&'static str>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    tooltip_view(label, shortcut, None, true)
}

/// Builds an Inspector-bounded GPUI `.tooltip(...)` closure for Row 2 Right controls whose width
/// is capped below half `INSPECTOR_WIDTH`, preventing horizontal flip overlap with `ChildVideoHost`.
pub fn inspector_tooltip(
    label: impl Into<SharedString>,
    shortcut: Option<&'static str>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    tooltip_view(label, shortcut, Some(INSPECTOR_TOOLTIP_MAX_WIDTH), false)
}

fn tooltip_view(
    label: impl Into<SharedString>,
    shortcut: Option<&'static str>,
    max_width: Option<f32>,
    over_video: bool,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let label = label.into();
    let shortcut = shortcut.map(SharedString::from);
    move |_window: &mut Window, cx: &mut App| {
        let label = label.clone();
        let shortcut = shortcut.clone();
        cx.new(move |_| TooltipView {
            label,
            shortcut,
            max_width,
            over_video,
        })
        .into()
    }
}

#[must_use]
pub fn window_close_button(theme: &Theme) -> Stateful<Div> {
    let hover_bg = theme.win_close_hover;
    let press_bg = theme.win_close_active;
    div()
        .id("win-close")
        .group("win-close")
        .w(px(Theme::CAPTION_BUTTON_WIDTH))
        .h_full()
        .window_control_area(WindowControlArea::Close)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(press_bg))
        .child(icon_tinted(
            Glyph::WinClose,
            10.0,
            theme.text_muted,
            "win-close",
            theme.on_danger,
        ))
}

/// Native Windows 11 Minimize, Maximize/Restore, and Close caption cluster backed by `WindowControlArea`.
#[must_use]
pub fn window_caption_controls(theme: &Theme, window: &Window) -> Div {
    let fg = theme.text_muted;
    let fg_hover = theme.text;
    let hover_bg = theme.element_hover;
    let press_bg = theme.element_active;
    let max_glyph = if window.is_maximized() {
        Glyph::WinRestore
    } else {
        Glyph::WinMax
    };

    div()
        .flex_none()
        .h_full()
        .flex()
        .items_center()
        .child(
            div()
                .id("win-min")
                .group("win-min")
                .w(px(Theme::CAPTION_BUTTON_WIDTH))
                .h_full()
                .window_control_area(WindowControlArea::Min)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| s.bg(press_bg))
                .child(icon_tinted(Glyph::WinMin, 10.0, fg, "win-min", fg_hover)),
        )
        .child(
            div()
                .id("win-max")
                .group("win-max")
                .w(px(Theme::CAPTION_BUTTON_WIDTH))
                .h_full()
                .window_control_area(WindowControlArea::Max)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| s.bg(press_bg))
                .child(icon_tinted(max_glyph, 10.0, fg, "win-max", fg_hover)),
        )
        .child(window_close_button(theme))
}

#[must_use]
pub fn format_timecode(seconds: f64) -> String {
    let clamped = if seconds.is_finite() && seconds > 0.0 {
        seconds
    } else {
        0.0
    };
    let total_ms = (clamped * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

#[must_use]
pub fn format_compact_timecode(seconds: f64, media_duration_sec: f64) -> String {
    let clamped = if seconds.is_finite() && seconds > 0.0 {
        seconds
    } else {
        0.0
    };
    let total_ms = (clamped * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    if media_duration_sec >= 3600.0 || h > 0 {
        format!("{h:02}:{m:02}:{s:02}.{ms:03}")
    } else {
        format!("{m:02}:{s:02}.{ms:03}")
    }
}

#[must_use]
pub(crate) fn rounded_tenths(sec: f64) -> i64 {
    let clamped = if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    };
    (clamped * 10.0).round() as i64
}

#[must_use]
pub fn format_duration_compact(seconds: f64) -> String {
    let total_tenths = rounded_tenths(seconds) as u64;
    if total_tenths < 600 {
        return format!("{}.{}s", total_tenths / 10, total_tenths % 10);
    }
    if total_tenths < 36_000 {
        let mins = total_tenths / 600;
        let rem_tenths = total_tenths % 600;
        let whole_s = rem_tenths / 10;
        let frac_s = rem_tenths % 10;
        return if frac_s == 0 {
            format!("{mins}m {whole_s}s")
        } else {
            format!("{mins}m {whole_s}.{frac_s}s")
        };
    }
    let clamped = if seconds.is_finite() && seconds > 0.0 {
        seconds
    } else {
        0.0
    };
    let total_s = clamped.round() as u64;
    let h = total_s / 3600;
    let m = (total_s % 3600) / 60;
    let s = total_s % 60;
    format!("{h}h {m}m {s}s")
}

/// Middle-truncates long camera/OBS filenames while preserving leading date and trailing take suffix.
#[must_use]
pub fn middle_truncate(name: &str, max_chars: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= max_chars || max_chars < 9 {
        return name.to_owned();
    }
    let tail = (max_chars / 2).min(14);
    let head = max_chars.saturating_sub(tail + 1);
    let left: String = chars[..head].iter().collect();
    let right: String = chars[chars.len() - tail..].iter().collect();
    format!("{left}…{right}")
}

/// Parsed user shorthand timecode target preserving exact frame-number intent for VFR media.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TimecodeTarget {
    Seconds(f64),
    Frame(u64),
}

/// Parses shorthand editor timecode inputs into a typed `TimecodeTarget`:
/// - Bare integer (`"120"`) or frame suffix (`"120f"`): `TimecodeTarget::Frame(120)`
/// - Seconds suffix (`"12.5s"`), bare decimal (`"1.5"`), or leading colon (`":1.5"`, `":45"`): clamped seconds
/// - Minutes suffix (`"2m"`) or trailing colon (`"2:"`): clamped seconds (`120.0`)
/// - `MM:SS(.mmm)` or `HH:MM:SS(.mmm)`: clamped standard timecode seconds
#[must_use]
pub fn parse_shorthand_timecode_target(input: &str, duration_sec: f64) -> Option<TimecodeTarget> {
    let s = input.trim();
    if s.is_empty() || s.starts_with('-') || s.starts_with('+') {
        return None;
    }
    let max_sec = duration_sec.max(0.0);

    let raw_sec = if !s.contains(':') {
        if let Some(frames_str) = s.strip_suffix(['f', 'F']) {
            let frames = frames_str.parse::<u64>().ok()?;
            return Some(TimecodeTarget::Frame(frames));
        } else if let Some(secs_str) = s.strip_suffix(['s', 'S']) {
            secs_str.parse::<f64>().ok()?
        } else if let Some(mins_str) = s.strip_suffix(['m', 'M']) {
            mins_str.parse::<f64>().ok()? * 60.0
        } else if s.contains('.') {
            s.parse::<f64>().ok()?
        } else {
            let frames = s.parse::<u64>().ok()?;
            return Some(TimecodeTarget::Frame(frames));
        }
    } else if let Some(rest) = s.strip_prefix(':') {
        if rest.is_empty() || rest.contains(':') {
            return None;
        }
        rest.parse::<f64>().ok()?
    } else if let Some(mins_str) = s.strip_suffix(':') {
        if mins_str.is_empty() || mins_str.contains(':') {
            return None;
        }
        let mins = mins_str.parse::<f64>().ok()?;
        mins * 60.0
    } else {
        let parts: Vec<&str> = s.split(':').collect();
        match parts.as_slice() {
            [m_str, sec_str] => {
                let m = m_str.parse::<u64>().ok()?;
                let sec = sec_str.parse::<f64>().ok()?;
                if sec < 0.0 || sec >= 60.0 {
                    return None;
                }
                (m as f64) * 60.0 + sec
            }
            [h_str, m_str, sec_str] => {
                let h = h_str.parse::<u64>().ok()?;
                let m = m_str.parse::<u64>().ok()?;
                let sec = sec_str.parse::<f64>().ok()?;
                if m >= 60 || sec < 0.0 || sec >= 60.0 {
                    return None;
                }
                (h as f64) * 3600.0 + (m as f64) * 60.0 + sec
            }
            _ => return None,
        }
    };

    if !raw_sec.is_finite() || raw_sec < 0.0 {
        return None;
    }
    Some(TimecodeTarget::Seconds(raw_sec.clamp(0.0, max_sec)))
}

#[cfg(test)]
#[must_use]
fn parse_shorthand_timecode(input: &str, fps: f64, duration_sec: f64) -> Option<f64> {
    let max_sec = duration_sec.max(0.0);
    let safe_fps = if fps.is_finite() && fps > 0.1 {
        fps
    } else {
        30.0
    };
    match parse_shorthand_timecode_target(input, duration_sec)? {
        TimecodeTarget::Seconds(sec) => Some(sec.clamp(0.0, max_sec)),
        TimecodeTarget::Frame(frames) => Some(((frames as f64) / safe_fps).clamp(0.0, max_sec)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_timecodes() {
        assert_eq!(format_timecode(0.0), "00:00:00.000");
        assert_eq!(format_timecode(65.432), "00:01:05.432");
        assert_eq!(format_timecode(3661.5), "01:01:01.500");
        assert_eq!(rounded_tenths(-1.0), 0);
        assert_eq!(rounded_tenths(f64::NAN), 0);
        assert_eq!(rounded_tenths(f64::INFINITY), 0);
        assert_eq!(rounded_tenths(2.25), 23);
        assert_eq!(rounded_tenths(5.45), 55);
    }

    #[test]
    fn middle_truncates_preserving_extension() {
        let long = "2026-12-10_OBS_Studio_Gameplay_Capture_4K60_HDR10_Part01.mkv";
        let out = middle_truncate(long, 28);
        assert!(out.contains('…'));
        assert!(out.ends_with("Part01.mkv"));
    }

    #[test]
    fn inspector_tooltip_max_width_never_crosses_video_host() {
        // Mirrors GPUI `prepaint_tooltip` horizontal placement for every integer pointer offset
        // inside the `INSPECTOR_WIDTH` panel and verifies zero overlap with `ChildVideoHost`.
        const {
            assert!(INSPECTOR_TOOLTIP_MAX_WIDTH * 2.0 + 2.0 < Theme::INSPECTOR_WIDTH);
        }
        let panel_w = Theme::INSPECTOR_WIDTH;
        let tip_w = INSPECTOR_TOOLTIP_MAX_WIDTH;
        for mx in 0..=(panel_w as i32) {
            let mouse_x = mx as f32;
            let left = if mouse_x + 1.0 + tip_w > panel_w {
                mouse_x - tip_w - 1.0
            } else {
                mouse_x + 1.0
            };
            assert!(
                left >= 0.0 && left + tip_w <= panel_w,
                "tooltip [{left:.1}, {:.1}] escaped inspector [0, {panel_w:.1}] at mouse_x={mouse_x:.1}",
                left + tip_w
            );
        }
    }

    #[test]
    fn parses_shorthand_timecode_forms() {
        assert_eq!(parse_shorthand_timecode("60", 30.0, 120.0), Some(2.0));
        assert_eq!(parse_shorthand_timecode(":1.5", 30.0, 120.0), Some(1.5));
        assert_eq!(parse_shorthand_timecode("1:", 30.0, 120.0), Some(60.0));
        assert_eq!(parse_shorthand_timecode("1:30.5", 30.0, 120.0), Some(90.5));
        assert_eq!(
            parse_shorthand_timecode("1:02:03.25", 30.0, 5000.0),
            Some(3723.25)
        );
        assert_eq!(parse_shorthand_timecode("999:", 30.0, 120.0), Some(120.0));
        assert_eq!(parse_shorthand_timecode("99:xx", 30.0, 120.0), None);
        assert_eq!(parse_shorthand_timecode("01:75", 30.0, 120.0), None);
        assert_eq!(parse_shorthand_timecode("-5", 30.0, 120.0), None);
    }

    #[test]
    fn parses_explicit_unit_suffix_timecodes() {
        assert_eq!(parse_shorthand_timecode("120f", 30.0, 120.0), Some(4.0));
        assert_eq!(parse_shorthand_timecode("120F", 60.0, 120.0), Some(2.0));
        assert_eq!(parse_shorthand_timecode("12.5s", 30.0, 120.0), Some(12.5));
        assert_eq!(parse_shorthand_timecode("12.5S", 30.0, 120.0), Some(12.5));
        assert_eq!(parse_shorthand_timecode("2m", 30.0, 300.0), Some(120.0));
        assert_eq!(parse_shorthand_timecode("1.5M", 30.0, 300.0), Some(90.0));
        assert_eq!(parse_shorthand_timecode("10m", 30.0, 120.0), Some(120.0));
        assert_eq!(parse_shorthand_timecode("f", 30.0, 120.0), None);
        assert_eq!(parse_shorthand_timecode("s", 30.0, 120.0), None);
        assert_eq!(parse_shorthand_timecode("m", 30.0, 120.0), None);
        assert_eq!(parse_shorthand_timecode("12.5f", 30.0, 120.0), None);
        assert_eq!(parse_shorthand_timecode("-5s", 30.0, 120.0), None);

        assert_eq!(
            parse_shorthand_timecode_target("120f", 120.0),
            Some(TimecodeTarget::Frame(120))
        );
        assert_eq!(
            parse_shorthand_timecode_target("120", 120.0),
            Some(TimecodeTarget::Frame(120))
        );
        assert_eq!(
            parse_shorthand_timecode_target("12.5s", 120.0),
            Some(TimecodeTarget::Seconds(12.5))
        );
        assert_eq!(
            parse_shorthand_timecode_target("01:05.250", 120.0),
            Some(TimecodeTarget::Seconds(65.25))
        );
    }

    #[test]
    fn computes_overlay_scrollbar_geometry_and_travel() {
        assert_eq!(compute_scrollbar_geometry(200.0, 0.0, 0.0), None);
        assert_eq!(compute_scrollbar_geometry(200.0, 1.0, 0.0), None);

        let top = compute_scrollbar_geometry(200.0, 200.0, 0.0).expect("overflows");
        assert_eq!(top.thumb_top_px, SCROLLBAR_TRACK_INSET);
        assert!((top.thumb_height_px - 96.0).abs() < 0.01);

        let bot = compute_scrollbar_geometry(200.0, 200.0, -200.0).expect("overflows");
        assert!(
            (bot.thumb_top_px + bot.thumb_height_px - (200.0 - SCROLLBAR_TRACK_INSET)).abs() < 0.01
        );

        let huge = compute_scrollbar_geometry(200.0, 10_000.0, -500.0).expect("overflows");
        assert_eq!(huge.thumb_height_px, SCROLLBAR_MIN_THUMB_HEIGHT);
        assert_eq!(huge.scrolled_px, 500.0);
        assert!(huge.thumb_top_px > SCROLLBAR_TRACK_INSET);
        assert!(huge.thumb_top_px < SCROLLBAR_TRACK_INSET + huge.track_travel_px);
    }
}
