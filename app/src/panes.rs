//! A tab's views side by side, as the core's layout splits them.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, relative, AnyElement, App, AppContext, Bounds, Context, CursorStyle, Div,
    DragMoveEvent, EmptyView, Hsla, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Pixels, Point, SharedString, Size, Stateful, StatefulInteractiveElement, Styled, Window,
};
use sikemux_view::layout::{Pane, PaneKind, SplitDir, Tab};

use crate::core::Target;
use crate::drag::DraggedTab;
use crate::hosts::Place;
use crate::pane_kind::Separable;
use crate::text_size::Surface;
use crate::theme::SPACE_1;
use crate::workbench::{Strip, Workbench};
use crate::{motion, theme, ui};
use sikemux_calls::call;
use sikemux_calls::layout;

/// The least width a divider can be grabbed across, however small the theme's gap.
const LEAST_GRAB: f32 = 6.;
/// How tall the strip of tabs over a stack is.
const STACK_STRIP: f32 = 32.;
/// The least a pane is squeezed to by a divider.
const MIN_PANE: f32 = 160.;
/// How far one press of a resize key moves a divider, and the least it leaves the pane beside,
/// in thousandths of the split.
const RESIZE_STEP: u16 = 40;
const LEAST_SHARE: u16 = 50;

/// Which way from the view in focus a key moves the focus or a divider.
#[derive(Clone, Copy, PartialEq)]
pub enum Towards {
    Left,
    Right,
    Up,
    Down,
}

/// What only this window decides about a tab's views.
#[derive(Default)]
pub struct Panes {
    /// The view the person last clicked into, by id.
    pub focused: Option<String>,
    resizing: Option<Resizing>,
    /// Where a tab dragged over a view would go beside it.
    aimed: Option<Aimed>,
    /// The view that fills its tab for now, by id.
    pub zoomed: Option<String>,
    /// The desk on its way to filling its tab while the agent beside it slides shut.
    pub widening: Option<String>,
    /// Where each view of the tab in front was last drawn, by id.
    drawn: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    /// How big each split, and each tab in front, was last laid, by id.
    laid_sizes: Rc<RefCell<HashMap<String, Size<Pixels>>>>,
    /// Views sliding open or shut, by id: a desk, or the agent beside a desk filling its tab.
    slides: RefCell<HashMap<String, DeskSlide>>,
    /// The desks each tab held when last drawn, so a desk new to its tab slides open.
    desks_seen: RefCell<HashMap<String, Vec<String>>>,
    /// The tab drawn last, so only a desk opening on the tab already in sight slides open.
    last_drawn: RefCell<Option<String>>,
}

/// A desk coming out from the window's edge or going back, as a docked rail does.
#[derive(Clone, Copy)]
struct DeskSlide {
    open: bool,
    share: motion::Sprung,
}

/// How near open or shut a desk comes before it rests.
const SLIDE_RESTS_WITHIN: f32 = 0.001;

impl DeskSlide {
    fn done(self, now: Instant) -> bool {
        self.share.settled(now, SLIDE_RESTS_WITHIN)
    }

    fn at(self, now: Instant) -> f32 {
        match self.done(now) {
            true => self.share.target,
            false => self.share.at(now).0.clamp(0., 1.),
        }
    }
}

/// A tab dragged over a view: the side of the view it would take, which the view lights.
#[derive(Clone, PartialEq)]
struct Aimed {
    tab: String,
    pane: String,
    side: Side,
    from: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    fn in_core(self) -> layout::Side {
        match self {
            Side::Left => layout::Side::Left,
            Side::Right => layout::Side::Right,
            Side::Top => layout::Side::Top,
            Side::Bottom => layout::Side::Bottom,
        }
    }
}

/// A split tab holds at most three views side by side, or two stacked.
const MOST_SIDE_BY_SIDE: usize = 3;

/// Where one more view can go: any side of a lone view, then only across while a row of
/// views has room.
fn open_sides(root: &Pane) -> Vec<Side> {
    match root {
        Pane::View { .. } => vec![Side::Left, Side::Right, Side::Top, Side::Bottom],
        Pane::Split { dir, panes, .. } => {
            let flat = panes.iter().all(|pane| matches!(pane, Pane::View { .. }));
            match *dir == SplitDir::Row && flat && panes.len() < MOST_SIDE_BY_SIDE {
                true => vec![Side::Left, Side::Right],
                false => Vec::new(),
            }
        }
    }
}

/// A divider being dragged, and the sizes it gives its split until the core keeps them.
struct Resizing {
    tab: String,
    split: String,
    /// The split's sizes as the core had them when the drag began.
    from: Vec<u16>,
    sizes: Vec<u16>,
    /// Whether the core was asked for `sizes` already, so a later mouse-up asks nothing.
    sent: bool,
}

#[derive(Clone)]
struct Divider {
    tab: String,
    split: String,
    at: usize,
}

