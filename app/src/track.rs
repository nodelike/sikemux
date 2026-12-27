//! Things laid side by side while they move between one another: the stage's tabs, the
//! tab rail's pages and the Git pane's lists. A swipe drags them, a landing springs them
//! onto one, and a switch made some other way travels one place over.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{
    canvas, div, px, relative, AnimationExt, AnyElement, App, Bounds, Context, DispatchPhase, Div,
    ElementId, Hsla, IntoElement, Modifiers, MouseDownEvent, ParentElement, Pixels, Point,
    ScrollDelta, ScrollEvent, ScrollSource, Styled, Task, TouchPhase, Window, WindowId,
};

use crate::panes::{self, DrawnTab};
use crate::swipe::{self, Ends, Swipe, Swiped};
use crate::visits::Visit;
use crate::workbench::Workbench;
use sikemux_view::prefs::TabRailPage;

type SwipedFn = Rc<dyn Fn(&ScrollEvent, &mut App) -> bool>;

struct ActiveSwipe {
    owner: usize,
    window_id: WindowId,
    #[cfg(target_os = "macos")]
    window_view: Option<usize>,
    swiped: SwipedFn,
}

thread_local! {
    /// The innermost row under the pointer as the gesture began, which alone follows it, so
    /// the Git pane's lists swipe without the stage's tabs swiping around them.
    static OWNER: Cell<usize> = const { Cell::new(0) };
    /// Where things that scroll sideways were last drawn per window; a swipe starting over one is
    /// theirs.
    static SCROLLERS: RefCell<HashMap<WindowId, Vec<Bounds<Pixels>>>> =
        RefCell::new(HashMap::new());
    /// The row currently holding an in-flight horizontal swipe, so a missed end event
    /// settles it cleanly instead of leaving the lane stranded partway.
    static ACTIVE: RefCell<Option<ActiveSwipe>> = const { RefCell::new(None) };
}

/// The owner while a swipe began over a sideways scroller, which no row ever is.
const SIDEWAYS: usize = usize::MAX;

#[derive(Clone, Default)]
pub(crate) struct Handle {
    /// The row's width as last drawn, in points.
    width: Rc<Cell<f32>>,
    /// Whether this row's swipe is currently dragging the lane.
    held: Rc<Cell<bool>>,
}

/// One row of things that slide: what a hand or a switch is doing to it now.
pub struct Slide<K> {
    swipe: Swipe,
    motion: Option<Motion<K>>,
    /// What was in front as the slide last knew it, to tell a switch from a redraw.
    front: Option<K>,
    /// The tab a landed swipe just stepped away from, ignored while the core catches up.
    leaving: Option<(K, Instant)>,
    handle: Handle,
    moves: usize,
    settle: Option<Task<()>>,
}

impl<K> Default for Slide<K> {
    fn default() -> Self {
        Self {
            swipe: Swipe::default(),
            motion: None,
            front: None,
            leaving: None,
            handle: Handle::default(),
            moves: 0,
            settle: None,
        }
    }
}

/// Things travelling along the row: each at its place from where the row comes to rest,
/// the row going from `start` to rest at 0.
struct Motion<K> {
    id: usize,
    shown: Vec<(K, i32)>,
    start: f32,
    /// The landing's spring and its start speed, in places a second; none for a pan.
    spring: Option<f32>,
}

/// What a landing does: what it shows and where from, its speed, the step it took (-1, 0
/// or 1), and what is in front after when the row holds it.
type Landing<K> = (Vec<(K, i32)>, f32, f32, i32, Option<K>);

/// What a row draws: each thing and its place, where the row is, and the motion moving it
/// with its spring.
pub(crate) type Shown<K> = (Vec<(K, i32)>, f32, Option<(usize, Option<f32>)>);

/// What a row did with one scroll.
pub(crate) enum Scrolled<K> {
    Ignored,
    /// Taken without changing what shows.
    Glided,
    Moved,
    Landed(Landing<K>),
}

/// What lies on either side of the thing in front. An end can be open with nothing to draw
/// there, when the step leads somewhere the row does not hold.
pub(crate) struct Around<K> {
    pub previous: Option<K>,
    pub next: Option<K>,
    pub ends: Ends,
}

