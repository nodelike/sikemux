//! The Mac app's motion: its curves and timings, so what moves here moves as it does there.
//! Nothing summoned animates in, leaving is front-loaded, and nothing runs past 200 ms.
//! What the Mac stills while macOS asks for less motion is stilled here too; the few it lets
//! move anyway, here as there, say so with `Ease::moves_when_reduced`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::animation::cubic_bezier;
use gpui_kit::base::motion::Interpolate;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, radians, Animation, AnyElement, App, Bounds, Div, Element, ElementId, Global,
    GlobalElementId, Hsla, InspectorElementId, InteractiveElement, IntoElement, LayoutId,
    ParentElement, Pixels, Point, Rgba, SharedString, Styled, Svg, Transformation, Window,
};
use sikemux_view::prefs::Motion;

thread_local! {
    static CLOCK: std::cell::OnceCell<gpui_kit::BackgroundExecutor> = const { std::cell::OnceCell::new() };
}

/// Times all motion by the app's own clock, which a film steps a frame at a time.
pub fn keep_time_by(executor: gpui_kit::BackgroundExecutor) {
    CLOCK.with(|clock| {
        clock.get_or_init(|| executor);
    });
}

/// Now, as everything that moves reads it.
pub fn now() -> Instant {
    CLOCK.with(|clock| {
        clock
            .get()
            .map_or_else(Instant::now, |executor| executor.now())
    })
}

/// The person's Motion choice in Appearance, over macOS's own.
struct Chosen(Motion);

impl Global for Chosen {}

/// Moves the interface as the person chose: as macOS says, less, or not at all.
pub fn set_motion(motion: Motion, cx: &mut App) {
    if cx
        .try_global::<Chosen>()
        .is_some_and(|chosen| chosen.0 == motion)
    {
        return;
    }
    cx.set_global(Chosen(motion));
    crate::ui::grain::follow_reduced_motion(cx);
}

/// Whether the interface moves less than macOS says, or the same.
pub fn chosen(cx: &App) -> Motion {
    cx.try_global::<Chosen>()
        .map_or(Motion::System, |chosen| chosen.0)
}

fn nothing_moves(cx: &App) -> bool {
    chosen(cx) == Motion::Off
}

/// How a value moves to a new target: over how long, on which curve, and whether it moves
/// while macOS asks for less motion.
#[derive(Clone, Copy)]
pub struct Ease {
    pub duration: Duration,
    pub curve: Curve,
    pub moves_when_reduced: bool,
}

#[derive(Clone, Copy)]
pub enum Curve {
    Linear,
    /// A CSS `cubic-bezier(x1, y1, x2, y2)`.
    Bezier(f32, f32, f32, f32),
}

impl Curve {
    /// Most of the movement early, then a long settle.
    pub const OUT: Curve = Curve::Bezier(0.16, 1., 0.3, 1.);
    /// CSS's plain `ease`.
    pub const CSS: Curve = Curve::Bezier(0.25, 0.1, 0.25, 1.);
    /// CSS's `ease-out`.
    pub const CSS_OUT: Curve = Curve::Bezier(0., 0., 0.58, 1.);
}

impl Ease {
    pub const fn new(millis: u64, curve: Curve) -> Self {
        Ease {
            duration: Duration::from_millis(millis),
            curve,
            moves_when_reduced: false,
        }
    }

    pub const fn moves_when_reduced(mut self) -> Self {
        self.moves_when_reduced = true;
        self
    }

    /// Whether this moves now, as macOS and the person's Motion choice allow.
    pub fn moves(self, cx: &App) -> bool {
        !cx.reduce_motion() || (self.moves_when_reduced && !nothing_moves(cx))
    }

    /// Where the curve is a share `t` of the way through.
    pub fn at(self, t: f32) -> f32 {
        match self.curve {
            Curve::Linear => t,
            Curve::Bezier(x1, y1, x2, y2) => cubic_bezier(x1, y1, x2, y2)(t),
        }
    }
}