impl Panes {
    /// Slides `view` open or shut from wherever it shows now, answering how long that takes.
    pub(crate) fn slide_view(&self, view: &str, open: bool) -> Duration {
        let now = crate::motion::now();
        let mut slides = self.slides.borrow_mut();
        let mut share = match slides.get(view) {
            Some(slide) => slide.share,
            None => motion::Sprung::rest(if open { 0. } else { 1. }),
        };
        share.aim(
            f32::from(u8::from(open)),
            motion::RAIL_DRAWER.toward(open),
            now,
        );
        slides.insert(view.to_owned(), DeskSlide { open, share });
        share.settles_in(SLIDE_RESTS_WITHIN)
    }

    pub(crate) fn shutting(&self, view: &str) -> bool {
        self.slides
            .borrow()
            .get(view)
            .is_some_and(|slide| !slide.open)
    }

    /// How far out the view `id` is drawn: below 1 only for a desk sliding open or shut.
    fn shown(&self, id: &str, window: &Window) -> f32 {
        let now = crate::motion::now();
        let mut slides = self.slides.borrow_mut();
        let Some(slide) = slides.get(id).copied() else {
            return 1.;
        };
        if !slide.done(now) {
            window.request_animation_frame();
        } else if slide.open {
            slides.remove(id);
        }
        slide.at(now)
    }

    /// Slides open each desk new to `tab` since it was last drawn, while it stays in sight.
    /// A desk that opened while its tab was away is simply there when the tab comes back.
    fn note_desks(&self, tab: &Tab, still: bool) {
        let in_sight = self.last_drawn.replace(Some(tab.id.clone())).as_ref() == Some(&tab.id);
        let still = still || !in_sight;
        let desks: Vec<String> = views(&tab.pane)
            .filter(|view| view.kind == PaneKind::Desk)
            .map(|view| view.id.clone())
            .collect();
        let before = self
            .desks_seen
            .borrow_mut()
            .insert(tab.id.clone(), desks.clone());
        if let Some(before) = before.filter(|_| !still) {
            for desk in desks.iter().filter(|desk| !before.contains(desk)) {
                self.slide_view(desk, true);
            }
        }
        let now = crate::motion::now();
        let held: Vec<&str> = views(&tab.pane).map(|view| view.id.as_str()).collect();
        self.slides
            .borrow_mut()
            .retain(|id, slide| held.contains(&id.as_str()) || !slide.done(now));
    }

    /// Turns `view` back open if it is sliding, answering how long that takes.
    pub(crate) fn reopen(&self, view: &str) -> Duration {
        let sliding = self.slides.borrow().contains_key(view);
        match sliding {
            true => self.slide_view(view, true),
            false => Duration::ZERO,
        }
    }

    pub(crate) fn forget_slide(&self, view: &str) {
        self.slides.borrow_mut().remove(view);
    }

    /// The sizes to draw `split` at: the core's, or a drag's while the core has not answered it.
    fn sizes<'a>(&'a self, split: &str, kept: &'a [u16]) -> &'a [u16] {
        match &self.resizing {
            Some(resizing) if resizing.split == split && resizing.from == kept => &resizing.sizes,
            _ => kept,
        }
    }
}

/// A tab being drawn on the stage, with the host and strip it belongs to.
#[derive(Clone, Copy)]
pub struct DrawnTab<'a> {
    pub place: &'a Place,
    pub strip: &'a Strip,
    pub tab: &'a Tab,
    pub in_front: bool,
    /// How much farther this view will reach before its start and past its end once what
    /// slides beside it lands, so its text wraps once.
    pub lands_wider: [f32; 2],
}

pub fn tab(
    bench: &Workbench,
    drawn: DrawnTab<'_>,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    if drawn.in_front {
        bench.panes.drawn.borrow_mut().clear();
        bench.panes.note_desks(drawn.tab, cx.reduce_motion());
    }
    let zoomed = bench
        .panes
        .zoomed
        .as_deref()
        .and_then(|id| view_in(&drawn.tab.pane, id));
    div()
        .relative()
        .flex()
        .size_full()
        .child(pane(
            bench,
            drawn,
            zoomed.unwrap_or(&drawn.tab.pane),
            window,
            cx,
        ))
        .child(keep_laid_size(bench, &drawn.tab.id))
        .into_any_element()
}

fn keep_laid_size(bench: &Workbench, id: &str) -> impl IntoElement {
    let (sizes, id) = (Rc::clone(&bench.panes.laid_sizes), id.to_owned());
    canvas(
        move |bounds, _, _| {
            sizes.borrow_mut().insert(id, bounds.size);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// A view in a tab's pane tree: its id, its kind and what it shows.
#[derive(Clone, Copy, PartialEq)]
pub struct View<'a> {
    pub id: &'a String,
    pub kind: PaneKind,
    pub target: &'a String,
}

/// Every split and view of a pane tree, from the top down and left to right.
pub fn nodes(pane: &Pane) -> impl Iterator<Item = &Pane> {
    let mut left = vec![pane];
    std::iter::from_fn(move || {
        let node = left.pop()?;
        if let Pane::Split { panes, .. } = node {
            left.extend(panes.iter().rev());
        }
        Some(node)
    })
}

/// Every view of a pane tree, left to right.
pub fn views(pane: &Pane) -> impl Iterator<Item = View<'_>> {
    nodes(pane).filter_map(|node| match node {
        Pane::View { id, kind, target } => Some(View {
            id,
            kind: *kind,
            target,
        }),
        Pane::Split { .. } => None,
    })
}

pub fn find_view<'a>(pane: &'a Pane, id: &str) -> Option<View<'a>> {
    views(pane).find(|view| view.id == id)
}

