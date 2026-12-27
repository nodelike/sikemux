//! Recent at the foot of the tab rail. Folded, its heading docks under the list, however long
//! or short the list is; opened, the heading rises as the chats come in under it, and folding
//! sets it back down at the foot.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, AnyElement, Bounds, Div, IntoElement, ParentElement, Pixels, ScrollHandle,
    Stateful, Styled,
};

use super::{faded, EDGE_FADE};
use crate::motion;
use crate::theme::{SPACE_2H, SPACE_4};
use crate::ui::Group;

/// The share of the list opened chats may first rise to when the rows above them leave less.
const RISE: f32 = 0.6;

/// Where the list and Recent were last drawn, for working out how far Recent rises or falls.
#[derive(Default)]
pub struct RecentDock {
    area: Cell<Bounds<Pixels>>,
    above_end: Cell<f32>,
    heading: Cell<Bounds<Pixels>>,
    /// How tall the chats open to, or fold from, as Recent is pressed.
    most: Cell<f32>,
}

impl RecentDock {
    /// Opening, the chats fill the room under the rows above, or most of the list when there
    /// is little; folding, they fold from what shows of them.
    pub(crate) fn aim(&self, opening: bool) {
        let area = self.area.get();
        let heading = self.heading.get();
        let foot = f32::from(area.bottom()) - EDGE_FADE;
        let most = match opening {
            true => {
                let room = foot
                    - f32::from(heading.size.height)
                    - f32::from(SPACE_4)
                    - self.above_end.get();
                room.max(f32::from(area.size.height) * RISE)
            }
            false => foot - f32::from(heading.bottom()),
        };
        self.most.set(most.max(0.));
    }
}

/// Recent's heading, its chats, and whether the person has it open.
pub(super) struct Recent {
    pub heading: Group,
    pub rows: Vec<AnyElement>,
    pub open: bool,
}

/// The rail's list with `above` in `scroll`, and Recent at its foot.
pub(super) fn list(
    dock: Rc<RecentDock>,
    handle: ScrollHandle,
    scroll: Stateful<Div>,
    above: Div,
    recent: Option<Recent>,
    chips: Vec<AnyElement>,
) -> AnyElement {
    motion::with_window(move |window, cx| {
        let shown = recent.as_ref().map_or(0., |recent| {
            motion::fold_share("tab-rail-recent", recent.open, window, cx)
        });
        if shown > 0. && shown < 1. {
            handle.scroll_to_bottom();
        }
        let (docked, rising) = match recent {
            Some(recent) if shown <= 0. => (Some(heading(&dock, recent.heading)), None),
            Some(recent) => {
                let rows = div().flex().flex_col().children(recent.rows);
                let rows = motion::folded_up_to(
                    "tab-rail-recent-rows",
                    shown,
                    dock.most.get(),
                    rows,
                    window,
                    cx,
                );
                let rising = div()
                    .flex_none()
                    .mt_auto()
                    .pt(SPACE_4)
                    .child(heading(&dock, recent.heading))
                    .child(rows);
                (None, Some(rising))
            }
            None => (None, None),
        };
        let above_end = dock.clone();
        let column = div()
            .flex()
            .flex_col()
            .min_h_full()
            .child(above)
            .child(
                canvas(
                    move |bounds, _, _| above_end.above_end.set(bounds.top().into()),
                    |_, _, _, _| {},
                )
                .w_full()
                .h(px(0.)),
            )
            .children(rising);
        let area = dock.clone();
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
            .when_some(docked, |list, heading| {
                list.child(
                    div()
                        .flex_none()
                        .px(SPACE_2H)
                        .pb(px(EDGE_FADE))
                        .child(heading),
                )
            })
            .into_any_element()
    })
    .into_any_element()
}

/// Recent's heading, kept track of where it draws.
fn heading(dock: &Rc<RecentDock>, heading: Group) -> Div {
    let dock = dock.clone();
    div()
        .relative()
        .child(heading.first().heading_only())
        .child(
            canvas(
                move |bounds, _, _| dock.heading.set(bounds),
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
}
