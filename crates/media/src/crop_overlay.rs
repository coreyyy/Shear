//! Draws the crop box over the video. The video is a native window that paints above the app's
//! own UI, so mpv draws the box, as ASS vector shapes on its OSD.

use std::fmt::Write as _;

use shear_domain::{Crop, PictureArea};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CropOverlay {
    pub crop: Crop,
    pub style: CropOverlayStyle,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CropOverlayStyle {
    Editing(EditingLook),
    Result,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EditingLook {
    pub scale: f64,
    pub dragging: bool,
    /// The axes on which the box has snapped to the picture's middle.
    pub snapped: (bool, bool),
    pub guide: CropGuide,
    pub hides_outside: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CropGuide {
    #[default]
    ThirdsWhileDragging,
    Thirds,
    Grid,
    Diagonal,
    GoldenRatio,
}

impl CropGuide {
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::ThirdsWhileDragging => Self::Thirds,
            Self::Thirds => Self::Grid,
            Self::Grid => Self::Diagonal,
            Self::Diagonal => Self::GoldenRatio,
            Self::GoldenRatio => Self::ThirdsWhileDragging,
        }
    }
}

const INK: &str = r"\1c&HEDEBEB&";
const SHADE: &str = r"\1c&H000000&\1a&H60&";
const BLACK: &str = r"\1c&H000000&\1a&H00&";
/// The dark edges of these two keep them visible on a bright picture.
const LINE: &str = r"\1c&HEDEBEB&\bord1\3c&H000000&\3a&H80&";
const GUIDE: &str = r"\1c&HEDEBEB&\1a&H90&\bord1\3c&H000000&\3a&HA0&";

impl CropOverlay {
    /// The overlay as ASS events, one per line, in units of physical window pixels.
    #[must_use]
    pub fn ass_events(&self, area: PictureArea) -> String {
        let mut out = String::new();
        if area.is_empty() {
            return out;
        }
        let [left, top, right, bottom] = self.crop.on_screen(area).map(|v| v.round() as i64);
        let (pic_l, pic_t) = (area.left.round() as i64, area.top.round() as i64);
        let (pic_r, pic_b) = (
            (area.left + area.width).round() as i64,
            (area.top + area.height).round() as i64,
        );
        let outside = [
            (pic_l, pic_t, pic_r, top),
            (pic_l, bottom, pic_r, pic_b),
            (pic_l, top, left, bottom),
            (right, top, pic_r, bottom),
        ];
        let CropOverlayStyle::Editing(EditingLook {
            scale,
            dragging,
            snapped,
            guide,
            hides_outside,
        }) = self.style
        else {
            shape(&mut out, BLACK, &outside);
            return out;
        };
        let unit = |logical: f64| ((logical * scale).round() as i64).max(1);
        shape(
            &mut out,
            if hides_outside { BLACK } else { SHADE },
            &outside,
        );

        let hair = unit(1.0);
        let lines = |near: i64, far: i64| {
            let at = |part: f64| near + ((far - near) as f64 * part).round() as i64;
            match guide {
                CropGuide::ThirdsWhileDragging if !dragging => vec![],
                CropGuide::ThirdsWhileDragging | CropGuide::Thirds => {
                    vec![at(1.0 / 3.0), at(2.0 / 3.0)]
                }
                CropGuide::GoldenRatio => vec![at(0.382), at(0.618)],
                CropGuide::Grid => {
                    let cell = unit(48.0);
                    let each_way = ((far - near) / 2 - hair) / cell;
                    (-each_way..=each_way).map(|i| at(0.5) + i * cell).collect()
                }
                CropGuide::Diagonal => vec![],
            }
        };
        let down = lines(left, right)
            .into_iter()
            .map(|x| (x, top, x + hair, bottom));
        let across = lines(top, bottom)
            .into_iter()
            .map(|y| (left, y, right, y + hair));
        shape(&mut out, GUIDE, &down.chain(across).collect::<Vec<_>>());
        if guide == CropGuide::Diagonal {
            let run = (right - left).min(bottom - top);
            let mut path = String::new();
            for (x, slant) in [(left, run - hair), (right - hair, hair - run)] {
                line(&mut path, (x, top), (x + slant, top + run), hair);
                line(&mut path, (x + slant, bottom - run), (x, bottom), hair);
            }
            drawing(&mut out, GUIDE, &path);
        }

        let (x, y) = ((pic_l + pic_r) / 2, (pic_t + pic_b) / 2);
        let middles = [
            snapped.0.then_some((x, pic_t, x + hair, pic_b)),
            snapped.1.then_some((pic_l, y, pic_r, y + hair)),
        ];
        let middles: Vec<_> = middles.into_iter().flatten().collect();
        shape(&mut out, LINE, &middles);

        let thick = unit(3.0);
        let arm = unit(18.0).min((right - left) / 3).min((bottom - top) / 3);
        let (mid_x, mid_y) = ((left + right) / 2, (top + bottom) / 2);
        shape(
            &mut out,
            LINE,
            &[
                (left, top, right, top + hair),
                (left, bottom - hair, right, bottom),
                (left, top, left + hair, bottom),
                (right - hair, top, right, bottom),
                (left, top, left + arm, top + thick),
                (left, top, left + thick, top + arm),
                (right - arm, top, right, top + thick),
                (right - thick, top, right, top + arm),
                (left, bottom - thick, left + arm, bottom),
                (left, bottom - arm, left + thick, bottom),
                (right - arm, bottom - thick, right, bottom),
                (right - thick, bottom - arm, right, bottom),
                (mid_x - arm / 2, top, mid_x + arm / 2, top + thick),
                (mid_x - arm / 2, bottom - thick, mid_x + arm / 2, bottom),
                (left, mid_y - arm / 2, left + thick, mid_y + arm / 2),
                (right - thick, mid_y - arm / 2, right, mid_y + arm / 2),
            ],
        );

        let size = self.crop.rect();
        let _ = write!(
            out,
            r"{{\an7\pos({},{})\fnSegoe UI Semibold\fs{}\bord{}\shad0{INK}\3c&H000000&\3a&H40&}}{} × {}",
            left + unit(10.0),
            top + unit(8.0),
            unit(16.0),
            unit(1.0),
            size.width,
            size.height,
        );
        out
    }
}

fn shape(out: &mut String, style: &str, rects: &[(i64, i64, i64, i64)]) {
    let mut path = String::new();
    for &(l, t, r, b) in rects.iter().filter(|(l, t, r, b)| r > l && b > t) {
        let _ = write!(path, "m {l} {t} l {r} {t} {r} {b} {l} {b} ");
    }
    drawing(out, style, &path);
}

/// A slanted line from its top end to its bottom end. That order winds it the same way as
/// [`shape`]'s rectangles, so where two lines cross they do not cut each other out.
fn line(path: &mut String, (x0, y0): (i64, i64), (x1, y1): (i64, i64), thick: i64) {
    let _ = write!(
        path,
        "m {x0} {y0} l {} {y0} {} {y1} {x1} {y1} ",
        x0 + thick,
        x1 + thick
    );
}

fn drawing(out: &mut String, style: &str, path: &str) {
    if !path.is_empty() {
        let _ = writeln!(
            out,
            r"{{\an7\pos(0,0)\bord0\shad0{style}\p1}}{}{{\p0}}",
            path.trim_end()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shear_domain::CropAspect;

    const FRAME: (u32, u32) = (1920, 1080);
    const AREA: PictureArea = PictureArea {
        left: 0.0,
        top: 100.0,
        width: 960.0,
        height: 540.0,
    };
    const LOOK: EditingLook = EditingLook {
        scale: 1.0,
        dragging: false,
        snapped: (false, false),
        guide: CropGuide::ThirdsWhileDragging,
        hides_outside: false,
    };
    const STILL: CropOverlayStyle = CropOverlayStyle::Editing(LOOK);
    const DRAGGING: CropOverlayStyle = CropOverlayStyle::Editing(EditingLook {
        dragging: true,
        ..LOOK
    });

    fn events(aspect: CropAspect, style: CropOverlayStyle) -> String {
        let crop = Crop::new(FRAME, aspect).unwrap();
        CropOverlay { crop, style }.ass_events(AREA)
    }

    const BESIDE_THE_SQUARE: [&str; 2] = [
        "m 0 100 l 210 100 210 640 0 640",
        "m 750 100 l 960 100 960 640 750 640",
    ];

    #[test]
    fn editing_dims_the_picture_outside_the_box_and_labels_its_size() {
        let events = events(CropAspect::SQUARE, STILL);
        let shade = events.lines().next().unwrap();
        assert!(shade.contains(SHADE), "{shade}");
        assert!(shade.contains(&BESIDE_THE_SQUARE.join(" ")), "{shade}");
        assert_eq!(shade.matches("m ").count(), 2, "nothing above or below");
        assert!(events.ends_with("1080 × 1080"));
    }

    #[test]
    fn the_result_is_black_outside_the_box_and_draws_nothing_else() {
        let events = events(CropAspect::SQUARE, CropOverlayStyle::Result);
        assert_eq!(events.lines().count(), 1, "{events}");
        assert!(events.contains(r"\1c&H000000&\1a&H00&"), "opaque: {events}");
        assert!(events.contains(&BESIDE_THE_SQUARE.join(" ")), "{events}");
        assert_eq!(events.matches("m ").count(), 2);
        assert!(!events.contains('×'));
    }

    #[test]
    fn a_box_over_the_whole_picture_covers_nothing() {
        assert_eq!(events(CropAspect::Free, CropOverlayStyle::Result), "");
        assert!(!events(CropAspect::Free, STILL).contains(SHADE));
    }

    #[test]
    fn the_grid_shows_only_while_dragging() {
        let grid = r"\1a&H90&";
        assert!(!events(CropAspect::SQUARE, STILL).contains(grid));
        assert!(events(CropAspect::SQUARE, DRAGGING).contains(grid));
    }

    #[test]
    fn a_chosen_guide_stays_on_the_box() {
        let lines = |aspect, guide| -> Vec<String> {
            let events = events(
                aspect,
                CropOverlayStyle::Editing(EditingLook { guide, ..LOOK }),
            );
            let guide = events.lines().find(|event| event.contains(GUIDE));
            guide.map_or_else(Vec::new, |event| {
                let (_, path) = event.split_once(r"\p1}m ").unwrap();
                let path = path.trim_end_matches(r"{\p0}");
                path.split(" m ").map(str::to_owned).collect()
            })
        };
        let square = |guide| lines(CropAspect::SQUARE, guide);
        assert!(square(CropGuide::ThirdsWhileDragging).is_empty());
        assert_eq!(
            square(CropGuide::Thirds),
            [
                "390 100 l 391 100 391 640 390 640",
                "570 100 l 571 100 571 640 570 640",
                "210 280 l 750 280 750 281 210 281",
                "210 460 l 750 460 750 461 210 461",
            ]
        );
        assert_eq!(
            square(CropGuide::GoldenRatio),
            [
                "416 100 l 417 100 417 640 416 640",
                "544 100 l 545 100 545 640 544 640",
                "210 306 l 750 306 750 307 210 307",
                "210 434 l 750 434 750 435 210 435",
            ]
        );
        let down = (0..11).map(|i| format!("{} 100", 240 + 48 * i));
        let across = (0..11).map(|i| format!("210 {}", 130 + 48 * i));
        let grid = square(CropGuide::Grid);
        let starts: Vec<_> = grid
            .iter()
            .map(|line| line.split(" l ").next().unwrap().to_owned())
            .collect();
        assert_eq!(starts, down.chain(across).collect::<Vec<_>>());
        assert_eq!(
            lines(CropAspect::Free, CropGuide::Diagonal),
            [
                "0 100 l 1 100 540 640 539 640",
                "539 100 l 540 100 1 640 0 640",
                "959 100 l 960 100 421 640 420 640",
                "420 100 l 421 100 960 640 959 640",
            ],
            "45 degrees from each corner"
        );
    }

    #[test]
    fn hiding_the_outside_keeps_the_box_to_drag() {
        let hidden = CropOverlayStyle::Editing(EditingLook {
            hides_outside: true,
            ..LOOK
        });
        let hidden = events(CropAspect::SQUARE, hidden);
        assert_eq!(
            hidden.replace(BLACK, SHADE),
            events(CropAspect::SQUARE, STILL)
        );
        let result = events(CropAspect::SQUARE, CropOverlayStyle::Result);
        assert!(hidden.starts_with(&result), "{hidden}");
    }

    #[test]
    fn a_snapped_axis_shows_a_line_through_the_whole_picture() {
        let lines = |snapped| {
            let look = EditingLook { snapped, ..LOOK };
            let events = events(CropAspect::SQUARE, CropOverlayStyle::Editing(look));
            [
                events.contains("m 480 100 l 481 100 481 640 480 640"),
                events.contains("m 0 370 l 960 370 960 371 0 371"),
            ]
        };
        assert_eq!(lines((false, false)), [false, false]);
        assert_eq!(lines((true, false)), [true, false]);
        assert_eq!(lines((false, true)), [false, true]);
    }

    #[test]
    fn nothing_is_drawn_before_the_picture_has_a_place() {
        let crop = Crop::new(FRAME, CropAspect::SQUARE).unwrap();
        for style in [STILL, DRAGGING, CropOverlayStyle::Result] {
            let overlay = CropOverlay { crop, style };
            assert_eq!(overlay.ass_events(PictureArea::default()), "");
        }
    }
}
