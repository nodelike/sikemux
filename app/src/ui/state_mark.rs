//! How an agent stands, as the mark beside its name: nine cells twinkling while it works, a ring
//! filling while it waits, a dot once it has something for the person or failed, a hollow ring
//! once it stopped short. A change of state is said once, as on the Mac:
//! the new mark pops in, and one that now needs the person sends two rings out. A mark drawn
//! first in a state just shows it, so a list drawing itself again replays nothing.

use gpui::{
    canvas, div, fill, point, px, size, AnyElement, App, Bounds, Context, Div, ElementId, Hsla,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window,
};
use sikemux_view::turn::{TurnPhase, TurnState};
use sikemux_wire::protocol::AgentStatus;

use super::clock::{self, Slot};
use super::mark_box;
use crate::icons::Icon;
use crate::motion::{self, Curve};
use crate::theme::Tokens;
use crate::turn_line::{self, Mark};

/// Each cell's own beat and where in it the cell starts, in seconds, as the Mac staggers them.
const BEATS: [(f32, f32); 9] = [
    (0.9, 0.),
    (1.24, 0.52),
    (1.58, 1.04),
    (1.07, 0.39),
    (1.41, 0.91),
    (0.9, 0.26),
    (1.24, 0.78),
    (1.58, 0.13),
    (1.07, 0.65),
];
/// The share of a beat a cell takes to brighten; it dims over the rest.
const BRIGHTEN: f32 = 0.4;
const DIMMEST: f32 = 0.2;

/// `agent`'s mark for `status`, or none while it sits idle.
pub fn status_mark(agent: &str, status: AgentStatus, cx: &App) -> Option<AnyElement> {
    let mark = match status {
        AgentStatus::Working => Mark::Working,
        AgentStatus::Blocked => Mark::NeedsYou,
        AgentStatus::Done => Mark::Done,
        _ => return None,
    };
    Some(mark_of(agent, mark, cx))
}

/// What a row shows in place of its status mark while a page behind it makes sound, in the
/// same 16pt box so rows stay lined up.
pub fn speaker_mark(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    let t = Tokens::get(cx);
    let tip = t!("Playing audio, click to go to it");
    mark_box(16., super::icon(Icon::Volume, 12.).text_color(t.accent))
        .id(id)
        .rounded(crate::theme::radius_1())
        .hover(|mark| mark.bg(t.surface_hover))
        .tooltip(super::tooltip(tip))
}

/// An agent's row mark for how its turn stands; none before the agent's first turn, or once its
/// finished turn was seen. A ring draws itself again each second on its own while its wait runs.
pub fn turn_mark(agent: &str, turn: Option<&TurnState>) -> Option<AnyElement> {
    let turn = turn
        .filter(|turn| !turn.seen && turn_line::mark(turn, 0).is_some())?
        .clone();
    Some(
        Slot::new(
            SharedString::from(format!("turn-mark:{agent}")),
            TurnMark {
                agent: agent.to_owned(),
                turn,
            },
        )
        .into_any_element(),
    )
}

struct TurnMark {
    agent: String,
    turn: TurnState,
}

impl Render for TurnMark {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.turn.state == TurnPhase::Waiting {
            clock::second(window, cx);
        }
        match turn_line::mark(&self.turn, super::time::now_ms()) {
            Some(mark) => mark_of(&self.agent, mark, cx),
            None => div().into_any_element(),
        }
    }
}

/// `agent`'s mark for `mark`, in a 16pt box. A new state pops in, and one that now needs the
/// person sends two rings out.
pub fn mark_of(agent: &str, mark: Mark, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let tint = match mark {
        Mark::Working => t.live,
        Mark::NeedsYou => t.warn,
        Mark::Done => t.accent,
        Mark::Failed => t.danger,
        Mark::Timer => t.cmd,
        Mark::Waiting { .. } => t.text_secondary,
        Mark::Stopped => t.text_secondary,
    };
    let (track, kind) = (t.border, kind_of(mark));
    let twinkle = format!("twinkle:{agent}");
    let rings = (mark == Mark::NeedsYou).then(|| {
        motion::replay(
            format!("needs-you:{agent}"),
            kind,
            motion::NEEDS_YOU,
            move |through| needs_you(through, tint),
        )
    });
    let drawn = motion::replay(
        format!("state:{agent}"),
        kind,
        motion::STATE_POP,
        move |popped| {
            let scale = pop_scale(popped);
            let shown = match mark {
                Mark::Working => Slot::new(twinkle, Twinkle { tint, scale }).into_any_element(),
                Mark::Waiting { through } => super::ring(
                    Some((f64::from(through) * 100., tint)),
                    11. * scale,
                    1.6,
                    track,
                )
                .into_any_element(),
                Mark::Timer => super::icon(crate::icons::Icon::Timer, 11. * scale)
                    .text_color(tint)
                    .into_any_element(),
                Mark::Stopped => div()
                    .size(px(7. * scale))
                    .rounded_full()
                    .border(px(1.5))
                    .border_color(tint)
                    .into_any_element(),
                Mark::NeedsYou | Mark::Done | Mark::Failed => div()
                    .size(px(7. * scale))
                    .rounded_full()
                    .bg(tint)
                    .into_any_element(),
            };
            div()
                .opacity((popped / 0.6).min(1.))
                .child(shown)
                .into_any_element()
        },
    );
    mark_box(16., drawn)
        .relative()
        .children(rings)
        .into_any_element()
}

