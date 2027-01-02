//! The window under `Working` that a running turn's work streams through in `Quiet`: the rows
//! its trace would draw, as tall as they are up to a cap, past which nothing above or under it
//! moves. New lines are let in from its foot at a pace that can be read, and work that comes
//! faster than that turns a page at a time instead. At its cap only this view is drawn again on
//! a frame, and only while it moves; until then its row is too, as it grows.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{
    canvas, div, px, App, Context, Div, Entity, IntoElement, ParentElement, Pixels, Render,
    SharedString, Styled, Task, TextRun, WeakEntity, Window,
};
use gpui_transcript::Transcript;
use sikemux_view::chat::ChatPart;

use super::rows::{tucked_while_live, ROW_PAD};
use super::trace::{
    self, Mark, BLEED, ENTRY, LINE_MIDDLE, RAIL, RAIL_GAP, TAIL, THOUGHT_ABOVE, THOUGHT_LINE,
};
use super::{tools, ChatRow, Drawn, Looks, PART_GAP};
use crate::display_power;
use crate::motion;
use crate::theme::{self, TEXT_XS};
use crate::ui::{clock, time};

/// The most the window grows to while the work runs.
const HEIGHT: f32 = 116.;
/// The space over its first line, which grows to the open trace's as the reader opens it.
const TOP: f32 = 4.;
/// The slowest and the fastest new lines come in, in points a second.
const PACE: (f32, f32) = (96., 260.);
/// How long it aims to take over what waits, and over the last of it.
const CATCH_UP: f32 = 0.7;
const EASE_IN: f32 = 0.12;
/// How much may wait before the window turns to the newest lines instead of rolling to them.
const LEAP: f32 = HEIGHT * 2.;
/// How long a page stays before the next may take its place.
const STILL: Duration = Duration::from_millis(800);
/// A page fading out, and the next fading in as it rises into place.
const LEAVE: f32 = 0.09;
const ARRIVE: f32 = 0.16;
const RISE: f32 = 6.;
/// Over how much of its head and its foot lines fade out. The head's fade is whole before what
/// has left reaches the first letters, so none is ever cut across.
const FADE_TOP: f32 = 26.;
const FADE_GROWS: f32 = 3.;
const FADE_FOOT: f32 = 14.;
const FADE_OVER: f32 = 0.1;

/// The window over one run of work, from its first line until the reply has settled under it.
pub(super) struct Staged {
    /// The first row held of that work.
    pub(super) from: String,
    pub(super) view: Entity<LiveWindow>,
    key: SharedString,
    /// When the work began, and once it is over how long it took.
    pub(super) began: Option<u64>,
    pub(super) worked: Option<u64>,
    /// How tall the window was last drawn while the work ran.
    tall: Cell<f32>,
    /// The least room the window and the reply under it take, once the reply has begun.
    floor: Cell<f32>,
    /// How tall what stands under the window in its row was drawn.
    under: Rc<Cell<f32>>,
    over: Cell<bool>,
}

/// The room the window takes in its row now.
pub(super) struct Room {
    /// The window's own height, or none to leave it what the reply under it does not take.
    tall: Option<f32>,
    /// The least height of the window and the reply together.
    least: f32,
}

impl Staged {
    pub(super) fn new(from: String, view: Entity<LiveWindow>) -> Self {
        Staged {
            key: SharedString::from(from.clone()),
            from,
            view,
            began: None,
            worked: None,
            tall: Cell::new(0.),
            floor: Cell::new(0.),
            under: Rc::default(),
            over: Cell::new(false),
        }
    }

    /// Leaves the window to the work now done, whose reply grows into the room it had. Work the
    /// reader has open gives up its room at once.
    pub(super) fn hold(mut self, open: bool) -> Self {
        let floor = if open {
            0.
        } else {
            self.tall.get() + self.under.get()
        };
        self.floor.set(floor);
        self.worked = (self.began).map(|began| time::now_ms().saturating_sub(began));
        self
    }

