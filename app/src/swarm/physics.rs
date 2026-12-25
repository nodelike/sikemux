//! What moves the map: agents push each other apart, the lines between them pull, and everything
//! leans towards the middle. It steps by a fixed beat however late a frame is, and comes to rest
//! by itself, so a map nobody touches costs nothing.

type Pair = (f32, f32);

/// The beat it steps by, and the most of a late frame it makes up for, in seconds.
const STEP: f32 = 1. / 120.;
const LATEST: f32 = 1. / 30.;

/// How hard two agents push each other apart, falling with the square of how far apart they are.
const REPEL: f32 = 9.0e6;
/// Nearer than this they push no harder, so two on one spot do not fly apart.
const NEAREST: f32 = 60.;
/// How hard two agents whose names would cover each other are held apart.
const CONTACT: f32 = 6.0e6;
/// How hard a line pulls towards its length, and the middle pulls each agent.
const SPRING: f32 = 26.;
const CENTRE: f32 = 1.6;
/// The room kept between an agent and a line between two others, and how hard it is moved off one.
const OFF_LINE: f32 = 25.;
const ASIDE: f32 = 16_000.;
/// How hard a host's agents keep together, and two hosts' frames keep apart.
const GATHER: f32 = 3.;
const FRAMES_APART: f32 = 3.0e7;
/// How fast movement dies away.
const DRAG: f32 = 5.;
/// It moves freely for this long, in seconds, then ever slower, so it always comes to a soft stop.
const FREE: f32 = 1.4;
const COOLS: f32 = 1.8;
/// Slower than this, in points a second, for this many beats, and it is at rest.
const QUIET: f32 = 3.;
const QUIET_BEATS: u8 = 10;
/// The most beats a map laid out at once may take, fewer the more agents there are.
const SETTLES_IN: usize = 1500;
const SETTLE_WORK: usize = 60_000;

/// How far out from its lead each round of workers starts.
const RING: f32 = 200.;
/// Turning each new worker by this much more round its lead never puts two on one line.
const GOLDEN: f32 = 2.399_963;

/// An agent to place: whose worker it is, the host it is on, and half the room it takes.
pub struct Node {
    pub id: String,
    pub lead: Option<usize>,
    pub host: usize,
    pub half: Pair,
    pub mass: f32,
}

/// A line that pulls: between which two agents, how long it likes to be, and how strongly.
#[derive(Clone, Copy, PartialEq)]
pub struct Pull {
    pub ends: (usize, usize),
    pub rest: f32,
    pub strength: f32,
}

struct Body {
    node: Node,
    at: Pair,
    speed: Pair,
}

/// The room a host's agents take: its middle, and half its width and height.
#[derive(Clone, Copy)]
pub struct Frame {
    pub middle: Pair,
    pub half: Pair,
}

pub struct Physics {
    bodies: Vec<Body>,
    pulls: Vec<Pull>,
    push: Vec<Pair>,
    hosts: usize,
    /// Each host's agents keep together, in a frame that keeps clear of the others.
    by_host: bool,
    /// How much wider than tall the room is, which the map spreads to match.
    wide: f32,
    /// The agent in the person's hand, which nothing but the hand moves.
    held: Option<usize>,
    /// Untangled once. Until then lines let agents through, so none is caught on the wrong side.
    laid_out: bool,
    awake: bool,
    awake_for: f32,
    quiet: u8,
    left_over: f32,
}

impl Default for Physics {
    fn default() -> Self {
        Self {
            bodies: Vec::new(),
            pulls: Vec::new(),
            push: Vec::new(),
            hosts: 0,
            by_host: true,
            wide: 1.6,
            held: None,
            laid_out: false,
            awake: false,
            awake_for: 0.,
            quiet: 0,
            left_over: 0.,
        }
    }
}

impl Physics {
    pub fn at(&self, body: usize) -> Pair {
        self.bodies.get(body).map_or((0., 0.), |body| body.at)
    }

    pub fn awake(&self) -> bool {
        self.awake
    }

