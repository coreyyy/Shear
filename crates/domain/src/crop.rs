use crate::transcode::MIN_ENCODED_SIDE;

/// A width to height from 1:4 to 4:1, in lowest terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CropRatio {
    width: u32,
    height: u32,
}

impl CropRatio {
    /// Reads a ratio as people write it, such as `21:9` or `2.39:1`, with up to two decimals.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (width, height) = text.split_once(':')?;
        let (width, height) = (hundredths(width)?, hundredths(height)?);
        let in_range = width > 0 && width.div_ceil(4) <= height && height.div_ceil(4) <= width;
        in_range.then(|| {
            let divisor = greatest_common_divisor(width, height);
            Self {
                width: width / divisor,
                height: height / divisor,
            }
        })
    }

    const fn swapped(self) -> Self {
        Self {
            width: self.height,
            height: self.width,
        }
    }

    #[must_use]
    pub fn label(self) -> String {
        let Self { width, height } = self;
        let (long, short) = (width.max(height), width.min(height));
        let written_as = |scale: u32| format!("{}:{}", width * scale, height * scale);
        match (long, short) {
            (7, 3) => written_as(3),
            (8, 5) => written_as(2),
            _ if long <= 10 || (long < 100 && 100 % short != 0) => written_as(1),
            _ => {
                let to_one = (f64::from(long) * 100.0 / f64::from(short)).round() / 100.0;
                if width > height {
                    format!("{to_one}:1")
                } else {
                    format!("1:{to_one}")
                }
            }
        }
    }
}

fn hundredths(text: &str) -> Option<u32> {
    let (whole, decimals) = text.split_once('.').unwrap_or((text, "0"));
    let is_number = |digits: &str| digits.bytes().all(|b| b.is_ascii_digit());
    if decimals.len() > 2 || !is_number(whole) || !is_number(decimals) {
        return None;
    }
    let decimals = decimals.parse::<u32>().ok()? * if decimals.len() == 1 { 10 } else { 1 };
    whole
        .parse::<u32>()
        .ok()?
        .checked_mul(100)?
        .checked_add(decimals)
}

const fn greatest_common_divisor(a: u32, b: u32) -> u32 {
    if b == 0 {
        a
    } else {
        greatest_common_divisor(b, a % b)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CropAspect {
    #[default]
    Free,
    Ratio(CropRatio),
}

impl CropAspect {
    pub const WIDE: Self = Self::of(16, 9);
    pub const TALL: Self = Self::of(9, 16);
    pub const SQUARE: Self = Self::of(1, 1);
    pub const PORTRAIT: Self = Self::of(4, 5);
    pub const PRESETS: [Self; 5] = [
        Self::Free,
        Self::WIDE,
        Self::TALL,
        Self::SQUARE,
        Self::PORTRAIT,
    ];

    const fn of(width: u32, height: u32) -> Self {
        Self::Ratio(CropRatio { width, height })
    }

    #[must_use]
    pub const fn swapped(self) -> Self {
        match self {
            Self::Free => Self::Free,
            Self::Ratio(ratio) => Self::Ratio(ratio.swapped()),
        }
    }

    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::Free => "Free".to_owned(),
            Self::Ratio(ratio) => ratio.label(),
        }
    }

    #[must_use]
    pub fn ratio(self) -> Option<f64> {
        match self {
            Self::Free => None,
            Self::Ratio(CropRatio { width, height }) => Some(f64::from(width) / f64::from(height)),
        }
    }
}

/// A crop in pixels of the picture as displayed, after rotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CropRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CropHandle {
    Move,
    Horizontal(Edge),
    Vertical(Edge),
    Corner(Edge, Edge),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Near,
    Far,
}

/// Where the picture sits in its window, in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PictureArea {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

impl PictureArea {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.width < 1.0 || self.height < 1.0
    }
}

/// A crop box over a picture. Its edges are always even, since the encoders take 4:2:0 video, and
/// inside the picture. It keeps its aspect to within that rounding, and no side goes under
/// [`MIN_ENCODED_SIDE`] unless the picture leaves the aspect no room for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crop {
    frame: (u32, u32),
    rect: CropRect,
    aspect: CropAspect,
}

