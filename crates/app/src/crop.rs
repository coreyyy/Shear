use gpui::{CursorStyle, Modifiers, Pixels, Point};
use shear_domain::transcode::MIN_ENCODED_SIDE;
use shear_domain::{
    Crop, CropAspect, CropHandle, CropRatio, CropRect, DragRules, Edge, PictureArea,
};

const HANDLE_REACH: f64 = 12.0;
const DRAG_THRESHOLD: f64 = 3.0;
const SNAP_REACH: f64 = 6.0;

/// The crop as an edit in the history, which leaves out the export rotation. The crop keeps the
/// rotation it was made at, so turning the picture back brings the same box back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CropEdit {
    crop: Crop,
    rotation_cw: i32,
    is_on: bool,
}

impl CropEdit {
    pub(crate) fn new(crop: Crop, rotation_cw: i32) -> Self {
        Self {
            crop,
            rotation_cw,
            is_on: true,
        }
    }

    pub(crate) fn at(&self, rotation_cw: i32) -> Crop {
        let quarter_turns = (rotation_cw - self.rotation_cw).rem_euclid(360) / 90;
        self.crop.turned_cw(quarter_turns.unsigned_abs())
    }

    pub(crate) fn is_on(&self) -> bool {
        self.is_on
    }

    pub(crate) fn turned_on(self, is_on: bool) -> Self {
        Self { is_on, ..self }
    }

    /// What is left of the unturned picture, or `None` when nothing is cut away.
    pub(crate) fn kept(&self) -> Option<CropRect> {
        (self.is_on && self.crop.region().is_some()).then(|| self.at(0).rect())
    }
}

/// The crop a typed ratio or size makes of `crop`, or why it makes none.
pub(crate) fn typed_crop(text: &str, crop: Crop) -> Result<Crop, String> {
    if text.contains(':') {
        let ratio = CropRatio::parse(text).ok_or("Enter a ratio from 1:4 to 4:1")?;
        let made = crop.with_aspect(CropAspect::Ratio(ratio));
        let CropRect { width, height, .. } = made.rect();
        return match crop.with_size((width, height)) {
            Some(_) => Ok(made),
            None => Err(format!("This picture is too small for {text}")),
        };
    }
    let size = text
        .split_once(['x', 'X', '×'])
        .and_then(|(width, height)| Some((width.parse().ok()?, height.parse().ok()?)));
    let Some(size) = size else {
        return Err("Enter 21:9 or 1080x1350".to_owned());
    };
    crop.with_size(size).ok_or_else(|| {
        let whole = crop.reset().rect();
        let sides = |most: u32| format!("{}–{most}", MIN_ENCODED_SIDE.min(most));
        format!("Enter {} × {}", sides(whole.width), sides(whole.height))
    })
}