    pub fn wake(&mut self) {
        self.awake = true;
        self.awake_for = 0.;
        self.quiet = 0;
    }

    /// Takes in who is on the map and what pulls them. Everyone already there stays where they
    /// are, and a new worker starts beside its lead. It wakes only when something changed.
    pub fn set(&mut self, nodes: Vec<Node>, pulls: Vec<Pull>, hosts: usize) {
        let same = self.pulls == pulls
            && self.hosts == hosts
            && self.bodies.len() == nodes.len()
            && (self.bodies.iter().zip(&nodes))
                .all(|(body, node)| body.node.id == node.id && body.node.host == node.host);
        if same {
            return;
        }
        let mut before = std::mem::take(&mut self.bodies);
        let held = (self.held.take()).and_then(|at| Some(before.get(at)?.node.id.clone()));
        let mut places: Vec<Option<(Pair, Pair)>> = (nodes.iter())
            .map(|node| {
                let at = before.iter().position(|body| body.node.id == node.id)?;
                let body = before.swap_remove(at);
                Some((body.at, body.speed))
            })
            .collect();
        // A lead can come after its worker in the list, so new ones are placed from the top down.
        loop {
            let mut moved = false;
            for at in 0..nodes.len() {
                let Some(node) = nodes.get(at).filter(|_| places.get(at) == Some(&None)) else {
                    continue;
                };
                let lead = (node.lead).and_then(|lead| places.get(lead).copied().flatten());
                if let Some((beside, _)) = lead {
                    let turn = at as f32 * GOLDEN;
                    let place = (beside.0 + turn.cos() * 90., beside.1 + turn.sin() * 70.);
                    if let Some(slot) = places.get_mut(at) {
                        *slot = Some((place, (0., 0.)));
                        moved = true;
                    }
                }
            }
            if moved {
                continue;
            }
            let Some(at) = places.iter().position(Option::is_none) else {
                break;
            };
            let host = nodes.get(at).map_or(0, |node| node.host);
            let turn = at as f32 * GOLDEN;
            let out = 90. * (at as f32).sqrt();
            let place = (
                host as f32 * 520. + turn.cos() * out,
                turn.sin() * out / self.wide,
            );
            if let Some(slot) = places.get_mut(at) {
                *slot = Some((place, (0., 0.)));
            }
        }
        self.held = held.and_then(|id| nodes.iter().position(|node| node.id == id));
        self.bodies = (nodes.into_iter().zip(places))
            .map(|(node, place)| {
                let (at, speed) = place.unwrap_or_default();
                Body { node, at, speed }
            })
            .collect();
        self.pulls = pulls;
        self.hosts = hosts;
        if !self.laid_out {
            self.fan_out();
        }
        self.wake();
    }