    /// Whether the window stands in row `ix` once its work is over: right on the first of what
    /// stays out of the fold.
    pub(super) fn stands(&self, rows: &[ChatRow], ix: usize) -> bool {
        let Some(row) = rows.get(ix) else {
            return false;
        };
        let Some(fold) = &row.message.fold else {
            return false;
        };
        let begins = |row: &ChatRow| row.message.id == self.from;
        let same = |row: &&ChatRow| (row.message.fold.as_ref()).is_some_and(|at| at.id == fold.id);
        let tucked =
            |row: &&ChatRow| (row.message.fold.as_ref()).is_some_and(|fold| fold.shown.is_empty());
        if fold.shown.is_empty() {
            let after = rows.get(ix..).unwrap_or_default().iter().take_while(same);
            return begins(row) && after.clone().all(|row| tucked(&row));
        }
        let before = rows.get(..ix).unwrap_or_default().iter().rev();
        begins(row) || before.take_while(same).take_while(tucked).any(begins)
    }

    /// Whether row `ix` grows into the room the window had, so it opens no place of its own.
    pub(super) fn gives_room(&self, rows: &[ChatRow], ix: usize) -> bool {
        self.floor.get() > 0. && self.stands(rows, ix)
    }

    /// Whether this still draws the work folded as `fold`, whose rows are among `rows`.
    pub(super) fn holds(&self, rows: &[ChatRow], fold: &str) -> bool {
        !self.over.get()
            && (self.from == fold
                || (rows.iter().rev())
                    .find(|row| row.message.id == self.from)
                    .and_then(|row| row.message.fold.as_ref())
                    .is_some_and(|held| held.id == fold))
    }

    /// How far the work is open: the window draws it until it all is, then its rows do.
    pub(super) fn share(&self, open: bool, window: &mut Window, cx: &mut App) -> f32 {
        motion::fold_share(format!("live-open:{}", self.key), open, window, cx)
    }

    /// Hands the window the work's own lines, from its first row up to `ix` or past it.
    pub(super) fn follow(
        &self,
        rows: &[ChatRow],
        ix: usize,
        place: Place,
        window: &Window,
        cx: &mut App,
    ) {
        let of = rows.get(ix).and_then(fold_id);
        let before = rows.get(..=ix).unwrap_or_default().iter().rev();
        let back = before.take_while(|row| row.message.id != self.from).count();
        let from = ix.saturating_sub(back);
        let parts = (rows.iter().enumerate().skip(from))
            .take_while(|(_, row)| fold_id(row) == of)
            .flat_map(|(ix, row)| {
                let shown = row.message.fold.as_ref().map(|fold| &fold.shown);
                (row.message.parts.iter().enumerate())
                    .filter(move |(at, part)| {
                        tucked_while_live(part)
                            && shown.is_none_or(|shown| !shown.contains(&(*at as u64)))
                    })
                    .map(move |(at, part)| (ix, at, part))
            });
        self.view
            .update(cx, |view, _| view.follow(parts, place, window));
    }