pub(crate) fn view_in<'a>(pane: &'a Pane, view: &str) -> Option<&'a Pane> {
    nodes(pane).find(|node| matches!(node, Pane::View { id, .. } if id == view))
}

/// The splits from the tab's top down to `view`, each with which of its panes holds it.
fn path_to<'a>(pane: &'a Pane, view: &str, path: &mut Vec<(&'a Pane, usize)>) -> bool {
    match pane {
        Pane::View { id, .. } => id == view,
        Pane::Split { panes, .. } => panes.iter().enumerate().any(|(at, child)| {
            path.push((pane, at));
            let found = path_to(child, view, path);
            if !found {
                path.pop();
            }
            found
        }),
    }
}

/// The view nearest `from` that lies wholly `towards` it and shares some of its span across,
/// weighing how far off centre it sits half as much as how far away it is.
fn neighbour(
    drawn: &HashMap<String, Bounds<Pixels>>,
    from: &str,
    towards: Towards,
) -> Option<String> {
    let a = drawn.get(from)?;
    let centre = a.center();
    let mut best: Option<(f32, &String)> = None;
    for (id, b) in drawn {
        if id == from {
            continue;
        }
        let rows_meet = b.top() < a.bottom() && b.bottom() > a.top();
        let columns_meet = b.left() < a.right() && b.right() > a.left();
        let (beyond, distance, off) = match towards {
            Towards::Left => (
                rows_meet && b.right() <= a.left() + px(1.),
                a.left() - b.right(),
                b.center().y - centre.y,
            ),
            Towards::Right => (
                rows_meet && b.left() >= a.right() - px(1.),
                b.left() - a.right(),
                b.center().y - centre.y,
            ),
            Towards::Up => (
                columns_meet && b.bottom() <= a.top() + px(1.),
                a.top() - b.bottom(),
                b.center().x - centre.x,
            ),
            Towards::Down => (
                columns_meet && b.top() >= a.bottom() - px(1.),
                b.top() - a.bottom(),
                b.center().x - centre.x,
            ),
        };
        let score = f32::from(distance) + f32::from(off).abs() * 0.5;
        if beyond && best.is_none_or(|(least, _)| score < least) {
            best = Some((score, id));
        }
    }
    best.map(|(_, id)| id.clone())
}