/// A row's tint and text colour as it is chosen or hovered.
pub const ROW_TINT: Ease = Ease::new(90, Curve::Linear);
/// A control's wash and ink as it is hovered or pressed, as the rails' header actions.
pub const CONTROL_TINT: Ease = Ease::new(90, Curve::CSS);
/// A tab's or pill's tint as it is chosen or hovered.
pub const PILL_TINT: Ease = Ease::new(200, Curve::OUT);
/// A chevron turning as what it folds opens: in a chat or a review, where the Mac turns it
/// even while macOS asks for less motion.
pub const DETAIL_FOLD: Ease = Ease::new(120, Curve::CSS).moves_when_reduced();
/// A file tree's chevron.
pub const TREE_FOLD: Ease = Ease::new(140, Curve::CSS);
/// A switch's thumb sliding to the choice picked, as GUI and TUI in a pane's header.
pub const THUMB_SLIDE: Ease = Ease::new(160, Curve::Bezier(0.3, 0.7, 0.2, 1.));
/// A team in the agents rail, or a section of a list.
pub const LANE_FOLD: Ease = Ease::new(90, Curve::CSS_OUT);

pub const TOOLTIP_IN: Ease = Ease::new(110, Curve::CSS_OUT);

/// A docked rail tucking under the stage or coming out from under it, as a drawer does, and a
/// desk sliding out from the window's edge.
pub const RAIL_DRAWER: SpringPair = SpringPair {
    enter: Spring::new(0.32, 0.),
    exit: Spring::new(0.26, 0.),
};
/// A closed rail brought out over the stage at its edge, and put away again.
pub const PEEK: SpringPair = SpringPair {
    enter: Spring::new(0.25, 0.),
    exit: Spring::new(0.2, 0.),
};
/// What the rails' drawer took before it was a spring; a new chat's welcome still leaves on it.
const DRAWER_EASE: Ease = Ease::new(400, Curve::Bezier(0.25, 1., 0.5, 1.));

/// An agent's mark popping in as its state changes, and the two rings a mark that now needs
/// the person sends out, the second a little after the first.
pub const STATE_POP: Ease = Ease::new(200, Curve::OUT);
pub const NEEDS_YOU: Ease = Ease::new(900, Curve::Linear);
pub const RING: Ease = Ease::new(520, Curve::Bezier(0.2, 0.6, 0.3, 1.));
pub const SECOND_RING: Duration = Duration::from_millis(380);

/// The light that passes over an agent's row when it is named or messaged.
pub const CALLED: Ease = Ease::new(700, Curve::Bezier(0.3, 0., 0.2, 1.));

/// A file's tile lit as it is attached, fading out.
pub const ATTACHED: Ease = Ease::new(700, Curve::CSS_OUT);

/// An animation that plays once as its element first draws, on `ease`. It holds still while
/// macOS asks for less motion, so it is only for what the Mac stills then too.
pub fn entrance(ease: Ease) -> Animation {
    Animation::new(ease.duration).with_easing(move |t| ease.at(t))
}

/// An agent's row arriving in the rail: its slot opens and it fades in, and it slides in a
/// touch longer.
pub const ARRIVE: Ease = Ease::new(170, Curve::OUT);
pub const ARRIVE_SLIDE: Ease = Ease::new(190, Curve::OUT);

/// A run of tool calls opening onto its calls, and folding them away.
pub const FOLD: SpringPair = SpringPair {
    enter: Spring::new(0.25, 0.),
    exit: Spring::new(0.2, 0.),
};

/// A line's words giving way to new ones, as what the agent is doing changes or a running
/// clock settles on how long it took.
pub const TEXT_SWAP: Ease = Ease::new(140, Curve::OUT);

/// A small control coming up over what it floats on, and going again, as the way back to a
/// chat's latest message.
pub const POP_UP: Ease = Ease::new(150, Curve::OUT);
/// A popover turning from a list to one thing in it, and back.
pub const PAGE_TURN: Ease = Ease::new(160, Curve::CSS_OUT);
/// A new chat's welcome leaving once its first message is sent, at the rails' pace: the
/// composer settling to the bottom, the welcome fading and the glow handing over to the pane field.
pub const WELCOME_LEAVES: Ease = DRAWER_EASE;

/// The angle of a fold's chevron, open or shut.
pub fn fold_angle(open: bool) -> f32 {
    if open {
        std::f32::consts::FRAC_PI_2
    } else {
        0.
    }
}

pub fn ease_out() -> impl Fn(f32) -> f32 {
    cubic_bezier(0.16, 1., 0.3, 1.)
}

/// `target` as it is drawn now: when it changes, the drawn value follows it from wherever it
/// was, as a CSS transition does. The first value is drawn as it is.
pub fn follow<T: Interpolate + PartialEq + 'static>(
    id: impl Into<ElementId>,
    target: T,
    ease: Ease,
    window: &mut Window,
    cx: &mut App,
) -> T {
    follow_over(id.into(), target, ease, |_, _| ease.duration, window, cx)
}