    /// The room for the window at this `share`, or none once the rows draw the work themselves.
    /// `ends` is none while the work runs, then whether the room it had goes too; `foot` is what
    /// the lines under the reply take of it.
    pub(super) fn room(
        &self,
        share: f32,
        (ends, foot): (Option<bool>, f32),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Room> {
        let key = format!("live-room:{}", self.key);
        let Some(ends) = ends else {
            motion::fold_rest(key, true, window, cx);
            let (held, whole) = self.view.update(cx, |view, cx| {
                view.grow(window, cx);
                (view.held(), view.whole(share))
            });
            self.tall.set(held);
            let tall = held + (whole - held) * share;
            return (share < 1.).then_some(Room {
                tall: Some(tall),
                least: 0.,
            });
        };
        let whole = self.view.read(cx).whole(share);
        let left = motion::fold_share(key, !ends, window, cx);
        if share >= 1. {
            self.floor.set(0.);
            self.over.set(ends);
            return None;
        }
        let (floor, under) = (self.floor.get() - foot, self.under.get());
        if share <= 0. && (left <= 0. || floor <= under) {
            self.over.set(true);
            return None;
        }
        let spare = (floor - under).max(0.) * left;
        Some(Room {
            tall: None,
            least: match share <= 0. && left >= 1. {
                true => floor,
                false => under + spare + (whole - spare) * share,
            },
        })
    }

    /// The window over `under`, the rest of its row.
    pub(super) fn over(&self, room: Room, under: Option<Div>) -> Div {
        let measured = self.under.clone();
        let held = div().absolute().inset_0().child(self.view.clone());
        let slot = div().relative().w_full().min_w_0().child(held);
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .mt(px(-PART_GAP))
            .min_h(px(room.least))
            .child(match room.tall {
                Some(tall) => slot.flex_none().h(px(tall)),
                None => slot.flex_1().min_h_0(),
            })
            .children(under.map(|under| under.flex_none().pt(px(PART_GAP))))
            .on_children_prepainted(move |at, _, _| {
                measured.set(at.get(1).map_or(0., |under| under.size.height / px(1.)));
            })
    }
}

fn fold_id(row: &ChatRow) -> Option<&str> {
    row.message.fold.as_ref().map(|fold| fold.id.as_str())
}

/// How the window stands in its row.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Place {
    /// Whether the work still runs, so what is newest is what the agent is doing now.
    pub(super) live: bool,
    /// How far the reader has opened it onto the whole trace.
    pub(super) open: f32,
    /// How wide its lines are, and the column of the calls' words among them.
    pub(super) width: Pixels,
    pub(super) word: f32,
}

pub(super) struct LiveWindow {
    looks: Rc<RefCell<Rc<Looks>>>,
    transcript: WeakEntity<Transcript<ChatRow>>,
    lines: Vec<Line>,
    /// The size of the thoughts' words, with `place.width` what their rows were cut for.
    size: Pixels,
    place: Place,
    /// Whether it was ever drawn: work already under way by then is not played back.
    begun: bool,
    /// How much of the lines has been let in.
    shown: f32,
    turning: Option<Turning>,
    /// Until when the page it turned to stays.
    still: Option<Instant>,
    foot: f32,
    last: Option<Instant>,
    waking: Option<Task<()>>,
}

/// One page giving way to the next.
#[derive(Clone, Copy)]
struct Turning {
    began: Instant,
    turned: bool,
}

/// A thought or a call, by where it stands in the transcript and in the window.
struct Line {
    row: usize,
    part: usize,
    top: f32,
    tall: f32,
    thought: Option<Thought>,
}

/// A thought cut into rows, so only those in sight are laid out.
struct Thought {
    id: String,
    read: usize,
    paragraphs: Vec<Paragraph>,
}

struct Paragraph {
    text: SharedString,
    rows: Vec<SharedString>,
}

/// When the window has to be drawn again.
enum Next {
    Frame,
    At(Instant),
    Rest,
}

impl LiveWindow {
    pub(super) fn new(
        looks: Rc<RefCell<Rc<Looks>>>,
        transcript: WeakEntity<Transcript<ChatRow>>,
    ) -> Self {
        LiveWindow {
            looks,
            transcript,
            lines: Vec::new(),
            size: px(0.),
            place: Place {
                live: true,
                open: 0.,
                width: px(0.),
                word: 0.,
            },
            begun: false,
            shown: 0.,
            turning: None,
            still: None,
            foot: 0.,
            last: None,
            waking: None,
        }
    }