fn pane(
    bench: &Workbench,
    drawn: DrawnTab<'_>,
    pane: &Pane,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    match pane {
        Pane::View { id, kind, target } => {
            let focused = id.clone();
            let (aiming, dropping) = ((drawn.tab.id.clone(), id.clone()), id.clone());
            let aimed = bench
                .panes
                .aimed
                .as_ref()
                .filter(|aimed| aimed.pane == *id && cx.has_active_drag())
                .map(|aimed| aimed.side);
            div()
                .id(SharedString::from(id.clone()))
                .relative()
                .flex()
                .size_full()
                .min_w_0()
                .min_h_0()
                .capture_any_mouse_down(
                    cx.listener(move |bench, _, _, cx| bench.focus_pane(focused.clone(), cx)),
                )
                .children(ui::spot(|| format!("pane-{kind:?}-{target}")))
                .on_drag_move(cx.listener(
                    move |bench, event: &DragMoveEvent<DraggedTab>, _, cx| {
                        let (tab, pane) = &aiming;
                        bench.aim_split(tab, pane, event, cx);
                    },
                ))
                .on_drop(cx.listener(move |bench, dropped: &DraggedTab, _, cx| {
                    bench.drop_split(&dropping, dropped, cx);
                }))
                .child(crate::pane_kind::draw(
                    *kind, bench, drawn, id, target, window, cx,
                ))
                .when(drawn.in_front, |el| {
                    let (bounds_map, view) = (Rc::clone(&bench.panes.drawn), id.clone());
                    el.child(
                        canvas(
                            move |bounds, _, _| {
                                bounds_map.borrow_mut().insert(view, bounds);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                })
                .children(aimed.map(|side| gpui_kit::deferred(preview(side, cx))))
                .into_any_element()
        }
        Pane::Split {
            dir: SplitDir::Stack,
            panes,
            ..
        } => stack(bench, drawn, panes, window, cx),
        Pane::Split {
            id,
            dir,
            panes,
            sizes,
        } => split(bench, drawn, id, *dir, panes, sizes, window, cx),
    }
}

/// Views in one place: a strip of tabs over the one in front, which holds the view in focus,
/// else the first. The views behind are not drawn, so a terminal keeps the size it last had.
fn stack(
    bench: &Workbench,
    drawn: DrawnTab<'_>,
    panes: &[Pane],
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = crate::theme::Tokens::get(cx).clone();
    let focused = bench.panes.focused.as_deref();
    let front = panes
        .iter()
        .position(|child| focused.is_some_and(|view| view_in(child, view).is_some()))
        .unwrap_or(0);
    let pills = panes.iter().enumerate().filter_map(|(at, child)| {
        let first = views(child).next()?;
        let (lead, kind) = (first.id.clone(), first.kind);
        let mark = ui::picture(
            crate::pane_kind::of(kind).icon,
            13.,
            crate::pane_kind::tint(kind, &t),
        );
        Some(
            ui::Tab::new(
                SharedString::from(format!("stack-{lead}")),
                crate::tabs::view_label(bench, child),
            )
            .active(at == front)
            .mark(mark)
            .on_click(cx.listener(move |bench, _, window, cx| {
                bench.focus_pane(lead.clone(), cx);
                bench.focus_view(&lead, window, cx);
                bench.parts.redraw_stage(cx);
            })),
        )
    });
    div()
        .flex()
        .flex_col()
        .gap(px(theme::gap()))
        .size_full()
        .min_w_0()
        .min_h_0()
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(SPACE_1)
                .h(px(STACK_STRIP))
                .px(SPACE_1)
                .overflow_hidden()
                .children(pills),
        )
        .children(panes.get(front).map(|child| {
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(pane(bench, drawn, child, window, cx))
        }))
        .into_any_element()
}

/// The part of a view a dropped tab would take, lit while the tab is over it.
fn preview(side: Side, cx: &App) -> impl IntoElement {
    let t = crate::theme::Tokens::get(cx);
    let across = matches!(side, Side::Left | Side::Right);
    div()
        .absolute()
        .when(side != Side::Right, |half| half.left_0())
        .when(side == Side::Right, |half| half.right_0())
        .when(side != Side::Bottom, |half| half.top_0())
        .when(side == Side::Bottom, |half| half.bottom_0())
        .when(across, |half| half.w(gpui_kit::relative(0.5)).h_full())
        .when(!across, |half| half.h(gpui_kit::relative(0.5)).w_full())
        .rounded(crate::theme::radius_3())
        .bg(Hsla {
            a: 0.14,
            ..t.accent
        })
        .border_2()
        .border_color(Hsla {
            a: 0.55,
            ..t.accent
        })
}

#[allow(clippy::too_many_arguments)]
fn split(
    bench: &Workbench,
    drawn: DrawnTab<'_>,
    id: &str,
    dir: SplitDir,
    panes: &[Pane],
    kept: &[u16],
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let across = dir == SplitDir::Row;
    let sizes = bench.panes.sizes(id, kept).to_vec();
    let mut row = div()
        .id(SharedString::from(id.to_owned()))
        .relative()
        .child(keep_laid_size(bench, id))
        .flex()
        .when(!across, |row| row.flex_col())
        .size_full()
        .min_w_0()
        .min_h_0();
    {
        let split = id.to_owned();
        row = row.on_drag_move(
            cx.listener(move |bench, event: &DragMoveEvent<Divider>, _, cx| {
                let divider = event.drag(cx).clone();
                if divider.split != split {
                    return;
                }
                let kept = bench
                    .tab()
                    .and_then(|tab| split_sizes(&tab.pane, &split))
                    .unwrap_or_default();
                bench
                    .panes
                    .drag(&divider, kept, event.bounds, event.event.position, across);
                bench.parts.redraw_stage(cx);
            }),
        );
        row = row
            .on_drop(cx.listener(|bench, _: &Divider, _, _| bench.finish_resize()))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|bench, _, _, _| bench.finish_resize()),
            );
    }
    let shown: Vec<f32> = panes
        .iter()
        .map(|child| match child {
            Pane::View { id, .. } => bench.panes.shown(id, window),
            Pane::Split { .. } => 1.,
        })
        .collect();
    let mut grows: Vec<f32> = sizes
        .iter()
        .map(|share| f32::from((*share).max(1)))
        .collect();
    let mut lands = grows.clone();
    let mut reach = vec![(0., true); panes.len()];
    let mut lands_reaching = vec![0.; panes.len()];
    for (at, out) in shown
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, out)| *out < 1.)
    {
        let landing = match panes.get(at) {
            Some(Pane::View { id, .. }) if bench.panes.shutting(id) => 0.,
            _ => 1.,
        };
        let beside = if at > 0 { at - 1 } else { at + 1 };
        let (Some(grow), Some(lands_at)) = (grows.get(at).copied(), lands.get(at).copied()) else {
            continue;
        };
        if let (Some(grows), Some(lands), Some(reach), Some(reaching)) = (
            grows.get_mut(beside),
            lands.get_mut(beside),
            reach.get_mut(beside),
            lands_reaching.get_mut(beside),
        ) {
            *grows += grow * (1. - out);
            *lands += lands_at * (1. - landing);
            *reach = (theme::gap() * (1. - out), beside < at);
            *reaching = theme::gap() * (1. - landing);
        }
        if let (Some(grow), Some(lands)) = (grows.get_mut(at), lands.get_mut(at)) {
            *grow *= out;
            *lands *= landing;
        }
    }
    let grown: f32 = grows.iter().sum::<f32>().max(f32::EPSILON);
    let scale = window.scale_factor();
    let snap = |length: f32| theme::on_pixels(length, scale);
    // While a desk slides, the views that stay are laid on whole pixels, so the one beside it
    // can be held at exactly the width it lands at.
    let room = shown.iter().any(|out| *out < 1.).then(|| {
        let laid = bench.panes.laid_sizes.borrow();
        let root = matches!(&drawn.tab.pane, Pane::Split { id: root, .. } if root == id);
        let size = (laid.get(id))
            .or_else(|| root.then(|| laid.get(&drawn.tab.id)).flatten())
            .copied()?;
        let length = f32::from(if across { size.width } else { size.height });
        Some(length - theme::gap() * panes.len().saturating_sub(1) as f32)
    });
    let room = room.flatten().filter(|_| across);
    let laid = (panes.iter().zip(grows.iter().zip(&lands)))
        .zip(reach.iter().zip(shown.iter().zip(&lands_reaching)));
    for (at, ((child, (&grow, &lands)), (&(reach, toward_end), (&shown, &lands_reaching)))) in
        laid.enumerate()
    {
        if at > 0 {
            row = row.child(divider(&drawn.tab.id, id, at - 1, across));
        }
        let reach = snap(reach);
        let mut cell = div().flex().min_w_0().min_h_0().flex_basis(px(0.));
        cell.style().flex_grow = Some(grow);
        let mut lands_wider = drawn.lands_wider;
        if across {
            lands_wider = lands_wider.map(|wider| snap(wider * lands / grown));
        }
        if let Some(room) = room.filter(|_| shown >= 1.) {
            let width = snap(room * grow / grown);
            cell = cell.flex_none().w(px(width));
            // The view beside a sliding desk is held at the width it lands at, from the edge
            // away from the desk.
            let beside_desk = snap(room * lands / grown) - width + lands_reaching - reach;
            if let Some(wider) = lands_wider.get_mut(usize::from(toward_end)) {
                *wider += beside_desk;
            }
        }
        let child_drawn = pane(
            bench,
            DrawnTab {
                lands_wider,
                ..drawn
            },
            child,
            window,
            cx,
        );
        // A sliding desk keeps its full width and shows only what its cell has room for, and
        // the view beside it covers the gap the desk will close, so neither lays out again.
        let child_drawn = if shown < 1. {
            let full = relative(1. / shown.max(0.001));
            div()
                .absolute()
                .top_0()
                .left_0()
                .when(across, |slid| slid.bottom_0().w(full))
                .when(!across, |slid| slid.right_0().h(full))
                .flex()
                .child(child_drawn)
                .into_any_element()
        } else if reach > 0. {
            let reach = px(-reach);
            div()
                .absolute()
                .inset_0()
                .when(across && toward_end, |over| over.right(reach))
                .when(across && !toward_end, |over| over.left(reach))
                .when(!across && toward_end, |over| over.bottom(reach))
                .when(!across && !toward_end, |over| over.top(reach))
                .flex()
                .child(child_drawn)
                .into_any_element()
        } else {
            child_drawn
        };
        let sliding = shown < 1. || reach > 0.;
        row = row.child(
            cell.when(across, |cell| cell.h_full())
                .when(!across, |cell| cell.w_full())
                .when(sliding, |cell| cell.relative())
                .when(shown < 1., |cell| cell.overflow_hidden())
                .child(child_drawn),
        );
    }
    row.into_any_element()
}

