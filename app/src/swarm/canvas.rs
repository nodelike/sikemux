//! The canvas: the swarm as a map. Each host is a frame and each agent a node hung beside the one
//! that spawned it, with the messages agents sent each other and the files two of them both
//! changed drawn as lines between them. It draws only when the swarm or the view of it changes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, point, px, size, AnyElement, App, Bounds, ContentMask, Context, CursorStyle,
    DispatchPhase, FontWeight, Hitbox, HitboxBehavior, Hsla, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PathBuilder,
    PinchEvent, Pixels, Point, ScrollEvent, SharedString, StatefulInteractiveElement, Styled,
    WeakEntity, Window,
};
use sikemux_view::device::HostKind;
use sikemux_view::swarm_safety::{
    MemoryPressureLevel, SwarmAgentState, SwarmAgentView, SwarmHostView, SwarmSafetyView,
};

use super::model;
use crate::icons::Icon;
use crate::theme::{
    self, inside_pane_radius, radius_1, radius_3, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2,
    SPACE_2H, SPACE_3, TEXT_2XS, TEXT_3XS, TEXT_3XS_H, TEXT_XS, TEXT_XS_H,
};
use crate::ui::{self, Button, Clicks, IconButton, Segmented, Variant};
use crate::workbench::Workbench;

/// How much each node says. The map zooms by saying more or less, never by scaling its text.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Overview,
    #[default]
    Focus,
    Detail,
}

impl Level {
    const ALL: [Level; 3] = [Level::Overview, Level::Focus, Level::Detail];

    /// A node's width and height.
    fn node(self) -> (f32, f32) {
        match self {
            Level::Overview => (126., 28.),
            Level::Focus => (196., 46.),
            Level::Detail => (240., 68.),
        }
    }

    /// The room between a lead and its workers across, and between two nodes down.
    fn gap(self) -> (f32, f32) {
        match self {
            Level::Overview => (52., 6.),
            Level::Focus => (56., 8.),
            Level::Detail => (60., 10.),
        }
    }

    fn step(self, by: i8) -> Level {
        let at = Level::ALL
            .iter()
            .position(|level| *level == self)
            .unwrap_or(1) as i8;
        let to = (at + by).clamp(0, 2) as usize;
        Level::ALL.get(to).copied().unwrap_or(self)
    }
}

/// The room kept clear around the map, and under it for the controls.
const MARGIN: f32 = 24.;
const CONTROLS: f32 = 44.;
/// A frame's head, the room around its nodes, and the room between two frames.
const HEAD: f32 = 30.;
const PAD: f32 = 12.;
const BETWEEN: f32 = 18.;
/// How long a message that just arrived runs along its line, in seconds.
const PULSE: f32 = 0.9;
const PEEK_WIDTH: f32 = 264.;

/// What was last drawn, which the pointer's moves are measured against.
#[derive(Clone, Copy, Default)]
struct Drawn {
    level: Level,
    pan: (f32, f32),
    wide: f32,
    tall: f32,
}

/// How the map is looked at: what it is grouped by, how much each node says, and where it sits.
pub struct Map {
    /// The agent whose card is up, by id.
    pub chosen: Option<String>,
    /// One tree of who spawned whom, in place of a frame for each host.
    pub by_lead: bool,
    /// How much each node says; none while the map picks whatever fits.
    level: Option<Level>,
    pan: (f32, f32),
    /// The map sits in the middle of its room until the person moves it.
    fitted: bool,
    /// Where the press that drags the map began, and where the map sat then.
    drag: Option<(Point<Pixels>, (f32, f32))>,
    /// How far a pinch or a ⌘-scroll has got towards the next level.
    carry: f32,
    room: Rc<Cell<(f32, f32)>>,
    origin: Rc<Cell<Point<Pixels>>>,
    /// Where each node was last painted, so a press on one does not drag the map.
    rects: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    drawn: Cell<Drawn>,
    /// When the newest message heard was sent, and when it was heard here.
    newest: u64,
    heard: bool,
    pulse: Option<Instant>,
}

impl Default for Map {
    fn default() -> Self {
        Self {
            chosen: None,
            by_lead: false,
            level: None,
            pan: (0., 0.),
            fitted: true,
            drag: None,
            carry: 0.,
            room: Rc::new(Cell::new((0., 0.))),
            origin: Rc::default(),
            rects: Rc::default(),
            drawn: Cell::default(),
            newest: 0,
            heard: false,
            pulse: None,
        }
    }
}

impl Map {
    pub fn regroup(&mut self, by_lead: bool) {
        self.by_lead = by_lead;
        self.chosen = None;
        self.fit();
    }

    /// Takes in a fresh view: a message newer than any heard runs along its line once.
    pub fn heard(&mut self, view: &SwarmSafetyView) {
        let newest = (view.recent_messages.iter())
            .map(|message| message.at_ms)
            .max()
            .unwrap_or(0);
        if self.heard && newest > self.newest {
            self.pulse = Some(Instant::now());
        }
        self.newest = self.newest.max(newest);
        self.heard = true;
        let gone = (self.chosen.as_ref())
            .is_some_and(|id| !view.agents.iter().any(|agent| &agent.agent_id == id));
        if gone {
            self.chosen = None;
        }
    }

    fn fit(&mut self) {
        self.level = None;
        self.fitted = true;
        self.carry = 0.;
    }

    /// The room the map was last painted in, or a likely one before its first paint.
    fn room(&self) -> (f32, f32) {
        match self.room.get() {
            (wide, tall) if wide > 0. && tall > 0. => (wide, tall),
            _ => (1100., 640.),
        }
    }