impl<K: Clone + PartialEq> Around<K> {
    /// Around `front` in `order`.
    pub(crate) fn in_order(order: &[K], front: &K) -> Self {
        let slot = order.iter().position(|item| item == front).unwrap_or(0);
        let at = |way: isize| {
            slot.checked_add_signed(way)
                .and_then(|at| order.get(at))
                .cloned()
        };
        let (previous, next) = (at(-1), at(1));
        let ends = Ends {
            previous: previous.is_some(),
            next: next.is_some(),
        };
        Self {
            previous,
            next,
            ends,
        }
    }

    fn beside(&self, way: i32) -> Option<K> {
        match way {
            -1 => self.previous.clone(),
            1 => self.next.clone(),
            _ => None,
        }
    }
}

impl<K: Clone + PartialEq> Slide<K> {
    #[cfg(test)]
    pub(crate) fn handle(&self) -> Handle {
        self.handle.clone()
    }

    fn reset_swipe(&mut self) -> bool {
        let was_held = self.swipe.held();
        self.swipe = Swipe::default();
        self.leaving = None;
        self.handle.held.set(false);
        clear_active(Rc::as_ptr(&self.handle.width) as usize);
        was_held
    }

    /// What the row shows with `front` in front and `around` beside it: each thing and its
    /// place, where the row is, and how it moves.
    pub(crate) fn shown(&self, front: K, around: impl FnOnce() -> Around<K>) -> Shown<K> {
        if let Some(motion) = &self.motion {
            return (
                motion.shown.clone(),
                motion.start,
                Some((motion.id, motion.spring)),
            );
        }
        if self.swipe.held() && self.swipe.offset != 0. {
            let way = self.swipe.offset.signum() as i32;
            let mut shown = vec![(front, 0)];
            shown.extend(around().beside(way).map(|next| (next, way)));
            return (shown, self.swipe.offset, None);
        }
        (vec![(front, 0)], 0., None)
    }

    /// Follows a scroll over the row, with `front` in front and `around` beside it.
    pub(crate) fn scroll(
        &mut self,
        event: &ScrollEvent,
        front: &K,
        around: &Around<K>,
    ) -> Scrolled<K> {
        let beside = |way: i32| around.beside(way);
        let swiped = self
            .swipe
            .scroll(event, self.handle.width.get(), around.ends);
        self.handle.held.set(self.swipe.held());
        match swiped {
            Swiped::Ignored => Scrolled::Ignored,
            Swiped::Gliding => Scrolled::Glided,
            Swiped::Moved => {
                self.motion = None;
                self.leaving = None;
                Scrolled::Moved
            }
            Swiped::Landed { step, from, speed } => {
                if step == 0 {
                    let way = from.signum() as i32;
                    let mut shown = vec![(front.clone(), 0)];
                    shown.extend(beside(way).map(|next| (next, way)));
                    return Scrolled::Landed((shown, from, speed, 0, None));
                }
                let Some(target) = beside(step) else {
                    return Scrolled::Landed((vec![(front.clone(), 0)], 0., speed, step, None));
                };
                self.leaving = Some((front.clone(), Instant::now()));
                self.front = Some(target.clone());
                let shown = vec![(front.clone(), -step), (target.clone(), 0)];
                Scrolled::Landed((shown, from, speed, step, Some(target)))
            }
        }
    }

    /// Springs from `was` over to `now`, for a switch made with a click or a key.
    pub(crate) fn turn(&mut self, was: K, now: K, order: &[K]) -> Option<(usize, Duration)> {
        self.front = Some(now.clone());
        let at = |item: &K| order.iter().position(|kept| kept == item);
        let (from, to) = (at(&was)?, at(&now)?);
        if from == to {
            return None;
        }
        let way = if to > from { 1 } else { -1 };
        Some(self.travel(vec![(was, -way), (now, 0)], -way as f32, Some(0.)))
    }

    /// Starts things travelling; answers the motion and how long until it has arrived.
    pub(crate) fn travel(
        &mut self,
        shown: Vec<(K, i32)>,
        start: f32,
        spring: Option<f32>,
    ) -> (usize, Duration) {
        self.moves += 1;
        self.motion = Some(Motion {
            id: self.moves,
            shown,
            start,
            spring,
        });
        let lasts = if spring.is_some() {
            swipe::SPRING_LONGEST
        } else {
            swipe::PAN
        };
        (self.moves, lasts)
    }