fn divider(tab: &str, split: &str, at: usize, across: bool) -> impl IntoElement {
    let value = Divider {
        tab: tab.to_owned(),
        split: split.to_owned(),
        at,
    };
    handle(format!("{split}-divider-{at}"), value, across)
}

/// The gap between two panes that a drag resizes, carrying `value` to whatever hears the
/// drag move: side by side when `across`, else one over the other.
pub(crate) fn handle<T: Clone + 'static>(
    id: impl Into<SharedString>,
    value: T,
    across: bool,
) -> Stateful<Div> {
    let gap = theme::gap();
    let grab = gap.max(LEAST_GRAB);
    let overhang = px((gap - grab) / 2.);
    div()
        .id(id.into())
        .flex_none()
        .when(across, |divider| {
            divider
                .w(px(grab))
                .mx(overhang)
                .h_full()
                .cursor(CursorStyle::ResizeLeftRight)
        })
        .when(!across, |divider| {
            divider
                .h(px(grab))
                .my(overhang)
                .w_full()
                .cursor(CursorStyle::ResizeUpDown)
        })
        .on_drag(value, |_, _, _, cx| cx.new(|_| EmptyView))
}

fn split_sizes(pane: &Pane, split: &str) -> Option<Vec<u16>> {
    nodes(pane).find_map(|node| match node {
        Pane::Split { id, sizes, .. } if id == split => Some(sizes.clone()),
        _ => None,
    })
}