    /// Shows `level`, keeping what is under `around` (or the middle of the room) where it is.
    fn show(&mut self, level: Level, around: Option<Point<Pixels>>, view: &SwarmSafetyView) {
        let drawn = self.drawn.get();
        let room = self.room();
        let origin = self.origin.get();
        let around = match around {
            Some(at) => (f32::from(at.x - origin.x), f32::from(at.y - origin.y)),
            None => (room.0 / 2., (room.1 - CONTROLS) / 2.),
        };
        let next = lay(view, level, self.by_lead, room);
        let share = |at: f32, pan: f32, size: f32| match size > 0. {
            true => ((at - pan) / size).clamp(0., 1.),
            false => 0.5,
        };
        self.pan = (
            around.0 - share(around.0, drawn.pan.0, drawn.wide) * next.wide,
            around.1 - share(around.1, drawn.pan.1, drawn.tall) * next.tall,
        );
        self.level = Some(level);
        self.fitted = false;
    }

    /// Adds `amount` of a pinch towards the next level, and steps once it is enough.
    fn zoom(&mut self, amount: f32, around: Point<Pixels>, view: &SwarmSafetyView) -> bool {
        self.carry += amount;
        let by = match self.carry {
            carry if carry >= 0.3 => 1,
            carry if carry <= -0.3 => -1,
            _ => return false,
        };
        self.carry = 0.;
        let now = self.drawn.get().level;
        let next = now.step(by);
        if next == now {
            return false;
        }
        self.show(next, Some(around), view);
        true
    }

    /// Lets go of the middle of the room: from here the map stays where the person put it.
    fn hold(&mut self) {
        let drawn = self.drawn.get();
        if self.fitted {
            self.pan = drawn.pan;
            self.fitted = false;
        }
        self.level.get_or_insert(drawn.level);
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn right(self) -> f32 {
        self.x + self.w
    }

    fn bottom(self) -> f32 {
        self.y + self.h
    }

    fn mid_y(self) -> f32 {
        self.y + self.h / 2.
    }

    fn moved(self, by: (f32, f32)) -> Rect {
        Rect {
            x: self.x + by.0,
            y: self.y + by.1,
            ..self
        }
    }

    fn meets(self, other: Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    fn within(self, origin: Point<Pixels>) -> Bounds<Pixels> {
        Bounds::new(
            origin + point(px(self.x), px(self.y)),
            size(px(self.w), px(self.h)),
        )
    }
}

struct Spot<'a> {
    agent: &'a SwarmAgentView,
    rect: Rect,
}

struct Frame<'a> {
    name: String,
    host: Option<&'a SwarmHostView>,
    agents: usize,
    rect: Rect,
}

#[derive(Default)]
struct Laid<'a> {
    spots: Vec<Spot<'a>>,
    frames: Vec<Frame<'a>>,
    wide: f32,
    tall: f32,
}

/// One lead with everyone under it: each agent's place in `agents`, how deep it hangs and how
/// far down it sits.
#[derive(Default)]
struct Tree {
    nodes: Vec<(usize, usize, f32)>,
    deep: usize,
    tall: f32,
}

fn place(
    at: usize,
    depth: usize,
    kids: &[Vec<usize>],
    placed: &mut [bool],
    next: &mut f32,
    row: f32,
    tree: &mut Tree,
) -> f32 {
    if let Some(seen) = placed.get_mut(at) {
        *seen = true;
    }
    let mut below = Vec::new();
    for &kid in kids.get(at).into_iter().flatten() {
        if placed.get(kid) == Some(&false) {
            below.push(place(kid, depth + 1, kids, placed, next, row, tree));
        }
    }
    let y = match (below.first(), below.last()) {
        (Some(first), Some(last)) => (first + last) / 2.,
        _ => {
            let y = *next;
            *next += row;
            y
        }
    };
    tree.deep = tree.deep.max(depth);
    tree.nodes.push((at, depth, y));
    y
}

/// `agents` as trees of who spawned whom. A lead outside `agents` leaves its worker a root.
fn forest(agents: &[&SwarmAgentView], row: f32, gap: f32) -> Vec<Tree> {
    let at_of = |id: &str| agents.iter().position(|agent| agent.agent_id == id);
    let mut kids = vec![Vec::new(); agents.len()];
    let mut roots = Vec::new();
    for (at, agent) in agents.iter().enumerate() {
        let lead = (agent.parent_agent_id.as_deref()).and_then(at_of);
        match lead
            .filter(|lead| *lead != at)
            .and_then(|lead| kids.get_mut(lead))
        {
            Some(under) => under.push(at),
            None => roots.push(at),
        }
    }
    let mut placed = vec![false; agents.len()];
    let mut trees = Vec::new();
    // Agents that lead each other in a ring have no root: each one left starts its own tree.
    for root in roots.into_iter().chain(0..agents.len()) {
        if placed.get(root) != Some(&false) {
            continue;
        }
        let mut tree = Tree::default();
        let mut next = 0.;
        place(root, 0, &kids, &mut placed, &mut next, row + gap, &mut tree);
        tree.tall = next - gap;
        trees.push(tree);
    }
    trees
}