/// The pointer on the crop box. A drag stays here until the release puts it in the history.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CropGrip {
    Away,
    Over(CropHandle),
    Pressed(Press),
    Dragging {
        press: Press,
        crop: Crop,
        snapped: (bool, bool),
        was_playing: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Press {
    handle: CropHandle,
    at: (f64, f64),
    crop: Crop,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Stage {
    pub(crate) origin: (i32, i32),
    pub(crate) scale: f32,
    pub(crate) picture: PictureArea,
}

impl Stage {
    fn pointer(&self, position: Point<Pixels>) -> (f64, f64) {
        let physical = |p: Pixels, origin: i32| {
            f64::from(f32::from(p)) * f64::from(self.scale) - f64::from(origin)
        };
        (
            physical(position.x, self.origin.0),
            physical(position.y, self.origin.1),
        )
    }

    fn physical(&self, logical: f64) -> f64 {
        logical * f64::from(self.scale)
    }

    fn hit(&self, crop: Crop, position: Point<Pixels>) -> Option<CropHandle> {
        crop.hit_test(
            self.picture,
            self.pointer(position),
            self.physical(HANDLE_REACH),
        )
    }
}

impl CropGrip {
    pub(crate) fn is_held(&self) -> bool {
        matches!(self, Self::Pressed(_) | Self::Dragging { .. })
    }

    pub(crate) fn dragged_crop(&self) -> Option<Crop> {
        match self {
            Self::Dragging { crop, .. } => Some(*crop),
            _ => None,
        }
    }

    /// The axes on which a moved box sits in the picture's middle, unless snapping is off.
    pub(crate) fn snapped(&self) -> (bool, bool) {
        match self {
            Self::Dragging { snapped, .. } => *snapped,
            _ => (false, false),
        }
    }

    /// Whether the cursor changed.
    pub(crate) fn hover(&mut self, crop: Crop, position: Point<Pixels>, stage: &Stage) -> bool {
        let cursor = self.cursor();
        *self = stage.hit(crop, position).map_or(Self::Away, Self::Over);
        self.cursor() != cursor
    }

    pub(crate) fn press(&mut self, crop: Crop, position: Point<Pixels>, stage: &Stage) -> bool {
        *self = stage.hit(crop, position).map_or(Self::Away, |handle| {
            Self::Pressed(Press {
                handle,
                at: stage.pointer(position),
                crop,
            })
        });
        self.is_held()
    }

    pub(crate) fn drag_to(
        &mut self,
        position: Point<Pixels>,
        modifiers: Modifiers,
        stage: &Stage,
        playing: bool,
    ) -> bool {
        let before = *self;
        let (press, was_playing) = match before {
            Self::Away | Self::Over(_) => return false,
            Self::Pressed(press) => (press, playing),
            Self::Dragging {
                press, was_playing, ..
            } => (press, was_playing),
        };
        let (x, y) = stage.pointer(position);
        let delta = (x - press.at.0, y - press.at.1);
        if matches!(before, Self::Pressed(_))
            && delta.0.hypot(delta.1) < stage.physical(DRAG_THRESHOLD)
        {
            return false;
        }
        let snaps = press.handle == CropHandle::Move && !modifiers.alt;
        let rules = DragRules {
            keep_proportions: modifiers.shift,
            from_middle: modifiers.alt,
            snap_reach: if snaps {
                stage.physical(SNAP_REACH)
            } else {
                0.0
            },
        };
        let crop = press
            .crop
            .dragged(press.handle, delta, stage.picture, rules);
        *self = Self::Dragging {
            press,
            crop,
            snapped: if snaps {
                crop.is_centred()
            } else {
                (false, false)
            },
            was_playing,
        };
        *self != before
    }

    pub(crate) fn take_click(&mut self) -> bool {
        let clicked = matches!(self, Self::Pressed(_));
        if clicked {
            self.release();
        }
        clicked
    }

    /// Lets go of the box. Returns the crop a drag made and whether it had paused playback.
    pub(crate) fn release(&mut self) -> Option<(Crop, bool)> {
        let (press, dragged) = match *self {
            Self::Away | Self::Over(_) => return None,
            Self::Pressed(press) => (press, None),
            Self::Dragging {
                press,
                crop,
                was_playing,
                ..
            } => (press, Some((crop, was_playing))),
        };
        *self = Self::Over(press.handle);
        dragged
    }

    pub(crate) fn cursor(&self) -> CursorStyle {
        let handle = match self {
            Self::Away => return CursorStyle::PointingHand,
            Self::Over(handle) => handle,
            Self::Pressed(press) | Self::Dragging { press, .. } => &press.handle,
        };
        match handle {
            CropHandle::Move if self.dragged_crop().is_some() => CursorStyle::ClosedHand,
            CropHandle::Move => CursorStyle::OpenHand,
            CropHandle::Draw(..) => CursorStyle::Crosshair,
            CropHandle::Horizontal(_) => CursorStyle::ResizeLeftRight,
            CropHandle::Vertical(_) => CursorStyle::ResizeUpDown,
            CropHandle::Corner(Edge::Near, Edge::Near)
            | CropHandle::Corner(Edge::Far, Edge::Far) => CursorStyle::ResizeUpLeftDownRight,
            CropHandle::Corner(..) => CursorStyle::ResizeUpRightDownLeft,
        }
    }
}
