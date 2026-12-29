//! Pinned, Open and Recent in the tab rail. Open sections list down the top of the rail in that
//! order; folded ones dock at its foot, just over the page icons, in the same order. Folding a
//! section sets its heading down at the foot as its rows close; opening it lifts the heading
//! back up as its rows come in.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, point, px, AnyElement, App, Bounds, Div, Element, ElementId, GlobalElementId,
    InspectorElementId, InteractiveElement, IntoElement, LayoutId, ParentElement, Pixels,
    ScrollHandle, Stateful, Styled, Window,
};

use super::{faded, EDGE_FADE};
use crate::motion::{self, Sprung};
use crate::theme::{SPACE_2, SPACE_2H};
use crate::ui::Group;

/// How long after a fold an opened section may still be scrolled into view.
const MOVES_FOR: Duration = Duration::from_millis(400);
/// How near in points a gliding section comes before it lands.
const LANDS_WITHIN: f32 = 0.5;
/// How much of an opened section must show under the list's top edge, or it is scrolled to.
const REVEAL: f32 = 120.;

/// Where the rail's list was drawn, when a section was last folded or opened, which one was
/// just opened, and how many times the sections jumped: counted up for the next frame in
/// `asked`, and in `jumps` for this one.
#[derive(Default)]
pub struct Sections {
    area: Cell<Bounds<Pixels>>,
    moved: Cell<Option<Instant>>,
    reveal: Cell<Option<&'static str>>,
    asked: Cell<u64>,
    jumps: Cell<u64>,
}

impl Sections {
    /// Lets the sections glide to wherever folding or opening `key` puts them.
    pub(crate) fn moving(&self, key: &'static str, opening: bool) {
        self.moved.set(Some(motion::now()));
        self.reveal.set(opening.then_some(key));
        self.jumped();
    }

    /// Has the sections glide from where they are to wherever the next frame lays them.
    fn jumped(&self) {
        self.asked.set(self.asked.get() + 1);
    }

    fn glides(&self) -> bool {
        self.moved
            .get()
            .is_some_and(|at| motion::now().saturating_duration_since(at) < MOVES_FOR)
    }
}

/// A section's folding heading, its rows, and whether it shows them.
pub(super) struct Section {
    pub key: &'static str,
    pub heading: Group,
    pub rows: Vec<AnyElement>,
    pub open: bool,
}

/// How tall a section's rows were laid out whole, and how tall they draw while they open or
/// close.
#[derive(Default)]
struct Height {
    open: Option<bool>,
    whole: Rc<Cell<f32>>,
    /// How much of them showed in the list.
    seen: Rc<Cell<f32>>,
    drawn: Option<Sprung>,
}

/// The rail's list: `lead` and the open sections down `scroll`, `tail` just before section
/// `tail_before` (or last), with the folded sections docked under it, and `limits` last.
#[allow(clippy::too_many_arguments)]
pub(super) fn list(
    sections: Rc<Sections>,
    handle: ScrollHandle,
    scroll: Stateful<Div>,
    lead: Option<AnyElement>,
    all: Vec<Section>,
    tail: Option<AnyElement>,
    tail_before: &'static str,
    chips: Vec<AnyElement>,
    limits: Option<AnyElement>,
) -> AnyElement {
    motion::with_window(move |window, cx| {
        sections.jumps.set(sections.asked.get());
        let still = cx.reduce_motion();
        let mut tail = tail;
        let mut top = Vec::new();
        let mut foot = Vec::new();
        let mut first = lead.is_none();
        for section in all {
            let Section {
                key,
                heading,
                rows,
                open,
            } = section;
            if key == tail_before {
                if let Some(tail) = tail.take() {
                    top.push(tail);
                    first = false;
                }
            }
            let shown = motion::fold_share(
                ElementId::from(format!("rail-section-{key}")),
                open,
                window,
                cx,
            );
            let heading = heading
                .heading_only()
                .turned(motion::fold_angle(true) * shown)
                .when(first || !open, Group::first);
            first &= !open;
            let rows = rows_drawn(key, open, &handle, still, rows, window, cx).map(|rows| {
                div()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .opacity(shown.max(0.))
                    .child(rows)
            });
            let body = div()
                .min_h_0()
                .flex()
                .flex_col()
                .child(div().flex_none().child(heading))
                .children(rows);
            let glide = Glides {
                body: body.into_any_element(),
                state: keyed(window, cx, format!("rail-section-glide-{key}")),
                sections: sections.clone(),
                reveal: open.then(|| (key, handle.clone())),
                still,
            }
            .into_any_element();
            match open {
                true => top.push(glide),
                false => foot.push(glide),
            }
        }
        let column = div()
            .flex()
            .flex_col()
            .children(lead)
            .children(top)
            .children(tail);
        let area = sections.clone();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                canvas(move |bounds, _, _| area.area.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(faded(scroll.child(column), cx).children(chips))
            .when(!foot.is_empty() || limits.is_some(), |list| {
                list.child(
                    div()
                        .id("tab-rail-foot")
                        .flex_none()
                        .max_h_full()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .px(SPACE_2H)
                        .pb(SPACE_2)
                        .children(foot)
                        .children(limits),
                )
            })
            .into_any_element()
    })
    .into_any_element()
}

fn keyed<T: Default + 'static>(window: &mut Window, cx: &mut App, key: String) -> Rc<RefCell<T>> {
    window
        .use_keyed_state(ElementId::from(key), cx, |_, _| {
            Rc::new(RefCell::new(T::default()))
        })
        .read(cx)
        .clone()
}