impl Panes {
    fn drag(
        &mut self,
        divider: &Divider,
        kept: Vec<u16>,
        bounds: Bounds<Pixels>,
        at: Point<Pixels>,
        across: bool,
    ) {
        let resizing = match &mut self.resizing {
            Some(resizing) if resizing.split == divider.split && resizing.from == kept => resizing,
            _ => self.resizing.insert(Resizing {
                tab: divider.tab.clone(),
                split: divider.split.clone(),
                sizes: kept.clone(),
                from: kept,
                sent: false,
            }),
        };
        resizing.sent = false;
        let sizes = &mut resizing.sizes;
        let (Some(&before), Some(&after)) = (sizes.get(divider.at), sizes.get(divider.at + 1))
        else {
            return;
        };
        let (start, length, pointer) = if across {
            (bounds.left(), bounds.size.width, at.x)
        } else {
            (bounds.top(), bounds.size.height, at.y)
        };
        let room = f32::from(length) - theme::gap() * (sizes.len() - 1) as f32;
        if room <= 0. {
            return;
        }
        let total: f32 = sizes.iter().map(|&size| f32::from(size)).sum();
        let ahead: f32 = (sizes.iter().take(divider.at))
            .map(|&size| f32::from(size))
            .sum();
        let offset = f32::from(pointer - start) - theme::gap() * (divider.at as f32 + 0.5);
        let pair = f32::from(before) + f32::from(after);
        let least = (MIN_PANE / room * total).min(pair / 2.);
        let wanted = (offset / room * total - ahead).clamp(least, pair - least);
        if let Some([ahead_of, behind]) = sizes.get_mut(divider.at..=divider.at + 1) {
            *ahead_of = wanted.round() as u16;
            *behind = (pair - wanted).round() as u16;
        }
    }
}

impl Workbench {
    fn finish_resize(&mut self) {
        let Some(resizing) = self
            .panes
            .resizing
            .as_mut()
            .filter(|resizing| !resizing.sent)
        else {
            return;
        };
        resizing.sent = true;
        if resizing.sizes == resizing.from {
            self.panes.resizing = None;
            return;
        }
        let (tab, split, sizes) = (
            resizing.tab.clone(),
            resizing.split.clone(),
            resizing.sizes.clone(),
        );
        let Some(strip) = self.strip() else {
            return;
        };
        self.target()
            .call_typed::<call::ResizeSplit>(layout::ResizeSplit {
                at: strip.at(),
                tab,
                split,
                sizes,
            });
    }

    /// The view in focus in the tab in front, else its first.
    pub(crate) fn focused_view(&self) -> Option<String> {
        let tab = self.tab()?;
        self.panes
            .focused
            .clone()
            .filter(|id| view_in(&tab.pane, id).is_some())
            .or_else(|| views(&tab.pane).next().map(|view| view.id.clone()))
    }

    /// What the view in focus in the tab in front shows, else its first.
    pub fn focused_kind(&self) -> Option<PaneKind> {
        let tab = self.tab()?;
        match view_in(&tab.pane, &self.focused_view()?)? {
            Pane::View { kind, .. } => Some(*kind),
            Pane::Split { .. } => None,
        }
    }

    /// A text size key that no chat, editor or terminal in focus took sizes the text of the
    /// view in front, or zooms a focused desk page/artifact.
    pub(crate) fn resize_front_text(
        &mut self,
        grow: Option<bool>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.zoom_focused_desk_page(grow, window, cx) {
            return;
        }
        match self.focused_kind() {
            Some(PaneKind::Agent) => Surface::Chat.step(self, grow),
            Some(PaneKind::Files) => Surface::Editor.step(self, grow),
            _ => Surface::Terminal.step(self, grow),
        }
    }

    /// A fresh shell beside the view in focus, which takes the focus: to its right for a row,
    /// below it for a column, or behind it for a stack, where it comes in front.
    /// The core picks the shell for the strip, taking one it started ahead when it can.
    pub fn split_front(&mut self, dir: SplitDir, cx: &mut Context<Self>) {
        let (Some(strip), Some(tab), Some(pane)) = (
            self.strip(),
            self.tab().map(|tab| tab.id.clone()),
            self.focused_view(),
        ) else {
            return;
        };
        let side = match dir {
            SplitDir::Row => layout::Side::Right,
            SplitDir::Column => layout::Side::Bottom,
            SplitDir::Stack => layout::Side::Stack,
        };
        let core = self.target();
        cx.spawn(async move |bench, cx| {
            let session = match core.request_typed::<call::StripShell>(strip.at()).await {
                Ok(session) => session,
                Err(error) => {
                    eprintln!("sikemux: no shell for the split: {error}");
                    return;
                }
            };
            let added = core
                .request_typed::<call::SplitPane>(layout::SplitPane {
                    at: strip.at(),
                    tab,
                    pane,
                    side,
                    kind: Some(PaneKind::Terminal),
                    target: Some(session.to_string()),
                    from_tab: None,
                    keep_front: false,
                })
                .await;
            let _ = bench.update(cx, |bench, cx| {
                bench.panes.zoomed = None;
                if let Ok(added) = added {
                    bench.focus_pane(added, cx);
                }
                bench.parts.redraw_stage(cx);
            });
        })
        .detach();
    }