    /// Takes up the work among `parts`, each by its row and its place in it.
    pub(super) fn follow<'a>(
        &mut self,
        parts: impl Iterator<Item = (usize, usize, &'a ChatPart)>,
        place: Place,
        window: &Window,
    ) {
        let size = theme::ui_text(TEXT_XS).to_pixels(window.rem_size());
        if (self.size, self.place.width) != (size, place.width) {
            self.size = size;
            self.lines.clear();
        }
        self.place = place;
        let mut at = 0;
        for (row, part, held) in parts {
            let was = self.lines.get_mut(at);
            let thought = match held {
                ChatPart::Thought { id, text, .. } => {
                    let was = was.and_then(|line| line.thought.take());
                    match Thought::read(was, id, text, |text| {
                        rows_of(text, size, place.width, window)
                    }) {
                        Some(thought) => Some(thought),
                        None => continue,
                    }
                }
                _ => None,
            };
            let tall = match &thought {
                Some(thought) => ENTRY - THOUGHT_LINE + thought.count() as f32 * THOUGHT_LINE,
                None => ENTRY,
            };
            let above = at.checked_sub(1).and_then(|at| self.lines.get(at));
            let top = above.map_or(0., |above| {
                let apart = match thought.is_some() {
                    true => THOUGHT_ABOVE,
                    // Opened, the lines stand as far apart as their rows will set them.
                    false if above.row != row => 2. * ROW_PAD * place.open,
                    false => 0.,
                };
                above.top + above.tall + apart
            });
            let line = Line {
                row,
                part,
                top,
                tall,
                thought,
            };
            match self.lines.get_mut(at) {
                Some(was) => *was = line,
                None => self.lines.push(line),
            }
            at += 1;
        }
        self.lines.truncate(at);
        if !self.begun {
            self.begun = true;
            if at > 1 {
                self.shown = self.whole(0.);
            }
        }
        if place.open >= 1. {
            self.shown = self.whole(0.);
        }
    }

    /// How tall all its lines stand with the space over them, `open` this far.
    fn whole(&self, open: f32) -> f32 {
        let lines = self.lines.last().map(|line| line.top + line.tall);
        lines.map_or(0., |lines| self.lead(open) + lines)
    }

    fn lead(&self, open: f32) -> f32 {
        TOP + (PART_GAP - TOP) * open
    }

    /// Where the first row ends that the window has no room under.
    fn first_page(&self) -> f32 {
        let lead = self.lead(0.);
        let ends = self.lines.iter().flat_map(|line| {
            let rows = line.thought.as_ref().map_or(0, Thought::count);
            let first = line.top + (ENTRY - THOUGHT_LINE) / 2.;
            (1..rows)
                .map(move |row| first + row as f32 * THOUGHT_LINE)
                .chain([line.top + line.tall])
        });
        ends.map(|end| lead + end)
            .find(|end| *end >= HEIGHT - 2.)
            .map_or(HEIGHT, |end| end.max(HEIGHT))
    }

    /// How tall the window stands shut: what has been let in, up to its cap.
    fn held(&self) -> f32 {
        self.shown.min(HEIGHT)
    }

    /// Lets lines in before the row is measured, so the room it makes is the room they take, and
    /// has the row drawn again while the window still grows.
    fn grow(&mut self, window: &Window, cx: &App) {
        if self.shown >= HEIGHT {
            return;
        }
        if !display_power::window_animating(window) {
            self.land();
        } else if let Next::Frame = self.step(cx.reduce_motion(), motion::now()) {
            window.request_animation_frame();
        }
    }

    fn step(&mut self, reduced: bool, now: Instant) -> Next {
        let Place { live, open, .. } = self.place;
        let dt = self.last.replace(now).map_or(0., |last| {
            now.saturating_duration_since(last).as_secs_f32().min(0.05)
        });
        let whole = self.whole(0.);
        if !live || open > 0. {
            (self.turning, self.still) = (None, None);
        }
        self.still = self.still.filter(|until| *until > now);
        if reduced {
            self.turning = None;
            if self.shown != whole && self.still.is_none() {
                self.shown = whole;
                self.still = live.then(|| now + STILL);
            }
        } else if !(live && self.turns(whole, dt, now)) {
            let left = whole - self.shown;
            let pace = (left / CATCH_UP).clamp(PACE.0, PACE.1).min(left / EASE_IN);
            self.shown = match left > 0.05 {
                true => self.shown + left.min(pace * dt),
                false => whole,
            };
        }
        let waits = match self.still.is_some() || self.turning.is_some() {
            true => 0.,
            false => (whole - self.shown).clamp(0., FADE_FOOT),
        };
        let most = match reduced {
            true => FADE_FOOT,
            false => FADE_FOOT * dt / FADE_OVER,
        };
        self.foot += (waits - self.foot).clamp(-most, most);
        let moves = self.turning.is_some() || self.foot != waits;
        match self.still.filter(|_| self.shown != whole) {
            _ if moves => Next::Frame,
            Some(until) => Next::At(until),
            None if self.shown != whole => Next::Frame,
            None => Next::Rest,
        }
    }

