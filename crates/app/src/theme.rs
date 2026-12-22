use std::borrow::Cow;

use gpui::{
    App, BoxShadow, Global, Hsla, SharedString, SpringConfig, WindowBackgroundAppearance, hsla, px,
    rgb,
};

static FONT_GEIST: &[u8] = include_bytes!("../assets/fonts/Geist.ttf");
static FONT_GEIST_MEDIUM: &[u8] = include_bytes!("../assets/fonts/Geist-Medium.ttf");
static FONT_GEIST_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/Geist-SemiBold.ttf");
static FONT_GEIST_BOLD: &[u8] = include_bytes!("../assets/fonts/Geist-Bold.ttf");
static FONT_GEIST_MONO: &[u8] = include_bytes!("../assets/fonts/GeistMono.ttf");

/// Registers the bundled SIL OFL 1.1 Geist and Geist Mono fonts with GPUI's text system.
pub fn register_fonts(cx: &App) {
    let _ = cx.text_system().add_fonts(vec![
        Cow::Borrowed(FONT_GEIST),
        Cow::Borrowed(FONT_GEIST_MEDIUM),
        Cow::Borrowed(FONT_GEIST_SEMIBOLD),
        Cow::Borrowed(FONT_GEIST_BOLD),
        Cow::Borrowed(FONT_GEIST_MONO),
    ]);
}

#[derive(Clone, Debug)]
pub struct Theme {
    pub font_sans: SharedString,
    pub font_mono: SharedString,

    pub bg: Hsla,
    pub surface: Hsla,
    pub surface_card: Hsla,
    pub surface_raised: Hsla,
    pub input_bg: Hsla,

    // Interactive washes & hairlines
    pub element_hover: Hsla,
    pub element_active: Hsla,
    pub border_faint: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
    pub ring: Hsla,
    pub control_outline: Hsla,
    pub track: Hsla,
    pub wave_center: Hsla,

    // Text hierarchy
    pub text: Hsla,
    pub text_muted: Hsla,
    pub text_faint: Hsla,

    // Prominent anodized steel plate & timeline focus
    pub solid: Hsla,
    pub solid_hover: Hsla,
    pub solid_active: Hsla,
    pub solid_border: Hsla,
    pub on_solid: Hsla,
    pub accent_strong: Hsla,

    pub switch_on: Hsla,
    pub switch_on_hover: Hsla,
    pub switch_on_active: Hsla,
    pub switch_knob_on: Hsla,
    pub switch_knob_off: Hsla,

    // Fixed operational media status hues
    pub danger: Hsla,
    pub danger_strong: Hsla,
    pub danger_strong_hover: Hsla,
    pub danger_strong_active: Hsla,
    pub danger_muted: Hsla,
    pub on_danger: Hsla,
    pub warning: Hsla,
    pub warning_muted: Hsla,
    pub success: Hsla,
    pub success_muted: Hsla,
    pub marker_pin: Hsla,
    pub pin_bright: Hsla,
    pub pin_drag_bg: Hsla,
    pub snap_active: Hsla,
    pub keyframe: Hsla,

    pub overview_bg: Hsla,
    pub scrollbar_thumb: Hsla,
    pub handle_active: Hsla,
    pub handle_hover: Hsla,
    pub handle_inactive: Hsla,
    pub handle_inactive_hover: Hsla,
    pub grip_recess: Hsla,
    pub chip_bg: Hsla,
    pub win_close_hover: Hsla,
    pub win_close_active: Hsla,
}

impl Global for Theme {}

impl Theme {
    pub const TITLEBAR_HEIGHT: f32 = 40.0;
    pub const CAPTION_BUTTON_WIDTH: f32 = 46.0;
    pub const BUTTON_HEIGHT: f32 = 28.0;
    pub const BASE_RADIUS: f32 = 8.0;
    pub const INSPECTOR_WIDTH: f32 = 320.0;
    pub const BOTTOM_DECK_HEIGHT: f32 = 212.0;
    pub const INSPECTOR_NAV_HEIGHT: f32 = 40.0;

    pub const TEXT_KBD: f32 = 11.0;
    pub const TEXT_XS: f32 = 10.5;
    pub const TEXT_SM: f32 = 12.0;
    pub const TEXT_BASE: f32 = 13.0;
    pub const TEXT_MD: f32 = 14.0;
    pub const TEXT_LG: f32 = 18.0;

    #[must_use]
    pub const fn panel_radius() -> f32 {
        Self::BASE_RADIUS
    }

    #[must_use]
    pub const fn button_radius() -> f32 {
        Self::BASE_RADIUS - 2.0
    }