    /// Opens a side chat of `agent` to the right of its view, which takes the focus, with
    /// `text` as its first message when there is any.
    pub fn side_chat(&mut self, agent: &str, text: String, cx: &mut Context<Self>) {
        let (Some(strip), Some(tab)) = (self.strip(), self.tab()) else {
            return;
        };
        let shown =
            views(&tab.pane).find(|view| view.kind == PaneKind::Agent && view.target == agent);
        let Some(pane) = shown
            .map(|view| view.id.clone())
            .or_else(|| self.focused_view())
        else {
            return;
        };
        let tab = tab.id.clone();
        let core = self.target();
        let params = sikemux_calls::chat::SideChatParams {
            agent_id: agent.to_owned(),
            text: Some(text).filter(|text| !text.trim().is_empty()),
        };
        cx.spawn(async move |bench, cx| {
            let side = match core.request_typed::<call::StartSideChat>(params).await {
                Ok(side) => side,
                Err(error) => {
                    let note = crate::toast::error(t!(
                        "The side chat did not open: {error}",
                        error = error
                    ));
                    let _ = bench.update(cx, |bench, cx| bench.notify(note, cx));
                    return;
                }
            };
            let added = core
                .request_typed::<call::SplitPane>(layout::SplitPane {
                    at: strip.at(),
                    tab,
                    pane,
                    side: layout::Side::Right,
                    kind: Some(PaneKind::Agent),
                    target: Some(side.agent_id),
                    from_tab: None,
                    keep_front: false,
                })
                .await;
            let _ = bench.update(cx, |bench, cx| {
                bench.panes.zoomed = None;
                if let Ok(added) = added {
                    bench.focus_pane(added, cx);
                }
                bench.parts.redraw_stage(cx);
            });
        })
        .detach();
    }

    /// Moves the focus to the view beside the one in focus, as the views were last drawn.
    pub fn focus_towards(&mut self, towards: Towards, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.focused_view() else {
            return;
        };
        let Some(to) = neighbour(&self.panes.drawn.borrow(), &from, towards) else {
            return;
        };
        self.focus_pane(to.clone(), cx);
        self.focus_view(&to, window, cx);
        self.parts.redraw_stage(cx);
    }

    /// Puts the focus on the view `id`, drawing the file tree again when that moves the desk
    /// whose file it lights.
    pub(crate) fn focus_pane(&mut self, id: String, cx: &mut Context<Self>) {
        let was = self.desk_file(cx);
        self.panes.focused = Some(id);
        if self.desk_file(cx) != was {
            self.parts.redraw(&self.parts.agents, cx);
        }
    }

    /// Puts the keys in the view `id` of the tab in front: a terminal's screen or a chat's draft.
    pub(crate) fn focus_view(&self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.place() != crate::hosts::Place::This {
            return self.keys.focus.focus(window, cx);
        }
        let Some(Pane::View { kind, target, .. }) =
            self.tab().and_then(|tab| view_in(&tab.pane, id))
        else {
            return;
        };
        crate::pane_kind::focus(*kind, self, target, window, cx);
    }

    /// Moves the divider beside the view in focus `towards`, growing the view: along the
    /// nearest split that runs that way, into the pane beyond it.
    pub fn resize_towards(&mut self, towards: Towards) {
        let (Some(strip), Some(tab), Some(view)) = (self.strip(), self.tab(), self.focused_view())
        else {
            return;
        };
        let across = matches!(towards, Towards::Left | Towards::Right);
        let mut path = Vec::new();
        if !path_to(&tab.pane, &view, &mut path) {
            return;
        }
        let along = path.iter().rev().find_map(|(split, at)| match split {
            Pane::Split { id, dir, sizes, .. }
                if *dir != SplitDir::Stack && (*dir == SplitDir::Row) == across =>
            {
                Some((id.clone(), sizes.clone(), *at))
            }
            _ => None,
        });
        let Some((split, mut sizes, at)) = along else {
            return;
        };
        let beyond = match towards {
            Towards::Right | Towards::Down => at + 1,
            Towards::Left | Towards::Up if at > 0 => at - 1,
            _ => return,
        };
        let (Some(&kept), Some(&spare)) = (sizes.get(at), sizes.get(beyond)) else {
            return;
        };
        let total: u32 = sizes.iter().map(|&size| u32::from(size)).sum();
        let scale = |thousandths: u16| (u32::from(thousandths) * total / 1000) as u16;
        let give = scale(RESIZE_STEP).min(spare.saturating_sub(scale(LEAST_SHARE)));
        if give == 0 {
            return;
        }
        if let Some(size) = sizes.get_mut(at) {
            *size = kept + give;
        }
        if let Some(size) = sizes.get_mut(beyond) {
            *size = spare - give;
        }
        self.target()
            .call_typed::<call::ResizeSplit>(layout::ResizeSplit {
                at: strip.at(),
                tab: tab.id.clone(),
                split,
                sizes,
            });
    }

    /// Lets the view in focus fill its tab, or puts the tab's other views back.
    pub fn toggle_zoom(&mut self, cx: &mut Context<Self>) {
        self.panes.zoomed = match self.panes.zoomed.take() {
            Some(_) => None,
            None => self
                .tab()
                .filter(|tab| matches!(tab.pane, Pane::Split { .. }))
                .and_then(|_| self.focused_view()),
        };
        self.parts.redraw_stage(cx);
    }