/// Where everything sits at `level`: trees in columns inside each host's frame, frames in rows
/// as wide as `room`.
fn lay(view: &SwarmSafetyView, level: Level, by_lead: bool, room: (f32, f32)) -> Laid<'_> {
    let (node_w, node_h) = level.node();
    let (gap_x, gap_y) = level.gap();
    let bands: Vec<(String, Option<&SwarmHostView>, Vec<&SwarmAgentView>)> = match by_lead {
        true => {
            let mut all: Vec<&SwarmAgentView> = (model::groups(view, false).into_iter())
                .flat_map(|group| group.agents)
                .collect();
            all.sort_by_key(|agent| (!agent.is_chief, agent.created_at));
            vec![(String::new(), None, all)]
        }
        false => (model::groups(view, false).into_iter())
            .filter(|group| !group.agents.is_empty())
            .map(|group| (group.name, group.host, group.agents))
            .collect(),
    };
    let mut laid = Laid::default();
    let (mut x, mut y, mut shelf) = (0f32, 0f32, 0f32);
    let wide_room = (room.0 - 2. * MARGIN).max(node_w);
    for (name, host, agents) in bands {
        let trees = forest(&agents, node_h, gap_y);
        let tallest = trees.iter().map(|tree| tree.tall).fold(0., f32::max);
        let column = match by_lead {
            true => (room.1 - CONTROLS - 2. * MARGIN).max(tallest),
            false => (7. * (node_h + gap_y) - gap_y).max(tallest),
        };
        let (inset_x, inset_y) = match by_lead {
            true => (0., 0.),
            false => (PAD, HEAD),
        };
        let mut local: Vec<(usize, Rect)> = Vec::new();
        let (mut left, mut top, mut column_wide, mut content_tall) = (0f32, 0f32, 0f32, 0f32);
        for tree in &trees {
            if top > 0. && top + tree.tall > column {
                left += column_wide + gap_x;
                top = 0.;
                column_wide = 0.;
            }
            for &(at, depth, down) in &tree.nodes {
                let rect = Rect {
                    x: inset_x + left + depth as f32 * (node_w + gap_x),
                    y: inset_y + top + down,
                    w: node_w,
                    h: node_h,
                };
                local.push((at, rect));
            }
            let tree_wide = (tree.deep + 1) as f32 * node_w + tree.deep as f32 * gap_x;
            column_wide = column_wide.max(tree_wide);
            content_tall = content_tall.max(top + tree.tall);
            top += tree.tall + gap_y;
        }
        let content_wide = left + column_wide;
        let (wide, tall) = match by_lead {
            true => (content_wide, content_tall),
            false => (content_wide + 2. * PAD, HEAD + content_tall + PAD),
        };
        if x > 0. && x + wide > wide_room {
            x = 0.;
            y += shelf + BETWEEN;
            shelf = 0.;
        }
        if !by_lead {
            laid.frames.push(Frame {
                name,
                host,
                agents: agents.len(),
                rect: Rect {
                    x,
                    y,
                    w: wide,
                    h: tall,
                },
            });
        }
        local.sort_by_key(|(at, _)| *at);
        laid.spots
            .extend(local.into_iter().filter_map(|(at, rect)| {
                Some(Spot {
                    agent: agents.get(at).copied()?,
                    rect: rect.moved((x, y)),
                })
            }));
        laid.wide = laid.wide.max(x + wide);
        laid.tall = laid.tall.max(y + tall);
        x += wide + BETWEEN;
        shelf = shelf.max(tall);
    }
    laid
}

/// The most a node can say with the whole map still in the room.
fn fitting(view: &SwarmSafetyView, by_lead: bool, room: (f32, f32)) -> Level {
    (Level::ALL.into_iter().rev())
        .find(|level| {
            let laid = lay(view, *level, by_lead, room);
            laid.wide <= room.0 - 2. * MARGIN && laid.tall <= room.1 - CONTROLS - 2. * MARGIN
        })
        .unwrap_or(Level::Overview)
}

/// A line from one node to another: where it starts, the two points it bends by, where it ends.
#[derive(Clone, Copy)]
struct Curve([(f32, f32); 4]);

impl Curve {
    /// From `a` to `b`, leaving and arriving `shift` under the middle of their sides so lines
    /// of different kinds between the same two nodes do not hide each other. `gap` is the room
    /// between two columns.
    fn between(a: Rect, b: Rect, shift: f32, gap: f32) -> Curve {
        let (from_y, to_y) = (a.mid_y() + shift, b.mid_y() + shift);
        if b.x >= a.right() {
            let reach = ((b.x - a.right()) / 2.).max(18.);
            Curve([
                (a.right(), from_y),
                (a.right() + reach, from_y),
                (b.x - reach, to_y),
                (b.x, to_y),
            ])
        } else if a.x >= b.right() {
            let reach = ((a.x - b.right()) / 2.).max(18.);
            Curve([
                (a.x, from_y),
                (a.x - reach, from_y),
                (b.right() + reach, to_y),
                (b.right(), to_y),
            ])
        } else {
            // One above the other: the line bows out to the middle of the room beside them.
            let out = a.right().max(b.right()) + gap * 2. / 3.;
            Curve([
                (a.right(), from_y),
                (out, from_y),
                (out, to_y),
                (b.right(), to_y),
            ])
        }
    }

    fn at(self, t: f32) -> (f32, f32) {
        let [a, b, c, d] = self.0;
        let u = 1. - t;
        let mix = |a: f32, b: f32, c: f32, d: f32| {
            u * u * u * a + 3. * u * u * t * b + 3. * u * t * t * c + t * t * t * d
        };
        (mix(a.0, b.0, c.0, d.0), mix(a.1, b.1, c.1, d.1))
    }

    fn stroke(
        self,
        origin: Point<Pixels>,
        width: f32,
        dashes: Option<[f32; 2]>,
        ink: Hsla,
        window: &mut Window,
    ) {
        let on = |at: (f32, f32)| origin + point(px(at.0), px(at.1));
        let mut path = PathBuilder::stroke(px(width));
        if let Some([dash, gap]) = dashes {
            path = path.dash_array(&[px(dash), px(gap)]);
        }
        let [a, b, c, d] = self.0;
        path.move_to(on(a));
        path.cubic_bezier_to(on(d), on(b), on(c));
        if let Ok(path) = path.build() {
            window.paint_path(path, ink);
        }
    }