    /// Notes what is in front now, answering what was before when it changed.
    fn moved_to(&mut self, now: Option<K>, timeout: Duration) -> Option<(K, K)> {
        if let Some((from, at)) = &self.leaving {
            if at.elapsed() < timeout && now.as_ref() == Some(from) {
                return None;
            }
            self.leaving = None;
        }
        let was = std::mem::replace(&mut self.front, now.clone());
        match (was, now) {
            (Some(was), Some(now)) if was != now && !self.swipe.held() => Some((was, now)),
            _ => None,
        }
    }
}

impl Workbench {
    /// Follows a scroll over the stage; true when the stage took it as a swipe between tabs.
    fn swipe_stage(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) -> bool {
        let Some(front) = self.stage_visit() else {
            if self.track.reset_swipe() {
                self.parts.redraw_stage(cx);
            }
            return false;
        };
        let Some(tab) = self.tab_at(&front) else {
            if self.track.reset_swipe() {
                self.parts.redraw_stage(cx);
            }
            return false;
        };
        if event.touch_phase == TouchPhase::Started && !pages_sideways(tab) {
            if self.track.reset_swipe() {
                self.parts.redraw_stage(cx);
            }
            return false;
        }
        let around = self.around_visit();
        match self.track.scroll(event, &front, &around) {
            Scrolled::Ignored => return false,
            Scrolled::Glided => return true,
            Scrolled::Moved => {}
            Scrolled::Landed((shown, from, speed, step, target)) => {
                if step != 0 {
                    self.step_visit(step as isize, cx);
                }
                if step == 0 || target.is_some() {
                    let moved = self.track.travel(shown, from, Some(speed));
                    settle_part(
                        self,
                        moved,
                        |bench: &mut Self| &mut bench.track,
                        crate::workbench::PartSet::STAGE,
                        cx,
                    );
                }
            }
        }
        self.parts.redraw_stage(cx);
        true
    }

    /// Whether the project in front has files on its host, is getting them, or could get them.
    pub(crate) fn shows_files(&self) -> bool {
        self.project().is_none_or(crate::run_place::has_files)
    }

    /// The tab rail's pages for the project in front, and the one shown whatever it is.
    pub(crate) fn rail_pages(&self) -> Vec<TabRailPage> {
        let files = self.shows_files() || self.rails.page == TabRailPage::Files;
        let terminals = (self.project()).is_none_or(crate::run_place::has_files)
            || self.rails.page == TabRailPage::Terminals
            || crate::agents::terminal_pages::any_listed(self);
        (crate::pane_kind::PAGES.into_iter())
            .filter(|page| files || *page != TabRailPage::Files)
            .filter(|page| terminals || *page != TabRailPage::Terminals)
            .collect()
    }

    /// Follows a scroll over the tab rail; true when it took it as a swipe between pages.
    fn swipe_rail(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) -> bool {
        let front = self.rails.page;
        let around = Around::in_order(&self.rail_pages(), &front);
        match self.rails.slide.scroll(event, &front, &around) {
            Scrolled::Ignored => return false,
            Scrolled::Glided => return true,
            Scrolled::Moved => {}
            Scrolled::Landed((shown, from, speed, _, target)) => {
                if let Some(target) = target {
                    self.rails.page = target;
                    self.pages.leave();
                    if target == TabRailPage::Pages {
                        self.refresh_front_pages(cx);
                    }
                }
                let moved = self.rails.slide.travel(shown, from, Some(speed));
                settle_part(
                    self,
                    moved,
                    |bench: &mut Self| &mut bench.rails.slide,
                    crate::workbench::PartSet::AGENTS,
                    cx,
                );
            }
        }
        self.parts.redraw(&self.parts.agents, cx);
        true
    }

    /// Shows another of the tab rail's pages, springing over to it.
    pub fn show_rail_page(&mut self, page: TabRailPage, cx: &mut Context<Self>) {
        let was = std::mem::replace(&mut self.rails.page, page);
        let pages = self.rail_pages();
        if was != page {
            self.pages.leave();
            if page == TabRailPage::Pages {
                self.refresh_front_pages(cx);
            }
            if page == TabRailPage::Terminals {
                self.read_ssh_hosts();
            }
            self.keep_rails(cx);
        }
        if let Some(moved) = self.rails.slide.turn(was, page, &pages) {
            settle_part(
                self,
                moved,
                |bench: &mut Self| &mut bench.rails.slide,
                crate::workbench::PartSet::AGENTS,
                cx,
            );
        }
        self.parts.redraw(&self.parts.agents, cx);
    }

