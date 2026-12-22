use gpui::{Hsla, InteractiveElement as _, SharedString, Styled as _, Svg, px, svg};

/// Typed ISC-licensed Lucide SVG glyphs embedded directly into the Shear binary
/// and rendered through upstream `gpui 0.3.0`'s `svg().data(...)` API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    Scissors,
    PlaySolid,
    PauseSolid,
    SkipBack,
    SkipForward,
    Rewind,
    FastForward,
    MonitorPlay,
    Plus,
    Minus,
    Repeat,
    Diamond,
    DiamondFilled,
    VolumeOn,
    VolumeOff,
    FolderOpen,
    Undo,
    Redo,
    PanelRight,
    Trash,
    Warning,
    Check,
    Close,
    WinMin,
    WinMax,
    WinRestore,
    WinClose,
    Film,
    ZoomIn,
    ZoomOut,
    Bookmark,
    Copy,
    AudioLines,
    Captions,
    MapPin,
    Database,
    ChevronDown,
    ChevronUp,
    Layers,
    Magnet,
    ArrowUp,
    ArrowDown,
    GripVertical,
    Gauge,
    FullScreen,
    ExitFullScreen,
    Settings,
}

impl Glyph {
    #[must_use]
    pub const fn bytes(self) -> &'static [u8] {
        match self {
            Self::Scissors => include_bytes!("../assets/icons/scissors.svg"),
            Self::PlaySolid => include_bytes!("../assets/icons/play-solid.svg"),
            Self::PauseSolid => include_bytes!("../assets/icons/pause-solid.svg"),
            Self::SkipBack => include_bytes!("../assets/icons/skip-back.svg"),
            Self::SkipForward => include_bytes!("../assets/icons/skip-forward.svg"),
            Self::Rewind => include_bytes!("../assets/icons/rewind.svg"),
            Self::FastForward => include_bytes!("../assets/icons/fast-forward.svg"),
            Self::MonitorPlay => include_bytes!("../assets/icons/monitor-play.svg"),
            Self::Plus => include_bytes!("../assets/icons/plus.svg"),
            Self::Minus => include_bytes!("../assets/icons/minus.svg"),
            Self::Repeat => include_bytes!("../assets/icons/repeat.svg"),
            Self::Diamond => include_bytes!("../assets/icons/diamond.svg"),
            Self::DiamondFilled => include_bytes!("../assets/icons/diamond-filled.svg"),
            Self::VolumeOn => include_bytes!("../assets/icons/volume-2.svg"),
            Self::VolumeOff => include_bytes!("../assets/icons/volume-x.svg"),
            Self::FolderOpen => include_bytes!("../assets/icons/folder-open.svg"),
            Self::Undo => include_bytes!("../assets/icons/undo-2.svg"),
            Self::Redo => include_bytes!("../assets/icons/redo-2.svg"),
            Self::PanelRight => include_bytes!("../assets/icons/panel-right.svg"),
            Self::Trash => include_bytes!("../assets/icons/trash.svg"),
            Self::Warning => include_bytes!("../assets/icons/triangle-alert.svg"),
            Self::Check => include_bytes!("../assets/icons/check.svg"),
            Self::Close => include_bytes!("../assets/icons/x.svg"),
            Self::WinMin => include_bytes!("../assets/icons/win-min.svg"),
            Self::WinMax => include_bytes!("../assets/icons/win-max.svg"),
            Self::WinRestore => include_bytes!("../assets/icons/win-restore.svg"),
            Self::WinClose => include_bytes!("../assets/icons/win-close.svg"),
            Self::Film => include_bytes!("../assets/icons/film.svg"),
            Self::ZoomIn => include_bytes!("../assets/icons/zoom-in.svg"),
            Self::ZoomOut => include_bytes!("../assets/icons/zoom-out.svg"),
            Self::Bookmark => include_bytes!("../assets/icons/bookmark.svg"),
            Self::Copy => include_bytes!("../assets/icons/copy.svg"),
            Self::AudioLines => include_bytes!("../assets/icons/audio-lines.svg"),
            Self::Captions => include_bytes!("../assets/icons/captions.svg"),
            Self::MapPin => include_bytes!("../assets/icons/map-pin.svg"),
            Self::Database => include_bytes!("../assets/icons/database.svg"),
            Self::ChevronDown => include_bytes!("../assets/icons/chevron-down.svg"),
            Self::ChevronUp => include_bytes!("../assets/icons/chevron-up.svg"),
            Self::Layers => include_bytes!("../assets/icons/layers.svg"),
            Self::Magnet => include_bytes!("../assets/icons/magnet.svg"),
            Self::ArrowUp => include_bytes!("../assets/icons/arrow-up.svg"),
            Self::ArrowDown => include_bytes!("../assets/icons/arrow-down.svg"),
            Self::GripVertical => include_bytes!("../assets/icons/grip-vertical.svg"),
            Self::Gauge => include_bytes!("../assets/icons/gauge.svg"),
            Self::FullScreen => include_bytes!("../assets/icons/maximize-2.svg"),
            Self::ExitFullScreen => include_bytes!("../assets/icons/minimize-2.svg"),
            Self::Settings => include_bytes!("../assets/icons/settings.svg"),
        }
    }
}