    /// A filled head where the line arrives, pointing the way it came in.
    fn head(self, origin: Point<Pixels>, ink: Hsla, window: &mut Window) {
        let [_, _, c, d] = self.0;
        let (dx, dy) = (d.0 - c.0, d.1 - c.1);
        let long = (dx * dx + dy * dy).sqrt().max(0.001);
        let (ux, uy) = (dx / long, dy / long);
        let on = |x: f32, y: f32| origin + point(px(x), px(y));
        let (back_x, back_y) = (d.0 - ux * 7., d.1 - uy * 7.);
        let mut path = PathBuilder::fill();
        path.move_to(on(d.0, d.1));
        path.line_to(on(back_x - uy * 3.5, back_y + ux * 3.5));
        path.line_to(on(back_x + uy * 3.5, back_y - ux * 3.5));
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, ink);
        }
    }
}

/// What the map paints under its nodes.
struct Lines {
    pan: (f32, f32),
    spawned: Vec<Curve>,
    /// Each message's line and how strongly it shows, the newest first.
    said: Vec<(Curve, f32)>,
    clashes: Vec<Curve>,
    pulse: Option<Instant>,
    dots: Hsla,
    spawn_ink: Hsla,
    said_ink: Hsla,
    clash_ink: Hsla,
}

impl Lines {
    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let origin = bounds.origin;
        crate::diagram::paint_dot_grid(
            bounds,
            bounds,
            point(self.pan.0, self.pan.1),
            24.,
            self.dots,
            window,
        );
        for curve in &self.spawned {
            curve.stroke(origin, 1.2, None, self.spawn_ink, window);
        }
        for curve in &self.clashes {
            curve.stroke(origin, 1.5, Some([5., 5.]), self.clash_ink, window);
        }
        for (curve, strength) in self.said.iter().rev() {
            let ink = self.said_ink.opacity(*strength);
            curve.stroke(origin, 1.8, Some([3., 7.]), ink, window);
            curve.head(origin, ink, window);
        }
        let running = (self.pulse)
            .map(|began| began.elapsed().as_secs_f32() / PULSE)
            .filter(|done| *done < 1. && !cx.reduce_motion());
        if let Some((done, (curve, _))) = running.zip(self.said.first()) {
            let eased = 1. - (1. - done).powi(3);
            let (x, y) = curve.at(eased);
            let dot = Bounds::new(origin + point(px(x - 4.), px(y - 4.)), size(px(8.), px(8.)));
            window.paint_quad(gpui_kit::fill(dot, self.said_ink).corner_radii(px(4.)));
            window.request_animation_frame();
        }
    }
}

pub fn map(bench: &Workbench, view: &SwarmSafetyView, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let map = &bench.swarm.map;
    let room = map.room();
    let level = (map.level).unwrap_or_else(|| fitting(view, map.by_lead, room));
    let laid = lay(view, level, map.by_lead, room);
    let pan = match map.fitted {
        true => (
            ((room.0 - laid.wide) / 2.).max(MARGIN),
            ((room.1 - CONTROLS - laid.tall) / 2.).max(MARGIN),
        ),
        // Some of the map always stays in the room, however far it is dragged.
        false => (
            map.pan.0.clamp(80. - laid.wide, room.0 - 80.),
            map.pan.1.clamp(40. - laid.tall, room.1 - 40.),
        ),
    };
    map.drawn.set(Drawn {
        level,
        pan,
        wide: laid.wide,
        tall: laid.tall,
    });
    let seen = Rect {
        x: 0.,
        y: 0.,
        w: room.0,
        h: room.1,
    };
    let rect_of = |id: &str| {
        (laid.spots.iter())
            .find(|spot| spot.agent.agent_id == id)
            .map(|spot| spot.rect.moved(pan))
    };

    let gap = level.gap().0;
    let spawned = (laid.spots.iter())
        .filter_map(|spot| {
            let lead = rect_of(spot.agent.parent_agent_id.as_deref()?)?;
            Some(Curve::between(lead, spot.rect.moved(pan), 0., gap))
        })
        .collect();
    // The newest message between each two agents, the eight newest of those.
    let mut messages: Vec<_> = view.recent_messages.iter().collect();
    messages.sort_by_key(|message| std::cmp::Reverse(message.at_ms));
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    let mut said = Vec::new();
    for message in messages {
        let pair = (message.from_agent_id.as_str(), message.to_agent_id.as_str());
        if pairs.contains(&pair) || pairs.len() == 8 {
            continue;
        }
        let (Some(from), Some(to)) = (rect_of(pair.0), rect_of(pair.1)) else {
            continue;
        };
        said.push((
            Curve::between(from, to, 6., gap),
            (1. - pairs.len() as f32 * 0.09).max(0.4),
        ));
        pairs.push(pair);
    }
    let clashes: Vec<(Curve, String)> = (view.clashes.iter())
        .filter_map(|clash| {
            let (a, b) = (rect_of(&clash.agent_a)?, rect_of(&clash.agent_b)?);
            Some((Curve::between(a, b, -6., gap), model::clash_label(clash)))
        })
        .collect();
    let lines = Lines {
        pan,
        spawned,
        said,
        clashes: clashes.iter().map(|(curve, _)| *curve).collect(),
        pulse: map.pulse,
        dots: t.line_soft,
        spawn_ink: t.border_strong,
        said_ink: t.accent,
        clash_ink: t.danger,
    };

    let node_rects: Vec<Rect> = laid.spots.iter().map(|spot| spot.rect.moved(pan)).collect();
    let (room_cell, origin_cell, rects) = (map.room.clone(), map.origin.clone(), map.rects.clone());
    let dragging = map.drag.is_some();
    let this = cx.entity().downgrade();
    let ground = canvas(
        move |bounds, window, cx| {
            let now = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            if room_cell.replace(now) != now {
                ui::redraw_after_paint(window, cx);
            }
            origin_cell.set(bounds.origin);
            *rects.borrow_mut() = (node_rects.iter())
                .map(|rect| rect.within(bounds.origin))
                .collect();
            window.insert_hitbox(bounds, HitboxBehavior::Normal)
        },
        move |bounds, hitbox, window, cx| {
            listen(&this, &hitbox, window);
            if dragging {
                window.set_cursor_style(CursorStyle::ClosedHand, &hitbox);
            }
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                lines.paint(bounds, window, cx)
            });
        },
    )
    .absolute()
    .size_full();

    let frames: Vec<AnyElement> = (laid.frames.iter())
        .filter(|frame| frame.rect.moved(pan).meets(seen))
        .map(|frame| self::frame(frame, frame.rect.moved(pan), level, &t, cx))
        .collect();
    let nodes: Vec<AnyElement> = (laid.spots.iter())
        .filter(|spot| spot.rect.moved(pan).meets(seen))
        .map(|spot| node(bench, view, spot.agent, spot.rect.moved(pan), level, &t, cx))
        .collect();
    // A label keeps to the room between two columns, so it never covers a node.
    let label_room = gap - 4.;
    let labels = clashes.iter().map(|(curve, label)| {
        let (x, y) = curve.at(0.5);
        div()
            .absolute()
            .left(px(x - label_room / 2.))
            .top(px(y - 9.))
            .w(px(label_room))
            .h(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .h(px(16.))
                    .max_w_full()
                    .px(SPACE_1)
                    .flex()
                    .items_center()
                    .rounded(radius_1())
                    .bg(t.surface)
                    .border(theme::border())
                    .border_color(t.danger.opacity(0.45))
                    .child(
                        ui::text(label.clone(), TEXT_3XS, FontWeight::MEDIUM)
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(t.danger),
                    ),
            )
    });
    let peek = (map.chosen.as_deref())
        .and_then(|id| laid.spots.iter().find(|spot| spot.agent.agent_id == id))
        .map(|spot| peek(bench, view, spot.agent, spot.rect.moved(pan), room, &t, cx));
    let overflows = laid.wide > room.0 - 2. * MARGIN || laid.tall > room.1 - CONTROLS - 2. * MARGIN;
    let minimap = overflows.then(|| minimap(&laid, pan, room, &t));

    div()
        .id("swarm-canvas")
        .relative()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .child(ground)
        .children(frames)
        .children(nodes)
        .children(labels)
        .children(peek)
        .child(controls(level, map.fitted, &t, cx))
        .children(minimap)
        .into_any_element()
}