impl Crop {
    /// The largest centred box of `aspect` in a picture of the displayed size `frame`, or `None`
    /// when there is no picture to crop.
    #[must_use]
    pub fn new(frame: (u32, u32), aspect: CropAspect) -> Option<Self> {
        let (width, height) = even_size(frame);
        if width == 0 || height == 0 {
            return None;
        }
        let whole = Self {
            frame,
            rect: CropRect {
                x: 0,
                y: 0,
                width,
                height,
            },
            aspect: CropAspect::Free,
        };
        Some(whole.with_aspect(aspect))
    }

    #[must_use]
    pub const fn rect(&self) -> CropRect {
        self.rect
    }

    #[must_use]
    pub const fn aspect(&self) -> CropAspect {
        self.aspect
    }

    #[must_use]
    pub fn region(&self) -> Option<CropRect> {
        let kept = (self.rect.width, self.rect.height);
        (kept != even_size(self.frame)).then_some(self.rect)
    }

    #[must_use]
    pub fn with_aspect(self, aspect: CropAspect) -> Self {
        let rect = aspect.ratio().map_or(self.rect, |ratio| {
            let limit = even_size(self.frame);
            let (width, height) = fit(ratio, f64::INFINITY, limit);
            let at = self.rect;
            CropRect {
                x: centred(at.x, at.width, width, limit.0),
                y: centred(at.y, at.height, height, limit.1),
                width,
                height,
            }
        });
        Self {
            rect,
            aspect,
            ..self
        }
    }

    /// The whole picture with no set shape.
    #[must_use]
    pub fn reset(self) -> Self {
        Self::new(self.frame, CropAspect::Free).unwrap_or(self)
    }

    /// Swaps width and height about the box's middle. A box that no longer fits becomes the
    /// largest one of its new shape.
    #[must_use]
    pub fn swapped(self) -> Self {
        let limit = even_size(self.frame);
        let at = self.rect;
        let aspect = self.aspect.swapped();
        let (width, height) = if at.height <= limit.0 && at.width <= limit.1 {
            (at.height, at.width)
        } else if let Some(ratio) = aspect.ratio() {
            fit(ratio, f64::INFINITY, limit)
        } else {
            let ratio = f64::from(at.height) / f64::from(at.width);
            let (width, height) = fit(ratio, f64::INFINITY, limit);
            (
                width.max(MIN_ENCODED_SIDE.min(limit.0)),
                height.max(MIN_ENCODED_SIDE.min(limit.1)),
            )
        };
        let rect = CropRect {
            x: centred(at.x, at.width, width, limit.0),
            y: centred(at.y, at.height, height, limit.1),
            width,
            height,
        };
        Self {
            rect,
            aspect,
            ..self
        }
    }

    /// Moves the box by pixels of the picture, as far as the picture lets it.
    #[must_use]
    pub fn moved(self, (dx, dy): (f64, f64)) -> Self {
        let limit = even_size(self.frame);
        let slide = |start: u32, len: u32, d: f64, limit: u32| {
            even(f64::from(start) + d).clamp(0.0, f64::from(limit - len)) as u32
        };
        let at = self.rect;
        let rect = CropRect {
            x: slide(at.x, at.width, dx, limit.0),
            y: slide(at.y, at.height, dy, limit.1),
            ..at
        };
        Self { rect, ..self }
    }

    #[must_use]
    pub fn turned_cw(self, quarter_turns: u32) -> Self {
        let turned = (0..quarter_turns % 4).fold(self, |crop, _| {
            let (_, limit_h) = even_size(crop.frame);
            let at = crop.rect;
            Self {
                frame: (crop.frame.1, crop.frame.0),
                rect: CropRect {
                    x: limit_h - (at.y + at.height),
                    y: at.x,
                    width: at.height,
                    height: at.width,
                },
                ..crop
            }
        });
        let on_its_side = quarter_turns % 2 == 1;
        if on_its_side && self.aspect != CropAspect::SQUARE {
            turned.with_aspect(self.aspect)
        } else {
            turned
        }
    }

    #[must_use]
    pub fn on_screen(&self, area: PictureArea) -> [f64; 4] {
        let sx = area.width / f64::from(self.frame.0);
        let sy = area.height / f64::from(self.frame.1);
        let CropRect {
            x,
            y,
            width,
            height,
        } = self.rect;
        [
            area.left + f64::from(x) * sx,
            area.top + f64::from(y) * sy,
            area.left + f64::from(x + width) * sx,
            area.top + f64::from(y + height) * sy,
        ]
    }