    /// Follows a scroll over the side rail; true when it took it as a swipe between workspaces.
    fn swipe_spaces(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) -> bool {
        let order = self.workspace_order();
        let front = self.shown_space();
        let around = Around::in_order(&order, &front);
        match self.rails.spaces.scroll(event, &front, &around) {
            Scrolled::Ignored => return false,
            Scrolled::Glided => return true,
            Scrolled::Moved => {}
            Scrolled::Landed((shown, from, speed, _, target)) => {
                if let Some(target) = target {
                    self.set_space(target, cx);
                }
                let moved = self.rails.spaces.travel(shown, from, Some(speed));
                settle_part(
                    self,
                    moved,
                    |bench: &mut Self| &mut bench.rails.spaces,
                    crate::workbench::PartSet::SIDE,
                    cx,
                );
            }
        }
        self.parts.redraw(&self.parts.side, cx);
        true
    }

    /// Shows another workspace's projects, springing over to it.
    pub fn show_space(&mut self, space: Option<String>, cx: &mut Context<Self>) {
        let was = self.shown_space();
        self.set_space(space, cx);
        let order = self.workspace_order();
        if let Some(moved) = self.rails.spaces.turn(was, self.shown_space(), &order) {
            settle_part(
                self,
                moved,
                |bench: &mut Self| &mut bench.rails.spaces,
                crate::workbench::PartSet::SIDE,
                cx,
            );
        }
        self.parts.redraw(&self.parts.side, cx);
        crate::team_presence::moved(self, cx);
    }

    /// Pans one tab over when the tab in front changed some other way than a swipe.
    pub(crate) fn front_moved(&mut self, cx: &mut Context<Self>) {
        let now = self.current_visit();
        let Some((was, now)) = self.track.moved_to(now, crate::visits::STEP_ARRIVES) else {
            return;
        };
        if was.place != now.place || was.strip != now.strip {
            if self.track.motion.take().is_some() {
                self.parts.redraw_stage(cx);
            }
            return;
        }
        let order: Vec<String> = self
            .tabs(&now.strip)
            .iter()
            .map(|tab| tab.id.clone())
            .collect();
        let at = |id: &str| order.iter().position(|tab| tab == id);
        let (Some(from), Some(to)) = (at(&was.tab), at(&now.tab)) else {
            if self.track.motion.take().is_some() {
                self.parts.redraw_stage(cx);
            }
            return;
        };
        let way = if to > from { 1 } else { -1 };
        let moved = self
            .track
            .travel(vec![(was, -way), (now, 0)], -way as f32, None);
        settle_part(
            self,
            moved,
            |bench: &mut Self| &mut bench.track,
            crate::workbench::PartSet::STAGE,
            cx,
        );
        self.parts.redraw_stage(cx);
    }
}

fn settle_part<K: 'static>(
    bench: &mut Workbench,
    moved: (usize, Duration),
    slide: fn(&mut Workbench) -> &mut Slide<K>,
    part: crate::workbench::PartSet,
    cx: &mut Context<Workbench>,
) {
    settle_with(bench, moved, slide, cx, move |bench, cx| {
        bench.parts.redraw_set(part, cx);
    });
}

#[cfg(test)]
pub(crate) fn settle<T: 'static, K: 'static>(
    owner: &mut T,
    moved: (usize, Duration),
    slide: fn(&mut T) -> &mut Slide<K>,
    cx: &mut Context<T>,
) {
    settle_with(owner, moved, slide, cx, |_, cx| cx.notify());
}

fn settle_with<T: 'static, K: 'static>(
    owner: &mut T,
    (id, lasts): (usize, Duration),
    slide: fn(&mut T) -> &mut Slide<K>,
    cx: &mut Context<T>,
    redraw: impl FnOnce(&mut T, &mut Context<T>) + 'static,
) {
    let task = cx.spawn(async move |this, cx| {
        cx.background_executor().timer(lasts).await;
        let _ = this.update(cx, |owner, cx| {
            let row = slide(owner);
            if row.motion.as_ref().is_some_and(|motion| motion.id == id) {
                row.motion = None;
                redraw(owner, cx);
            }
        });
    });
    slide(owner).settle = Some(task);
}