/// Hears the pointer over the map: dragging its ground or scrolling moves it, pinching or
/// scrolling with ⌘ steps how much each node says.
fn listen(this: &WeakEntity<Workbench>, hitbox: &Hitbox, window: &mut Window) {
    window.on_mouse_event({
        let (this, hitbox) = (this.clone(), hitbox.clone());
        move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !hitbox.is_hovered(window)
            {
                return;
            }
            let _ = this.update(cx, |bench, cx| {
                let map = &mut bench.swarm.map;
                let on_node =
                    (map.rects.borrow().iter()).any(|rect| rect.contains(&event.position));
                if on_node {
                    return;
                }
                map.chosen = None;
                map.drag = Some((event.position, map.drawn.get().pan));
                bench.parts.redraw_stage(cx);
            });
        }
    });
    window.on_mouse_event({
        let this = this.clone();
        move |event: &MouseMoveEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let _ = this.update(cx, |bench, cx| {
                let map = &mut bench.swarm.map;
                let Some((from, pan)) = map.drag else {
                    return;
                };
                if event.pressed_button != Some(MouseButton::Left) {
                    map.drag = None;
                    return bench.parts.redraw_stage(cx);
                }
                let moved = event.position - from;
                map.hold();
                map.pan = (pan.0 + f32::from(moved.x), pan.1 + f32::from(moved.y));
                bench.parts.redraw_stage(cx);
            });
        }
    });
    window.on_mouse_event({
        let this = this.clone();
        move |event: &MouseUpEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                return;
            }
            let _ = this.update(cx, |bench, cx| {
                if bench.swarm.map.drag.take().is_some() {
                    bench.parts.redraw_stage(cx);
                }
            });
        }
    });
    window.on_mouse_event({
        let (this, hitbox) = (this.clone(), hitbox.clone());
        move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                return;
            }
            cx.stop_propagation();
            let delta = event.delta.pixel_delta(px(20.));
            let _ = this.update(cx, |bench, cx| {
                let page = &mut bench.swarm;
                let moved = match event.modifiers.platform || event.modifiers.control {
                    true => (page.view.as_ref()).is_some_and(|view| {
                        (page.map).zoom(-f32::from(delta.y) / 160., event.position, view)
                    }),
                    false => {
                        page.map.hold();
                        page.map.pan.0 += f32::from(delta.x);
                        page.map.pan.1 += f32::from(delta.y);
                        true
                    }
                };
                if moved {
                    bench.parts.redraw_stage(cx);
                }
            });
        }
    });
    window.on_mouse_event({
        let (this, hitbox) = (this.clone(), hitbox.clone());
        move |event: &PinchEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                return;
            }
            cx.stop_propagation();
            let _ = this.update(cx, |bench, cx| {
                let page = &mut bench.swarm;
                let stepped = (page.view.as_ref())
                    .is_some_and(|view| page.map.zoom(event.delta, event.position, view));
                if stepped {
                    bench.parts.redraw_stage(cx);
                }
            });
        }
    });
}