    #[must_use]
    pub fn hit_test(
        &self,
        area: PictureArea,
        pointer: (f64, f64),
        reach: f64,
    ) -> Option<CropHandle> {
        if area.is_empty() {
            return None;
        }
        let [left, top, right, bottom] = self.on_screen(area);
        let (px, py) = pointer;
        if px < left - reach || px > right + reach || py < top - reach || py > bottom + reach {
            return None;
        }
        let edge = |near: f64, far: f64, p: f64| {
            let reach = reach.min((far - near) / 3.0);
            if p <= near + reach {
                Some(Edge::Near)
            } else if p >= far - reach {
                Some(Edge::Far)
            } else {
                None
            }
        };
        Some(match (edge(left, right, px), edge(top, bottom, py)) {
            (None, None) => CropHandle::Move,
            (Some(h), None) => CropHandle::Horizontal(h),
            (None, Some(v)) => CropHandle::Vertical(v),
            (Some(h), Some(v)) => CropHandle::Corner(h, v),
        })
    }

    #[must_use]
    pub fn dragged(self, handle: CropHandle, delta: (f64, f64), area: PictureArea) -> Self {
        if area.is_empty() {
            return self;
        }
        let limit = even_size(self.frame);
        let at = self.rect;
        let dx = delta.0 * f64::from(self.frame.0) / area.width;
        let dy = delta.1 * f64::from(self.frame.1) / area.height;
        let (horizontal, vertical) = match handle {
            CropHandle::Move => return self.moved((dx, dy)),
            CropHandle::Horizontal(h) => (Some(h), None),
            CropHandle::Vertical(v) => (None, Some(v)),
            CropHandle::Corner(h, v) => (Some(h), Some(v)),
        };
        let pulled = |len: u32, edge: Option<Edge>, d: f64| {
            f64::from(len)
                + match edge {
                    Some(Edge::Near) => -d,
                    Some(Edge::Far) => d,
                    None => 0.0,
                }
        };
        let room = |start: u32, len: u32, edge: Option<Edge>, limit: u32| match edge {
            Some(Edge::Near) => start + len,
            Some(Edge::Far) => limit - start,
            None => limit,
        };
        let wanted = (
            pulled(at.width, horizontal, dx),
            pulled(at.height, vertical, dy),
        );
        let room = (
            room(at.x, at.width, horizontal, limit.0),
            room(at.y, at.height, vertical, limit.1),
        );
        let (width, height) = match self.aspect.ratio() {
            None => {
                let side = |wanted: f64, room: u32| {
                    let room = f64::from(room);
                    even(wanted).clamp(f64::from(MIN_ENCODED_SIDE).min(room), room) as u32
                };
                (side(wanted.0, room.0), side(wanted.1, room.1))
            }
            Some(ratio) => {
                let width = match handle {
                    CropHandle::Vertical(_) => wanted.1 * ratio,
                    CropHandle::Corner(..) => {
                        ratio * (wanted.0 * ratio + wanted.1) / (ratio * ratio + 1.0)
                    }
                    CropHandle::Horizontal(_) | CropHandle::Move => wanted.0,
                };
                fit(ratio, width, room)
            }
        };
        let place = |start: u32, len: u32, edge: Option<Edge>, new_len: u32, limit: u32| match edge
        {
            Some(Edge::Near) => start + len - new_len,
            Some(Edge::Far) => start,
            None => centred(start, len, new_len, limit),
        };
        let rect = CropRect {
            x: place(at.x, at.width, horizontal, width, limit.0),
            y: place(at.y, at.height, vertical, height, limit.1),
            width,
            height,
        };
        Self { rect, ..self }
    }
}

const fn even_size(frame: (u32, u32)) -> (u32, u32) {
    (frame.0 & !1, frame.1 & !1)
}

fn even(v: f64) -> f64 {
    (v / 2.0).round() * 2.0
}