    /// Starts a new map untangled: each lead's workers fan out from it, each with a share of the
    /// turn for how many are under it, and the biggest teams sit nearest the middle.
    fn fan_out(&mut self) {
        let count = self.bodies.len();
        // On another host than its lead, an agent starts a team of its own there.
        let lead_of: Vec<Option<usize>> = (self.bodies.iter())
            .map(|body| {
                (body.node.lead).filter(|lead| {
                    (self.bodies.get(*lead)).is_some_and(|l| l.node.host == body.node.host)
                })
            })
            .collect();
        let under = |lead: usize| {
            (lead_of.iter().enumerate())
                .filter(move |(_, of)| **of == Some(lead))
                .map(|(at, _)| at)
        };
        let mut next_host = 0.;
        for host in 0..self.hosts {
            let mut teams: Vec<Vec<(usize, Pair)>> = Vec::new();
            for top in 0..count {
                let here = self.bodies.get(top).is_some_and(|b| b.node.host == host);
                if !here || lead_of.get(top) != Some(&None) {
                    continue;
                }
                let mut order = vec![(top, 0usize)];
                let mut seen = 0;
                while let Some(&(at, deep)) = order.get(seen) {
                    seen += 1;
                    order.extend(under(at).map(|worker| (worker, deep + 1)));
                }
                let mut ends = vec![0f32; count];
                for &(at, _) in order.iter().rev() {
                    let below: f32 = under(at).filter_map(|w| ends.get(w)).sum();
                    if let Some(ends) = ends.get_mut(at) {
                        *ends = below.max(1.);
                    }
                }
                let mut turns = vec![(0f32, std::f32::consts::TAU); count];
                let mut team = Vec::new();
                for (at, deep) in order {
                    let (from, share) = turns.get(at).copied().unwrap_or_default();
                    let (turn, out) = (from + share / 2., deep as f32 * RING);
                    team.push((at, (turn.cos() * out, turn.sin() * out)));
                    let each = share / ends.get(at).copied().unwrap_or(1.);
                    let mut from = from;
                    for worker in under(at) {
                        let share = each * ends.get(worker).copied().unwrap_or(1.);
                        if let Some(turn) = turns.get_mut(worker) {
                            *turn = (from, share);
                        }
                        from += share;
                    }
                }
                teams.push(team);
            }
            teams.sort_by_key(|team| std::cmp::Reverse(team.len()));
            let reach = |team: &[(usize, Pair)]| {
                (team.iter()).fold(0f32, |far, (_, (x, y))| far.max(x.hypot(*y))) + RING / 2.
            };
            let first = teams.first().map_or(0., |team| reach(team));
            let mut taken = first * first;
            let mut places: Vec<(usize, Pair)> = Vec::new();
            for (at, team) in teams.iter().enumerate() {
                let turn = at as f32 * GOLDEN;
                let room = reach(team);
                let out = if at == 0 { 0. } else { taken.sqrt() + room };
                taken += if at == 0 { 0. } else { 2. * room * room };
                let middle = (turn.cos() * out, turn.sin() * out);
                places
                    .extend((team.iter()).map(|(at, (x, y))| (*at, (middle.0 + x, middle.1 + y))));
            }
            let half = (places.iter()).fold(0f32, |far, (_, (x, _))| far.max(x.abs())) + RING / 2.;
            next_host += half;
            for (at, (x, y)) in places {
                if let Some(body) = self.bodies.get_mut(at) {
                    body.at = (next_host + x, y / self.wide);
                }
            }
            next_host += half;
        }
    }

    pub fn group(&mut self, by_host: bool) {
        if self.by_host != by_host {
            self.by_host = by_host;
            self.wake();
        }
    }

    pub fn spread(&mut self, wide: f32) {
        let wide = wide.clamp(1., 2.4);
        if (self.wide - wide).abs() > 0.05 {
            self.wide = wide;
            self.wake();
        }
    }

    /// Puts `body` in the person's hand at `to`; everyone it is tied to follows.
    pub fn hold(&mut self, body: usize, to: Pair) {
        self.held = Some(body);
        if let Some(body) = self.bodies.get_mut(body) {
            body.at = to;
            body.speed = (0., 0.);
        }
        self.wake();
    }

    pub fn let_go(&mut self) {
        if self.held.take().is_some() {
            self.wake();
        }
    }

    /// Moves on by the `seconds` since it last moved.
    pub fn advance(&mut self, seconds: f32) {
        self.left_over += seconds.clamp(0., LATEST);
        while self.awake && self.left_over >= STEP {
            self.left_over -= STEP;
            let pace = (-(self.awake_for - FREE).max(0.) * COOLS).exp();
            self.step(pace);
        }
    }

    /// Goes straight to where everything comes to rest.
    pub fn settle(&mut self) {
        let beats = (SETTLE_WORK / self.bodies.len().max(1)).clamp(200, SETTLES_IN);
        let passes = if self.laid_out { 1 } else { 2 };
        for _ in 0..passes {
            for _ in 0..beats {
                if !self.awake {
                    break;
                }
                self.step(1.);
            }
            self.laid_out = true;
            self.wake();
        }
        self.rest();
    }