/// A host's frame: its name and how many agents it holds, then how full it is where there is
/// room to say so.
fn frame(
    frame: &Frame<'_>,
    rect: Rect,
    level: Level,
    t: &Tokens,
    cx: &Context<Workbench>,
) -> AnyElement {
    let (glyph, tint) = match frame.host {
        Some(host) if host.kind == HostKind::Server => (Icon::Server, t.ssh),
        _ => (Icon::Laptop, t.host),
    };
    let facts = (frame.host)
        .filter(|host| level != Level::Overview && rect.w >= 300. && host.memory_total_bytes > 0)
        .map(|host| {
            let tint = match host.memory_pressure {
                MemoryPressureLevel::Normal => t.text_tertiary,
                MemoryPressureLevel::Warn => t.warn,
                MemoryPressureLevel::Critical => t.danger,
            };
            let memory = format!(
                "{} / {} GB",
                crate::hosts::page::model::gb(host.memory_used_bytes),
                model::whole_gb(host.memory_total_bytes)
            );
            let said = match host.cpu_percent {
                Some(cpu) => format!("{memory} · CPU {cpu}%"),
                None => memory,
            };
            ui::mono(said, TEXT_3XS, cx).flex_none().text_color(tint)
        });
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .rounded(radius_3())
        .bg(t.text_primary.opacity(0.018))
        .border(theme::border())
        .border_color(t.border.opacity(0.8))
        .child(
            div()
                .h(px(HEAD))
                .px(px(PAD))
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(ui::icon(glyph, 12.).text_color(tint))
                .child(
                    ui::text(frame.name.clone(), TEXT_2XS, FontWeight::SEMIBOLD)
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(t.text_primary),
                )
                .child(
                    ui::text(frame.agents.to_string(), TEXT_2XS, FontWeight::NORMAL)
                        .flex_none()
                        .font_features(theme::tabular())
                        .text_color(t.text_tertiary),
                )
                .child(div().flex_1())
                .children(facts),
        )
        .into_any_element()
}

/// How hot an agent runs, by what it spends an hour: nothing under a dollar.
fn heat(rate: f64, t: &Tokens) -> Option<Hsla> {
    match rate {
        rate if rate < 1. => None,
        rate if rate < 3. => Some(t.warn),
        _ => Some(t.danger),
    }
}

/// One agent on the map, saying as much as `level` has room for.
fn node(
    bench: &Workbench,
    view: &SwarmSafetyView,
    agent: &SwarmAgentView,
    rect: Rect,
    level: Level,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let row = bench.agent_by_id(&agent.agent_id);
    let chosen = bench.swarm.map.chosen.as_deref() == Some(agent.agent_id.as_str());
    let quiet = matches!(
        agent.state,
        SwarmAgentState::Frozen | SwarmAgentState::Asleep | SwarmAgentState::Stopped
    );
    let clashing = model::clash_of(view, &agent.agent_id).is_some();
    let dot = div().flex_none().size(px(6.)).rounded_full();
    let dot = match model::state_tint(agent.state, t) {
        Some(tint) => dot.bg(tint),
        None => dot.border(theme::border()).border_color(t.text_tertiary),
    };
    let title = |size: f32| {
        ui::text(model::title(agent), size, FontWeight::MEDIUM)
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .text_color(match quiet {
                true => t.text_tertiary,
                false => t.text_primary,
            })
    };
    let rate = (agent.burn_rate_usd_per_hour > 0.).then(|| {
        ui::text(
            model::rate(agent.burn_rate_usd_per_hour),
            TEXT_3XS_H,
            FontWeight::NORMAL,
        )
        .flex_none()
        .font_features(theme::tabular())
        .text_color(t.text_secondary)
    });
    let name = model::handle(agent).unwrap_or_else(|| model::project_name(agent));
    let head = || {
        let mark = match (&row, agent.is_chief) {
            (_, true) => ui::chief_mark(14.),
            (Some(row), _) => ui::still_mark(&row.provider, row.face.as_ref(), row.group, 14., cx),
            (None, _) => ui::mark(&agent.cli, 14., cx),
        };
        div()
            .h(px(16.))
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .child(mark)
            .child(title(TEXT_XS))
            .child(ui::mark(&agent.cli, 11., cx))
    };
    let body = match level {
        Level::Overview => div()
            .size_full()
            .px(SPACE_2)
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .child(dot)
            .child(title(TEXT_2XS))
            .children(
                heat(agent.burn_rate_usd_per_hour, t)
                    .map(|tint| div().flex_none().size(px(5.)).rounded_full().bg(tint)),
            ),
        Level::Focus => div()
            .size_full()
            .px(px(9.))
            .py(SPACE_1)
            .flex()
            .flex_col()
            .justify_between()
            .child(head())
            .child(
                div()
                    .h(px(14.))
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .child(dot)
                    .child(
                        ui::text(name, TEXT_3XS_H, FontWeight::NORMAL)
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(t.text_tertiary),
                    )
                    .children(rate),
            ),
        Level::Detail => {
            let line = model::line(agent, row.as_ref(), cx);
            let memory = (agent.memory_rss_bytes).map(|bytes| {
                ui::text(model::memory(bytes), TEXT_3XS_H, FontWeight::NORMAL)
                    .flex_none()
                    .font_features(theme::tabular())
                    .text_color(match bytes >= model::HEAVY_BYTES {
                        true => t.warn,
                        false => t.text_tertiary,
                    })
            });
            div()
                .size_full()
                .px(px(9.))
                .pt(SPACE_1H)
                .pb(px(5.))
                .flex()
                .flex_col()
                .justify_between()
                .child(head())
                .child(
                    div()
                        .h(px(15.))
                        .flex()
                        .items_center()
                        .gap(SPACE_1H)
                        .child(dot)
                        .child(
                            ui::mono(line.word, TEXT_3XS_H, cx)
                                .flex_none()
                                .text_color(line.tint),
                        )
                        .child(
                            ui::mono(line.rest, TEXT_3XS_H, cx)
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(t.text_secondary),
                        ),
                )
                .child(
                    div()
                        .h(px(14.))
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .child(
                            ui::text(name, TEXT_3XS_H, FontWeight::NORMAL)
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(t.text_tertiary),
                        )
                        .children(memory)
                        .children(rate),
                )
        }
    };
    let id = agent.agent_id.clone();
    div()
        .id(SharedString::from(format!("swarm-node-{id}")))
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .rounded(inside_pane_radius())
        .bg(match chosen {
            true => t.surface_chosen,
            false => t.surface_raised,
        })
        .border(theme::border())
        .border_color(match (chosen, clashing) {
            (true, _) => t.accent,
            (_, true) => t.danger.opacity(0.6),
            _ => t.border,
        })
        .hover(|node| node.bg(t.surface_hover))
        .when(level == Level::Overview && !chosen, |node| {
            node.tooltip(ui::tooltip(match model::handle(agent) {
                Some(name) => format!("{name} · {}", model::title(agent)),
                None => model::title(agent),
            }))
        })
        .clicks(cx.listener(move |bench, _, window, cx| {
            bench.swarm.focus.focus(window, cx);
            let map = &mut bench.swarm.map;
            map.chosen = match map.chosen.as_deref() == Some(id.as_str()) {
                true => None,
                false => Some(id.clone()),
            };
            bench.parts.redraw_stage(cx);
        }))
        .child(body)
        .into_any_element()
}