/// A share from 0 to 1, such as how far a rail is tucked away, springing to `target`. Turned
/// round part way, it carries on from where it is at the speed it had.
pub fn spring_share(
    id: impl Into<ElementId>,
    target: f32,
    spring: Spring,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    spring_to(id, target, spring, 0.001, window, cx).clamp(0., 1.)
}

/// How far open a fold is drawn, springing open or shut.
pub fn fold_share(id: impl Into<ElementId>, open: bool, window: &mut Window, cx: &mut App) -> f32 {
    spring_share(id, f32::from(u8::from(open)), FOLD.toward(open), window, cx)
}

/// A fold drawn by something else on its way: at once as open as it is, so `fold_share` under
/// the same `id` starts from there.
pub fn fold_rest(id: impl Into<ElementId>, open: bool, window: &mut Window, cx: &mut App) -> f32 {
    let target = f32::from(u8::from(open));
    let state = window.use_keyed_state(id.into(), cx, |_, _| Sprung::rest(target));
    if state.read(cx).target != target {
        state.update(cx, |sprung, _| *sprung = Sprung::rest(target));
    }
    target
}

/// `target` as it is drawn now, springing to it from wherever it was and at whatever speed;
/// it rests once it is within `within` of it.
pub fn spring_to(
    id: impl Into<ElementId>,
    target: f32,
    spring: Spring,
    within: f32,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let now = now();
    let state = window.use_keyed_state(id.into(), cx, |_, _| Sprung::rest(target));
    if state.read(cx).target != target {
        let moves = spring.moves(cx);
        state.update(cx, |sprung, _| match moves {
            true => sprung.aim(target, spring, now),
            false => *sprung = Sprung::rest(target),
        });
    }
    let sprung = *state.read(cx);
    if sprung.settled(now, within) {
        return sprung.target;
    }
    window.request_animation_frame();
    sprung.at(now).0
}

/// A spring set as SwiftUI sets one: how long it takes to swing, in seconds, and how far it
/// bounces past where it goes, from 0 for none to below 1. Its sum has a closed form, so a
/// value springing can be read at any moment and turned round without losing its speed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub duration: f32,
    pub bounce: f32,
}

/// The spring a thing takes coming in, and the quicker one it leaves on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringPair {
    pub enter: Spring,
    pub exit: Spring,
}

impl SpringPair {
    pub fn toward(self, entering: bool) -> Spring {
        if entering {
            self.enter
        } else {
            self.exit
        }
    }
}

impl Spring {
    pub const fn new(duration: f32, bounce: f32) -> Self {
        assert!(duration > 0.);
        assert!(bounce >= 0. && bounce < 1.);
        Spring { duration, bounce }
    }

    /// Whether it moves now: never while macOS asks for less motion.
    pub fn moves(self, cx: &App) -> bool {
        !cx.reduce_motion()
    }

    /// How far from its target a value is after `t` seconds, and how fast it moves then,
    /// from `away` and `speed` at the start.
    pub fn sample(self, away: f32, speed: f32, t: f32) -> (f32, f32) {
        let omega = std::f32::consts::TAU / self.duration;
        let zeta = 1. - self.bounce;
        let decay = (-zeta * omega * t).exp();
        if zeta < 1. {
            let damped = omega * (1. - zeta * zeta).sqrt();
            let (sin, cos) = (damped * t).sin_cos();
            let x = decay * (away * cos + (speed + zeta * omega * away) / damped * sin);
            let v = decay
                * (speed * cos - (omega * omega * away + zeta * omega * speed) / damped * sin);
            (x, v)
        } else {
            let lead = speed + omega * away;
            (
                (away + lead * t) * decay,
                (speed - omega * lead * t) * decay,
            )
        }
    }
}

/// A value springing to its target: where it was and how fast it moved when last aimed.
#[derive(Clone, Copy, Debug)]
pub struct Sprung {
    pub target: f32,
    away: f32,
    speed: f32,
    since: Instant,
    spring: Spring,
}

impl Sprung {
    pub fn rest(at: f32) -> Self {
        Sprung {
            target: at,
            away: 0.,
            speed: 0.,
            since: now(),
            spring: RAIL_DRAWER.enter,
        }
    }

    /// The value and its speed at `now`.
    pub fn at(&self, now: Instant) -> (f32, f32) {
        let t = now.saturating_duration_since(self.since).as_secs_f32();
        let (away, speed) = self.spring.sample(self.away, self.speed, t);
        (self.target + away, speed)
    }

