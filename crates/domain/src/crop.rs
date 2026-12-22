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
    /// Makes a new box, starting from this pixel of the picture.
    Draw(u32, u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Near,
    Far,
}

/// What the modifier keys ask of a drag.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DragRules {
    /// A free box keeps the proportions it has, and a new one is square.
    pub keep_proportions: bool,
    pub from_middle: bool,
    /// How close to the picture's middle a moved box is pulled onto it, in physical pixels.
    pub snap_reach: f64,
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
        let size = aspect
            .ratio()
            .map_or((self.rect.width, self.rect.height), |ratio| {
                fit(ratio, f64::INFINITY, even_size(self.frame))
            });
        self.resized(size, aspect)
    }

    /// A free box of this size about the current middle, moved only as far as the picture needs.
    /// Odd sides lose a pixel. `None` when a side is under [`MIN_ENCODED_SIDE`] or over the
    /// picture.
    #[must_use]
    pub fn with_size(self, (width, height): (u32, u32)) -> Option<Self> {
        let fits =
            |side: u32, picture: u32| (MIN_ENCODED_SIDE.min(picture)..=picture).contains(&side);
        (fits(width, self.frame.0) && fits(height, self.frame.1))
            .then(|| self.resized(even_size((width, height)), CropAspect::Free))
    }

    fn resized(self, (width, height): (u32, u32), aspect: CropAspect) -> Self {
        let limit = even_size(self.frame);
        let at = self.rect;
        Self {
            rect: CropRect {
                x: centred(at.x, at.width, width, limit.0),
                y: centred(at.y, at.height, height, limit.1),
                width,
                height,
            },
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
        let size = if at.height <= limit.0 && at.width <= limit.1 {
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
        self.resized(size, aspect)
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

    fn pixels_per_point(&self, area: PictureArea) -> (f64, f64) {
        (
            f64::from(self.frame.0) / area.width,
            f64::from(self.frame.1) / area.height,
        )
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
            (None, None) if self.region().is_none() => {
                let (limit, scale) = (even_size(self.frame), self.pixels_per_point(area));
                let pixel = |p: f64, limit: u32| even(p).clamp(0.0, f64::from(limit)) as u32;
                CropHandle::Draw(
                    pixel((px - area.left) * scale.0, limit.0),
                    pixel((py - area.top) * scale.1, limit.1),
                )
            }
            (None, None) => CropHandle::Move,
            (Some(h), None) => CropHandle::Horizontal(h),
            (None, Some(v)) => CropHandle::Vertical(v),
            (Some(h), Some(v)) => CropHandle::Corner(h, v),
        })
    }

    /// Which axes have the box in the picture's middle with room to leave it.
    #[must_use]
    pub fn is_centred(&self) -> (bool, bool) {
        let limit = even_size(self.frame);
        let at = self.rect;
        let is_centred =
            |start: u32, len: u32, limit: u32| len < limit && start == middle(len, limit);
        (
            is_centred(at.x, at.width, limit.0),
            is_centred(at.y, at.height, limit.1),
        )
    }

    #[must_use]
    pub fn dragged(
        self,
        handle: CropHandle,
        delta: (f64, f64),
        area: PictureArea,
        rules: DragRules,
    ) -> Self {
        if area.is_empty() {
            return self;
        }
        let limit = even_size(self.frame);
        let scale = self.pixels_per_point(area);
        let (dx, dy) = (delta.0 * scale.0, delta.1 * scale.1);
        let (at, horizontal, vertical) = match handle {
            CropHandle::Move => {
                let at = self.rect;
                let snapped = |start: u32, len: u32, d: f64, reach: f64, limit: u32| {
                    let to_middle = f64::from(middle(len, limit)) - f64::from(start);
                    if (d - to_middle).abs() <= reach {
                        to_middle
                    } else {
                        d
                    }
                };
                return self.moved((
                    snapped(at.x, at.width, dx, rules.snap_reach * scale.0, limit.0),
                    snapped(at.y, at.height, dy, rules.snap_reach * scale.1, limit.1),
                ));
            }
            CropHandle::Horizontal(h) => (self.rect, Some(h), None),
            CropHandle::Vertical(v) => (self.rect, None, Some(v)),
            CropHandle::Corner(h, v) => (self.rect, Some(h), Some(v)),
            CropHandle::Draw(x, y) => {
                let start = CropRect {
                    x,
                    y,
                    width: 0,
                    height: 0,
                };
                let towards = |d: f64| Some(if d < 0.0 { Edge::Near } else { Edge::Far });
                (start, towards(dx), towards(dy))
            }
        };
        let ratio = self.aspect.ratio().or_else(|| {
            rules.keep_proportions.then(|| match handle {
                CropHandle::Draw(..) => 1.0,
                _ => f64::from(at.width) / f64::from(at.height),
            })
        });
        let smallest = ratio.map_or(
            (MIN_ENCODED_SIDE.min(limit.0), MIN_ENCODED_SIDE.min(limit.1)),
            |ratio| fit(ratio, 0.0, limit),
        );
        let pulled = |len: u32, edge: Option<Edge>, d: f64| {
            let d = if rules.from_middle { d * 2.0 } else { d };
            f64::from(len)
                + match edge {
                    Some(Edge::Near) => -d,
                    Some(Edge::Far) => d,
                    None => 0.0,
                }
        };
        let room = |start: u32, len: u32, edge: Option<Edge>, limit: u32| match edge {
            _ if rules.from_middle => (2 * start + len).min(2 * (limit - start) - len),
            Some(Edge::Near) => start + len,
            Some(Edge::Far) => limit - start,
            None => limit,
        };
        let wanted = (
            pulled(at.width, horizontal, dx),
            pulled(at.height, vertical, dy),
        );
        let room = (
            room(at.x, at.width, horizontal, limit.0).max(smallest.0),
            room(at.y, at.height, vertical, limit.1).max(smallest.1),
        );
        let (width, height) = match ratio {
            None => {
                let side = |len: u32, wanted: f64, smallest: u32, room: u32| {
                    let side = even(wanted).clamp(f64::from(smallest), f64::from(room)) as u32;
                    // Even edges about an unmoved middle take a length that changes by fours.
                    if !rules.from_middle || side.abs_diff(len).is_multiple_of(4) {
                        side
                    } else if side < len {
                        side + 2
                    } else {
                        (side - 2).max(smallest)
                    }
                };
                (
                    side(at.width, wanted.0, smallest.0, room.0),
                    side(at.height, wanted.1, smallest.1, room.1),
                )
            }
            Some(ratio) => {
                let width = match (horizontal, vertical) {
                    (None, _) => wanted.1 * ratio,
                    (_, None) => wanted.0,
                    _ => ratio * (wanted.0 * ratio + wanted.1) / (ratio * ratio + 1.0),
                };
                fit(ratio, width, room)
            }
        };
        let place = |start: u32, len: u32, edge: Option<Edge>, new_len: u32, limit: u32| match edge
        {
            Some(Edge::Near) if !rules.from_middle => (start + len).saturating_sub(new_len),
            Some(Edge::Far) if !rules.from_middle => start.min(limit - new_len),
            _ => centred(start, len, new_len, limit),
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

/// Where a box of this length starts when it is in the picture's middle.
fn middle(len: u32, limit: u32) -> u32 {
    centred(0, limit, len, limit)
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
    const PLAIN: DragRules = DragRules {
        keep_proportions: false,
        from_middle: false,
        snap_reach: 0.0,
    };
    const SHIFT: DragRules = DragRules {
        keep_proportions: true,
        ..PLAIN
    };
    const ALT: DragRules = DragRules {
        from_middle: true,
        ..PLAIN
    };
    const SNAP: DragRules = DragRules {
        snap_reach: 6.0,
        ..PLAIN
    };
    const MODIFIED: [DragRules; 4] = [
        SHIFT,
        ALT,
        SNAP,
        DragRules {
            keep_proportions: true,
            ..ALT
        },
    ];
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
            .dragged(near, (200.0, 100.0), AREA, PLAIN)
            .dragged(far, (-360.0, -140.0), AREA, PLAIN);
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
        let right = free_box().dragged(CropHandle::Move, (300.0, 0.0), AREA, PLAIN);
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

        let uneven = free_box().dragged(CropHandle::Horizontal(Edge::Far), (1.0, 0.0), AREA, PLAIN);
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
        let strip = crop(CropAspect::Free).dragged(
            CropHandle::Vertical(Edge::Far),
            (0.0, -9e4),
            AREA,
            PLAIN,
        );
        assert_eq!(strip.rect(), rect(0, 0, 1920, 160));
        assert_eq!(
            strip.swapped().rect(),
            rect(880, 0, 160, 1080),
            "no thinner than the smallest side"
        );
    }

    #[test]
    fn a_typed_size_keeps_the_middle_and_is_never_changed_to_fit() {
        let typed = |size| free_box().with_size(size);
        assert_eq!(typed((400, 300)).unwrap().rect(), rect(600, 350, 400, 300));
        let tall = crop(CropAspect::TALL).with_size((1000, 1000)).unwrap();
        assert_eq!(tall.rect(), rect(460, 40, 1000, 1000));
        assert_eq!(tall.aspect(), CropAspect::Free);
        assert_eq!(
            typed((1800, 1000)).unwrap().rect(),
            rect(0, 0, 1800, 1000),
            "stopped by the picture"
        );
        assert_eq!(
            typed((401, 301)).unwrap().rect(),
            rect(600, 350, 400, 300),
            "odd sides"
        );
        assert_eq!(typed(FRAME).unwrap().region(), None);
        for refused in [(1921, 1080), (1920, 1081), (159, 400), (400, 159), (0, 0)] {
            assert_eq!(typed(refused), None, "{refused:?}");
        }
        let small = Crop::new((321, 121), CropAspect::Free).unwrap();
        assert_eq!(
            small.with_size((200, 121)).unwrap().rect(),
            rect(60, 0, 200, 120)
        );
        assert_eq!(small.with_size((200, 119)), None);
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
            .dragged(
                CropHandle::Corner(Edge::Far, Edge::Far),
                (-9e4, -9e4),
                AREA,
                PLAIN,
            )
            .dragged(CropHandle::Move, (200.0, 100.0), AREA, PLAIN);
        assert_eq!(small.rect(), rect(1056, 200, 160, 284));
        assert_eq!(small.turned_cw(2).rect(), rect(704, 596, 160, 284));
        let turned = small.turned_cw(1);
        assert_eq!(turned.aspect(), CropAspect::TALL);
        assert_eq!(turned.rect(), rect(0, 0, 1080, 1920));

        let square = crop(CropAspect::SQUARE).dragged(
            CropHandle::Corner(Edge::Far, Edge::Far),
            (-200.0, -200.0),
            AREA,
            PLAIN,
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
        let tiny = free_box().dragged(far, (-9e4, -9e4), AREA, PLAIN);
        assert_eq!(
            tiny.hit_test(AREA, (240.0, 240.0), 100.0),
            Some(CropHandle::Move)
        );
    }

    #[test]
    fn dragging_a_free_box_scales_to_picture_pixels_and_stays_even() {
        let moved = free_box().dragged(CropHandle::Move, (10.3, -20.0), AREA, PLAIN);
        assert_eq!(moved.rect(), rect(420, 160, 800, 600));
        let corner = CropHandle::Corner(Edge::Near, Edge::Far);
        let sized = free_box().dragged(corner, (50.0, 25.0), AREA, PLAIN);
        assert_eq!(sized.rect(), rect(500, 200, 700, 650));
    }

    #[test]
    fn dragging_a_free_box_stops_at_the_picture_and_the_smallest_side() {
        let moved = free_box().dragged(CropHandle::Move, (9e4, 9e4), AREA, PLAIN);
        assert_eq!(moved.rect(), rect(1120, 480, 800, 600));
        let far = CropHandle::Corner(Edge::Far, Edge::Far);
        let grown = free_box().dragged(far, (9e4, 9e4), AREA, PLAIN);
        assert_eq!(grown.rect(), rect(400, 200, 1520, 880));
        let crossed = free_box().dragged(far, (-9e4, -9e4), AREA, PLAIN);
        assert_eq!(crossed.rect(), rect(400, 200, 160, 160));
        let near = CropHandle::Corner(Edge::Near, Edge::Near);
        let crossed = free_box().dragged(near, (9e4, 9e4), AREA, PLAIN);
        assert_eq!(crossed.rect(), rect(1040, 640, 160, 160));
    }

    #[test]
    fn a_locked_corner_keeps_the_opposite_corner_and_the_ratio() {
        let wide = crop(CropAspect::WIDE);
        let far = CropHandle::Corner(Edge::Far, Edge::Far);
        let sized = wide.dragged(far, (-160.0, -90.0), AREA, PLAIN);
        assert_eq!(sized.rect(), rect(0, 0, 1600, 900));
        let near = CropHandle::Corner(Edge::Near, Edge::Near);
        let sized = wide.dragged(near, (160.0, 90.0), AREA, PLAIN);
        assert_eq!(sized.rect(), rect(320, 180, 1600, 900));
        let inset = sized.dragged(CropHandle::Move, (-160.0, 0.0), AREA, PLAIN);
        assert_eq!(inset.rect(), rect(0, 180, 1600, 900));
        assert_eq!(
            inset.dragged(far, (9e4, 9e4), AREA, PLAIN).rect(),
            rect(0, 180, 1600, 900)
        );
        assert_eq!(
            inset.dragged(far, (-9e4, -9e4), AREA, PLAIN).rect(),
            rect(0, 180, 284, 160)
        );
    }

    #[test]
    fn a_locked_side_grows_the_other_axis_evenly() {
        let square = crop(CropAspect::SQUARE).dragged(
            CropHandle::Corner(Edge::Far, Edge::Far),
            (-240.0, -240.0),
            AREA,
            PLAIN,
        );
        let square = square.dragged(CropHandle::Move, (0.0, 120.0), AREA, PLAIN);
        assert_eq!(square.rect(), rect(420, 240, 600, 600));
        let right = CropHandle::Horizontal(Edge::Far);
        assert_eq!(
            square.dragged(right, (100.0, 0.0), AREA, PLAIN).rect(),
            rect(420, 140, 800, 800)
        );
        let top = CropHandle::Vertical(Edge::Near);
        assert_eq!(
            square.dragged(top, (0.0, 100.0), AREA, PLAIN).rect(),
            rect(520, 440, 400, 400)
        );
        assert_eq!(
            square.dragged(right, (200.0, 0.0), AREA, PLAIN).rect(),
            rect(420, 40, 1000, 1000)
        );
    }

    #[test]
    fn keeping_proportions_resizes_a_free_box_as_one() {
        let drag = |handle, delta| free_box().dragged(handle, delta, AREA, SHIFT);
        let far = CropHandle::Corner(Edge::Far, Edge::Far);
        assert_eq!(drag(far, (-100.0, 0.0)).rect(), rect(400, 200, 672, 504));
        assert_eq!(drag(far, (0.0, 0.0)), free_box());
        assert_eq!(drag(far, (9e4, 9e4)).rect(), rect(400, 200, 1174, 880));
        assert_eq!(drag(far, (-9e4, -9e4)).rect(), rect(400, 200, 214, 160));
        let right = CropHandle::Horizontal(Edge::Far);
        assert_eq!(drag(right, (-100.0, 0.0)).rect(), rect(400, 276, 600, 450));
        assert_eq!(drag(right, (-100.0, 0.0)).aspect(), CropAspect::Free);
    }

    #[test]
    fn dragging_from_the_middle_keeps_the_middle() {
        let drag = |handle, delta| free_box().dragged(handle, delta, AREA, ALT).rect();
        let near = CropHandle::Corner(Edge::Near, Edge::Near);
        let far = CropHandle::Corner(Edge::Far, Edge::Far);
        assert_eq!(drag(far, (50.0, 25.0)), rect(300, 150, 1000, 700));
        assert_eq!(drag(near, (-50.0, -25.0)), rect(300, 150, 1000, 700));
        assert_eq!(drag(far, (9e4, 9e4)), rect(0, 0, 1600, 1000));
        assert_eq!(drag(far, (-9e4, -9e4)), rect(720, 420, 160, 160));
        let top = CropHandle::Vertical(Edge::Near);
        assert_eq!(drag(top, (0.0, 50.0)), rect(400, 300, 800, 400));

        for handle in ALL_HANDLES.into_iter().skip(1) {
            for pull in [-150.0, -7.5, -0.5, 0.5, 8.5, 33.0, 400.0] {
                let made = drag(handle, (pull, pull));
                let middle = (made.x + made.width / 2, made.y + made.height / 2);
                assert_eq!(middle, (800, 500), "{handle:?} by {pull}: {made:?}");
            }
        }
        let square = free_box()
            .with_aspect(CropAspect::SQUARE)
            .dragged(far, (-100.0, -100.0), AREA, PLAIN)
            .dragged(CropHandle::Move, (0.0, 60.0), AREA, PLAIN);
        assert_eq!(square.rect(), rect(260, 120, 880, 880));
        assert_eq!(
            square.dragged(far, (9e4, 9e4), AREA, ALT).rect(),
            rect(180, 40, 1040, 1040),
            "both sides stop with the nearest edge"
        );
    }

    #[test]
    fn a_moved_box_snaps_to_the_middle_on_each_axis() {
        let drag = |delta, rules| free_box().dragged(CropHandle::Move, delta, AREA, rules);
        let near = drag((75.0, 0.0), SNAP);
        assert_eq!(near.rect(), rect(560, 200, 800, 600));
        assert_eq!(near.is_centred(), (true, false));
        assert_eq!(drag((73.0, 0.0), SNAP).rect(), rect(546, 200, 800, 600));
        assert_eq!(drag((75.0, 0.0), PLAIN).rect(), rect(550, 200, 800, 600));
        let both = drag((85.0, 15.0), SNAP);
        assert_eq!(both.rect(), rect(560, 240, 800, 600));
        assert_eq!(both.is_centred(), (true, true));
        assert_eq!(
            crop(CropAspect::SQUARE).is_centred(),
            (true, false),
            "it fills the height, so it cannot move there"
        );
    }

    #[test]
    fn a_drag_inside_the_whole_picture_draws_a_new_box() {
        let whole = crop(CropAspect::Free);
        let handle = whole.hit_test(AREA, (300.4, 250.0), 10.0).unwrap();
        assert_eq!(handle, CropHandle::Draw(600, 300));
        assert_eq!(
            whole.hit_test(AREA, (2.0, 370.0), 10.0),
            Some(CropHandle::Horizontal(Edge::Near)),
            "the sides still resize"
        );

        let draw = |crop: Crop, delta, rules| crop.dragged(handle, delta, AREA, rules).rect();
        let (there, back) = ((200.0, 100.0), (-200.0, -100.0));
        assert_eq!(draw(whole, there, PLAIN), rect(600, 300, 400, 200));
        assert_eq!(draw(whole, back, PLAIN), rect(200, 100, 400, 200));
        assert_eq!(draw(whole, there, SHIFT), rect(600, 300, 300, 300));
        assert_eq!(draw(whole, there, ALT), rect(200, 100, 800, 400));
        assert_eq!(draw(whole, (9e4, -9e4), PLAIN), rect(600, 0, 1320, 300));
        assert_eq!(draw(whole, (3.0, 3.0), PLAIN), rect(600, 300, 160, 160));
        let wide = crop(CropAspect::WIDE);
        assert_eq!(
            draw(wide, (160.0, 90.0), PLAIN),
            rect(600, 300, 320, 180),
            "in the chosen shape"
        );

        let corner = CropHandle::Draw(1900, 1060);
        assert_eq!(
            whole.dragged(corner, (5.0, 5.0), AREA, PLAIN).rect(),
            rect(1760, 920, 160, 160),
            "pushed back into the picture"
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
                                PLAIN,
                            );
                            let drag =
                                |rules| inset.dragged(handle, (dx, dy), actual_size(frame), rules);
                            boxes.extend(MODIFIED.map(|rules| (drag(rules), aspect)));
                            let dragged = drag(PLAIN);
                            boxes.extend([
                                (dragged, aspect),
                                (dragged.turned_cw(1), aspect),
                                (dragged.turned_cw(3), aspect),
                                (dragged.moved((dx, dy)), aspect),
                                (dragged.swapped(), aspect.swapped()),
                                (dragged.reset(), CropAspect::Free),
                            ]);
                            let typed = (dx.abs() as u32, dy.abs() as u32);
                            let sized = dragged.with_size(typed);
                            boxes.extend(sized.map(|made| (made, CropAspect::Free)));
                        }
                    }
                }
                let limit = (frame.0 & !1, frame.1 & !1);
                for (x, y) in [(0, 0), (limit.0, 40), (limit.0 / 4 * 2, limit.1)] {
                    for dx in pulls {
                        for dy in pulls {
                            for rules in MODIFIED.into_iter().chain([PLAIN]) {
                                let draw = CropHandle::Draw(x, y);
                                let area = actual_size(frame);
                                boxes.push((start.dragged(draw, (dx, dy), area, rules), aspect));
                            }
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
        let least = small.dragged(far, (-9e4, -9e4), actual_size((320, 120)), PLAIN);
        assert_eq!(least.rect(), rect(0, 0, 160, 120));
        let tall = Crop::new((320, 240), CropAspect::TALL).unwrap();
        assert_eq!(tall.rect(), rect(92, 0, 136, 240));
        assert_eq!(
            tall.dragged(far, (-9e4, -9e4), AREA, PLAIN).rect(),
            tall.rect()
        );
    }
}
