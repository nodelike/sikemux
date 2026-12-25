//! The canvas: the swarm as a living graph. Each agent is a node tied to the one that spawned it,
//! with the messages agents sent each other and the files two of them both changed as lines
//! between them. Nodes push apart and lines pull, so it lays itself out; the person drags a node,
//! pans, zooms and points to see who is tied to whom. It draws only while something moves.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, point, px, size, AnyElement, App, Bounds, ContentMask, Context, CursorStyle,
    DispatchPhase, FontWeight, Hitbox, HitboxBehavior, Hsla, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PathBuilder,
    PinchEvent, Pixels, Point, ScrollEvent, Styled, WeakEntity, Window,
};
use sikemux_view::device::HostKind;
use sikemux_view::swarm_safety::{
    MemoryPressureLevel, SwarmAgentState, SwarmAgentView, SwarmHostView, SwarmSafetyView,
};

use super::model;
use super::physics::{Node, Physics, Pull};
use crate::agents::rows::AgentRow;
use crate::icons::Icon;
use crate::motion;
use crate::theme::{
    self, radius_1, radius_2, radius_3, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3,
    TEXT_2XS, TEXT_3XS, TEXT_3XS_H, TEXT_XS, TEXT_XS_H,
};
use crate::ui::{self, Button, IconButton, Variant};
use crate::workbench::Workbench;

type Pair = (f32, f32);

/// How far in and out the map goes, and how close Fit comes to a small swarm.
const ZOOM: (f32, f32) = (0.25, 2.2);
const FIT_CLOSEST: f32 = 1.2;
const ZOOM_STEP: f32 = 1.25;
/// The room kept clear around the map, and under it for the controls.
const MARGIN: f32 = 28.;
const CONTROLS: f32 = 44.;
/// How far a press may wander and still be a click.
const SLIP: f32 = 4.;
/// Half the room an agent takes with its name under it, and how far above the middle of that
/// room its disc sits.
const HALF_WIDE: f32 = 80.;
const RISE: f32 = 21.;
/// The room over and under a disc, which its name and title sit in.
const AROUND: f32 = 36.;
/// Zoomed further out than the first, a map says nothing under its small discs; by the second,
/// titles are fully there.
const SAYS: (f32, f32) = (0.42, 0.5);
/// The room a host's frame keeps around its agents, and over them for its name.
const PAD: f32 = 12.;
const HEAD: f32 = 34.;
/// How long a message that just arrived runs along its line, in seconds.
const PULSE: f32 = 0.9;
/// How long the view and the dimming take to get most of the way to where they are going.
const GLIDE: f32 = 0.07;
const FADE: f32 = 0.05;
/// What is left of an agent and of a line with nothing to do with the one pointed at.
const DIMMED: f32 = 0.24;
const DIMMED_LINE: f32 = 0.18;
const PEEK_WIDTH: f32 = 264.;

/// Where the map sits in its room, and how close it is.
#[derive(Clone, Copy, PartialEq)]
struct Camera {
    pan: Pair,
    zoom: f32,
}

impl Camera {
    fn on(self, world: Pair) -> Pair {
        (
            world.0 * self.zoom + self.pan.0,
            world.1 * self.zoom + self.pan.1,
        )
    }

    fn world(self, at: Pair) -> Pair {
        (
            (at.0 - self.pan.0) / self.zoom,
            (at.1 - self.pan.1) / self.zoom,
        )
    }

    fn rect(self, world: Rect) -> Rect {
        let (x, y) = self.on((world.x, world.y));
        Rect {
            x,
            y,
            w: world.w * self.zoom,
            h: world.h * self.zoom,
        }
    }

    /// `factor` closer, with what is under `at` staying there.
    fn closer(self, factor: f32, at: Pair) -> Camera {
        let zoom = (self.zoom * factor).clamp(ZOOM.0, ZOOM.1);
        let under = self.world(at);
        Camera {
            pan: (at.0 - under.0 * zoom, at.1 - under.1 * zoom),
            zoom,
        }
    }