    /// Sends it to `target` on `spring` from where it is now, keeping its speed.
    pub fn aim(&mut self, target: f32, spring: Spring, now: Instant) {
        let (value, speed) = self.at(now);
        *self = Sprung {
            target,
            away: value - target,
            speed,
            since: now,
            spring,
        };
    }

    /// Moves it `by` at `now`, keeping its target and its speed.
    pub fn nudge(&mut self, by: f32, now: Instant) {
        let (value, speed) = self.at(now);
        *self = Sprung {
            away: value + by - self.target,
            speed,
            since: now,
            ..*self
        };
    }

    /// Whether it is within `within` of its target and all but still.
    pub fn settled(&self, now: Instant, within: f32) -> bool {
        let (value, speed) = self.at(now);
        (value - self.target).abs() < within && speed.abs() < within * 10.
    }

    /// How long from `since` until it settles within `within`.
    pub fn settles_in(&self, within: f32) -> Duration {
        let step = Duration::from_millis(4);
        let mut after = Duration::ZERO;
        while after < Duration::from_secs(3) && !self.settled(self.since + after, within) {
            after += step;
        }
        after
    }
}

fn follow_over<T: Interpolate + PartialEq + 'static>(
    id: ElementId,
    target: T,
    ease: Ease,
    over: impl Fn(&T, &T) -> Duration,
    window: &mut Window,
    cx: &mut App,
) -> T {
    let now = now();
    let state = window.use_keyed_state(id, cx, |_, _| Following {
        from: target.clone(),
        to: target.clone(),
        since: now,
        over: Duration::ZERO,
    });
    if state.read(cx).to != target {
        let still = !ease.moves(cx);
        let shown = state.read(cx).at(now, ease);
        let from = if still { target.clone() } else { shown };
        let over = over(&from, &target);
        state.update(cx, |following, _| {
            *following = Following {
                from,
                to: target.clone(),
                since: now,
                over,
            }
        });
    }
    let following = state.read(cx);
    if following.from != following.to && now - following.since < following.over {
        window.request_animation_frame();
    }
    following.at(now, ease)
}

/// The colour `channel` of the element `id` draws now, fading to `target`.
pub fn fade(
    id: &ElementId,
    channel: &'static str,
    target: Hsla,
    ease: Ease,
    window: &mut Window,
    cx: &mut App,
) -> Hsla {
    let id = ElementId::NamedChild(Arc::new(id.clone()), channel.into());
    follow(id, Paint(target.into()), ease, window, cx).0.into()
}

/// What `build` makes of `target` as it is drawn now, following it as `follow` does; for
/// drawing that has no window to hand.
pub fn animated<T: Interpolate + PartialEq + 'static>(
    id: impl Into<ElementId>,
    target: T,
    ease: Ease,
    build: impl FnOnce(T) -> AnyElement + 'static,
) -> Animated<T> {
    Animated {
        id: id.into(),
        target: Some(target),
        ease,
        build: Some(Box::new(build)),
    }
}

/// `icon` turned by `angle`, turning to a new angle as `ease` says, as a fold's chevron does.
pub fn turn(key: impl Into<SharedString>, angle: f32, ease: Ease, icon: Svg) -> Animated<f32> {
    animated(ElementId::Name(key.into()), angle, ease, move |angle| {
        icon.with_transformation(Transformation::rotate(radians(angle)))
            .into_any_element()
    })
}

pub struct Animated<T> {
    id: ElementId,
    target: Option<T>,
    ease: Ease,
    build: Option<Box<dyn FnOnce(T) -> AnyElement>>,
}

impl<T: Interpolate + PartialEq + 'static> IntoElement for Animated<T> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl<T: Interpolate + PartialEq + 'static> Element for Animated<T> {
    type RequestLayoutState = AnyElement;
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
    ) -> (LayoutId, AnyElement) {
        #[expect(
            clippy::unreachable,
            reason = "an animated element is laid out once a frame"
        )]
        let (Some(target), Some(build)) = (self.target.take(), self.build.take()) else {
            unreachable!("an animated element is laid out once");
        };
        let value = follow(self.id.clone(), target, self.ease, window, cx);
        let mut element = build(value);
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// What `build` makes of how far it is through playing once since `key` last changed: from
/// 0 to 1 over `ease`, and 1 when `key` was as it is when the element first drew.
pub fn replay<K: PartialEq + Clone + 'static>(
    id: impl Into<ElementId>,
    key: K,
    ease: Ease,
    build: impl FnOnce(f32) -> AnyElement + 'static,
) -> Replay<K> {
    Replay {
        id: id.into(),
        key: Some(key),
        ease,
        build: Some(Box::new(build)),
    }
}