fn fit(ratio: f64, width: f64, room: (u32, u32)) -> (u32, u32) {
    let largest = f64::from(room.0).min(f64::from(room.1) * ratio);
    let smallest = f64::from(MIN_ENCODED_SIDE) * ratio.max(1.0);
    let width = width.clamp(smallest.min(largest), largest);
    (even(width) as u32, even(width / ratio) as u32)
}

fn centred(start: u32, len: u32, new_len: u32, limit: u32) -> u32 {
    let shift = even((f64::from(len) - f64::from(new_len)) / 2.0);
    (f64::from(start) + shift).clamp(0.0, f64::from(limit - new_len)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: (u32, u32) = (1920, 1080);
    const AREA: PictureArea = PictureArea {
        left: 0.0,
        top: 100.0,
        width: 960.0,
        height: 540.0,
    };
    const ALL_HANDLES: [CropHandle; 9] = [
        CropHandle::Move,
        CropHandle::Horizontal(Edge::Near),
        CropHandle::Horizontal(Edge::Far),
        CropHandle::Vertical(Edge::Near),
        CropHandle::Vertical(Edge::Far),
        CropHandle::Corner(Edge::Near, Edge::Near),
        CropHandle::Corner(Edge::Near, Edge::Far),
        CropHandle::Corner(Edge::Far, Edge::Near),
        CropHandle::Corner(Edge::Far, Edge::Far),
    ];

    const fn rect(x: u32, y: u32, width: u32, height: u32) -> CropRect {
        CropRect {
            x,
            y,
            width,
            height,
        }
    }

    fn crop(aspect: CropAspect) -> Crop {
        Crop::new(FRAME, aspect).unwrap()
    }

    fn actual_size(frame: (u32, u32)) -> PictureArea {
        PictureArea {
            left: 0.0,
            top: 0.0,
            width: f64::from(frame.0),
            height: f64::from(frame.1),
        }
    }

    fn free_box() -> Crop {
        let near = CropHandle::Corner(Edge::Near, Edge::Near);
        let far = CropHandle::Corner(Edge::Far, Edge::Far);
        let boxed = crop(CropAspect::Free)
            .dragged(near, (200.0, 100.0), AREA)
            .dragged(far, (-360.0, -140.0), AREA);
        assert_eq!(boxed.rect(), rect(400, 200, 800, 600));
        boxed
    }

    #[test]
    fn a_ratio_reads_and_writes_as_people_do() {
        for (typed, label) in [
            ("16:9", "16:9"),
            ("1920:1080", "16:9"),
            ("4:5", "4:5"),
            ("2:2", "1:1"),
            ("21:9", "21:9"),
            ("9:21", "9:21"),
            ("16:10", "16:10"),
            ("1.85:1", "1.85:1"),
            ("2.39:1", "2.39:1"),
            ("1:2.39", "1:2.39"),
            ("2.4:1", "2.4:1"),
            ("1:4", "1:4"),
            ("4:1", "4:1"),
            ("256:135", "1.9:1"),
        ] {
            let ratio = CropRatio::parse(typed).unwrap();
            assert_eq!(ratio.label(), label, "{typed}");
        }
        let aspect = |typed| CropRatio::parse(typed).map(CropAspect::Ratio);
        assert_eq!(aspect("1080:1350"), Some(CropAspect::PORTRAIT));
        assert_eq!(aspect("0.8:1"), Some(CropAspect::PORTRAIT));
        for refused in [
            "",
            ":",
            "16",
            "16:",
            ":9",
            "16x9",
            "a:b",
            "-16:9",
            "+16:9",
            "1.:1",
            ".5:1",
            "0:0",
            "0:9",
            "16:0",
            "4.01:1",
            "1:4.01",
            "2.395:1",
            "1.2.3:1",
            "16:9:1",
            "99999999999:1",
        ] {
            assert_eq!(CropRatio::parse(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_new_box_is_the_largest_of_its_aspect_in_the_middle() {
        let at = |frame, aspect| Crop::new(frame, aspect).unwrap().rect();
        assert_eq!(at(FRAME, CropAspect::Free), rect(0, 0, 1920, 1080));
        assert_eq!(at(FRAME, CropAspect::WIDE), rect(0, 0, 1920, 1080));
        assert_eq!(at(FRAME, CropAspect::TALL), rect(656, 0, 608, 1080));
        assert_eq!(at(FRAME, CropAspect::SQUARE), rect(420, 0, 1080, 1080));
        assert_eq!(at(FRAME, CropAspect::PORTRAIT), rect(528, 0, 864, 1080));
        assert_eq!(
            at((1080, 1920), CropAspect::WIDE),
            rect(0, 656, 1080, 608),
            "16:9 in a portrait picture"
        );
        for frame in [(0, 0), (1, 1080), (1920, 1)] {
            assert_eq!(Crop::new(frame, CropAspect::Free), None, "{frame:?}");
        }
    }

    #[test]
    fn a_box_over_the_whole_picture_crops_nothing() {
        assert_eq!(crop(CropAspect::Free).region(), None);
        assert_eq!(crop(CropAspect::WIDE).region(), None);
        assert_eq!(
            crop(CropAspect::TALL).region(),
            Some(rect(656, 0, 608, 1080))
        );
        let odd = Crop::new((853, 481), CropAspect::Free).unwrap();
        assert_eq!(odd.rect(), rect(0, 0, 852, 480));
        assert_eq!(odd.region(), None);
    }

    #[test]
    fn switching_aspect_keeps_the_middle_until_the_picture_stops_it() {
        let right = free_box().dragged(CropHandle::Move, (300.0, 0.0), AREA);
        assert_eq!(right.rect(), rect(1000, 200, 800, 600));
        assert_eq!(
            right.with_aspect(CropAspect::TALL).rect(),
            rect(1096, 0, 608, 1080),
            "centred on x = 1400"
        );
        assert_eq!(
            right.with_aspect(CropAspect::SQUARE).rect(),
            rect(840, 0, 1080, 1080),
            "against the right side"
        );
        let freed = right
            .with_aspect(CropAspect::TALL)
            .with_aspect(CropAspect::Free);
        assert_eq!(freed.rect(), rect(1096, 0, 608, 1080));
        assert_eq!(freed.aspect(), CropAspect::Free);
    }

    #[test]
    fn swapping_turns_the_box_about_its_middle_and_back() {
        let swapped = free_box().swapped();
        assert_eq!(swapped.rect(), rect(500, 100, 600, 800));
        assert_eq!(swapped.aspect(), CropAspect::Free);
        assert_eq!(swapped.swapped(), free_box());

        let uneven = free_box().dragged(CropHandle::Horizontal(Edge::Far), (1.0, 0.0), AREA);
        assert_eq!(uneven.rect(), rect(400, 200, 802, 600));
        assert_eq!(uneven.swapped().swapped(), uneven, "no drift");

        let portrait = crop(CropAspect::PORTRAIT).swapped();
        assert_eq!(portrait.aspect().label(), "5:4");
        assert_eq!(portrait.rect(), rect(420, 108, 1080, 864));
        assert_eq!(
            crop(CropAspect::WIDE).swapped(),
            crop(CropAspect::TALL),
            "shrunk to fit"
        );
        assert_eq!(
            crop(CropAspect::Free).swapped().rect(),
            rect(656, 0, 608, 1080)
        );
        let strip =
            crop(CropAspect::Free).dragged(CropHandle::Vertical(Edge::Far), (0.0, -9e4), AREA);
        assert_eq!(strip.rect(), rect(0, 0, 1920, 160));
        assert_eq!(
            strip.swapped().rect(),
            rect(880, 0, 160, 1080),
            "no thinner than the smallest side"
        );
    }

    #[test]
    fn resetting_gives_the_whole_picture_and_no_shape() {
        let reset = crop(CropAspect::TALL).moved((40.0, 0.0)).reset();
        assert_eq!(reset, crop(CropAspect::Free));
    }

    #[test]
    fn turning_carries_the_box_with_the_picture() {
        let turned = free_box().turned_cw(1);
        assert_eq!(turned.rect(), rect(280, 400, 600, 800));
        assert_eq!(free_box().turned_cw(2).rect(), rect(720, 280, 800, 600));
        assert_eq!(turned.turned_cw(3), free_box());
        assert_eq!(free_box().turned_cw(4), free_box());
    }

    #[test]
    fn turning_keeps_the_chosen_ratio() {
        let small = crop(CropAspect::TALL)
            .dragged(CropHandle::Corner(Edge::Far, Edge::Far), (-9e4, -9e4), AREA)
            .dragged(CropHandle::Move, (200.0, 100.0), AREA);
        assert_eq!(small.rect(), rect(1056, 200, 160, 284));
        assert_eq!(small.turned_cw(2).rect(), rect(704, 596, 160, 284));
        let turned = small.turned_cw(1);
        assert_eq!(turned.aspect(), CropAspect::TALL);
        assert_eq!(turned.rect(), rect(0, 0, 1080, 1920));

        let square = crop(CropAspect::SQUARE).dragged(
            CropHandle::Corner(Edge::Far, Edge::Far),
            (-200.0, -200.0),
            AREA,
        );
        assert_eq!(square.rect(), rect(420, 0, 680, 680));
        assert_eq!(square.turned_cw(1).rect(), rect(400, 420, 680, 680));
    }

    #[test]
    fn the_box_maps_into_the_letterboxed_picture() {
        assert_eq!(free_box().on_screen(AREA), [200.0, 200.0, 600.0, 500.0]);
    }

    #[test]
    fn hit_testing_finds_corners_sides_middle_and_outside() {
        let hit = |x, y| free_box().hit_test(AREA, (x, y), 10.0);
        assert_eq!(
            hit(195.0, 205.0),
            Some(CropHandle::Corner(Edge::Near, Edge::Near))
        );
        assert_eq!(
            hit(604.0, 495.0),
            Some(CropHandle::Corner(Edge::Far, Edge::Far))
        );
        assert_eq!(hit(400.0, 203.0), Some(CropHandle::Vertical(Edge::Near)));
        assert_eq!(hit(598.0, 350.0), Some(CropHandle::Horizontal(Edge::Far)));
        assert_eq!(hit(400.0, 350.0), Some(CropHandle::Move));
        assert_eq!(hit(180.0, 350.0), None);
        assert_eq!(
            free_box().hit_test(PictureArea::default(), (0.0, 0.0), 10.0),
            None
        );
    }

    #[test]
    fn a_tiny_box_can_still_be_moved() {
        let far = CropHandle::Corner(Edge::Far, Edge::Far);
        let tiny = free_box().dragged(far, (-9e4, -9e4), AREA);
        assert_eq!(
            tiny.hit_test(AREA, (240.0, 240.0), 100.0),
            Some(CropHandle::Move)
        );
    }

    #[test]
    fn dragging_a_free_box_scales_to_picture_pixels_and_stays_even() {
        let moved = free_box().dragged(CropHandle::Move, (10.3, -20.0), AREA);
        assert_eq!(moved.rect(), rect(420, 160, 800, 600));
        let corner = CropHandle::Corner(Edge::Near, Edge::Far);
        let sized = free_box().dragged(corner, (50.0, 25.0), AREA);
        assert_eq!(sized.rect(), rect(500, 200, 700, 650));
    }

    #[test]
    fn dragging_a_free_box_stops_at_the_picture_and_the_smallest_side() {
        let moved = free_box().dragged(CropHandle::Move, (9e4, 9e4), AREA);
        assert_eq!(moved.rect(), rect(1120, 480, 800, 600));
        let far = CropHandle::Corner(Edge::Far, Edge::Far);
        let grown = free_box().dragged(far, (9e4, 9e4), AREA);
        assert_eq!(grown.rect(), rect(400, 200, 1520, 880));
        let crossed = free_box().dragged(far, (-9e4, -9e4), AREA);
        assert_eq!(crossed.rect(), rect(400, 200, 160, 160));
        let near = CropHandle::Corner(Edge::Near, Edge::Near);
        let crossed = free_box().dragged(near, (9e4, 9e4), AREA);
        assert_eq!(crossed.rect(), rect(1040, 640, 160, 160));
    }

    #[test]
    fn a_locked_corner_keeps_the_opposite_corner_and_the_ratio() {
        let wide = crop(CropAspect::WIDE);
        let far = CropHandle::Corner(Edge::Far, Edge::Far);
        let sized = wide.dragged(far, (-160.0, -90.0), AREA);
        assert_eq!(sized.rect(), rect(0, 0, 1600, 900));
        let near = CropHandle::Corner(Edge::Near, Edge::Near);
        let sized = wide.dragged(near, (160.0, 90.0), AREA);
        assert_eq!(sized.rect(), rect(320, 180, 1600, 900));
        let inset = sized.dragged(CropHandle::Move, (-160.0, 0.0), AREA);
        assert_eq!(inset.rect(), rect(0, 180, 1600, 900));
        assert_eq!(
            inset.dragged(far, (9e4, 9e4), AREA).rect(),
            rect(0, 180, 1600, 900)
        );
        assert_eq!(
            inset.dragged(far, (-9e4, -9e4), AREA).rect(),
            rect(0, 180, 284, 160)
        );
    }

    #[test]
    fn a_locked_side_grows_the_other_axis_evenly() {
        let square = crop(CropAspect::SQUARE).dragged(
            CropHandle::Corner(Edge::Far, Edge::Far),
            (-240.0, -240.0),
            AREA,
        );
        let square = square.dragged(CropHandle::Move, (0.0, 120.0), AREA);
        assert_eq!(square.rect(), rect(420, 240, 600, 600));
        let right = CropHandle::Horizontal(Edge::Far);
        assert_eq!(
            square.dragged(right, (100.0, 0.0), AREA).rect(),
            rect(420, 140, 800, 800)
        );
        let top = CropHandle::Vertical(Edge::Near);
        assert_eq!(
            square.dragged(top, (0.0, 100.0), AREA).rect(),
            rect(520, 440, 400, 400)
        );
        assert_eq!(
            square.dragged(right, (200.0, 0.0), AREA).rect(),
            rect(420, 40, 1000, 1000)
        );
    }

    #[test]
    fn no_operation_yields_an_odd_off_picture_undersized_or_misshapen_box() {
        let pulls = [-9e4, -333.3, -41.7, -7.0, 0.0, 13.9, 250.1, 9e4];
        for frame in [(1920, 1080), (1080, 1920), (3840, 2160), (853, 481)] {
            for aspect in CropAspect::PRESETS {
                let start = Crop::new(frame, aspect).unwrap();
                let mut boxes = vec![(start, aspect), (start.swapped(), aspect.swapped())];
                for handle in ALL_HANDLES {
                    for dx in pulls {
                        for dy in pulls {
                            let inset = start.dragged(
                                CropHandle::Corner(Edge::Near, Edge::Far),
                                (90.0, -70.0),
                                actual_size(frame),
                            );
                            let dragged = inset.dragged(handle, (dx, dy), actual_size(frame));
                            boxes.extend([
                                (dragged, aspect),
                                (dragged.turned_cw(1), aspect),
                                (dragged.turned_cw(3), aspect),
                                (dragged.moved((dx, dy)), aspect),
                                (dragged.swapped(), aspect.swapped()),
                                (dragged.reset(), CropAspect::Free),
                            ]);
                        }
                    }
                }
                for (made, aspect) in boxes {
                    let CropRect {
                        x,
                        y,
                        width,
                        height,
                    } = made.rect();
                    let (frame_w, frame_h) = made.frame;
                    let what = format!("{aspect:?} in {frame:?}: {made:?}");
                    assert!(
                        [x, y, width, height].iter().all(|v| v % 2 == 0),
                        "odd: {what}"
                    );
                    assert!(
                        x + width <= frame_w && y + height <= frame_h,
                        "off the picture: {what}"
                    );
                    assert!(width >= 160 && height >= 160, "undersized: {what}");
                    assert_eq!(made.aspect(), aspect);
                    if let Some(ratio) = aspect.ratio() {
                        let off = (f64::from(width) - f64::from(height) * ratio).abs();
                        assert!(off <= 1.0 + ratio, "misshapen: {what}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_picture_smaller_than_the_smallest_side_still_takes_a_crop() {
        let small = Crop::new((320, 120), CropAspect::Free).unwrap();
        let far = CropHandle::Corner(Edge::Far, Edge::Far);
        let least = small.dragged(far, (-9e4, -9e4), actual_size((320, 120)));
        assert_eq!(least.rect(), rect(0, 0, 160, 120));
        let tall = Crop::new((320, 240), CropAspect::TALL).unwrap();
        assert_eq!(tall.rect(), rect(92, 0, 136, 240));
        assert_eq!(tall.dragged(far, (-9e4, -9e4), AREA).rect(), tall.rect());
    }
}