/// Whether a swipe over this tab pages between tabs; an editor or a page scrolls sideways
/// itself, so its gestures stay its own.
fn pages_sideways(tab: &sikemux_view::layout::Tab) -> bool {
    crate::tabs::first_view(&tab.pane)
        .is_none_or(|(kind, _)| crate::pane_kind::of(kind).swipe_pages)
}

/// The stage's tabs: the one in front, with the one beside it while they move.
pub fn stage(
    bench: &Workbench,
    front: &Visit,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let (shown, start, motion) = bench.track.shown(front.clone(), || bench.around_visit());
    let cards = shown
        .into_iter()
        .filter_map(|(visit, place)| {
            let tab = bench.tab_at(&visit)?;
            if let Some(holder) = bench.held_elsewhere(&visit, cx) {
                if place == 0 {
                    bench.panes.hide_drawn();
                }
                return Some((crate::fronts::card(bench, holder, cx), place));
            }
            let drawn = DrawnTab {
                place: &visit.place,
                strip: &visit.strip,
                tab,
                in_front: place == 0,
            };
            Some((panes::tab(bench, drawn, window, cx), place))
        })
        .collect();
    let this = cx.entity().downgrade();
    row(
        "stage-track",
        &bench.track.handle,
        cards,
        start,
        motion,
        Between::Gap(crate::theme::gap()),
        move |event, cx| {
            this.update(cx, |bench, cx| bench.swipe_stage(event, cx))
                .unwrap_or(false)
        },
    )
    .flex_1()
    .min_w_0()
    .h_full()
    .into_any_element()
}

/// The tab rail's pages: the one shown, with the one beside it while they move.
pub fn rail(
    bench: &Workbench,
    page: impl Fn(TabRailPage, &mut Context<Workbench>) -> AnyElement,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let front = bench.rails.page;
    let around = Around::in_order(&bench.rail_pages(), &front);
    let (shown, start, motion) = bench.rails.slide.shown(front, || around);
    let cards = shown
        .into_iter()
        .map(|(shown, place)| (page(shown, cx), place))
        .collect();
    let this = cx.entity().downgrade();
    row(
        "rail-track",
        &bench.rails.slide.handle,
        cards,
        start,
        motion,
        Between::Seam(crate::theme::Tokens::get(cx).border),
        move |event, cx| {
            this.update(cx, |bench, cx| bench.swipe_rail(event, cx))
                .unwrap_or(false)
        },
    )
    .flex_1()
    .min_h_0()
    .w_full()
    .into_any_element()
}

/// The side rail's workspaces: the one shown, with the one beside it while they move.
pub fn workspaces(
    bench: &Workbench,
    page: impl Fn(&Workbench, Option<String>, bool, &mut Context<Workbench>) -> AnyElement,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let order = bench.workspace_order();
    let front = bench.shown_space();
    let around = Around::in_order(&order, &front);
    let (shown, start, motion) = bench.rails.spaces.shown(front, || around);
    let cards = shown
        .into_iter()
        .map(|(shown, place)| (page(bench, shown, place == 0, cx), place))
        .collect();
    let this = cx.entity().downgrade();
    row(
        "space-track",
        &bench.rails.spaces.handle,
        cards,
        start,
        motion,
        Between::Seam(crate::theme::Tokens::get(cx).border),
        move |event, cx| {
            this.update(cx, |bench, cx| bench.swipe_spaces(event, cx))
                .unwrap_or(false)
        },
    )
    .flex_1()
    .min_h_0()
    .w_full()
    .into_any_element()
}

/// What shows between things while they move side by side.
#[derive(Clone, Copy)]
pub(crate) enum Between {
    /// A hairline of this colour.
    Seam(Hsla),
    /// Empty room this many points wide, showing what lies behind the row.
    Gap(f32),
}

/// A row's frame: what it shows, and the hearing of its swipes; the caller sizes it.
pub(crate) fn row(
    id: &'static str,
    handle: &Handle,
    cards: Vec<(AnyElement, i32)>,
    start: f32,
    motion: Option<(usize, Option<f32>)>,
    between: Between,
    swiped: impl Fn(&ScrollEvent, &mut App) -> bool + 'static,
) -> Div {
    let gap = match between {
        Between::Gap(gap) => gap,
        Between::Seam(_) => 0.,
    };
    div()
        .relative()
        .overflow_hidden()
        .child(listener(handle, gap, swiped))
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .right(px(-gap))
                .child(lane(id, cards, start, motion, between)),
        )
}