pub struct Replay<K> {
    id: ElementId,
    key: Option<K>,
    ease: Ease,
    build: Option<Box<dyn FnOnce(f32) -> AnyElement>>,
}

impl<K: PartialEq + Clone + 'static> IntoElement for Replay<K> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl<K: PartialEq + Clone + 'static> Element for Replay<K> {
    type RequestLayoutState = AnyElement;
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
    ) -> (LayoutId, AnyElement) {
        #[expect(
            clippy::unreachable,
            reason = "a replaying element is laid out once a frame"
        )]
        let (Some(key), Some(build)) = (self.key.take(), self.build.take()) else {
            unreachable!("a replaying element is laid out once");
        };
        let ease = self.ease;
        let kept = key.clone();
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| (kept, None::<Instant>));
        if state.read(cx).0 != key {
            let moves = ease.moves(cx);
            let since = moves.then(now);
            state.update(cx, |state, _| *state = (key, since));
        }
        let through = state.read(cx).1.map_or(1., |since| {
            (now().saturating_duration_since(since).as_secs_f32() / ease.duration.as_secs_f32())
                .min(1.)
        });
        if through < 1. {
            window.request_animation_frame();
        }
        let mut element = build(through);
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// `body` folded `shown` of the way open, from 0 shut to 1 at its own height; it fades as it
/// folds. Its height is the one it last drew at, so it must be drawn while it folds.
pub fn folded(
    id: impl Into<ElementId>,
    shown: f32,
    body: impl IntoElement,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    fold_along(id.into(), Along::Down, shown, false, body, window, cx)
}

/// `body` folded as `folded` does, but drawn whole until its height is known, for what was
/// already showing when it starts to fold away.
pub fn folding_away(
    id: impl Into<ElementId>,
    shown: f32,
    body: impl IntoElement,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    fold_along(id.into(), Along::Down, shown, true, body, window, cx)
}

/// Which way a slot opens and closes: in height, as a list's row, or in width, as a tab.
#[derive(Clone, Copy)]
pub enum Along {
    Down,
    Across,
}

/// `body` in a slot `shown` of its own size along `along`, faded as much. Before its size is
/// known it draws whole when `whole_first`, else shut.
fn fold_along(
    id: ElementId,
    along: Along,
    shown: f32,
    whole_first: bool,
    body: impl IntoElement,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let measured = window
        .use_keyed_state(id, cx, |_, _| Rc::new(Cell::new(0.)))
        .read(cx)
        .clone();
    let size = measured.get();
    let open = shown >= 1. || (whole_first && size == 0.);
    let slot = div().flex().opacity(shown);
    let slot = match along {
        Along::Down => slot
            .flex_col()
            .min_w_0()
            .w_full()
            .min_h_0()
            .when(!open, |slot| slot.overflow_hidden().h(px(size * shown))),
        Along::Across => slot
            .overflow_hidden()
            .when(!open, |slot| slot.w(px(size * shown)).min_w_0()),
    };
    let body = match along {
        Along::Down => div().flex_none().min_w_0().w_full().child(body),
        Along::Across => div().flex_none().child(body),
    };
    slot.child(body)
        .on_children_prepainted(move |bounds, _, _| {
            if let Some(body) = bounds.first() {
                measured.set(match along {
                    Along::Down => body.size.height.into(),
                    Along::Across => body.size.width.into(),
                });
            }
        })
        .into_any_element()
}

/// How an item comes into a list: its slot opens on `grow`, and it slides in from `slide`
/// points to the left on its own ease.
#[derive(Clone, Copy)]
pub struct Arrival {
    pub along: Along,
    pub grow: Ease,
    pub slide: Option<(Ease, f32)>,
}

/// How an item leaves a list: what it shows fades on `fade`, sliding `slide` points left,
/// while its slot closes on `close`.
#[derive(Clone, Copy)]
pub struct Departure {
    pub along: Along,
    pub fade: Ease,
    pub slide: f32,
    pub close: Ease,
}