/// Paints an embedded Lucide SVG glyph at `size_px` tinted with `color`.
#[must_use]
pub fn icon(glyph: Glyph, size_px: f32, color: Hsla) -> Svg {
    svg()
        .data(glyph.bytes())
        .size(px(size_px))
        .flex_none()
        .text_color(color)
}

/// Paints an embedded SVG glyph tinted with `color` that transitions to `hover_color`
/// whenever the enclosing `group_name` container is hovered.
#[must_use]
pub fn icon_tinted(
    glyph: Glyph,
    size_px: f32,
    color: Hsla,
    group_name: impl Into<SharedString>,
    hover_color: Hsla,
) -> Svg {
    icon(glyph, size_px, color).group_hover(group_name, move |s| s.text_color(hover_color))
}

#[cfg(test)]
mod tests {
    use super::Glyph;

    #[test]
    fn new_lucide_glyphs_embed_valid_distinct_svgs() {
        let glyphs = [
            Glyph::ChevronDown,
            Glyph::ChevronUp,
            Glyph::Layers,
            Glyph::Magnet,
            Glyph::ArrowUp,
            Glyph::ArrowDown,
            Glyph::GripVertical,
            Glyph::Gauge,
            Glyph::Minus,
            Glyph::FullScreen,
            Glyph::ExitFullScreen,
            Glyph::Settings,
        ];

        let mut seen: Vec<&[u8]> = Vec::with_capacity(glyphs.len());
        for glyph in glyphs {
            let bytes = glyph.bytes();
            assert!(!bytes.is_empty(), "{glyph:?} SVG must not be empty");
            let text = std::str::from_utf8(bytes)
                .unwrap_or_else(|err| panic!("{glyph:?} SVG must be valid UTF-8: {err}"));
            let trimmed = text.trim();
            assert!(
                trimmed.starts_with("<svg ") && trimmed.ends_with("</svg>"),
                "{glyph:?} must be a complete <svg> document"
            );
            assert!(
                trimmed.contains("xmlns=\"http://www.w3.org/2000/svg\""),
                "{glyph:?} must declare the SVG namespace"
            );
            assert!(
                trimmed.contains("viewBox=\"0 0 24 24\""),
                "{glyph:?} must use the 24x24 Lucide viewBox"
            );
            assert!(
                trimmed.contains("stroke=\"currentColor\""),
                "{glyph:?} must stroke with currentColor for GPUI tinting"
            );
            assert!(
                trimmed.contains("<path ") || trimmed.contains("<circle "),
                "{glyph:?} must contain vector geometry"
            );
            assert!(
                !seen.contains(&bytes),
                "{glyph:?} must not duplicate another glyph's embedded SVG"
            );
            seen.push(bytes);
        }
    }
}