/// The card beside the chosen node: who it is, what it is on, what it uses, and its chat.
fn peek(
    bench: &Workbench,
    view: &SwarmSafetyView,
    agent: &SwarmAgentView,
    rect: Rect,
    room: (f32, f32),
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let row = bench.agent_by_id(&agent.agent_id);
    let line = model::line(agent, row.as_ref(), cx);
    let mark = match (&row, agent.is_chief) {
        (_, true) => ui::chief_mark(18.),
        (Some(row), _) => ui::still_mark(&row.provider, row.face.as_ref(), row.group, 18., cx),
        (None, _) => ui::mark(&agent.cli, 18., cx),
    };
    let who = (model::handle(agent).into_iter())
        .chain(agent.model.as_ref().map(|model| ui::model_name(model)))
        .chain([agent.host_name.clone()])
        .collect::<Vec<_>>()
        .join(" · ");
    let fact = |label: &'static str, value: String, tint: Hsla| {
        div()
            .flex()
            .flex_col()
            .child(ui::text(label, TEXT_3XS, FontWeight::NORMAL).text_color(t.text_tertiary))
            .child(
                ui::text(value, TEXT_XS, FontWeight::MEDIUM)
                    .font_features(theme::tabular())
                    .text_color(tint),
            )
    };
    let none = || "–".to_owned();
    let memory_tint = match agent.memory_rss_bytes {
        Some(bytes) if bytes >= model::HEAVY_BYTES => t.warn,
        _ => t.text_primary,
    };
    let tree = agent.worktree.as_ref().map(|tree| {
        let (glyph, words) = match (tree.is_snapshot, &tree.base) {
            (true, _) => (
                Icon::Camera,
                t!("A snapshot of a folder outside Git").to_owned(),
            ),
            (false, Some(base)) => (
                Icon::Git,
                t!("{branch}, from {base}", branch = tree.branch, base = base),
            ),
            (false, None) => (Icon::Git, tree.branch.clone()),
        };
        div()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .text_color(t.text_secondary)
            .child(ui::icon(glyph, 11.).text_color(t.text_tertiary))
            .child(
                ui::mono(words, TEXT_3XS_H, cx)
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis(),
            )
    });
    let clash = model::clash_of(view, &agent.agent_id).map(|clash| {
        let other = match clash.agent_a == agent.agent_id {
            true => clash.agent_b_name.as_ref(),
            false => clash.agent_a_name.as_ref(),
        };
        div()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .child(ui::icon(Icon::Warning, 11.).text_color(t.danger))
            .child(
                ui::text(
                    t!(
                        "{words}, with {name}",
                        words = model::clash_words(clash),
                        name = model::named(other)
                    ),
                    TEXT_2XS,
                    FontWeight::NORMAL,
                )
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(t.danger),
            )
    });
    let working = matches!(
        agent.state,
        SwarmAgentState::Working | SwarmAgentState::Starting
    );
    let (open, stop) = (agent.agent_id.clone(), agent.agent_id.clone());
    let left = match rect.right() + 10. + PEEK_WIDTH <= room.0 - 8. {
        true => rect.right() + 10.,
        false => (rect.x - 10. - PEEK_WIDTH).max(8.),
    };
    let top = rect.y.clamp(8., (room.1 - 216.).max(8.));
    div()
        .id("swarm-peek")
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(PEEK_WIDTH))
        .p(SPACE_3)
        .flex()
        .flex_col()
        .gap(SPACE_2H)
        .occlude()
        .bg(t.surface_overlay)
        .backdrop_blur(px(20.))
        .border(theme::border())
        .border_color(t.border)
        .rounded(radius_3())
        .shadow(t.shadow_float())
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(mark)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            ui::text(model::title(agent), TEXT_XS_H, FontWeight::SEMIBOLD)
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(t.text_primary),
                        )
                        .child(
                            ui::text(who, TEXT_2XS, FontWeight::NORMAL)
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(t.text_tertiary),
                        ),
                )
                .child(ui::mark(&agent.cli, 13., cx)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(
                    ui::mono(line.word, TEXT_3XS_H, cx)
                        .flex_none()
                        .text_color(line.tint),
                )
                .child(
                    ui::mono(line.rest, TEXT_3XS_H, cx)
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(t.text_secondary),
                ),
        )
        .child(
            div()
                .flex()
                .justify_between()
                .child(fact(
                    t!("Memory"),
                    agent.memory_rss_bytes.map_or_else(none, model::memory),
                    memory_tint,
                ))
                .child(fact(
                    t!("CPU"),
                    (agent.cpu_tenths)
                        .map_or_else(none, |cpu| format!("{}%", (f32::from(cpu) / 10.).round())),
                    t.text_primary,
                ))
                .child(fact(
                    t!("An hour"),
                    ui::numbers::money(agent.burn_rate_usd_per_hour),
                    t.text_primary,
                ))
                .child(fact(
                    t!("Spent"),
                    ui::numbers::money(agent.session_spend_usd),
                    t.text_primary,
                )),
        )
        .children(tree)
        .children(clash)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(
                    Button::new("swarm-peek-open", t!("Open chat"), Variant::Primary)
                        .sized(24., 10., TEXT_XS)
                        .on_click(
                            cx.listener(move |bench, _, _, cx| bench.open_swarm_agent(&open, cx)),
                        ),
                )
                .when(working, |row| {
                    row.child(
                        Button::new("swarm-peek-stop", t!("Stop its turn"), Variant::Outline)
                            .icon(Icon::Stop)
                            .sized(24., 9., TEXT_XS)
                            .on_click(
                                cx.listener(move |bench, _, _, _| bench.stop_swarm_agent(&stop)),
                            ),
                    )
                }),
        )
        .into_any_element()
}