/// An agent's row coming into the rail, and leaving it: content gone in 50 ms, the slot
/// closing front-loaded, so the row answers the click at once. A tool call joining a chat
/// comes in the same way.
pub const ROW_ARRIVAL: Arrival = Arrival {
    along: Along::Down,
    grow: ARRIVE,
    slide: Some((ARRIVE_SLIDE, 6.)),
};
pub const ROW_DEPARTURE: Departure = Departure {
    along: Along::Down,
    fade: Ease::new(50, Curve::Linear),
    slide: 6.,
    close: Ease::new(120, Curve::Bezier(0.25, 0.8, 0.25, 1.)),
};
/// A card the agent waits on coming up over the composer, and leaving once answered.
pub const CARD_ARRIVAL: Arrival = Arrival {
    along: Along::Down,
    grow: Ease::new(180, Curve::OUT),
    slide: None,
};
pub const CARD_DEPARTURE: Departure = Departure {
    along: Along::Down,
    fade: Ease::new(90, Curve::Linear),
    slide: 0.,
    close: Ease::new(140, Curve::Bezier(0.25, 0.8, 0.25, 1.)),
};
/// A tab opening in its strip by widening, and closing by narrowing away.
pub const TAB_ARRIVAL: Arrival = Arrival {
    along: Along::Across,
    grow: Ease::new(160, Curve::OUT),
    slide: None,
};
pub const TAB_DEPARTURE: Departure = Departure {
    along: Along::Across,
    fade: Ease::new(50, Curve::Linear),
    slide: 0.,
    close: Ease::new(120, Curve::Bezier(0.25, 0.8, 0.25, 1.)),
};

impl Arrival {
    pub fn lasts(&self) -> Duration {
        self.grow
            .duration
            .max(self.slide.map_or(Duration::ZERO, |(ease, _)| ease.duration))
    }
}

/// An item that has just come into a list, as `arrival` says. It plays once, from when it
/// first draws.
pub fn arriving(
    id: impl Into<ElementId>,
    arrival: Arrival,
    body: impl IntoElement + 'static,
) -> WithWindow {
    let id: ElementId = id.into();
    with_window(move |window, cx| {
        let born = *window
            .use_keyed_state(id.clone(), cx, |_, _| now())
            .read(cx);
        let age = now().saturating_duration_since(born);
        if cx.reduce_motion() || age >= arrival.lasts() {
            return body.into_any_element();
        }
        window.request_animation_frame();
        let share = |ease: Ease| ease.at((age.as_secs_f32() / ease.duration.as_secs_f32()).min(1.));
        let body = match arrival.slide {
            Some((ease, from)) => div()
                .relative()
                .left(px(-from * (1. - share(ease))))
                .child(body)
                .into_any_element(),
            None => body.into_any_element(),
        };
        let slot = ElementId::NamedChild(Arc::new(id), "slot".into());
        fold_along(
            slot,
            arrival.along,
            share(arrival.grow),
            false,
            body,
            window,
            cx,
        )
    })
}

/// An item that left its list at `since`, drawn on its way out as `departure` says; nothing
/// once it has gone.
pub fn departing(
    id: impl Into<ElementId>,
    since: Instant,
    departure: Departure,
    body: impl IntoElement + 'static,
) -> WithWindow {
    let id: ElementId = id.into();
    with_window(move |window, cx| {
        let age = now().saturating_duration_since(since).as_secs_f32();
        let through = |ease: Ease| ease.at((age / ease.duration.as_secs_f32()).min(1.));
        if cx.reduce_motion() || through(departure.close) >= 1. {
            return div().into_any_element();
        }
        window.request_animation_frame();
        let faded = through(departure.fade);
        let body = div()
            .relative()
            .left(px(-departure.slide * faded))
            .opacity(1. - faded)
            .child(body);
        let left = 1. - through(departure.close);
        let slot = div().occlude().child(fold_along(
            id,
            departure.along,
            left,
            true,
            body,
            window,
            cx,
        ));
        slot.into_any_element()
    })
}

/// A selection gliding from the item it was on to the one it is on now, as tabs and the rail's
/// agent rows do on the Mac: the list draws a copy of the chosen surface moving between the
/// two, under its items, while the chosen item hides its own until the copy lands. Chosen again
/// mid-glide, the copy turns from where it is without stopping.
#[derive(Default)]
pub struct GlideTrack {
    /// Where the list's container and each item were drawn last, in the window.
    origin: Rc<Cell<Point<Pixels>>>,
    drawn: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    ids: Vec<String>,
    chosen: Option<String>,
    glide: Option<[Sprung; 4]>,
}

/// A tab's or an agent row's selection moving to another.
pub const GLIDE: Spring = Spring::new(0.25, 0.);