    /// Puts `agent`'s desk to the right of the view `pane` of `tab`.
    pub fn split_desk(
        &self,
        to: &Target,
        strip: &Strip,
        tab: &str,
        pane: &str,
        agent: &str,
        keep_front: bool,
    ) {
        to.call_typed::<call::SplitPane>(desk_split(strip, tab, pane, agent, keep_front));
    }

    /// Notes the side of the view `pane` of `tab` that a tab dragged over it would take: the
    /// edge the pointer is nearest that the layout still has room on.
    fn aim_split(
        &mut self,
        tab: &str,
        pane: &str,
        event: &DragMoveEvent<DraggedTab>,
        cx: &mut Context<Self>,
    ) {
        let over = event.bounds.contains(&event.event.position);
        let dragged = event.drag(cx).clone();
        let open = self
            .tab()
            .filter(|shown| shown.id == tab)
            .map(|shown| open_sides(&shown.pane))
            .unwrap_or_default();
        let aimable = over
            && dragged.tab != tab
            && self.strip().as_ref() == Some(&dragged.strip)
            && !open.is_empty();
        let next = aimable.then(|| {
            let (bounds, at) = (event.bounds, event.event.position);
            let distance = |side: Side| match side {
                Side::Left => f32::from(at.x - bounds.left()) / f32::from(bounds.size.width),
                Side::Right => f32::from(bounds.right() - at.x) / f32::from(bounds.size.width),
                Side::Top => f32::from(at.y - bounds.top()) / f32::from(bounds.size.height),
                Side::Bottom => f32::from(bounds.bottom() - at.y) / f32::from(bounds.size.height),
            };
            let side = open
                .iter()
                .copied()
                .min_by(|a, b| distance(*a).total_cmp(&distance(*b)))
                .unwrap_or(Side::Right);
            Aimed {
                tab: tab.to_owned(),
                pane: pane.to_owned(),
                side,
                from: dragged.tab.clone(),
            }
        });
        let leaving = !over
            && self
                .panes
                .aimed
                .as_ref()
                .is_some_and(|aimed| aimed.pane == pane);
        if (next.is_some() || leaving) && self.panes.aimed != next {
            self.panes.aimed = next;
            self.parts.redraw_stage(cx);
        }
    }

    /// Moves the dropped tab's view beside the view `pane`, on the side it was aimed at.
    fn drop_split(&mut self, pane: &str, dropped: &DraggedTab, cx: &mut Context<Self>) {
        let Some(aimed) = self
            .panes
            .aimed
            .take()
            .filter(|aimed| aimed.pane == pane && aimed.from == dropped.tab)
        else {
            return;
        };
        self.target()
            .call_typed::<call::SplitPane>(layout::SplitPane {
                at: dropped.strip.at(),
                tab: aimed.tab,
                pane: aimed.pane,
                side: aimed.side.in_core(),
                kind: None,
                target: None,
                from_tab: Some(aimed.from),
                keep_front: false,
            });
        self.parts.redraw_stage(cx);
    }

    pub fn close_pane(&self, to: &Target, strip: &Strip, tab: &str, pane: &str) {
        to.call_typed::<call::ClosePane>(layout::PaneParams {
            at: strip.at(),
            tab: tab.to_owned(),
            pane: pane.to_owned(),
        });
    }

    /// The view of a split `tab` its menu can move out into a tab of its own, as the Mac's
    /// does: the view in focus, else the first, when it is a terminal, Git, a search or a
    /// saved file.
    pub(crate) fn separable(&self, tab: &Tab, cx: &App) -> Option<(String, PaneKind)> {
        if matches!(tab.pane, Pane::View { .. }) {
            return None;
        }
        let view = self
            .panes
            .focused
            .clone()
            .filter(|id| view_in(&tab.pane, id).is_some())
            .or_else(|| views(&tab.pane).next().map(|view| view.id.clone()))?;
        let Pane::View { kind, target, .. } = view_in(&tab.pane, &view)? else {
            return None;
        };
        let saved = || {
            !self
                .editors
                .read(cx)
                .is_dirty(&crate::editor::FileKey::new(self.place(), target))
        };
        match crate::pane_kind::of(*kind).separable {
            Separable::Always => Some((view, *kind)),
            Separable::WhenSaved if saved() => Some((view, *kind)),
            _ => None,
        }
    }

    pub fn separate_pane(&self, strip: &Strip, tab: &str, pane: &str) {
        self.target()
            .call_typed::<call::SeparatePane>(layout::PaneParams {
                at: strip.at(),
                tab: tab.to_owned(),
                pane: pane.to_owned(),
            });
    }
}

fn desk_split(
    strip: &Strip,
    tab: &str,
    pane: &str,
    agent: &str,
    keep_front: bool,
) -> layout::SplitPane {
    layout::SplitPane {
        at: strip.at(),
        tab: tab.to_owned(),
        pane: pane.to_owned(),
        side: layout::Side::Right,
        kind: Some(PaneKind::Desk),
        target: Some(agent.to_owned()),
        from_tab: None,
        keep_front,
    }
}
