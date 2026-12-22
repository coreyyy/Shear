use gpui::{CursorStyle, Pixels, Point};
use shear_domain::{Crop, CropAspect, CropHandle, Edge, PictureArea};

const HANDLE_REACH: f64 = 12.0;
const DRAG_THRESHOLD: f64 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CropEdit {
    crop: Crop,
    grip: Grip,
    is_on: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Grip {
    Away,
    Over(CropHandle),
    Pressed(Press),
    Dragging { press: Press, was_playing: bool },
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Press {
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
}

impl CropEdit {
    pub(crate) fn new(crop: Crop) -> Self {
        Self {
            crop,
            grip: Grip::Away,
            is_on: true,
        }
    }

    pub(crate) fn is_on(&self) -> bool {
        self.is_on
    }

    pub(crate) fn turned_on(self, is_on: bool) -> Self {
        Self {
            is_on,
            ..Self::new(self.crop)
        }
    }

    pub(crate) fn crop(&self) -> Crop {
        self.crop
    }

    pub(crate) fn with_aspect(self, aspect: CropAspect) -> Self {
        if !self.is_on && aspect == self.crop.aspect() {
            return self.turned_on(true);
        }
        Self::new(self.crop.with_aspect(aspect))
    }

    pub(crate) fn turned_cw(self, quarter_turns: u32) -> Self {
        Self::new(self.crop.turned_cw(quarter_turns)).turned_on(self.is_on)
    }

    pub(crate) fn is_held(&self) -> bool {
        matches!(self.grip, Grip::Pressed(_) | Grip::Dragging { .. })
    }

    pub(crate) fn is_dragging(&self) -> bool {
        matches!(self.grip, Grip::Dragging { .. })
    }

    fn hit(&self, position: Point<Pixels>, stage: &Stage) -> Option<CropHandle> {
        self.crop.hit_test(
            stage.picture,
            stage.pointer(position),
            stage.physical(HANDLE_REACH),
        )
    }

    pub(crate) fn hover(&mut self, position: Point<Pixels>, stage: &Stage) -> bool {
        let grip = self.hit(position, stage).map_or(Grip::Away, Grip::Over);
        std::mem::replace(&mut self.grip, grip) != grip
    }

    pub(crate) fn press(&mut self, position: Point<Pixels>, stage: &Stage) -> bool {
        self.grip = self.hit(position, stage).map_or(Grip::Away, |handle| {
            Grip::Pressed(Press {
                handle,
                at: stage.pointer(position),
                crop: self.crop,
            })
        });
        self.is_held()
    }

    pub(crate) fn drag_to(
        &mut self,
        position: Point<Pixels>,
        stage: &Stage,
        playing: bool,
    ) -> bool {
        let before = *self;
        let (press, was_playing) = match self.grip {
            Grip::Away | Grip::Over(_) => return false,
            Grip::Pressed(press) => (press, playing),
            Grip::Dragging { press, was_playing } => (press, was_playing),
        };
        let (x, y) = stage.pointer(position);
        let delta = (x - press.at.0, y - press.at.1);
        if !self.is_dragging() && delta.0.hypot(delta.1) < stage.physical(DRAG_THRESHOLD) {
            return false;
        }
        self.grip = Grip::Dragging { press, was_playing };
        self.crop = press.crop.dragged(press.handle, delta, stage.picture);
        *self != before
    }

    pub(crate) fn take_click(&mut self) -> bool {
        let clicked = matches!(self.grip, Grip::Pressed(_));
        if clicked {
            self.release();
        }
        clicked
    }

    pub(crate) fn release(&mut self) -> bool {
        let (press, was_playing) = match self.grip {
            Grip::Away | Grip::Over(_) => return false,
            Grip::Pressed(press) => (press, false),
            Grip::Dragging { press, was_playing } => (press, was_playing),
        };
        self.grip = Grip::Over(press.handle);
        was_playing
    }

    pub(crate) fn cancel(&mut self) -> bool {
        if let Grip::Dragging { press, .. } = self.grip {
            self.crop = press.crop;
        }
        self.release()
    }

    pub(crate) fn cursor(&self) -> CursorStyle {
        let handle = match self.grip {
            Grip::Away => return CursorStyle::PointingHand,
            Grip::Over(handle) => handle,
            Grip::Pressed(press) | Grip::Dragging { press, .. } => press.handle,
        };
        match handle {
            CropHandle::Move if self.is_dragging() => CursorStyle::ClosedHand,
            CropHandle::Move => CursorStyle::OpenHand,
            CropHandle::Horizontal(_) => CursorStyle::ResizeLeftRight,
            CropHandle::Vertical(_) => CursorStyle::ResizeUpDown,
            CropHandle::Corner(Edge::Near, Edge::Near)
            | CropHandle::Corner(Edge::Far, Edge::Far) => CursorStyle::ResizeUpLeftDownRight,
            CropHandle::Corner(..) => CursorStyle::ResizeUpRightDownLeft,
        }
    }
}