/// How near in points a gliding copy comes before it lands.
const LANDS_WITHIN: f32 = 0.5;

fn edges(bounds: Bounds<Pixels>) -> [f32; 4] {
    [
        bounds.origin.x.into(),
        bounds.origin.y.into(),
        bounds.size.width.into(),
        bounds.size.height.into(),
    ]
}

impl GlideTrack {
    /// Takes the chosen item, and answers whether it hides its own surface while the copy
    /// glides onto it from where the last one was drawn.
    pub fn choose(&mut self, chosen: Option<String>, reduced: bool) -> bool {
        let now = now();
        if chosen != self.chosen && !reduced {
            let drawn = self.drawn.borrow();
            let at = |id: &Option<String>| {
                let ix = self.ids.iter().position(|each| Some(each) == id.as_ref())?;
                drawn.get(ix).copied()
            };
            let start = self
                .glide
                .or_else(|| at(&self.chosen).map(|from| edges(from).map(Sprung::rest)));
            self.glide = start.zip(at(&chosen)).map(|(mut springs, to)| {
                for (sprung, edge) in springs.iter_mut().zip(edges(to)) {
                    sprung.aim(edge, GLIDE, now);
                }
                springs
            });
        }
        if self.glide.is_some_and(|springs| {
            springs
                .iter()
                .all(|sprung| sprung.settled(now, LANDS_WITHIN))
        }) {
            self.glide = None;
        }
        self.chosen = chosen;
        self.glide.is_some()
    }

    /// Where the item `id` was drawn last, in the window; read it before `set_order` takes this
    /// frame's order.
    pub fn drawn_at(&self, id: &str) -> Option<Bounds<Pixels>> {
        let ix = self.ids.iter().position(|each| each == id)?;
        self.drawn.borrow().get(ix).copied()
    }

    /// Takes the list's items in the order they are drawn, after `choose`.
    pub fn set_order(&mut self, ids: Vec<String>) {
        self.ids = ids;
    }

    /// The gliding copy, drawn with `surface`, to put first in the list's container; none
    /// while nothing glides.
    pub fn copy(&self, surface: impl FnOnce(Div) -> Div + 'static) -> Option<AnyElement> {
        let springs = self.glide?;
        let origin = self.origin.get();
        Some(
            with_window(move |window, _| {
                window.request_animation_frame();
                let now = now();
                let [x, y, w, h] = springs.map(|sprung| px(sprung.at(now).0));
                surface(
                    div()
                        .absolute()
                        .left(x - origin.x)
                        .top(y - origin.y)
                        .w(w)
                        .h(h),
                )
                .into_any_element()
            })
            .into_any_element(),
        )
    }
    /// Keeps where the list's container was drawn: give it to the `on_children_prepainted` of
    /// the element holding the container, with the container its first child.
    pub fn keep_origin(&self) -> impl Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static {
        let origin = self.origin.clone();
        move |bounds, _, _| {
            if let Some(container) = bounds.first() {
                origin.set(container.origin);
            }
        }
    }

    /// Keeps where each item was drawn: give it to the container's `on_children_prepainted`,
    /// with `skip` children before the items, such as the gliding copy.
    pub fn keep_items(
        &self,
        skip: usize,
    ) -> impl Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static {
        let drawn = self.drawn.clone();
        move |bounds, _, _| *drawn.borrow_mut() = bounds.into_iter().skip(skip).collect()
    }
}

/// What a list drew last and in which view of it: the items that have just come into it, and
/// copies of those that have just left it, with where they were, to draw on their way out.
pub struct ListMemory<T> {
    view: String,
    shown: Vec<(String, T)>,
    arrived: Vec<(String, Instant)>,
    left: Vec<Left<T>>,
}

/// An item that left a list: where it was, what it was, and when.
pub struct Left<T> {
    pub at: usize,
    pub id: String,
    pub item: T,
    pub since: Instant,
}

impl<T> Default for ListMemory<T> {
    fn default() -> Self {
        ListMemory {
            view: String::new(),
            shown: Vec::new(),
            arrived: Vec::new(),
            left: Vec::new(),
        }
    }
}