/// Which mark it is, apart from how far a ring has filled, so a ring filling never pops.
fn kind_of(mark: Mark) -> u8 {
    match mark {
        Mark::Working => 0,
        Mark::Waiting { .. } => 1,
        Mark::Timer => 2,
        Mark::NeedsYou => 3,
        Mark::Done => 4,
        Mark::Failed => 5,
        Mark::Stopped => 6,
    }
}

/// How large a popping mark is: from 0.4 up past its size by the time it is 60% in, then back.
fn pop_scale(popped: f32) -> f32 {
    match popped {
        p if p < 0.6 => 0.4 + (1.18 - 0.4) * (p / 0.6),
        p => 1.18 - 0.18 * ((p - 0.6) / 0.4),
    }
}

/// The two rings leaving a mark that now needs the person, `through` of the way through both.
fn needs_you(through: f32, tint: Hsla) -> AnyElement {
    let total = motion::NEEDS_YOU.duration.as_secs_f32();
    let ring_time = motion::RING.duration.as_secs_f32();
    let elapsed = through * total;
    let rings = [0., motion::SECOND_RING.as_secs_f32()].map(|delay| {
        let local = ((elapsed - delay) / ring_time).clamp(0., 1.);
        let grown = motion::RING.at(local);
        let size = 12. * (0.6 + 1.8 * grown);
        (local > 0. && local < 1.).then(|| {
            div()
                .absolute()
                .top(px(8. - size / 2.))
                .left(px(8. - size / 2.))
                .size(px(size))
                .rounded_full()
                .border(px(1.5))
                .border_color(tint)
                .opacity(0.9 * (1. - grown))
        })
    });
    div()
        .absolute()
        .inset_0()
        .children(rings.into_iter().flatten())
        .into_any_element()
}

/// Nine cells of the working matrix twinkling on staggered beats; honors reduced motion
/// and sleeps at 0 Hz when unmounted.
pub fn twinkle(key: impl Into<ElementId>, tint: Hsla, scale: f32) -> AnyElement {
    Slot::new(key, Twinkle { tint, scale }).into_any_element()
}

/// The nine cells of a working mark, each brightening and dimming on its own beat.
struct Twinkle {
    tint: Hsla,
    scale: f32,
}

impl Render for Twinkle {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let moving = !cx.reduce_motion() && clock::tick(window, cx);
        let now = clock::seconds();
        let ease = motion::Ease::new(0, Curve::Bezier(0.42, 0., 0.58, 1.));
        let (tint, scale) = (self.tint, self.scale);
        let lit = BEATS.map(|(beat, ahead)| match moving {
            false => 1.,
            true => {
                let phase = ((now + ahead) / beat).fract();
                let rise = match phase < BRIGHTEN {
                    true => ease.at(phase / BRIGHTEN),
                    false => 1. - ease.at((phase - BRIGHTEN) / (1. - BRIGHTEN)),
                };
                DIMMEST + (1. - DIMMEST) * rise
            }
        });
        if window.scale_factor() <= 1. {
            return whole_pixel_cells(tint, scale, lit).into_any_element();
        }
        div()
            .w(px(13.5 * scale))
            .flex()
            .flex_wrap()
            .gap(px(1.5 * scale))
            .children(lit.map(|lit| {
                div()
                    .size(px(3.5 * scale))
                    .rounded(px(0.75 * scale))
                    .bg(tint)
                    .opacity(lit)
            }))
            .into_any_element()
    }
}

/// The nine cells on a screen with one pixel to a point, where a 3.5pt cell would be cut to a
/// 3px square 1px from the next. Each is 4px with a fainter edge instead, which reads as 3.5.
fn whole_pixel_cells(tint: Hsla, scale: f32, lit: [f32; 9]) -> impl IntoElement {
    const EDGE: f32 = 0.75;
    let step = (5. * scale).round();
    let side = step - 1.;
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            for (at, lit) in lit.into_iter().enumerate() {
                let (column, row) = ((at % 3) as f32, (at / 3) as f32);
                let cell = Bounds::new(
                    bounds.origin + point(px(column * step), px(row * step)),
                    size(px(side), px(side)),
                );
                let edge = EDGE * lit;
                // Over the edge's ink, just enough more to bring the middle up to `lit`.
                let middle = (lit - edge) / (1. - edge);
                window.paint_quad(fill(cell, tint.opacity(edge)).corner_radii(px(side / 2.)));
                window.paint_quad(fill(cell.inset(px(1.)), tint.opacity(middle)));
            }
        },
    )
    .size(px(step * 3. - 1.))
    .flex_none()
}
