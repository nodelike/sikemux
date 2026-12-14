//! The slide on the stage drawn larger than fits it, and moved around while it is.

use std::cell::Cell;

use gpui_kit::{point, px, size, Bounds, Pixels, Point, Size};

use crate::editor::viewer::clamp_pan;

/// How much one press of a zoom key scales the slide.
pub(super) const STEP: f32 = 1.25;
/// How many times larger than fitting the stage a slide can be drawn.
const MOST: f32 = 4.;

pub(super) struct Zoom {
    /// How many times larger than fitting the stage the slide is drawn.
    by: f32,
    /// Where the slide's top left corner sits on the stage while it is larger.
    pan: Point<Pixels>,
    /// Where a drag moving the slide last was, in the window.
    dragged: Option<Point<Pixels>>,
    /// The stage in the window and the slide fitted to it, as last drawn.
    stage: Cell<(Bounds<Pixels>, Size<Pixels>)>,
}

impl Default for Zoom {
    fn default() -> Self {
        Zoom {
            by: 1.,
            pan: Point::default(),
            dragged: None,
            stage: Cell::default(),
        }
    }
}

impl Zoom {
    pub(super) fn by(&self) -> f32 {
        self.by
    }

    pub(super) fn is_zoomed(&self) -> bool {
        self.by > 1.
    }

    pub(super) fn is_dragged(&self) -> bool {
        self.dragged.is_some()
    }

    /// Notes the stage in the window as drawn, and the slide fitted to it.
    pub(super) fn laid(&self, stage: Bounds<Pixels>, fitted: Size<Pixels>) {
        self.stage.set((stage, fitted));
    }

    /// The slide's size on a stage of `room` it would `fitted` fill, and its top left
    /// corner there: centred while it is smaller, and never leaving the stage bare.
    pub(super) fn placed(
        &self,
        room: Size<Pixels>,
        fitted: Size<Pixels>,
    ) -> (Size<Pixels>, Point<Pixels>) {
        let shown = size(fitted.width * self.by, fitted.height * self.by);
        (shown, clamp_pan(self.pan, shown, room))
    }

    pub(super) fn fit(&mut self) -> bool {
        let zoomed = self.is_zoomed();
        *self = Zoom {
            stage: Cell::new(self.stage.get()),
            ..Zoom::default()
        };
        zoomed
    }

    /// Scales the slide `factor` times, keeping the point under `toward` in the window
    /// still, or the stage's centre without one. Says whether it moved.
    pub(super) fn scale(&mut self, factor: f32, toward: Option<Point<Pixels>>) -> bool {
        let (stage, fitted) = self.stage.get();
        let next = (self.by * factor).clamp(1., MOST);
        if next == self.by || fitted.width <= px(0.) {
            return false;
        }
        let (_, pan) = self.placed(stage.size, fitted);
        let anchor = toward.map_or(point(stage.size.width / 2., stage.size.height / 2.), |at| {
            at - stage.origin
        });
        let kept = next / self.by;
        self.by = next;
        self.pan = point(
            anchor.x - (anchor.x - pan.x) * kept,
            anchor.y - (anchor.y - pan.y) * kept,
        );
        self.pan = self.placed(stage.size, fitted).1;
        true
    }

    /// Moves a slide larger than the stage by `delta`. Says whether it moved.
    pub(super) fn pan(&mut self, delta: Point<Pixels>) -> bool {
        if !self.is_zoomed() {
            return false;
        }
        let (stage, fitted) = self.stage.get();
        let (shown, pan) = self.placed(stage.size, fitted);
        let moved = clamp_pan(pan + delta, shown, stage.size);
        let changed = moved != pan;
        self.pan = moved;
        changed
    }

    pub(super) fn press(&mut self, at: Point<Pixels>) {
        self.dragged = self.is_zoomed().then_some(at);
    }

    /// Moves the slide with a drag that pressed on it. Says whether it moved.
    pub(super) fn drag(&mut self, at: Point<Pixels>) -> bool {
        let Some(from) = self.dragged.replace(at) else {
            return false;
        };
        self.pan(at - from)
    }

    /// Ends a drag, saying whether there was one.
    pub(super) fn release(&mut self) -> bool {
        self.dragged.take().is_some()
    }
}