impl<T: Clone> ListMemory<T> {
    /// Takes the list `shown` in `view`, and answers which items have just arrived and which
    /// have just left, over `lasting`. A view drawn first, another view, or one that changed
    /// more than `most` items at once is a different list, which just shows.
    pub fn update(
        &mut self,
        view: String,
        shown: Vec<(String, T)>,
        most: usize,
        lasting: Duration,
    ) -> (Vec<String>, &[Left<T>]) {
        self.arrived
            .retain(|(_, at)| now().saturating_duration_since(*at) < lasting);
        self.left
            .retain(|left| now().saturating_duration_since(left.since) < lasting);
        let was: std::collections::HashSet<&str> =
            self.shown.iter().map(|(id, _)| id.as_str()).collect();
        let now: std::collections::HashSet<&str> =
            shown.iter().map(|(id, _)| id.as_str()).collect();
        let added = now.difference(&was).count();
        let removed = was.difference(&now).count();
        let kept = now.intersection(&was).count();
        let same =
            view == self.view && added <= most && removed <= most && (kept > 0 || was.is_empty());
        if same {
            let at = self::now();
            let fresh: Vec<String> = now.difference(&was).map(|id| (*id).to_owned()).collect();
            self.arrived.extend(fresh.into_iter().map(|id| (id, at)));
            for (ix, (id, item)) in self.shown.iter().enumerate() {
                if !now.contains(id.as_str()) {
                    self.left.push(Left {
                        at: ix,
                        id: id.clone(),
                        item: item.clone(),
                        since: at,
                    });
                }
            }
        } else {
            self.arrived.clear();
            self.left.clear();
        }
        self.view = view;
        self.shown = shown;
        let arrived = self.arrived.iter().map(|(id, _)| id.clone()).collect();
        (arrived, &self.left)
    }
}

/// What `build` draws, given the window to draw it in; for drawing that has none to hand.
pub fn with_window(
    build: impl FnOnce(&mut Window, &mut App) -> AnyElement + 'static,
) -> WithWindow {
    WithWindow {
        build: Some(Box::new(build)),
    }
}

/// What draws an element once it has the window.
type Build = Box<dyn FnOnce(&mut Window, &mut App) -> AnyElement>;

pub struct WithWindow {
    build: Option<Build>,
}

impl IntoElement for WithWindow {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for WithWindow {
    type RequestLayoutState = AnyElement;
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
    ) -> (LayoutId, AnyElement) {
        #[expect(clippy::expect_used, reason = "the element is laid out once a frame")]
        let build = self.build.take().expect("drawn once a frame");
        let mut element = build(window, cx);
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// Whether the pointer was over the element `id` when it last moved, and what keeps that
/// up to date, to give the element's `on_hover`.
pub fn hovered(
    id: &ElementId,
    window: &mut Window,
    cx: &mut App,
) -> (bool, impl Fn(&bool, &mut Window, &mut App) + 'static) {
    let id = ElementId::NamedChild(Arc::new(id.clone()), "hovered".into());
    let state = window.use_keyed_state(id, cx, |_, _| false);
    let over = *state.read(cx);
    let keep = move |inside: &bool, _: &mut Window, cx: &mut App| {
        state.update(cx, |over, cx| {
            if *over != *inside {
                *over = *inside;
                cx.notify();
            }
        })
    };
    (over, keep)
}

struct Following<T> {
    from: T,
    to: T,
    since: Instant,
    over: Duration,
}

impl<T: Interpolate> Following<T> {
    fn at(&self, now: Instant, ease: Ease) -> T {
        let t = match self.over.is_zero() {
            true => 1.,
            false => ((now - self.since).as_secs_f32() / self.over.as_secs_f32()).min(1.),
        };
        self.from.interpolate(&self.to, ease.at(t))
    }
}

/// `to` blended over `from` by `share`, as a transition between them blends.
pub fn blend(from: Hsla, to: Hsla, share: f32) -> Hsla {
    Paint(from.into())
        .interpolate(&Paint(to.into()), share)
        .0
        .into()
}

/// A colour blended as CSS blends one in a transition: in sRGB, weighted by its alpha, so a
/// tint fading in from clear keeps its hue.
#[derive(Clone, PartialEq)]
struct Paint(Rgba);

impl Interpolate for Paint {
    fn interpolate(&self, target: &Self, progress: f32) -> Self {
        let (from, to) = (self.0, target.0);
        let a = from.a + (to.a - from.a) * progress;
        let channel = |x: f32, y: f32| match a {
            0. => 0.,
            _ => (x * from.a + (y * to.a - x * from.a) * progress) / a,
        };
        Paint(Rgba {
            r: channel(from.r, to.r),
            g: channel(from.g, to.g),
            b: channel(from.b, to.b),
            a,
        })
    }
}