    /// Turns to the newest page while more waits than the window rolls through; answers whether
    /// the page has the window for now.
    fn turns(&mut self, whole: f32, dt: f32, now: Instant) -> bool {
        if let Some(turning) = &mut self.turning {
            let at = now.saturating_duration_since(turning.began).as_secs_f32();
            if at >= LEAVE && !turning.turned {
                turning.turned = true;
                self.shown = whole;
            }
            if at >= LEAVE + ARRIVE {
                self.turning = None;
                self.still = Some(now + STILL);
            }
            return true;
        }
        if self.still.is_some() {
            return true;
        }
        if whole - self.shown <= LEAP {
            return false;
        }
        let page = self.first_page();
        if self.shown < page - 0.5 {
            self.shown = page.min(self.shown + PACE.1 * dt);
            if self.shown == page {
                self.still = Some(now + STILL);
            }
        } else {
            self.turning = Some(Turning {
                began: now,
                turned: false,
            });
        }
        true
    }

    /// Draws the window again, and its row with it while the window may still grow.
    fn wake(&self, cx: &mut Context<Self>) {
        match self.transcript.upgrade() {
            Some(transcript) if self.shown < HEIGHT => transcript.update(cx, |_, cx| cx.notify()),
            _ => cx.repaint(),
        }
    }

    /// Lets in all there is at once: a window behind others gets no frames to move it in.
    fn land(&mut self) {
        self.shown = self.whole(0.);
        (self.turning, self.still, self.foot) = (None, None, 0.);
    }

    /// How clearly the lines show, and how far under their place, while a page turns.
    fn turned(&self, now: Instant) -> (f32, f32) {
        let Some(turning) = self.turning else {
            return (1., 0.);
        };
        let at = now.saturating_duration_since(turning.began).as_secs_f32();
        if at < LEAVE {
            return (1. - at / LEAVE, 0.);
        }
        let left = 1. - ((at - LEAVE) / ARRIVE).clamp(0., 1.);
        (1. - left * left, RISE * left.powi(3))
    }