/// The map's controls at its foot: how much each node says, Fit, and what each line means.
fn controls(level: Level, fitted: bool, t: &Tokens, cx: &mut Context<Workbench>) -> AnyElement {
    let at = Level::ALL
        .iter()
        .position(|each| *each == level)
        .unwrap_or(1);
    let levels = Segmented::words(
        "swarm-map-level",
        vec![
            (t!("Overview").into(), None),
            (t!("Focus").into(), None),
            (t!("Detail").into(), None),
        ],
        at,
    )
    .on_select(cx.listener(|bench, at: &usize, _, cx| {
        let page = &mut bench.swarm;
        if let (Some(view), Some(level)) = (page.view.as_ref(), Level::ALL.get(*at)) {
            page.map.show(*level, None, view);
        }
        bench.parts.redraw_stage(cx);
    }));
    let sample = |ink: Hsla, dashed: bool, label: &'static str| {
        let dash = || div().h(px(2.)).rounded_full().bg(ink);
        div()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .child(match dashed {
                true => div()
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .children((0..3).map(|_| dash().w(px(4.)))),
                false => div().child(dash().w(px(18.)).h(px(1.))),
            })
            .child(ui::text(label, TEXT_2XS, FontWeight::NORMAL).text_color(t.text_tertiary))
    };
    div()
        .absolute()
        .left(SPACE_3)
        .bottom(SPACE_3)
        .h(px(32.))
        .pl(px(3.))
        .pr(SPACE_3)
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .occlude()
        .rounded(radius_3())
        .bg(t.surface_overlay)
        .backdrop_blur(px(20.))
        .border(theme::border())
        .border_color(t.border)
        .child(levels)
        .child(
            IconButton::new("swarm-map-fit", Icon::Resize, t!("Fit the whole swarm"))
                .compact()
                .disabled(fitted)
                .on_click(cx.listener(|bench, _, _, cx| {
                    bench.swarm.map.fit();
                    bench.parts.redraw_stage(cx);
                })),
        )
        .child(div().w(theme::border()).h(px(14.)).bg(t.border))
        .child(sample(t.border_strong, false, t!("Spawned")))
        .child(sample(t.accent, true, t!("Message")))
        .child(sample(t.danger, true, t!("Clash")))
        .child(div().w(SPACE_0))
        .into_any_element()
}

/// The whole map small, with the part of it in the room outlined, while it does not all fit.
fn minimap(laid: &Laid<'_>, pan: (f32, f32), room: (f32, f32), t: &Tokens) -> AnyElement {
    const WIDE: f32 = 156.;
    const TALL: f32 = 96.;
    let scale = ((WIDE - 12.) / laid.wide.max(1.)).min((TALL - 12.) / laid.tall.max(1.));
    let small = move |rect: Rect| Rect {
        x: 6. + rect.x * scale,
        y: 6. + rect.y * scale,
        w: (rect.w * scale).max(2.),
        h: (rect.h * scale).max(1.5),
    };
    let frames: Vec<Rect> = laid.frames.iter().map(|frame| small(frame.rect)).collect();
    let nodes: Vec<(Rect, Hsla)> = (laid.spots.iter())
        .map(|spot| {
            let tint = model::state_tint(spot.agent.state, t).unwrap_or(t.text_tertiary);
            (small(spot.rect), tint.opacity(0.85))
        })
        .collect();
    // What the room shows, kept inside the small map so it always reads as a box.
    let seen = small(Rect {
        x: -pan.0,
        y: -pan.1,
        w: room.0,
        h: room.1,
    });
    let (left, top) = (seen.x.max(3.), seen.y.max(3.));
    let window_rect = Rect {
        x: left,
        y: top,
        w: ((seen.x + seen.w).min(WIDE - 3.) - left).max(4.),
        h: ((seen.y + seen.h).min(TALL - 3.) - top).max(4.),
    };
    let (frame_ink, seen_ink) = (t.text_primary.opacity(0.06), t.text_primary.opacity(0.55));
    div()
        .absolute()
        .right(SPACE_3)
        .bottom(SPACE_3)
        .w(px(WIDE))
        .h(px(TALL))
        .occlude()
        .overflow_hidden()
        .rounded(radius_3())
        .bg(t.surface_overlay)
        .backdrop_blur(px(20.))
        .border(theme::border())
        .border_color(t.border)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        for frame in &frames {
                            window.paint_quad(
                                gpui_kit::fill(frame.within(bounds.origin), frame_ink)
                                    .corner_radii(px(2.)),
                            );
                        }
                        for (node, tint) in &nodes {
                            window.paint_quad(gpui_kit::fill(node.within(bounds.origin), *tint));
                        }
                        window.paint_quad(gpui_kit::outline(
                            window_rect.within(bounds.origin),
                            seen_ink,
                            gpui_kit::BorderStyle::Solid,
                        ));
                    });
                },
            )
            .size_full(),
        )
        .into_any_element()
}