/// A row of things, each a row's width and its gap, sitting `start` places along and
/// travelling to rest at 0 while it moves.
fn lane(
    id: &'static str,
    mut cards: Vec<(AnyElement, i32)>,
    start: f32,
    motion: Option<(usize, Option<f32>)>,
    between: Between,
) -> AnyElement {
    cards.sort_by_key(|(_, place)| *place);
    let first = cards.first().map_or(0, |(_, place)| *place);
    let last = cards.last().map_or(0, |(_, place)| *place);
    let count = (last - first + 1) as f32;
    let lane = div()
        .absolute()
        .top_0()
        .bottom_0()
        .flex()
        .w(relative(count))
        .left(relative(first as f32 - start))
        .children(cards.into_iter().enumerate().map(|(at, (card, _))| {
            let (seam, gap) = match between {
                Between::Seam(color) => (Some(color), 0.),
                Between::Gap(gap) => (None, gap),
            };
            let line = seam.filter(|_| at > 0).map(|color| {
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(1.))
                    .bg(color)
            });
            div()
                .relative()
                .h_full()
                .w(relative(1. / count))
                .pr(px(gap))
                .flex()
                .child(card)
                .children(line)
        }));
    let Some((moved, spring)) = motion else {
        return lane.into_any_element();
    };
    let animation = match spring {
        Some(speed) => swipe::spring(start, speed),
        None => swipe::pan(),
    };
    lane.with_animation(
        ElementId::NamedInteger(id.into(), moved as u64),
        animation,
        move |lane, travelled| lane.left(relative(first as f32 - start * (1. - travelled))),
    )
    .into_any_element()
}

/// Settles any swipe still held in `window` when focus leaves it.
pub(crate) fn cancel_active(window: &Window, cx: &mut App) {
    let window_id = window.window_handle().window_id();
    let Some(active) = ACTIVE.with(|slot| {
        let mut active = slot.borrow_mut();
        if active
            .as_ref()
            .is_some_and(|held| held.window_id == window_id)
        {
            active.take()
        } else {
            None
        }
    }) else {
        return;
    };
    cx.defer(move |cx| finish(active, TouchPhase::Cancelled, cx));
}

/// Drops per-window scroller hit rects and any active swipe belonging to `window_id`.
pub(crate) fn forget_window(window_id: WindowId) {
    SCROLLERS.with(|scrollers| {
        scrollers.borrow_mut().remove(&window_id);
    });
    ACTIVE.with(|slot| {
        let mut active = slot.borrow_mut();
        if active
            .as_ref()
            .is_some_and(|held| held.window_id == window_id)
        {
            *active = None;
        }
    });
}

fn active_owner() -> Option<usize> {
    ACTIVE.with(|slot| slot.borrow().as_ref().map(|active| active.owner))
}

fn clear_active(owner: usize) {
    ACTIVE.with(|slot| {
        let mut active = slot.borrow_mut();
        if active.as_ref().is_some_and(|held| held.owner == owner) {
            *active = None;
        }
    });
}

fn sync_active(
    owner: usize,
    window_id: WindowId,
    held: bool,
    #[cfg(target_os = "macos")] window_view: Option<usize>,
    swiped: &SwipedFn,
) {
    if held {
        ACTIVE.with(|slot| {
            *slot.borrow_mut() = Some(ActiveSwipe {
                owner,
                window_id,
                #[cfg(target_os = "macos")]
                window_view,
                swiped: swiped.clone(),
            });
        });
    } else {
        clear_active(owner);
    }
}

fn finish_active(phase: TouchPhase, cx: &mut App) {
    let Some(active) = ACTIVE.with(|slot| slot.borrow_mut().take()) else {
        return;
    };
    finish(active, phase, cx);
}

fn finish(active: ActiveSwipe, phase: TouchPhase, cx: &mut App) {
    let event = ScrollEvent {
        position: Point::default(),
        delta: ScrollDelta::Pixels(Point::default()),
        touch_phase: phase,
        modifiers: Modifiers::default(),
        source: ScrollSource::Pointer,
    };
    let _ = (active.swiped)(&event, cx);
}