    /// The rows from `from` to `to`, and the stretch of rail beside them.
    fn lines(
        &self,
        (from, to): (f32, f32),
        clear: f32,
        rows: &[ChatRow],
        looks: &Drawn,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Div> {
        let Place {
            live,
            open,
            width,
            word,
        } = self.place;
        let lead = self.lead(open);
        let first = (self.lines).partition_point(|line| lead + line.top + line.tall <= from);
        let mut drawn = Vec::new();
        let mut dots = Vec::new();
        let rail_top = (from - ENTRY).max(0.);
        for (at, line) in self.lines.iter().enumerate().skip(first) {
            let top = lead + line.top;
            if top >= to {
                break;
            }
            let live = live && at + 1 == self.lines.len();
            let place = |top: f32| {
                div()
                    .absolute()
                    .top(px(top))
                    .left(px(RAIL + RAIL_GAP))
                    .w(width)
                    .opacity(clear)
            };
            let Some(thought) = &line.thought else {
                let call = rows.get(line.row).and_then(|row| {
                    let part = row.message.parts.get(line.part)?;
                    let named = &row.message.named;
                    let mut flat = tools::flat(&row.message.id, part, named, looks, window, cx)?;
                    flat.target =
                        (flat.target).map(|target| target.max_h(px(ENTRY)).overflow_hidden());
                    Some(trace::call_line(part.id(), flat, None, live, word, looks))
                });
                drawn.extend(call.map(|call| place(top).child(call)));
                continue;
            };
            let dot = top + LINE_MIDDLE;
            if dot + ENTRY > from {
                dots.push(dot - rail_top);
                let mark = trace::marked(Mark::Dot, live, looks);
                drawn.push(place(top).ml(px(-BLEED)).child(mark));
            }
            let top = top + (ENTRY - THOUGHT_LINE) / 2.;
            let skipped = ((from - top) / THOUGHT_LINE).max(0.).floor();
            let top = top + skipped * THOUGHT_LINE;
            let seen = ((to - top) / THOUGHT_LINE).max(0.).ceil() as usize;
            let rows = (thought.paragraphs.iter())
                .flat_map(|paragraph| &paragraph.rows)
                .skip(skipped as usize)
                .take(seen)
                .map(|row| {
                    div()
                        .h(px(THOUGHT_LINE))
                        .whitespace_nowrap()
                        .child(row.clone())
                });
            drawn.push(place(top).child(trace::prose(looks).children(rows)));
        }
        if !self.lines.is_empty() {
            let rail = trace::rail_beside(dots, looks.rule);
            let foot = self.whole(open) + TAIL;
            drawn.insert(
                0,
                div()
                    .absolute()
                    .top(px(rail_top))
                    .h(px(foot - rail_top))
                    .left(px((RAIL - 1.) / 2.))
                    .child(rail.h_full()),
            );
        }
        drawn
    }
}

impl Render for LiveWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = motion::now();
        self.waking = None;
        let moving = match self.step(cx.reduce_motion(), now) {
            Next::Frame => {
                let ticks = clock::tick(window, cx);
                if !ticks {
                    self.land();
                }
                ticks
            }
            Next::At(at) => {
                self.waking = Some(cx.spawn(async move |this, cx| {
                    let left = at.saturating_duration_since(motion::now());
                    cx.background_executor().timer(left).await;
                    this.update(cx, |view, cx| view.wake(cx)).ok();
                }));
                false
            }
            Next::Rest => false,
        };
        if !moving {
            self.last = None;
        }
        let open = self.place.open;
        let whole = self.whole(open);
        let shown = self.shown + (whole - self.shown) * open;
        // The reply may leave less of the window than this, which only hides more of the lines.
        let held = self.held();
        let tall = held + (whole - held) * open;
        let over = (shown - tall).max(0.);
        let (clear, rise) = self.turned(now);
        let looks = self.looks.borrow().clone();
        let reader = looks.reader.clone();
        let lines = self.transcript.upgrade().map(|transcript| {
            transcript.update(cx, |transcript, cx| {
                let rows = transcript.rows();
                reader.update(cx, |reading, cx| {
                    let looks = Drawn {
                        looks: &looks,
                        reading,
                        window: Some(moving),
                    };
                    self.lines((over - RISE, shown), clear, rows, &looks, window, cx)
                })
            })
        });
        let let_in = div()
            .absolute()
            .top(px(rise))
            .left_0()
            .w_full()
            .h(px(shown))
            .overflow_hidden()
            .fade_edges(px(0.), px(self.foot * (1. - open)))
            .children(lines.into_iter().flatten());
        let hung = div()
            .relative()
            .flex_none()
            .w_full()
            .h(px(shown))
            .min_h_full()
            .child(let_in);
        // What has left at its head is known only once it has its place.
        canvas(
            move |place, window, cx| {
                let left = (shown - place.size.height / px(1.)).max(0.);
                let mut held = div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .overflow_hidden()
                    .fade_edges(px((left * FADE_GROWS).min(FADE_TOP)), px(0.))
                    .child(hung)
                    .into_any_element();
                held.prepaint_as_root(place.origin, place.size.into(), window, cx);
                held
            },
            |_, mut held, window, cx| held.paint(window, cx),
        )
        .size_full()
    }
}