/// A section's rows as tall as they draw now: springing from whatever height they had to
/// their whole height or to none, so a fold turned back midway carries on from where it is.
/// Closing, they start from as much of them as showed in the list.
fn rows_drawn(
    key: &'static str,
    open: bool,
    handle: &ScrollHandle,
    still: bool,
    rows: Vec<AnyElement>,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let state = keyed::<Height>(window, cx, format!("rail-section-rows-{key}"));
    let mut height = state.borrow_mut();
    let now = motion::now();
    let whole = height.whole.get();
    let turned = height.open.is_some_and(|was| was != open);
    if still {
        height.drawn = None;
    } else if turned {
        let drawn = (height.drawn).map_or(if open { 0. } else { whole }, |drawn| {
            drawn.at(now).0.max(0.)
        });
        let from = if open {
            drawn
        } else {
            drawn.min(height.seen.get())
        };
        let mut sprung = Sprung::rest(from);
        sprung.aim(
            if open { whole } else { 0. },
            motion::FOLD.toward(open),
            now,
        );
        height.drawn = Some(sprung);
    }
    height.open = Some(open);
    if let Some(drawn) = height.drawn.as_mut().filter(|_| open) {
        if (drawn.target - whole).abs() > LANDS_WITHIN {
            drawn.aim(whole, motion::FOLD.toward(true), now);
        }
    }
    // Opened from folded, the rows' whole height is only known once they are laid out.
    let measuring = turned && open && whole == 0.;
    if !measuring
        && height
            .drawn
            .is_some_and(|drawn| drawn.settled(now, LANDS_WITHIN))
    {
        height.drawn = None;
    }
    let drawn = height.drawn.map(|drawn| drawn.at(now).0.max(0.));
    if drawn.is_some() {
        window.request_animation_frame();
    }
    if drawn.is_none() && !open {
        return None;
    }
    let measured = height.whole.clone();
    let seen = height.seen.clone();
    let handle = handle.clone();
    let body = div().flex().flex_col().children(rows);
    let slot = div()
        .min_h_0()
        .flex()
        .flex_col()
        .w_full()
        .when_some(drawn, |slot, drawn| slot.overflow_hidden().h(px(drawn)))
        .child(div().flex_none().w_full().child(body))
        .on_children_prepainted(move |bounds, _, _| {
            if let Some(body) = bounds.first() {
                measured.set(body.size.height.into());
                let view = handle.bounds();
                let showing = body.bottom().min(view.bottom()) - body.top().max(view.top());
                seen.set(f32::from(showing).max(0.));
            }
        });
    Some(slot.into_any_element())
}

/// Where a section was last laid out, under the list's top, how far off it still draws, and
/// the sections' jumps it has glided from.
#[derive(Default)]
struct Glide {
    laid: Option<f32>,
    off: Option<Sprung>,
    jumps: u64,
}

/// `body` drawn where it is laid out, but gliding there from where it was when a fold just
/// moved it; a section just opened is scrolled into view.
struct Glides {
    body: AnyElement,
    state: Rc<RefCell<Glide>>,
    sections: Rc<Sections>,
    reveal: Option<(&'static str, ScrollHandle)>,
    still: bool,
}

impl IntoElement for Glides {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Glides {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.body.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some((key, handle)) = &self.reveal {
            if self.sections.reveal.get() == Some(*key)
                && (reveal(handle, bounds, &self.sections, self.still, window)
                    || !self.sections.glides())
            {
                self.sections.reveal.set(None);
            }
        }
        let now = motion::now();
        let laid = f32::from(bounds.top() - self.sections.area.get().top());
        let jumps = self.sections.jumps.get();
        let mut glide = self.state.borrow_mut();
        // Only a fold or a scroll jumps a section; rows opening above it move it smoothly.
        if let Some(was) = glide.laid.filter(|_| glide.jumps != jumps && !self.still) {
            if (was - laid).abs() > LANDS_WITHIN {
                let off = glide.off.get_or_insert(Sprung::rest(0.));
                off.nudge(was - laid, now);
                off.aim(0., motion::FOLD.toward(true), now);
            }
        }
        glide.jumps = jumps;
        glide.laid = Some(laid);
        if glide.off.is_some_and(|off| off.settled(now, LANDS_WITHIN)) {
            glide.off = None;
        }
        let off = glide.off.map_or(0., |off| off.at(now).0);
        if glide.off.is_some() {
            window.request_animation_frame();
        }
        drop(glide);
        window.with_element_offset(point(px(0.), px(off)), |window| {
            self.body.prepaint(window, cx)
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.body.paint(window, cx);
    }
}

/// Scrolls the list so a section just opened at `bounds` shows its heading and first rows,
/// heading at the top, when they are out of view; answers whether they show, or, with motion
/// reduced, the list scrolls no further. The sections glide there unless motion is reduced.
fn reveal(
    handle: &ScrollHandle,
    bounds: Bounds<Pixels>,
    sections: &Sections,
    still: bool,
    window: &mut Window,
) -> bool {
    let view = handle.bounds();
    let top = f32::from(bounds.top() - view.top()) - EDGE_FADE;
    let room = f32::from(view.size.height) - 2. * EDGE_FADE;
    if top >= 0. && top + REVEAL.min(room) <= room {
        return true;
    }
    let offset = handle.offset();
    let lowest = -f32::from(handle.max_offset().y);
    let y = (f32::from(offset.y) - top).clamp(lowest.min(0.), 0.);
    // Still, the rows are laid out whole, so a list that scrolls no further never will.
    if (y - f32::from(offset.y)).abs() < LANDS_WITHIN {
        return still;
    }
    handle.set_offset(point(offset.x, px(y)));
    if !still {
        sections.jumped();
    }
    window.request_animation_frame();
    false
}