/// Measures one place along its row, a thing and the gap after it, and hears scrolls over
/// it before what is under the pointer does, so a swipe does not also scroll what it starts on.
fn listener(
    handle: &Handle,
    gap: f32,
    swiped: impl Fn(&ScrollEvent, &mut App) -> bool + 'static,
) -> impl IntoElement {
    let handle = handle.clone();
    let swiped: SwipedFn = Rc::new(swiped);
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let window_id = window.window_handle().window_id();
            handle.width.set(f32::from(bounds.size.width) + gap);
            SCROLLERS.with(|scrollers| {
                if let Some(list) = scrollers.borrow_mut().get_mut(&window_id) {
                    list.retain(|scroller| !bounds.contains(&scroller.center()));
                }
            });
            #[cfg(target_os = "macos")]
            let window_view = macos::watch(window, cx);
            #[cfg(not(target_os = "macos"))]
            let _ = cx;
            let me = Rc::as_ptr(&handle.width) as usize;
            let held = handle.held.clone();
            let swiped = swiped.clone();
            window.on_mouse_event(move |event: &ScrollEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                if event.touch_phase == TouchPhase::Started {
                    if active_owner() == Some(me) {
                        finish_active(TouchPhase::Cancelled, cx);
                    }
                    if !bounds.contains(&event.position) {
                        return;
                    }
                    gpui_transcript::scroll_latch::gesture_starts();
                    let over = SCROLLERS.with(|scrollers| {
                        scrollers.borrow().get(&window_id).is_some_and(|list| {
                            list.iter()
                                .any(|scroller| scroller.contains(&event.position))
                        })
                    });
                    OWNER.set(if over { SIDEWAYS } else { me });
                    if over {
                        finish_active(TouchPhase::Cancelled, cx);
                    }
                } else if OWNER.get() != me {
                    return;
                }
                let inside = gpui_transcript::scroll_latch::taken_inside();
                let finishing =
                    matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled);
                if OWNER.get() == me && (!inside || (finishing && held.get())) {
                    let taken = swiped(event, cx);
                    sync_active(
                        me,
                        window_id,
                        held.get(),
                        #[cfg(target_os = "macos")]
                        window_view,
                        &swiped,
                    );
                    if taken {
                        cx.stop_propagation();
                    }
                }
            });
            window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && active_owner() == Some(me) {
                    finish_active(TouchPhase::Cancelled, cx);
                }
            });
        },
    )
    .absolute()
    .size_full()
}