impl Thought {
    /// The thought `text` cut into rows, keeping those of `was` that still stand; nothing when
    /// there is nothing to read in it.
    fn read(
        was: Option<Thought>,
        id: &str,
        text: &str,
        rows_of: impl Fn(&SharedString) -> Vec<SharedString>,
    ) -> Option<Thought> {
        let was = was.filter(|was| was.id == id);
        if was.as_ref().is_some_and(|was| was.read == text.len()) {
            return was;
        }
        let said = sikemux_markdown::words(text);
        let said = said.trim();
        if said.is_empty() {
            return None;
        }
        let mut kept = was
            .map(|was| was.paragraphs)
            .unwrap_or_default()
            .into_iter();
        let paragraphs = (said.split('\n'))
            .map(|text| match kept.next() {
                Some(was) if was.text == text => was,
                _ => {
                    let text = SharedString::from(text.to_owned());
                    let rows = rows_of(&text);
                    Paragraph { text, rows }
                }
            })
            .collect();
        Some(Thought {
            id: id.to_owned(),
            read: text.len(),
            paragraphs,
        })
    }

    fn count(&self) -> usize {
        (self.paragraphs.iter())
            .map(|paragraph| paragraph.rows.len())
            .sum()
    }
}

/// `text` as the rows it wraps into.
fn rows_of(text: &SharedString, size: Pixels, width: Pixels, window: &Window) -> Vec<SharedString> {
    let run = TextRun {
        len: text.len(),
        font: gpui::font(theme::ui_font()),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let lines = window
        .text_system()
        .shape_text(text.clone(), size, &[run], Some(width), None);
    let mut rows = Vec::new();
    let mut from = 0;
    for line in lines.iter().flatten() {
        for wrap in line.wrap_boundaries() {
            let glyph = (line.unwrapped_layout.runs.get(wrap.run_ix))
                .and_then(|run| run.glyphs.get(wrap.glyph_ix));
            let Some(to) = glyph.map(|glyph| glyph.index) else {
                continue;
            };
            rows.extend(text.get(from..to).map(|row| row.to_owned().into()));
            from = to;
        }
    }
    rows.extend(text.get(from..).map(|row| row.to_owned().into()));
    rows
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext, TestAppContext, VisualTestContext};

    use super::*;

    /// Draws `view` once with this many thoughts in it.
    fn think(view: &Entity<LiveWindow>, thoughts: usize, cx: &mut VisualTestContext) {
        let parts: Vec<_> = (0..thoughts)
            .map(|at| ChatPart::Thought {
                id: at.to_string(),
                text: "Reading the summary first".into(),
                md: None,
                cut_bytes: None,
            })
            .collect();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let place = Place {
                    width: px(600.),
                    ..view.place
                };
                let parts = parts.iter().enumerate().map(|(at, part)| (0, at, part));
                view.follow(parts, place, window);
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
    }

    #[gpui::test]
    fn lines_land_at_once_behind_another_app(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
        });
        let (view, cx) = cx.add_window_view(|window, cx| {
            window.activate_window();
            let reader = cx.new(|_| super::super::Reading::default());
            let running = reader.read(cx).running.clone();
            let (asks, _) = tokio::sync::mpsc::unbounded_channel();
            let looks = Looks::new(
                crate::theme::Tokens::get(cx),
                "claude",
                (reader, running),
                (WeakEntity::new_invalid(), asks.into()),
                "agent".into(),
                Rc::default(),
            );
            LiveWindow::new(
                Rc::new(RefCell::new(Rc::new(looks))),
                WeakEntity::new_invalid(),
            )
        });
        let landed = |view: &Entity<LiveWindow>, cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                assert!(view.whole(0.) > 0.);
                assert_eq!(view.shown, view.whole(0.));
                assert!(view.turning.is_none() && view.foot == 0.);
            });
        };

        cx.deactivate_window();
        think(&view, 1, cx);
        landed(&view, cx);
        think(&view, 2, cx);
        landed(&view, cx);

        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        think(&view, 40, cx);
        view.read_with(cx, |view, _| assert!(view.shown < view.whole(0.)));
        cx.deactivate_window();
        think(&view, 40, cx);
        landed(&view, cx);
    }
}