    #[must_use]
    pub const fn control_radius() -> f32 {
        Self::BASE_RADIUS - 4.0
    }

    #[must_use]
    pub const fn inset_radius(outer: f32, inset: f32) -> f32 {
        if outer > inset { outer - inset } else { 0.0 }
    }

    #[must_use]
    pub fn of(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub fn install_default(cx: &mut App) {
        cx.set_global(Self::dark());
    }

    #[must_use]
    pub fn ink(&self, alpha: f32) -> Hsla {
        hsla(0.0, 0.0, 1.0, alpha)
    }

    #[must_use]
    pub fn scrim(&self, alpha: f32) -> Hsla {
        hsla(0.0, 0.0, 0.0, alpha)
    }

    #[must_use]
    pub fn window_background_appearance(&self) -> WindowBackgroundAppearance {
        // Opaque preserves DirectWrite ClearType subpixel rendering on Windows 11 and avoids
        // occluded DWM backdrop composition cost behind dark obsidian chrome.
        WindowBackgroundAppearance::Opaque
    }

    #[must_use]
    pub fn dark() -> Self {
        Self {
            font_sans: "Geist".into(),
            font_mono: "Geist Mono".into(),

            bg: rgb_hsla(0x0C0C0E),
            surface: rgb_hsla(0x131315),
            surface_card: rgb_hsla(0x1C1C1F),
            surface_raised: rgb_hsla(0x2F3035),
            input_bg: rgb_hsla(0x0D0D0F),

            element_hover: hsla(0.0, 0.0, 1.0, 0.075),
            element_active: hsla(0.0, 0.0, 1.0, 0.13),
            border_faint: hsla(0.0, 0.0, 1.0, 0.07),
            border: hsla(0.0, 0.0, 1.0, 0.11),
            border_strong: hsla(0.0, 0.0, 1.0, 0.18),
            ring: hsla(0.0, 0.0, 1.0, 0.42),
            control_outline: rgb_hsla(0x878791),
            track: rgb_hsla(0x6C6C75),
            wave_center: rgb_hsla(0xC1C1CA),

            text: rgb_hsla(0xF4F4F6),
            text_muted: rgb_hsla(0xB2B2BA),
            text_faint: rgb_hsla(0x9E9EA7),

            solid: rgb_hsla(0x263144),
            solid_hover: rgb_hsla(0x313F57),
            solid_active: rgb_hsla(0x1E2736),
            solid_border: rgb_hsla(0x5A729A),
            on_solid: rgb_hsla(0xF2F5FA),
            accent_strong: rgb_hsla(0xD6DAE4),

            switch_on: rgb_hsla(0xD4D4D8),
            switch_on_hover: rgb_hsla(0xEDEDEF),
            switch_on_active: rgb_hsla(0xB4B4BB),
            switch_knob_on: rgb_hsla(0x0E0E10),
            switch_knob_off: rgb_hsla(0x9696A0),

            danger: rgb_hsla(0xEF4444),
            danger_strong: rgb_hsla(0xDC2626),
            danger_strong_hover: rgb_hsla(0xB91C1C),
            danger_strong_active: rgb_hsla(0x991B1B),
            danger_muted: rgb_hsla(0xFCA5A5),
            on_danger: rgb_hsla(0xFFFFFF),
            warning: rgb_hsla(0xF59E0B),
            warning_muted: rgb_hsla(0xFCD34D),
            success: rgb_hsla(0x34D399),
            success_muted: rgb_hsla(0x6EE7B7),
            marker_pin: rgb_hsla(0x2DD4BF),
            pin_bright: rgb_hsla(0x5EEAD4),
            pin_drag_bg: rgb_hsla(0x0B2624),
            snap_active: rgb_hsla(0x38BDF8),
            keyframe: rgb_hsla(0xA78BFA),

            overview_bg: rgb_hsla(0x09090B),
            scrollbar_thumb: rgb_hsla(0x74747D),
            handle_active: rgb_hsla(0xE4E4EA),
            handle_hover: rgb_hsla(0xFFFFFF),
            handle_inactive: rgb_hsla(0x7B7B86),
            handle_inactive_hover: rgb_hsla(0x9999A5),
            grip_recess: rgb_hsla(0x141418),
            chip_bg: rgb_hsla(0x0A0A0A).opacity(0.84),
            win_close_hover: rgb_hsla(0xC42B1C),
            win_close_active: rgb_hsla(0xB3261E),
        }
    }

    #[must_use]
    pub const fn spring_snappy() -> SpringConfig {
        SpringConfig::new(420.0, 34.0, 1.0)
    }

    #[must_use]
    pub fn shadow_elevated(&self) -> Vec<BoxShadow> {
        vec![BoxShadow::new(px(0.0), px(2.0), self.scrim(0.32)).blur_radius(px(6.0))]
    }

    #[must_use]
    pub fn shadow_floating(&self) -> Vec<BoxShadow> {
        vec![
            BoxShadow::new(px(0.0), px(6.0), hsla(0.0, 0.0, 0.0, 0.58)).blur_radius(px(18.0)),
            BoxShadow::new(px(0.0), px(1.0), hsla(0.0, 0.0, 0.0, 0.42)).blur_radius(px(4.0)),
        ]
    }

    #[must_use]
    pub fn shadow_knob(&self) -> Vec<BoxShadow> {
        vec![BoxShadow::new(px(0.0), px(1.0), hsla(0.0, 0.0, 0.0, 0.55)).blur_radius(px(3.0))]
    }

    #[must_use]
    pub fn shadow_thumb_hover(&self) -> Vec<BoxShadow> {
        vec![
            BoxShadow::new(px(0.0), px(0.0), self.ink(0.24)).spread_radius(px(2.0)),
            BoxShadow::new(px(0.0), px(1.0), hsla(0.0, 0.0, 0.0, 0.60)).blur_radius(px(4.0)),
        ]
    }

    /// WCAG 2.2 double focus ring: outer high-contrast halo (`3px`) separated by a `1px` surface
    /// gap so keyboard focus remains unmistakable even on Prominent buttons and active
    /// toggle tracks. GPUI paints drop shadows in slice order (`0` underneath, `1` on top).
    #[must_use]
    pub fn focus_ring_shadows(&self) -> Vec<BoxShadow> {
        vec![
            BoxShadow::new(px(0.0), px(0.0), hsla(0.0, 0.0, 1.0, 0.88)).spread_radius(px(3.0)),
            BoxShadow::new(px(0.0), px(0.0), self.surface).spread_radius(px(1.0)),
        ]
    }

    #[must_use]
    pub fn focus_ring_inset_shadows(&self) -> Vec<BoxShadow> {
        vec![
            BoxShadow::new(px(0.0), px(0.0), hsla(0.0, 0.0, 1.0, 0.88))
                .spread_radius(px(3.0))
                .inset(),
            BoxShadow::new(px(0.0), px(0.0), self.surface)
                .spread_radius(px(1.0))
                .inset(),
        ]
    }

    #[must_use]
    pub fn waveform_active(&self) -> Hsla {
        rgb_hsla(0xADADB6)
    }

    #[must_use]
    pub fn waveform_idle(&self) -> Hsla {
        rgb_hsla(0x75757F)
    }

    #[must_use]
    pub fn trim_wash(&self) -> Hsla {
        self.ink(0.08)
    }

    #[must_use]
    pub fn discard_mask(&self) -> Hsla {
        hsla(0.0, 0.0, 0.0, 0.77)
    }
}

#[must_use]
pub fn rgb_hsla(hex: u32) -> Hsla {
    rgb(hex).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel_lum(c: Hsla) -> f32 {
        let rgb = c.to_rgb();
        let lin = |v: f32| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(rgb.r) + 0.7152 * lin(rgb.g) + 0.0722 * lin(rgb.b)
    }

    fn contrast(a: Hsla, b: Hsla) -> f32 {
        let la = rel_lum(a);
        let lb = rel_lum(b);
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn composited_inspector_and_timeline_controls_meet_contrast_floors() {
        let t = Theme::dark();
        let timeline = crate::timeline::TimelinePalette::from_theme(&t);
        let pressed = t.surface_card.blend(t.element_active);
        for (fg, bg, floor) in [
            (t.text_faint, t.surface_raised, 4.9),
            (t.text_muted, pressed, 5.3),
            (t.scrollbar_thumb, t.surface, 4.0),
            (t.text_muted, t.surface, 5.0),
            (timeline.handle_inactive, timeline.bg, 3.7),
            (timeline.handle_inactive, t.surface_card, 3.7),
            (timeline.grip_recess, timeline.handle_inactive, 4.3),
            (timeline.grip_recess, timeline.handle_inactive_hover, 3.0),
            (t.on_danger, t.danger_strong, 4.5),
            (t.on_danger, t.danger_strong_hover, 4.5),
            (t.on_danger, t.danger_strong_active, 4.5),
        ] {
            let ratio = contrast(bg.blend(fg), bg);
            assert!(ratio >= floor, "{fg:?} on {bg:?}: {ratio:.3} < {floor}");
        }
    }

    #[test]
    fn non_text_boundaries_meet_wcag_1_4_11() {
        let t = Theme::dark();
        let align_fill = t.surface.blend(t.warning.opacity(0.14));
        for (name, edge, against) in [
            ("progress track on card", t.track, t.surface_card),
            ("progress track on surface", t.track, t.surface),
            ("solid border on surface", t.solid_border, t.surface),
            ("solid border on bg", t.solid_border, t.bg),
            ("solid border on card", t.solid_border, t.surface_card),
            (
                "align border on surface",
                align_fill.blend(t.warning.opacity(0.52)),
                t.surface,
            ),
        ] {
            let ratio = contrast(against.blend(edge), against);
            assert!(ratio >= 3.0, "{name}: {ratio:.3} < 3.0");
        }
        assert!(rel_lum(t.solid) <= 0.10, "solid fill must stay dark");
    }

    #[test]
    fn timeline_marks_survive_lane_washes_and_selection() {
        let t = Theme::dark();
        let p = crate::timeline::TimelinePalette::from_theme(&t);
        for wash in [t.ink(0.0), p.trim_inactive, p.trim_wash] {
            let lane = p.bg.blend(wash);
            for (peak, rms, center) in [
                (
                    p.waveform_peak_idle,
                    p.waveform_rms_idle,
                    p.wave_center_idle,
                ),
                (
                    p.waveform_peak_active,
                    p.waveform_rms_active,
                    p.wave_center_active,
                ),
            ] {
                let baseline = p.bg.blend(center);
                let envelope = p.bg.blend(peak);
                let body = envelope.blend(rms);
                assert_eq!(
                    baseline.blend(peak),
                    envelope,
                    "zero line visible through peaks"
                );
                assert_eq!(
                    baseline.blend(peak).blend(rms),
                    body,
                    "zero line visible through RMS"
                );
                for color in [baseline, envelope, body] {
                    let ratio = contrast(color.blend(wash), lane);
                    assert!(ratio >= 3.4, "waveform {color:?} on {lane:?}: {ratio:.3}");
                }
            }
        }
        assert!(rel_lum(p.waveform_rms_active) > rel_lum(p.waveform_rms_idle));
        let ruler = t.bg.blend(t.surface_card.opacity(0.65));
        for tick in [
            p.ruler_minor,
            p.ruler_major,
            p.ruler_keyframe_idr,
            p.ruler_keyframe_open_gop,
        ] {
            assert!(contrast(ruler.blend(tick), ruler) >= 3.4);
        }
        for (fg, bg) in [
            (p.overview_rail, p.overview_bg),
            (p.overview_segment, p.overview_rail),
            (p.overview_segment_zoomed, p.overview_rail),
            (
                p.overview_lens_border,
                p.overview_bg
                    .blend(p.overview_lens_backing)
                    .blend(p.overview_lens_bg),
            ),
            (
                p.overview_lens_border_hot,
                p.overview_bg
                    .blend(p.overview_lens_backing)
                    .blend(p.overview_lens_hot),
            ),
            (p.accent_strong, p.overview_segment.blend(p.marker_outline)),
            (p.handle_inactive, p.bg.blend(p.trim_inactive)),
            (p.ghost_playhead, t.handle_hover.blend(p.marker_outline)),
            (p.marker_pin, t.handle_hover.blend(p.marker_outline)),
            (p.snap_active, t.handle_hover.blend(p.marker_outline)),
            (t.text, t.handle_hover.blend(p.playhead_halo)),
        ] {
            assert!(contrast(bg.blend(fg), bg) >= 3.4, "{fg:?} on {bg:?}");
        }
    }

    #[test]
    fn keyframe_dots_selected_segments_and_slider_have_distinct_edges() {
        let t = Theme::dark();
        for row in [
            t.surface,
            t.surface.blend(t.element_hover),
            t.surface.blend(t.element_active),
        ] {
            assert!(contrast(t.control_outline, row) >= 3.4);
            assert!(contrast(t.text_muted, row) >= 4.5);
        }
        for surface in [
            t.surface_raised,
            t.input_bg,
            t.surface_card.blend(t.element_active),
        ] {
            assert!(contrast(t.control_outline, surface) >= 3.0);
        }
        assert!(contrast(t.track, t.surface) >= 3.4);
        assert!(contrast(t.accent_strong, t.track) >= 3.0);
        assert!(rel_lum(t.solid) <= 0.10);
    }

    #[test]
    fn faint_and_selected_metadata_meet_aa_on_raised_rows() {
        let t = Theme::dark();
        assert!(contrast(t.text_faint, t.surface_raised) >= 4.5);
        assert!(contrast(t.text_muted, t.surface_raised) >= 4.5);
    }

    #[test]
    fn dark_theme_passes_wcag_aa_contrast() {
        let t = Theme::dark();
        assert!(contrast(t.text, t.surface) >= 7.0);
        assert!(contrast(t.text_muted, t.surface) >= 4.5);
        assert!(contrast(t.text_faint, t.surface) >= 4.5);
        assert!(contrast(t.text_faint, t.surface_card) >= 4.5);
        assert!(contrast(t.on_solid, t.solid) >= 7.0);
        assert!(contrast(t.on_solid, t.solid_hover) >= 7.0);
        assert!(contrast(t.on_solid, t.solid_active) >= 7.0);
        assert!(rel_lum(t.solid) <= 0.12);
        assert!(contrast(t.accent_strong, t.surface) >= 7.0);
        assert!(contrast(t.snap_active, t.surface) >= 7.0);
        assert!(contrast(t.marker_pin, t.surface) >= 7.0);
        assert!(contrast(t.switch_on, t.input_bg) >= 4.5);
        assert!(contrast(t.switch_knob_on, t.switch_on) >= 3.0);
        assert!(contrast(t.switch_knob_off, t.input_bg) >= 3.0);
        // Monochrome switch: light active track with dark cutout knob.
        assert!(rel_lum(t.switch_knob_on) < rel_lum(t.switch_on));
        assert!(contrast(t.on_danger, t.danger_strong) >= 4.5);
        assert!(contrast(t.on_danger, t.danger_strong_hover) >= 5.5);
        assert!(contrast(t.on_danger, t.danger_strong_active) >= 4.5);
        assert_ne!(t.marker_pin, t.warning);
        assert_eq!(
            t.window_background_appearance(),
            WindowBackgroundAppearance::Opaque
        );
        assert!(t.ring.a > 0.25);
        let focus = t.focus_ring_shadows();
        assert_eq!(focus.len(), 2);
        assert_eq!(focus[0].spread_radius, px(3.0));
        assert_eq!(focus[1].spread_radius, px(1.0));
        assert_eq!(focus[1].color, t.surface);
        let inset_focus = t.focus_ring_inset_shadows();
        assert_eq!(inset_focus.len(), 2);
        assert!(inset_focus.iter().all(|s| s.inset));
        assert_eq!(inset_focus[0].spread_radius, px(3.0));
        assert_eq!(inset_focus[1].spread_radius, px(1.0));
        assert_eq!(inset_focus[1].color, t.surface);
    }

    #[test]
    fn no_hardcoded_text_sizes_in_ui_sources() {
        let sources = [
            ("ui_kit.rs", include_str!("ui_kit.rs")),
            ("timeline.rs", include_str!("timeline.rs")),
            ("main.rs", include_str!("main.rs")),
            ("settings_window.rs", include_str!("settings_window.rs")),
        ];
        let needle = ".text_size(px(";
        let mut violations = Vec::new();
        for (file, src) in sources {
            for (line_idx, line) in src.lines().enumerate() {
                let mut rest = line;
                while let Some(pos) = rest.find(needle) {
                    let after = &rest[pos + needle.len()..];
                    if after.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                        violations.push(format!("{file}:{}: {}", line_idx + 1, line.trim()));
                    }
                    rest = after;
                }
            }
        }
        assert!(
            violations.is_empty(),
            "hardcoded `.text_size(px(<digit>...))` calls found; use `Theme::TEXT_*` tokens:\n{}",
            violations.join("\n")
        );
    }

    #[test]
    fn no_hardcoded_color_literals_outside_theme() {
        let sources = [
            ("ui_kit.rs", include_str!("ui_kit.rs")),
            ("timeline.rs", include_str!("timeline.rs")),
            ("main.rs", include_str!("main.rs")),
            ("settings_window.rs", include_str!("settings_window.rs")),
        ];
        let needles = ["rgb(", "rgb_hsla(", "hsla("];
        let mut violations = Vec::new();
        for (file, src) in sources {
            for (line_idx, line) in src.lines().enumerate() {
                let trimmed = line.trim();
                if trimmed.starts_with("//") {
                    continue;
                }
                for needle in needles {
                    if let Some(pos) = trimmed.find(needle) {
                        let prev = trimmed[..pos].chars().next_back();
                        if !prev.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                            violations.push(format!("{file}:{}: {trimmed}", line_idx + 1));
                        }
                    }
                }
            }
        }
        assert!(
            violations.is_empty(),
            "hardcoded color literals found outside theme.rs; use Theme tokens:\n{}",
            violations.join("\n")
        );
    }
}