/// Laid over something that scrolls sideways, such as a strip of tabs, so a swipe that starts
/// over it scrolls it rather than swiping the rows around it.
pub(crate) fn sideways_scroller() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let window_id = window.window_handle().window_id();
            SCROLLERS.with(|scrollers| {
                scrollers
                    .borrow_mut()
                    .entry(window_id)
                    .or_default()
                    .push(bounds);
            });
        },
    )
    .absolute()
    .inset_0()
}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::{Cell, RefCell};
    use std::ffi::CStr;
    use std::ptr::NonNull;

    use block2::RcBlock;
    use gpui_kit::{App, TouchPhase, Window};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{msg_send, MainThreadMarker};
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventPhase, NSView};
    use objc2_foundation::NSObjectProtocol;
    use tokio::sync::mpsc;

    use super::{finish_active, ACTIVE};

    thread_local! {
        static MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
        static FINISH_TX: RefCell<Option<mpsc::UnboundedSender<TouchPhase>>> =
            const { RefCell::new(None) };
        static STARTED_OVER_NATIVE: Cell<bool> = const { Cell::new(false) };
    }

    /// Watches macOS scroll phases directly: GPUI maps `NSEventPhase::Cancelled` to `Moved`,
    /// and a native view (like a desk WKWebView) can slide under the pointer mid-swipe and
    /// swallow the gesture's `Ended` event.
    pub(super) fn watch(window: &Window, cx: &mut App) -> Option<usize> {
        let view = gpui_native_view::window_view(window)?;
        let ptr = Retained::as_ptr(&view) as usize;
        if MONITOR.with(|slot| slot.borrow().is_some()) {
            return Some(ptr);
        }
        let (tx, mut rx) = mpsc::unbounded_channel();
        FINISH_TX.with(|slot| *slot.borrow_mut() = Some(tx));
        cx.spawn(async move |cx| {
            while let Some(phase) = rx.recv().await {
                cx.update(|cx| finish_active(phase, cx));
            }
        })
        .detach();
        let block = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit hands the monitor a live event for the length of the call.
            handle_scroll(unsafe { event.as_ref() }, event.as_ptr())
        });
        // SAFETY: main thread, as every element's paint is. AppKit copies the block and the
        // returned monitor stays alive in `MONITOR`.
        let monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::ScrollWheel, &block)
        };
        MONITOR.with(|slot| *slot.borrow_mut() = monitor);
        Some(ptr)
    }

    fn active_window_view() -> Option<usize> {
        ACTIVE.with(|slot| slot.borrow().as_ref().and_then(|active| active.window_view))
    }

    fn has_active() -> bool {
        ACTIVE.with(|slot| slot.borrow().is_some())
    }

    fn queue_finish(phase: TouchPhase) {
        FINISH_TX.with(|slot| {
            if let Some(tx) = slot.borrow().as_ref() {
                let _ = tx.send(phase);
            }
        });
    }

    fn handle_scroll(event: &NSEvent, raw: *mut NSEvent) -> *mut NSEvent {
        let phase = event.phase();
        let momentum = event.momentumPhase();
        if phase.intersects(NSEventPhase::MayBegin | NSEventPhase::Began) {
            let over_native = hit_native_view(event).is_some();
            STARTED_OVER_NATIVE.set(over_native);
            if over_native && has_active() {
                queue_finish(TouchPhase::Cancelled);
            }
            return raw;
        }
        let Some(active_view) = active_window_view() else {
            return raw;
        };
        let started_native = STARTED_OVER_NATIVE.get();
        let over_native_gpui = (!started_native)
            .then(|| hit_native_view(event))
            .flatten()
            .filter(|gpui_view| Retained::as_ptr(gpui_view) as usize == active_view);

        if phase.contains(NSEventPhase::Cancelled) {
            queue_finish(TouchPhase::Cancelled);
            return if over_native_gpui.is_some() {
                std::ptr::null_mut()
            } else {
                raw
            };
        }
        if phase.contains(NSEventPhase::Ended) {
            if let Some(gpui_view) = over_native_gpui {
                // SAFETY: `gpui_view` is a live `GPUIView` on the main thread and `raw` is a
                // live `NSEvent` for this call.
                let _: () = unsafe { msg_send![&*gpui_view, scrollWheel: raw] };
                if has_active() {
                    queue_finish(TouchPhase::Ended);
                }
                return std::ptr::null_mut();
            }
            queue_finish(TouchPhase::Ended);
            return raw;
        }
        if phase.intersects(NSEventPhase::Changed | NSEventPhase::Stationary) {
            if let Some(gpui_view) = over_native_gpui {
                // SAFETY: `gpui_view` is a live `GPUIView` on the main thread and `raw` is a
                // live `NSEvent` for this call.
                let _: () = unsafe { msg_send![&*gpui_view, scrollWheel: raw] };
                return std::ptr::null_mut();
            }
            return raw;
        }
        if phase.is_empty() && !momentum.is_empty() {
            queue_finish(TouchPhase::Ended);
            if over_native_gpui.is_some() {
                return std::ptr::null_mut();
            }
        }
        raw
    }

    /// Returns the window's `GPUIView` when the scroll event hits a native subview (like
    /// `WKWebView`), or `None` when GPUI itself owns the hit target.
    fn hit_native_view(event: &NSEvent) -> Option<Retained<NSView>> {
        let window = MainThreadMarker::new().and_then(|mtm| event.window(mtm))?;
        let content = window.contentView()?;
        let hit = content.hitTest(event.locationInWindow())?;
        if drawn_by_gpui(&hit) {
            return None;
        }
        gpui_view_in(content)
    }

    fn drawn_by_gpui(view: &NSView) -> bool {
        let is = |name: &CStr| AnyClass::get(name).is_some_and(|class| view.isKindOfClass(class));
        is(c"GPUIView") || is(c"GPUIOverlayView")
    }

    fn gpui_view_in(content: Retained<NSView>) -> Option<Retained<NSView>> {
        let class = AnyClass::get(c"GPUIView")?;
        let inside = content.subviews();
        std::iter::once(content)
            .chain(inside.to_vec())
            .find(|view| view.isKindOfClass(class))
    }
}

#[cfg(test)]
#[path = "track_tests.rs"]
mod tests;