    fn rest(&mut self) {
        self.awake = false;
        self.left_over = 0.;
        for body in &mut self.bodies {
            body.speed = (0., 0.);
        }
    }

    /// The frame round host `host`'s agents, or none while it has none.
    pub fn frame(&self, host: usize) -> Option<Frame> {
        let mut sides: Option<(f32, f32, f32, f32)> = None;
        for body in self.bodies.iter().filter(|body| body.node.host == host) {
            let ((x, y), (w, h)) = (body.at, body.node.half);
            let (left, top, right, bottom) = sides.unwrap_or((x, y, x, y));
            sides = Some((
                left.min(x - w),
                top.min(y - h),
                right.max(x + w),
                bottom.max(y + h),
            ));
        }
        let (left, top, right, bottom) = sides?;
        Some(Frame {
            middle: ((left + right) / 2., (top + bottom) / 2.),
            half: ((right - left) / 2., (bottom - top) / 2.),
        })
    }

    pub fn framed(&self) -> bool {
        self.by_host && self.hosts > 1
    }

    /// One beat, at a share `pace` of full speed.
    fn step(&mut self, pace: f32) {
        let mut push = std::mem::take(&mut self.push);
        push.clear();
        push.resize(self.bodies.len(), (0., 0.));
        self.push_apart(&mut push);
        self.pull_together(&mut push);
        if self.laid_out {
            self.clear_lines(&mut push);
        }
        let drag = (-DRAG * STEP).exp();
        let mut fastest = 0f32;
        for (at, (body, push)) in self.bodies.iter_mut().zip(&push).enumerate() {
            if self.held == Some(at) {
                continue;
            }
            body.speed.0 = (body.speed.0 + push.0 / body.node.mass * STEP) * drag;
            body.speed.1 = (body.speed.1 + push.1 / body.node.mass * STEP) * drag;
            body.at.0 += body.speed.0 * STEP * pace;
            body.at.1 += body.speed.1 * STEP * pace;
            fastest = fastest.max(body.speed.0.hypot(body.speed.1));
        }
        self.push = push;
        self.awake_for += STEP;
        self.quiet = match fastest * pace < QUIET {
            true => self.quiet + 1,
            false => 0,
        };
        if self.quiet >= QUIET_BEATS {
            self.rest();
        }
    }

    fn push_apart(&self, push: &mut [Pair]) {
        for (a, one) in self.bodies.iter().enumerate() {
            for (b, other) in self.bodies.iter().enumerate().skip(a + 1) {
                let (dx, dy) = (other.at.0 - one.at.0, other.at.1 - one.at.1);
                let far = dx.hypot(dy).max(0.01);
                let hard = REPEL / far.max(NEAREST).powi(2);
                let room = (
                    one.node.half.0 + other.node.half.0,
                    one.node.half.1 + other.node.half.1,
                );
                let touch = touching((dx, dy), room, CONTACT);
                let by = (dx / far * hard + touch.0, dy / far * hard + touch.1);
                nudge(push, a, (-by.0, -by.1));
                nudge(push, b, by);
            }
        }
        if !self.framed() {
            return;
        }
        let frames: Vec<Option<Frame>> = (0..self.hosts).map(|host| self.frame(host)).collect();
        for (a, one) in frames.iter().enumerate() {
            for (b, other) in frames.iter().enumerate().skip(a + 1) {
                let (Some(one), Some(other)) = (one, other) else {
                    continue;
                };
                let apart = (other.middle.0 - one.middle.0, other.middle.1 - one.middle.1);
                let room = (
                    one.half.0 + other.half.0 + FRAME_ROOM.0,
                    one.half.1 + other.half.1 + FRAME_ROOM.1,
                );
                let by = touching(apart, room, FRAMES_APART);
                for (at, body) in self.bodies.iter().enumerate() {
                    if body.node.host == a {
                        nudge(push, at, (-by.0, -by.1));
                    } else if body.node.host == b {
                        nudge(push, at, by);
                    }
                }
            }
        }
    }