    /// A share of the way to `goal`. Pan and zoom go together, so what a zoom holds in place
    /// stays there all the way.
    fn towards(self, goal: Camera, share: f32) -> Camera {
        let mix = |a: f32, b: f32| a + (b - a) * share;
        let next = Camera {
            pan: (mix(self.pan.0, goal.pan.0), mix(self.pan.1, goal.pan.1)),
            zoom: mix(self.zoom, goal.zoom),
        };
        let near = (next.pan.0 - goal.pan.0).abs() < 0.3
            && (next.pan.1 - goal.pan.1).abs() < 0.3
            && (next.zoom / goal.zoom - 1.).abs() < 0.001;
        match near {
            true => goal,
            false => next,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tie {
    Spawned,
    Message,
    Clash,
}

/// A line between two agents, by their places on the map.
struct Link {
    tie: Tie,
    ends: (usize, usize),
    strength: f32,
    label: String,
    /// When the message that has just arrived set out along it.
    pulse: Option<Instant>,
    lit: f32,
}

/// An agent on the map, whose place in the physics is its place in the list.
struct Dot {
    id: String,
    radius: f32,
    lit: f32,
}

/// What the pressed pointer is doing.
enum Press {
    /// Moving the map: where the press began, and where the map sat then.
    Ground(Pair, Pair),
    /// On an agent: where the press began, how far that was from the agent, and whether it has
    /// gone far enough to be a drag.
    Agent {
        at: usize,
        from: Pair,
        grip: Pair,
        dragging: bool,
    },
}

/// How the map stands and how it is looked at.
pub struct Map {
    /// The agent whose card is up, by id.
    pub chosen: Option<String>,
    /// Who spawned whom alone, without a frame for each host.
    pub by_lead: bool,
    physics: Physics,
    dots: Vec<Dot>,
    links: Vec<Link>,
    /// Each host with agents here, in the order the physics knows them by.
    hosts: Vec<String>,
    camera: Camera,
    goal: Camera,
    /// The whole map stays in view until the person moves it.
    fitted: bool,
    room: Pair,
    measured: bool,
    origin: Rc<Cell<Point<Pixels>>>,
    press: Option<Press>,
    /// The agent the pointer is on, by its place.
    pointed: Option<usize>,
    /// When it last moved on, while it is moving.
    last: Option<Instant>,
    /// When the newest message heard was sent.
    newest: Option<u64>,
    /// The rail's row for each agent, read afresh on every draw but those that only move things.
    rows: RefCell<Vec<Option<AgentRow>>>,
    only_moved: Cell<bool>,
}

impl Default for Map {
    fn default() -> Self {
        let camera = Camera {
            pan: (0., 0.),
            zoom: 1.,
        };
        Self {
            chosen: None,
            by_lead: false,
            physics: Physics::default(),
            dots: Vec::new(),
            links: Vec::new(),
            hosts: Vec::new(),
            camera,
            goal: camera,
            fitted: true,
            room: (1100., 640.),
            measured: false,
            origin: Rc::default(),
            press: None,
            pointed: None,
            last: None,
            newest: None,
            rows: RefCell::default(),
            only_moved: Cell::new(false),
        }
    }
}

impl Map {
    pub fn regroup(&mut self, by_lead: bool, view: &SwarmSafetyView) {
        self.by_lead = by_lead;
        self.chosen = None;
        self.physics.group(!by_lead);
        self.tie(view);
        self.fit();
    }

    /// Whether the agents are on more than one host, which is what a frame for each is for.
    pub fn many_hosts(&self) -> bool {
        self.hosts.len() > 1
    }

    /// Takes in a fresh view. Everyone stays where they are but those who come and go, and a
    /// message newer than any heard runs along its line once.
    pub fn heard(&mut self, view: &SwarmSafetyView) {
        let first = self.dots.is_empty();
        let mut agents: Vec<&SwarmAgentView> = view.agents.iter().collect();
        agents.sort_by(|a, b| {
            (a.created_at.cmp(&b.created_at)).then_with(|| a.agent_id.cmp(&b.agent_id))
        });
        let place = |id: &str| agents.iter().position(|agent| agent.agent_id == id);
        let pointed = (self.pointed.and_then(|at| self.dots.get(at))).map(|dot| dot.id.clone());
        let pressed = match &self.press {
            Some(Press::Agent { at, .. }) => self.dots.get(*at).map(|dot| dot.id.clone()),
            _ => None,
        };
        self.dots = (agents.iter())
            .map(|agent| {
                let leads = (agents.iter())
                    .any(|other| other.parent_agent_id.as_deref() == Some(&agent.agent_id));
                Dot {
                    id: agent.agent_id.clone(),
                    radius: match (agent.is_chief, leads) {
                        (true, _) => 25.,
                        (_, true) => 21.,
                        _ => 17.,
                    },
                    lit: (self.dots.iter())
                        .find(|dot| dot.id == agent.agent_id)
                        .map_or(1., |dot| dot.lit),
                }
            })
            .collect();
        self.rows.get_mut().clear();
        self.pointed = pointed.and_then(|id| place(&id));
        if let Some(Press::Agent { at, .. }) = &mut self.press {
            match pressed.and_then(|id| place(&id)) {
                Some(now) => *at = now,
                None => self.press = None,
            }
        }
        self.hosts = (model::groups(view, false).into_iter())
            .filter(|group| !group.agents.is_empty())
            .map(|group| group.key)
            .collect();
        self.tie(view);
        self.newest = (view.recent_messages.iter())
            .map(|message| message.at_ms)
            .chain(self.newest)
            .max()
            .or(Some(0));
        if (self.chosen.as_deref()).is_some_and(|id| place(id).is_none()) {
            self.chosen = None;
        }
        if first {
            self.physics.settle();
            self.goal = self.fitting();
            self.camera = self.goal;
        }
    }

    /// Ties the agents together as `view` has them, and hands what pulls to the physics.
    fn tie(&mut self, view: &SwarmSafetyView) {
        let agents: HashMap<&str, &SwarmAgentView> = (view.agents.iter())
            .map(|agent| (agent.agent_id.as_str(), agent))
            .collect();
        let places: HashMap<&str, usize> = (self.dots.iter().enumerate())
            .map(|(at, dot)| (dot.id.as_str(), at))
            .collect();
        let place = |id: &str| places.get(id).copied();
        let lead_of = |id: &str| place(agents.get(id)?.parent_agent_id.as_deref()?);
        let mut links = Vec::new();
        let mut link = |tie, ends, strength, label, pulse| {
            let lit = (self.links.iter())
                .find(|link| link.tie == tie && link.ends == ends)
                .map_or(1., |link| link.lit);
            links.push(Link {
                tie,
                ends,
                strength,
                label,
                pulse,
                lit,
            });
        };
        for (at, dot) in self.dots.iter().enumerate() {
            if let Some(lead) = lead_of(&dot.id).filter(|lead| *lead != at) {
                link(Tie::Spawned, (lead, at), 1., String::new(), None);
            }
        }
        // The newest message between each two agents, the eight newest of those.
        let mut messages: Vec<_> = view.recent_messages.iter().collect();
        messages.sort_by_key(|message| std::cmp::Reverse(message.at_ms));
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        for message in messages {
            let (Some(from), Some(to)) =
                (place(&message.from_agent_id), place(&message.to_agent_id))
            else {
                continue;
            };
            if from == to || pairs.contains(&(from, to)) || pairs.len() == 8 {
                continue;
            }
            let fresh = self.newest.is_some_and(|newest| message.at_ms > newest);
            let running = (self.links.iter())
                .find(|link| link.tie == Tie::Message && link.ends == (from, to))
                .and_then(|link| link.pulse);
            let strength = (1. - pairs.len() as f32 * 0.09).max(0.4);
            let pulse = fresh.then(motion::now).or(running);
            link(Tie::Message, (from, to), strength, String::new(), pulse);
            pairs.push((from, to));
        }
        for clash in &view.clashes {
            if let (Some(a), Some(b)) = (place(&clash.agent_a), place(&clash.agent_b)) {
                link(Tie::Clash, (a, b), 1., model::clash_label(clash), None);
            }
        }

        let host_of = |at: usize| {
            (self.dots.get(at))
                .and_then(|dot| agents.get(dot.id.as_str()))
                .and_then(|agent| self.hosts.iter().position(|host| *host == agent.host_id))
                .unwrap_or(0)
        };
        let leads = |at: usize| {
            (links.iter())
                .filter(|link| link.tie == Tie::Spawned && link.ends.0 == at)
                .count()
        };
        let mut pulls: Vec<Pull> = Vec::new();
        for link in &links {
            let (a, b) = link.ends;
            // Two agents tied more than once are pulled once, by the closest of their ties.
            if (pulls.iter()).any(|pull| pull.ends == (a, b) || pull.ends == (b, a)) {
                continue;
            }
            let apart = !self.by_lead && host_of(a) != host_of(b);
            pulls.push(Pull {
                ends: (a, b),
                rest: match (link.tie, leads(b) > 0) {
                    (Tie::Spawned, true) => 230.,
                    (Tie::Spawned, false) => 170.,
                    _ => 240.,
                },
                strength: match (link.tie, apart) {
                    (Tie::Spawned, false) => 1.,
                    (_, true) => 0.05,
                    _ => 0.12,
                },
            });
        }
        let nodes = (self.dots.iter().enumerate())
            .map(|(at, dot)| Node {
                id: dot.id.clone(),
                lead: lead_of(&dot.id).filter(|lead| *lead != at),
                host: host_of(at),
                half: (HALF_WIDE, dot.radius + AROUND),
                mass: 1. + leads(at) as f32 * 0.15,
            })
            .collect();
        self.links = links;
        self.physics.set(nodes, pulls, self.hosts.len());
    }

    fn fit(&mut self) {
        self.fitted = true;
        self.goal = self.fitting();
    }

    /// The view that shows the whole map in the middle of its room.
    fn fitting(&self) -> Camera {
        let all = self.extent();
        let (wide, tall) = (
            (self.room.0 - 2. * MARGIN).max(1.),
            (self.room.1 - CONTROLS - 2. * MARGIN).max(1.),
        );
        let zoom = (wide / all.w.max(1.))
            .min(tall / all.h.max(1.))
            .clamp(ZOOM.0, FIT_CLOSEST);
        Camera {
            pan: (
                self.room.0 / 2. - (all.x + all.w / 2.) * zoom,
                (self.room.1 - CONTROLS) / 2. - (all.y + all.h / 2.) * zoom,
            ),
            zoom,
        }
    }

    /// The box round everything on the map.
    fn extent(&self) -> Rect {
        let nodes = (self.dots.iter().enumerate()).map(|(at, dot)| {
            let (x, y) = self.physics.at(at);
            let half = dot.radius + AROUND;
            Rect {
                x: x - HALF_WIDE,
                y: y - half,
                w: 2. * HALF_WIDE,
                h: 2. * half,
            }
        });
        let frames = (0..self.hosts.len()).filter_map(|host| self.frame(host));
        (nodes.chain(frames)).reduce(Rect::with).unwrap_or_default()
    }

    /// The frame round host `host`'s agents, with room over them for its name.
    fn frame(&self, host: usize) -> Option<Rect> {
        let frame = (self.physics.framed())
            .then(|| self.physics.frame(host))
            .flatten()?;
        Some(Rect {
            x: frame.middle.0 - frame.half.0 - PAD,
            y: frame.middle.1 - frame.half.1 - HEAD,
            w: 2. * (frame.half.0 + PAD),
            h: 2. * frame.half.1 + HEAD + PAD,
        })
    }

    /// The middle of the disc of the agent at `at`, on the map.
    fn disc(&self, at: usize) -> Pair {
        let (x, y) = self.physics.at(at);
        (x, y - RISE)
    }

    /// The agent under `at` in the room: on its disc, else on its name.
    fn under(&self, at: Pair) -> Option<usize> {
        let on_disc = (self.dots.iter().enumerate()).rev().find(|(place, dot)| {
            let (x, y) = self.camera.on(self.disc(*place));
            (at.0 - x).hypot(at.1 - y) <= (dot.radius * self.camera.zoom).max(7.) + 3.
        });
        let on_name = || {
            (self.dots.iter().enumerate()).rev().find(|(place, dot)| {
                let words = Words::at(self.camera.zoom, dot, false);
                let (x, y) = self.camera.on(self.disc(*place));
                let top = y + dot.radius * self.camera.zoom;
                words.name
                    && (at.0 - x).abs() <= words.wide * 0.4
                    && (top..top + words.tall()).contains(&at.1)
            })
        };
        on_disc.or_else(on_name).map(|(place, _)| place)
    }

    /// The agent the rest of the map makes way for: the one in hand, else the one pointed at.
    fn lens(&self) -> Option<usize> {
        match &self.press {
            Some(Press::Agent { at, .. }) => Some(*at),
            Some(Press::Ground(..)) => None,
            None => self.pointed,
        }
    }

    fn dot_goal(&self, at: usize) -> f32 {
        let Some(lens) = self.lens() else {
            return 1.;
        };
        let tied =
            (self.links.iter()).any(|link| link.ends == (lens, at) || link.ends == (at, lens));
        match lens == at || tied {
            true => 1.,
            false => 0.,
        }
    }

    fn link_goal(&self, link: &Link) -> f32 {
        match self.lens() {
            Some(lens) if link.ends.0 != lens && link.ends.1 != lens => 0.,
            _ => 1.,
        }
    }

    /// Whether anything on the map is on its way somewhere.
    fn moving(&self) -> bool {
        self.physics.awake()
            || self.camera != self.goal
            || (self.dots.iter().enumerate()).any(|(at, dot)| dot.lit != self.dot_goal(at))
            || (self.links.iter())
                .any(|link| link.pulse.is_some() || link.lit != self.link_goal(link))
    }

    /// Moves everything on to `now`, or straight to where it is going while the person asked for
    /// less motion.
    fn tick(&mut self, now: Instant, still: bool) {
        let seconds = (self.last).map_or(1. / 60., |last| {
            now.saturating_duration_since(last).as_secs_f32().min(0.1)
        });
        let in_hand = matches!(self.press, Some(Press::Agent { dragging: true, .. }));
        match still && !in_hand {
            true => self.physics.settle(),
            false => self.physics.advance(seconds),
        }
        if self.fitted {
            self.goal = self.fitting();
        }
        let share = |over: f32| match still {
            true => 1.,
            false => 1. - (-seconds / over).exp(),
        };
        self.camera = self.camera.towards(self.goal, share(GLIDE));
        let fade = |lit: f32, goal: f32| {
            let next = lit + (goal - lit) * share(FADE);
            match (next - goal).abs() < 0.02 {
                true => goal,
                false => next,
            }
        };
        let lit: Vec<f32> = (self.dots.iter().enumerate())
            .map(|(at, dot)| fade(dot.lit, self.dot_goal(at)))
            .collect();
        for (dot, lit) in self.dots.iter_mut().zip(lit) {
            dot.lit = lit;
        }
        let lit: Vec<f32> = (self.links.iter())
            .map(|link| fade(link.lit, self.link_goal(link)))
            .collect();
        for (link, lit) in self.links.iter_mut().zip(lit) {
            link.lit = lit;
            let running = |began: &Instant| {
                !still && now.saturating_duration_since(*began).as_secs_f32() < PULSE
            };
            link.pulse = link.pulse.filter(running);
        }
        self.last = self.moving().then_some(now);
        // The last draw of a move reads the rows afresh, in case one changed on the way.
        self.only_moved.set(self.last.is_some());
    }

    /// Takes in the room the map has, once it is painted there.
    fn fill(&mut self, room: Pair) {
        let first = !self.measured;
        self.measured = true;
        let by = ((room.0 - self.room.0) / 2., (room.1 - self.room.1) / 2.);
        self.room = room;
        self.physics.spread(room.0 / room.1.max(1.));
        if first {
            self.physics.settle();
        }
        match self.fitted {
            true => self.goal = self.fitting(),
            false => {
                self.goal.pan = (self.goal.pan.0 + by.0, self.goal.pan.1 + by.1);
            }
        }
        self.camera = self.goal;
    }

    /// Lets go of the whole map: from here it stays where the person put it.
    fn take_hold(&mut self) {
        if self.fitted {
            self.fitted = false;
            self.goal = self.camera;
        }
    }

    fn zoom(&mut self, factor: f32, at: Pair) {
        self.take_hold();
        self.goal = self.keep(self.goal.closer(factor, at));
    }

    /// `camera` with some of the map still in the room, however far it is moved.
    fn keep(&self, mut camera: Camera) -> Camera {
        let all = camera.rect(self.extent());
        let (x, y) = (
            all.x.clamp(80. - all.w, self.room.0 - 80.),
            all.y.clamp(60. - all.h, self.room.1 - CONTROLS - 60.),
        );
        camera.pan = (camera.pan.0 + x - all.x, camera.pan.1 + y - all.y);
        camera
    }

    fn pressed(&mut self, at: Pair) {
        self.press = Some(match self.under(at) {
            Some(place) => {
                let (x, y) = self.physics.at(place);
                let world = self.camera.world(at);
                Press::Agent {
                    at: place,
                    from: at,
                    grip: (world.0 - x, world.1 - y),
                    dragging: false,
                }
            }
            None => {
                self.chosen = None;
                // A pan starts from what is on screen, not from where a zoom was still going.
                self.goal = self.camera;
                Press::Ground(at, self.camera.pan)
            }
        });
    }

    /// Follows the pointer to `at`, and says whether that changed anything to draw.
    fn moved(&mut self, at: Pair, down: bool, over: bool) -> bool {
        if self.press.is_some() && !down {
            self.released();
            return true;
        }
        match &mut self.press {
            None => {
                let pointed = over.then(|| self.under(at)).flatten();
                std::mem::replace(&mut self.pointed, pointed) != pointed
            }
            Some(Press::Ground(from, pan)) => {
                let to = (pan.0 + at.0 - from.0, pan.1 + at.1 - from.1);
                self.fitted = false;
                self.goal = self.keep(Camera {
                    pan: to,
                    ..self.goal
                });
                self.camera = self.goal;
                true
            }
            Some(Press::Agent {
                at: place,
                from,
                grip,
                dragging,
            }) => {
                if !*dragging && (at.0 - from.0).hypot(at.1 - from.1) < SLIP {
                    return false;
                }
                *dragging = true;
                let (place, grip) = (*place, *grip);
                self.take_hold();
                self.chosen = None;
                let to = self.camera.world(at);
                self.physics.hold(place, (to.0 - grip.0, to.1 - grip.1));
                true
            }
        }
    }

    /// Lets go of what was pressed, and gives the agent that was clicked rather than dragged.
    fn released(&mut self) -> Option<String> {
        self.physics.let_go();
        match self.press.take()? {
            Press::Agent {
                at,
                dragging: false,
                ..
            } => self.dots.get(at).map(|dot| dot.id.clone()),
            _ => None,
        }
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

    fn with(self, other: Rect) -> Rect {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Rect {
            x,
            y,
            w: self.right().max(other.right()) - x,
            h: self.bottom().max(other.bottom()) - y,
        }
    }

    fn holds(self, other: Rect) -> bool {
        self.x <= other.x
            && self.y <= other.y
            && self.right() >= other.right()
            && self.bottom() >= other.bottom()
    }

    fn has(self, (x, y): Pair) -> bool {
        (self.x..self.right()).contains(&x) && (self.y..self.bottom()).contains(&y)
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

/// What is said under an agent's disc at one zoom. Names hold a size to be read at while the map
/// shrinks, and say less rather than run into each other.
#[derive(Clone, Copy)]
struct Words {
    name: bool,
    /// How strongly the title shows, from not at all to fully.
    title: f32,
    line: bool,
    /// The size of the name; what is under it is a little smaller.
    size: f32,
    wide: f32,
}

impl Words {
    fn at(zoom: f32, dot: &Dot, lens: bool) -> Words {
        // Half sizes only, so a zoom does not draw every letter afresh on every frame.
        let size = ((TEXT_XS * zoom * 2.).round() / 2.).clamp(TEXT_3XS_H, 14.);
        Words {
            name: lens || zoom >= SAYS.0 || dot.radius > 17.,
            title: match lens {
                true => 1.,
                false => ((zoom - SAYS.0) / (SAYS.1 - SAYS.0)).clamp(0., 1.),
            },
            line: lens || zoom >= 1.3,
            size,
            wide: (2. * HALF_WIDE * zoom - 8.).clamp(64., 260.),
        }
    }

    fn small(self) -> f32 {
        (self.size - 1.).max(TEXT_3XS)
    }

    fn tall(self) -> f32 {
        let lines = [self.name, self.title > 0., self.line];
        6. + lines.iter().filter(|line| **line).count() as f32 * self.row()
    }

    /// How tall each line of it is.
    fn row(self) -> f32 {
        self.size + 3.
    }

    /// About half the width of what is said of `agent`.
    fn half(self, agent: &SwarmAgentView) -> f32 {
        let half = |said: &str, size: f32| said.chars().count() as f32 * size * 0.29;
        let title = model::title(agent);
        let half = match model::handle(agent) {
            Some(name) if self.title > 0. => half(&name, self.size).max(half(&title, self.small())),
            Some(name) => half(&name, self.size),
            None => half(&title, self.size),
        };
        (half + 5.).min(self.wide / 2.)
    }
}

/// What a line stops at: an agent's disc, or its name where the line would run through that.
#[derive(Clone, Copy)]
struct End {
    centre: Pair,
    radius: f32,
    /// Half the width of the name under the disc, and how far down it reaches.
    name: Pair,
}

impl End {
    /// Where a line leaving for `to` starts, at most `most` away.
    fn edge(self, to: Pair, most: f32) -> Pair {
        let (dx, dy) = (to.0 - self.centre.0, to.1 - self.centre.1);
        let far = dx.hypot(dy).max(0.01);
        let (ux, uy) = (dx / far, dy / far);
        let mut out = self.radius;
        if uy > 0. && self.name.1 > self.radius {
            let enters = self.radius / uy;
            let leaves = (self.name.1 / uy).min(self.name.0 / ux.abs().max(0.001));
            // A line that only grazes the name moves back a little, so none jumps in a drag.
            let through = ((leaves - enters) / 12.).clamp(0., 1.);
            out += (leaves - self.radius).max(0.) * through;
        }
        let out = out.min(most.max(0.));
        (self.centre.0 + ux * out, self.centre.1 + uy * out)
    }
}

/// A line from one agent to another: where it starts, the two points it bends by, where it ends.
#[derive(Clone, Copy)]
struct Curve([(f32, f32); 4]);

impl Curve {
    /// From the edge of `a` to the edge of `b`, bowed `bow` to its left so two lines between the
    /// same two agents do not hide each other.
    fn between(a: End, b: End, bow: f32) -> Curve {
        let ((ax, ay), (bx, by)) = (a.centre, b.centre);
        let far = (bx - ax).hypot(by - ay).max(0.01);
        let (ux, uy) = ((bx - ax) / far, (by - ay) / far);
        let bend = |(ax, ay): Pair, (bx, by): Pair, along: f32, bow: f32| {
            (
                ax + (bx - ax) * along + uy * bow,
                ay + (by - ay) * along - ux * bow,
            )
        };
        let one = bend(a.centre, b.centre, 1. / 3., bow);
        let two = bend(a.centre, b.centre, 2. / 3., bow);
        let start = a.edge(one, far - b.radius - 8.);
        let stop = b.edge(two, far - a.radius - 8.);
        // What is left between the words bends in its own thirds, and less the shorter it is.
        let bow = bow * ((stop.0 - start.0).hypot(stop.1 - start.1) / far).min(1.);
        Curve([
            start,
            bend(start, stop, 1. / 3., bow),
            bend(start, stop, 2. / 3., bow),
            stop,
        ])
    }

    fn at(self, t: f32) -> (f32, f32) {
        let [a, b, c, d] = self.0;
        let u = 1. - t;
        let mix = |a: f32, b: f32, c: f32, d: f32| {
            u * u * u * a + 3. * u * u * t * b + 3. * u * t * t * c + t * t * t * d
        };
        (mix(a.0, b.0, c.0, d.0), mix(a.1, b.1, c.1, d.1))
    }

    /// The box round it.
    fn round(self) -> Rect {
        let (mut low, mut high) = (self.0[0], self.0[0]);
        for (x, y) in self.0 {
            low = (low.0.min(x), low.1.min(y));
            high = (high.0.max(x), high.1.max(y));
        }
        Rect {
            x: low.0,
            y: low.1,
            w: high.0 - low.0,
            h: high.1 - low.1,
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

/// One line as it is painted.
struct Drawn {
    curve: Curve,
    /// The words of others that lie in its way, which it breaks off for.
    passes: Vec<Rect>,
    width: f32,
    dashes: Option<[f32; 2]>,
    arrow: bool,
    ink: Hsla,
    pulse: Option<Instant>,
}

impl Drawn {
    fn stroke(&self, origin: Point<Pixels>, window: &mut Window) {
        let on = |at: Pair| origin + point(px(at.0), px(at.1));
        let mut path = PathBuilder::stroke(px(self.width));
        if let Some([dash, gap]) = self.dashes {
            path = path.dash_array(&[px(dash), px(gap)]);
        }
        if self.passes.is_empty() {
            let [a, b, c, d] = self.curve.0;
            path.move_to(on(a));
            path.cubic_bezier_to(on(d), on(b), on(c));
        } else {
            let mut drawing = false;
            for at in (0..=PIECES).map(|piece| self.curve.at(piece as f32 / PIECES as f32)) {
                let clear = !self.passes.iter().any(|words| words.has(at));
                match (clear, drawing) {
                    (true, true) => path.line_to(on(at)),
                    (true, false) => path.move_to(on(at)),
                    _ => {}
                }
                drawing = clear;
            }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, self.ink);
        }
    }
}

/// How many pieces a line that breaks off for words is drawn in.
const PIECES: usize = 96;

/// What the map paints under its agents.
struct Ground {
    pan: Pair,
    grid: f32,
    dots: Hsla,
    lines: Vec<Drawn>,
}

impl Ground {
    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        let origin = bounds.origin;
        crate::diagram::paint_dot_grid(
            bounds,
            bounds,
            point(self.pan.0, self.pan.1),
            self.grid,
            self.dots,
            window,
        );
        for line in &self.lines {
            line.stroke(origin, window);
            if line.arrow {
                line.curve.head(origin, line.ink, window);
            }
        }
        for line in &self.lines {
            let Some(began) = line.pulse else {
                continue;
            };
            let since = motion::now().saturating_duration_since(began).as_secs_f32();
            let done = 1. - (1. - (since / PULSE).min(1.)).powi(3);
            for (behind, size_px, strength) in [(0.1, 4., 0.3), (0.05, 5.5, 0.55), (0., 7., 1.)] {
                let (x, y) = line.curve.at((done - behind).max(0.));
                let half = size_px / 2.;
                let dot = Bounds::new(
                    origin + point(px(x - half), px(y - half)),
                    size(px(size_px), px(size_px)),
                );
                let ink = line.ink.opacity(strength);
                window.paint_quad(gpui_kit::fill(dot, ink).corner_radii(px(half)));
            }
        }
    }
}

/// Where each agent's words are in the room, or none while it says nothing.
fn said_at(map: &Map, agents: &[Option<&SwarmAgentView>]) -> Vec<Option<Rect>> {
    (map.dots.iter().zip(agents).enumerate())
        .map(|(at, (dot, agent))| {
            let words = Words::at(map.camera.zoom, dot, false);
            let half = words.half((*agent).filter(|_| words.name)?);
            let (x, y) = map.camera.on(map.disc(at));
            Some(Rect {
                x: x - half,
                y: y + dot.radius * map.camera.zoom + 3.,
                w: 2. * half,
                h: words.tall(),
            })
        })
        .collect()
}

/// How `map` draws each of its lines, with the ones under everything first.
fn lines(
    map: &Map,
    agents: &[Option<&SwarmAgentView>],
    said: &[Option<Rect>],
    t: &Tokens,
) -> Vec<Drawn> {
    let zoom = map.camera.zoom;
    let lens = map.lens();
    let end = |at: usize, gap: f32| {
        let radius = map.dots.get(at).map_or(0., |dot| dot.radius) * zoom;
        let name = (map.dots.get(at).zip(agents.get(at).copied().flatten()))
            .map(|(dot, agent)| (Words::at(zoom, dot, false), agent))
            .filter(|(words, _)| words.name)
            .map_or((0., 0.), |(words, agent)| {
                (words.half(agent), radius + words.tall() + 6.)
            });
        End {
            centre: map.camera.on(map.disc(at)),
            radius: radius + gap,
            name,
        }
    };
    let mut lines: Vec<Drawn> = (map.links.iter())
        .map(|link| {
            let (a, b) = link.ends;
            let shown = DIMMED_LINE + (1. - DIMMED_LINE) * link.lit;
            let at_work = agents.get(b).copied().flatten().is_some_and(|agent| {
                matches!(
                    agent.state,
                    SwarmAgentState::Working | SwarmAgentState::Starting
                )
            });
            let near = lens.is_some() && link.lit > 0.5;
            let (bow, width, dashes, ink) = match link.tie {
                Tie::Spawned => (
                    0.,
                    if near { 1.8 } else { 1.2 },
                    None,
                    match (at_work, near) {
                        (true, true) => t.live,
                        (true, false) => t.live.opacity(0.55),
                        (false, true) => t.text_secondary,
                        (false, false) => theme::mix(t.border_strong, t.text_tertiary, 0.35),
                    },
                ),
                Tie::Message => (
                    26. * zoom,
                    if near { 2. } else { 1.5 },
                    None,
                    t.accent.opacity(link.strength),
                ),
                Tie::Clash => (-26. * zoom, 1.5, Some([5., 5.]), t.danger),
            };
            let arrow = link.tie == Tie::Message;
            let curve = Curve::between(end(a, 3.), end(b, if arrow { 6. } else { 3. }), bow);
            let round = curve.round();
            let passes = (said.iter().enumerate())
                .filter(|(at, _)| *at != a && *at != b)
                .filter_map(|(_, said)| said.filter(|said| said.meets(round)))
                .collect();
            Drawn {
                curve,
                passes,
                width,
                dashes,
                arrow,
                ink: ink.opacity(shown),
                pulse: link.pulse,
            }
        })
        .collect();
    lines.sort_by_key(|line| (line.arrow, line.dashes.is_some()));
    lines
}

pub fn map(bench: &Workbench, view: &SwarmSafetyView, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let map = &bench.swarm.map;
    let (camera, room) = (map.camera, map.room);
    if !map.only_moved.take() || map.rows.borrow().len() != map.dots.len() {
        *map.rows.borrow_mut() = (map.dots.iter())
            .map(|dot| bench.agent_by_id(&dot.id))
            .collect();
    }
    let by_id: HashMap<&str, &SwarmAgentView> = (view.agents.iter())
        .map(|agent| (agent.agent_id.as_str(), agent))
        .collect();
    let agents: Vec<Option<&SwarmAgentView>> = (map.dots.iter())
        .map(|dot| by_id.get(dot.id.as_str()).copied())
        .collect();

    let said = said_at(map, &agents);
    let ground = Ground {
        pan: camera.pan,
        grid: 26. * camera.zoom,
        dots: t.line,
        lines: lines(map, &agents, &said, &t),
    };
    let moving = map.moving();
    let cursor = match (&map.press, map.pointed) {
        (Some(Press::Ground(..)), _) | (Some(Press::Agent { dragging: true, .. }), _) => {
            Some(CursorStyle::ClosedHand)
        }
        (Some(_), _) | (None, Some(_)) => Some(CursorStyle::PointingHand),
        (None, None) => None,
    };
    let origin = map.origin.clone();
    let this = cx.entity().downgrade();
    let ground = canvas(
        {
            let this = this.clone();
            let measured = map.measured;
            move |bounds, window, cx| {
                let now = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                origin.set(bounds.origin);
                if !measured || now != room {
                    window.defer(cx, move |_, cx| {
                        let _ = this.update(cx, |bench, cx| {
                            bench.swarm.map.fill(now);
                            bench.parts.redraw_stage(cx);
                        });
                    });
                }
                window.insert_hitbox(bounds, HitboxBehavior::Normal)
            }
        },
        move |bounds, hitbox, window, _| {
            listen(&this, &hitbox, window);
            if let Some(cursor) = cursor {
                window.set_cursor_style(cursor, &hitbox);
            }
            if moving {
                window.on_next_frame(move |_, cx| {
                    let still = cx.reduce_motion();
                    let _ = this.update(cx, |bench, cx| {
                        bench.swarm.map.tick(motion::now(), still);
                        bench.parts.redraw_stage(cx);
                    });
                });
            }
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                ground.paint(bounds, window)
            });
        },
    )
    .absolute()
    .size_full();

    let seen = Rect {
        x: 0.,
        y: 0.,
        w: room.0,
        h: room.1,
    };
    let frames: Vec<AnyElement> = (map.hosts.iter().enumerate())
        .filter_map(|(at, id)| {
            let rect = camera.rect(map.frame(at)?);
            let on: Vec<_> = (view.agents.iter())
                .filter(|agent| agent.host_id == *id)
                .collect();
            let host = view.hosts.iter().find(|host| host.host_id == *id);
            let name = (on.first()).map_or_else(String::new, |agent| agent.host_name.clone());
            (rect.meets(seen)).then(|| frame(name, host, on.len(), rect, &t, cx))
        })
        .collect();
    let lens = map.lens();
    let rows = map.rows.borrow();
    // The one the map makes way for is drawn last, so nothing covers what it says.
    let mut order: Vec<usize> = (0..map.dots.len()).collect();
    order.sort_by_key(|at| Some(*at) == lens);
    let mut nodes: Vec<AnyElement> = Vec::new();
    for at in order {
        let (Some(dot), Some(agent)) = (map.dots.get(at), agents.get(at).copied().flatten()) else {
            continue;
        };
        let (x, y) = camera.on(map.disc(at));
        let near = Rect {
            x: x - 140.,
            y: y - 70.,
            w: 280.,
            h: 190.,
        };
        if near.meets(seen) {
            let row = rows.get(at).and_then(Option::as_ref);
            let words = Words::at(camera.zoom, dot, lens == Some(at));
            let look = Look {
                centre: (x, y),
                radius: (dot.radius * camera.zoom).max(5.),
                shown: DIMMED + (1. - DIMMED) * dot.lit,
                lens: lens == Some(at),
                chosen: map.chosen.as_deref() == Some(dot.id.as_str()),
                clashing: model::clash_of(view, &dot.id).is_some(),
                words,
            };
            nodes.extend(node(agent, row, look, &t, cx));
        }
    }
    let labels: Vec<AnyElement> = (map.links.iter())
        .filter(|link| link.tie == Tie::Clash && camera.zoom >= 0.5)
        .map(|link| {
            let (a, b) = link.ends;
            let end = |at: usize| End {
                centre: camera.on(map.disc(at)),
                radius: 0.,
                name: (0., 0.),
            };
            let curve = Curve::between(end(a), end(b), -26. * camera.zoom);
            let covered = |(x, y): Pair| {
                let tag = Rect {
                    x: x - 30.,
                    y: y - 9.,
                    w: 60.,
                    h: 18.,
                };
                (map.dots.iter().zip(&said).enumerate()).any(|(at, (dot, said))| {
                    let (to, radius) = (camera.on(map.disc(at)), dot.radius * camera.zoom);
                    let disc = Rect {
                        x: to.0 - radius,
                        y: to.1 - radius,
                        w: 2. * radius,
                        h: 2. * radius,
                    };
                    disc.meets(tag) || said.is_some_and(|said| said.meets(tag))
                })
            };
            // In the middle of its line, or a little along it when an agent is there.
            let place = ([0.5, 0.42, 0.58, 0.34, 0.66].into_iter())
                .map(|along| curve.at(along))
                .find(|place| !covered(*place))
                .unwrap_or_else(|| curve.at(0.5));
            clash_label(&link.label, place, DIMMED + (1. - DIMMED) * link.lit, &t)
        })
        .collect();
    let peek = (map.chosen.as_deref())
        .and_then(|id| map.dots.iter().position(|dot| dot.id == id))
        .and_then(|at| {
            let (dot, agent) = (map.dots.get(at)?, agents.get(at).copied().flatten()?);
            let ((x, y), radius) = (camera.on(map.disc(at)), dot.radius * camera.zoom);
            let rect = Rect {
                x: x - radius,
                y: y - radius,
                w: 2. * radius,
                h: 2. * radius,
            };
            Some(peek(bench, view, agent, rect, room, &t, cx))
        });
    let all = map.extent();
    let whole = seen.holds(camera.rect(all));
    let in_hand = matches!(map.press, Some(Press::Agent { dragging: true, .. }));
    let minimap = (!whole && !in_hand).then(|| minimap(map, &agents, all, &t));

    div()
        .id("swarm-canvas")
        .relative()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .child(ground)
        .children(frames)
        .children(labels)
        .children(nodes)
        .children(peek)
        .child(controls(map, &t, cx))
        .children(minimap)
        .into_any_element()
}

/// The file two agents clash over, on the line between them.
fn clash_label(label: &str, middle: Pair, shown: f32, t: &Tokens) -> AnyElement {
    const WIDE: f32 = 110.;
    div()
        .absolute()
        .left(px(middle.0 - WIDE / 2.))
        .top(px(middle.1 - 9.))
        .w(px(WIDE))
        .h(px(18.))
        .opacity(shown)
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
                    ui::text(label.to_owned(), TEXT_3XS, FontWeight::MEDIUM)
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(t.danger),
                ),
        )
        .into_any_element()
}

/// Hears the pointer over the map: a drag moves an agent or the ground, a scroll or a pinch
/// zooms where the pointer is, a click opens an agent's chat and a right click its card.
fn listen(this: &WeakEntity<Workbench>, hitbox: &Hitbox, window: &mut Window) {
    let within = {
        let origin = hitbox.bounds.origin;
        move |at: Point<Pixels>| (f32::from(at.x - origin.x), f32::from(at.y - origin.y))
    };
    window.on_mouse_event({
        let (this, hitbox) = (this.clone(), hitbox.clone());
        move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                return;
            }
            let _ = this.update(cx, |bench, cx| {
                bench.swarm.focus.focus(window, cx);
                let map = &mut bench.swarm.map;
                let at = within(event.position);
                match event.button {
                    MouseButton::Left => {
                        map.pressed(at);
                        let on_ground = matches!(map.press, Some(Press::Ground(..)));
                        if on_ground && event.click_count == 2 {
                            map.fit();
                        }
                    }
                    MouseButton::Right => {
                        let id = (map.under(at).and_then(|at| map.dots.get(at)))
                            .map(|dot| dot.id.clone());
                        map.chosen = id.filter(|id| map.chosen.as_ref() != Some(id));
                    }
                    _ => return,
                }
                bench.parts.redraw_stage(cx);
            });
        }
    });
    window.on_mouse_event({
        let (this, hitbox) = (this.clone(), hitbox.clone());
        move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let over = hitbox.is_hovered(window);
            let _ = this.update(cx, |bench, cx| {
                let down = event.pressed_button == Some(MouseButton::Left);
                if (bench.swarm.map).moved(within(event.position), down, over) {
                    bench.parts.redraw_stage(cx);
                }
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
                if bench.swarm.map.press.is_none() {
                    return;
                }
                let clicked = bench.swarm.map.released();
                bench.parts.redraw_stage(cx);
                if let Some(id) = clicked {
                    bench.open_swarm_agent(&id, cx);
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
            let up = f32::from(event.delta.pixel_delta(px(20.)).y);
            if up == 0. {
                return;
            }
            let _ = this.update(cx, |bench, cx| {
                let factor = (up / 240.).clamp(-0.5, 0.5).exp();
                bench.swarm.map.zoom(factor, within(event.position));
                bench.parts.redraw_stage(cx);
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
                (bench.swarm.map).zoom((1. + event.delta).max(0.1), within(event.position));
                bench.parts.redraw_stage(cx);
            });
        }
    });
}

/// A host's frame: its name and how many agents it holds, then how full it is where there is
/// room to say so.
fn frame(
    name: String,
    host: Option<&SwarmHostView>,
    agents: usize,
    rect: Rect,
    t: &Tokens,
    cx: &Context<Workbench>,
) -> AnyElement {
    let (glyph, tint) = match host {
        Some(host) if host.kind == HostKind::Server => (Icon::Server, t.ssh),
        _ => (Icon::Laptop, t.host),
    };
    let facts = host
        .filter(|host| rect.w >= 300. && host.memory_total_bytes > 0)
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
        .rounded(px(18.))
        .bg(t.text_primary.opacity(0.018))
        .border(theme::border())
        .border_color(t.border.opacity(0.8))
        .child(
            div()
                .h(px(28.))
                .px(px(PAD))
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(ui::icon(glyph, 12.).text_color(tint))
                .child(
                    ui::text(name, TEXT_2XS, FontWeight::SEMIBOLD)
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(t.text_primary),
                )
                .child(
                    ui::text(agents.to_string(), TEXT_2XS, FontWeight::NORMAL)
                        .flex_none()
                        .font_features(theme::tabular())
                        .text_color(t.text_tertiary),
                )
                .child(div().flex_1())
                .children(facts),
        )
        .into_any_element()
}

/// How one agent is drawn: where, how big, how strongly and with how much said under it.
#[derive(Clone, Copy)]
struct Look {
    centre: Pair,
    radius: f32,
    shown: f32,
    lens: bool,
    chosen: bool,
    clashing: bool,
    words: Words,
}

/// One agent: its mark on a disc ringed in the colour of its state, and its name under it.
fn node(
    agent: &SwarmAgentView,
    row: Option<&AgentRow>,
    look: Look,
    t: &Tokens,
    cx: &App,
) -> [AnyElement; 2] {
    let Look {
        centre,
        radius,
        shown,
        ..
    } = look;
    let quiet = matches!(
        agent.state,
        SwarmAgentState::Frozen | SwarmAgentState::Asleep | SwarmAgentState::Stopped
    );
    let tint = model::state_tint(agent.state, t);
    let calls = matches!(
        agent.state,
        SwarmAgentState::Working | SwarmAgentState::Starting | SwarmAgentState::NeedsYou
    );
    let circle = |radius: f32| {
        div()
            .absolute()
            .left(px(centre.0 - radius))
            .top(px(centre.1 - radius))
            .size(px(2. * radius))
            .rounded_full()
    };
    let halo = (tint.filter(|_| calls || look.lens)).or(look.lens.then_some(t.text_tertiary));
    let halo = halo.map(|tint| {
        let (out, strength) = match look.lens {
            true => (6., 0.24),
            false => (4., 0.14),
        };
        circle(radius + out).bg(tint.opacity(strength))
    });
    let ring = match (look.chosen, tint) {
        (true, _) => t.accent,
        (_, Some(tint)) => tint,
        (_, None) => t.border_strong,
    };
    let mark = (radius >= 7.).then(|| {
        let mark = super::mark(agent, row, (radius * 1.3).round(), cx);
        div().when(quiet, |mark| mark.opacity(0.55)).child(mark)
    });
    // A face does not say which CLI it is, so the CLI's own mark sits on its edge.
    let cli = (row.is_some_and(|row| row.face.is_some()) && !agent.is_chief && radius >= 14.).then(
        || {
            let badge = (radius * 0.42).round();
            circle(badge)
                .left(px(centre.0 + radius * 0.72 - badge))
                .top(px(centre.1 + radius * 0.72 - badge))
                .flex()
                .items_center()
                .justify_center()
                .bg(t.surface_raised)
                .border(theme::border())
                .border_color(t.border)
                .child(ui::mark(&agent.cli, (badge * 1.3).round(), cx))
        },
    );
    let disc = circle(radius)
        .flex()
        .items_center()
        .justify_center()
        .bg(match look.chosen || look.lens {
            true => t.surface_overlay,
            false => t.surface_raised,
        })
        .border(px(if tint.is_some() { 1.75 } else { 1.25 }))
        .border_color(ring)
        .when(radius >= 12., |disc| disc.shadow(theme::shadow_small()))
        .children(mark);
    let body = div()
        .absolute()
        .size_full()
        .opacity(shown)
        .children(halo)
        .child(disc)
        .children(cli)
        .into_any_element();
    [body, said(agent, row, look, t, cx)]
}

/// What is said under an agent's disc: its `@name`, what it is on, then how it stands.
fn said(
    agent: &SwarmAgentView,
    row: Option<&AgentRow>,
    look: Look,
    t: &Tokens,
    cx: &App,
) -> AnyElement {
    let words = look.words;
    let handle = model::handle(agent);
    let title = model::title(agent);
    let said = |value: String, size: f32, weight: FontWeight, ink: Hsla| {
        ui::text(value, size, weight)
            .max_w_full()
            .overflow_hidden()
            .text_ellipsis()
            .text_color(ink)
    };
    let quiet = matches!(
        agent.state,
        SwarmAgentState::Frozen | SwarmAgentState::Asleep | SwarmAgentState::Stopped
    );
    let (name_ink, title_ink) = match quiet {
        true => (t.text_tertiary, t.text_tertiary),
        false => (t.text_primary, t.text_secondary),
    };
    // An agent with no name goes by its title alone.
    let (first, second) = match handle {
        Some(handle) => (handle, Some(title)),
        None => (title, None),
    };
    let line = words.line.then(|| {
        let line = model::line(agent, row, cx);
        let rate = (agent.burn_rate_usd_per_hour > 0.).then(|| {
            ui::text(
                model::rate(agent.burn_rate_usd_per_hour),
                words.small(),
                FontWeight::NORMAL,
            )
            .flex_none()
            .font_features(theme::tabular())
            .text_color(heat(agent.burn_rate_usd_per_hour, t).unwrap_or(t.text_tertiary))
        });
        div()
            .max_w_full()
            .flex()
            .gap(SPACE_1H)
            .child(
                ui::text(line.word, words.small(), FontWeight::MEDIUM)
                    .flex_none()
                    .text_color(line.tint),
            )
            .children(rate)
    });
    // The one pointed at says everything in full, over whatever is beside it.
    let wide = match look.lens {
        true => words.wide.max(300.),
        false => words.wide,
    };
    let out = match look.lens {
        true => 9.,
        false => 5.,
    };
    div()
        .absolute()
        .left(px(look.centre.0 - wide / 2.))
        .top(px(look.centre.1 + look.radius + out))
        .w(px(wide))
        .flex()
        .justify_center()
        .opacity(look.shown)
        .when(words.name, |slot| {
            slot.child(
                div()
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .line_height(crate::theme::ui_text(words.row()))
                    .when(look.lens, |label| {
                        label
                            .px(SPACE_2)
                            .py(SPACE_1)
                            .rounded(radius_2())
                            .bg(t.surface_overlay)
                            .border(theme::border())
                            .border_color(t.border)
                            .shadow(theme::shadow_small())
                    })
                    .child(
                        said(first, words.size, FontWeight::MEDIUM, name_ink)
                            .when(look.clashing && !look.lens, |name| {
                                name.text_color(t.danger)
                            }),
                    )
                    .children((second.filter(|_| words.title > 0.)).map(|title| {
                        said(title, words.small(), FontWeight::NORMAL, title_ink)
                            .opacity(words.title)
                    }))
                    .children(line),
            )
        })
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
    let mark = super::mark(agent, row.as_ref(), 18., cx);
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

/// The map's controls at its foot: how close it is, Fit, and what each line means.
fn controls(map: &Map, t: &Tokens, cx: &mut Context<Workbench>) -> AnyElement {
    let step = |factor: f32| {
        cx.listener(
            move |bench: &mut Workbench, _: &gpui_kit::ClickEvent, _, cx| {
                let map = &mut bench.swarm.map;
                let middle = (map.room.0 / 2., (map.room.1 - CONTROLS) / 2.);
                map.zoom(factor, middle);
                bench.parts.redraw_stage(cx);
            },
        )
    };
    let (closer, further) = (step(ZOOM_STEP), step(1. / ZOOM_STEP));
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
                false => div().child(dash().w(px(16.)).h(px(1.5))),
            })
            .child(ui::text(label, TEXT_2XS, FontWeight::NORMAL).text_color(t.text_tertiary))
    };
    div()
        .absolute()
        .left(SPACE_3)
        .bottom(SPACE_3)
        .h(px(32.))
        .pl(px(4.))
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
        .child(
            div()
                .flex()
                .items_center()
                .child(
                    IconButton::new("swarm-map-out", Icon::Minus, t!("Zoom out"))
                        .compact()
                        .on_click(further),
                )
                .child(
                    ui::text(
                        format!("{:.0}%", map.goal.zoom * 100.),
                        TEXT_2XS,
                        FontWeight::NORMAL,
                    )
                    .w(px(34.))
                    .text_center()
                    .font_features(theme::tabular())
                    .text_color(t.text_secondary),
                )
                .child(
                    IconButton::new("swarm-map-in", Icon::Plus, t!("Zoom in"))
                        .compact()
                        .on_click(closer),
                )
                .child(
                    IconButton::new("swarm-map-fit", Icon::Resize, t!("Fit the whole swarm"))
                        .compact()
                        .disabled(map.fitted)
                        .on_click(cx.listener(|bench, _, _, cx| {
                            bench.swarm.map.fit();
                            bench.parts.redraw_stage(cx);
                        })),
                ),
        )
        .child(div().w(theme::border()).h(px(14.)).bg(t.border))
        .child(sample(t.text_tertiary, false, t!("Spawned")))
        .child(sample(t.accent, false, t!("Message")))
        .child(sample(t.danger, true, t!("Clash")))
        .into_any_element()
}

/// The whole map small, with the part of it in the room outlined, while it does not all fit.
fn minimap(map: &Map, agents: &[Option<&SwarmAgentView>], all: Rect, t: &Tokens) -> AnyElement {
    const WIDE: f32 = 156.;
    const TALL: f32 = 96.;
    let scale = ((WIDE - 12.) / all.w.max(1.)).min((TALL - 12.) / all.h.max(1.));
    let (left, top) = ((WIDE - all.w * scale) / 2., (TALL - all.h * scale) / 2.);
    let small = move |rect: Rect| Rect {
        x: left + (rect.x - all.x) * scale,
        y: top + (rect.y - all.y) * scale,
        w: (rect.w * scale).max(2.),
        h: (rect.h * scale).max(1.5),
    };
    let frames: Vec<Rect> = (0..map.hosts.len())
        .filter_map(|host| map.frame(host).map(small))
        .collect();
    let nodes: Vec<(Rect, Hsla)> = (map.dots.iter().zip(agents).enumerate())
        .map(|(at, (dot, agent))| {
            let tint = (agent.and_then(|agent| model::state_tint(agent.state, t)))
                .unwrap_or(t.text_tertiary);
            let (x, y) = map.disc(at);
            let disc = small(Rect {
                x: x - dot.radius,
                y: y - dot.radius,
                w: 2. * dot.radius,
                h: 2. * dot.radius,
            });
            let side = disc.w.max(4.);
            let round = Rect {
                w: side,
                h: side,
                ..disc
            };
            (round, tint.opacity(0.85))
        })
        .collect();
    // What the room shows, kept inside the small map so it always reads as a box.
    let corner = map.camera.world((0., 0.));
    let seen = small(Rect {
        x: corner.0,
        y: corner.1,
        w: map.room.0 / map.camera.zoom,
        h: map.room.1 / map.camera.zoom,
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
                            window.paint_quad(
                                gpui_kit::fill(node.within(bounds.origin), *tint)
                                    .corner_radii(px(node.w / 2.)),
                            );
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