    fn pull_together(&self, push: &mut [Pair]) {
        for pull in &self.pulls {
            let (a, b) = pull.ends;
            let (Some(one), Some(other)) = (self.bodies.get(a), self.bodies.get(b)) else {
                continue;
            };
            let (dx, dy) = (other.at.0 - one.at.0, other.at.1 - one.at.1);
            let far = dx.hypot(dy).max(0.01);
            let hard = SPRING * pull.strength * (far - pull.rest) / far;
            nudge(push, a, (dx * hard, dy * hard));
            nudge(push, b, (-dx * hard, -dy * hard));
        }
        for (at, body) in self.bodies.iter().enumerate() {
            let lean = CENTRE * body.node.mass;
            nudge(push, at, (-body.at.0 * lean, -body.at.1 * lean * self.wide));
        }
        if !self.framed() {
            return;
        }
        let mut middles = vec![((0f32, 0f32), 0f32); self.hosts];
        for body in &self.bodies {
            if let Some((sum, count)) = middles.get_mut(body.node.host) {
                sum.0 += body.at.0;
                sum.1 += body.at.1;
                *count += 1.;
            }
        }
        for (at, body) in self.bodies.iter().enumerate() {
            if let Some(((x, y), count)) = middles.get(body.node.host) {
                let to = (x / count - body.at.0, y / count - body.at.1);
                nudge(push, at, (to.0 * GATHER, to.1 * GATHER * self.wide));
            }
        }
    }
}

impl Physics {
    /// Moves agents off the lines they are not part of, so no line runs through a name.
    fn clear_lines(&self, push: &mut [Pair]) {
        for pull in &self.pulls {
            let (a, b) = pull.ends;
            let (Some(one), Some(other)) = (self.bodies.get(a), self.bodies.get(b)) else {
                continue;
            };
            let (dx, dy) = (other.at.0 - one.at.0, other.at.1 - one.at.1);
            let long = dx.hypot(dy).max(1.);
            for (at, body) in self.bodies.iter().enumerate() {
                if at == a || at == b {
                    continue;
                }
                let (x, y) = (body.at.0 - one.at.0, body.at.1 - one.at.1);
                let along = (x * dx + y * dy) / (long * long);
                let off = (x * dy - y * dx) / long;
                // An agent is wider than tall, so a line beside it keeps further off than one above.
                let half = body.node.half;
                let clear = (dy / long * half.0).hypot(dx / long * half.1) + OFF_LINE;
                if !(0. ..=1.).contains(&along) || off.abs() >= clear {
                    continue;
                }
                // Weakest by the ends, so an agent passing one is not caught all at once.
                let hard = ASIDE * (1. - off.abs() / clear) * (4. * along * (1. - along));
                let hard = if off < 0. { -hard } else { hard };
                let by = (dy / long * hard, -dx / long * hard);
                nudge(push, at, by);
                nudge(push, a, (-by.0 * (1. - along), -by.1 * (1. - along)));
                nudge(push, b, (-by.0 * along, -by.1 * along));
            }
        }
    }
}

/// The room kept between two frames, across and down, which the lower one's name sits in.
const FRAME_ROOM: Pair = (56., 84.);

fn nudge(push: &mut [Pair], at: usize, by: Pair) {
    if let Some(push) = push.get_mut(at) {
        push.0 += by.0;
        push.1 += by.1;
    }
}

/// How hard the second of two things `apart` from each other is pushed off the first, when
/// together they need `room` to each side. The room is a box with its corners rounded off, so
/// one slides round the other rather than catching on an edge.
fn touching(apart: Pair, room: Pair, hard: f32) -> Pair {
    let (u, v) = (apart.0 / room.0, apart.1 / room.1);
    let near = (u.powi(4) + v.powi(4)).powf(0.25);
    if near >= 1. {
        return (0., 0.);
    }
    if near < 0.01 {
        return (0., hard / room.1);
    }
    let push = hard * (1. - near) / near.powi(3);
    (push * u.powi(3) / room.0, push * v.powi(3) / room.1)
}
