//! The line that heads the work of a turn still running: what the agent is doing and for how
//! long, in the place and the shape of the line that work folds behind once the turn ends.
//! Each second the app's clock draws this line again in place, leaving the chat around it as
//! it was.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, Context, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Task, Window,
};

use super::rows::{fold_line, line_ruled, line_slot, LINE_SLOT};
use super::status::{Doing, Said};
use super::Looks;
use crate::motion;
use crate::theme::{Tokens, SPACE_2, TEXT_XS};
use crate::ui::{self, Clicks};

/// The work a running turn folds away in `Quiet`.
#[derive(Clone, PartialEq)]
pub(super) struct Live {
    /// The first of its rows, which the line heads.
    pub from: String,
    /// When the agent began it.
    pub began: Option<u64>,
    /// A line of its latest thought, while no reply is being written yet.
    pub peek: Option<SharedString>,
}

/// How long each thought stays before the next takes its place.
const READ_FOR: Duration = Duration::from_millis(900);

/// The line of the agent's latest thought, and the one it is taking the place of.
#[derive(Default)]
struct Thought {
    shown: Option<(SharedString, Instant)>,
    /// The thought before, rising out as the shown one rises in.
    before: Option<SharedString>,
    /// The latest thought, once the one shown has stayed long enough, and the wait for that.
    next: Option<(SharedString, Task<()>)>,
}

/// Whether `next` is the thought `shown` with more of it written.
fn same_thought(shown: &str, next: &str) -> bool {
    next.starts_with(shown.trim_end_matches('…'))
}

impl Thought {
    /// Takes the latest thought, and answers whether what is drawn changed.
    fn set(&mut self, latest: Option<SharedString>, cx: &mut Context<Working>) -> bool {
        let Some(latest) = latest else {
            let had = self.shown.is_some();
            *self = Thought::default();
            return had;
        };
        let now = motion::now();
        let Some((shown, since)) = &mut self.shown else {
            self.shown = Some((latest, now));
            return true;
        };
        if same_thought(shown, &latest) {
            self.next = None;
            let grew = *shown != latest;
            *shown = latest;
            return grew;
        }
        let left = READ_FOR.saturating_sub(now.saturating_duration_since(*since));
        if left.is_zero() {
            self.turn_to(latest);
            return true;
        }
        match &mut self.next {
            Some((next, _)) => *next = latest,
            None => {
                let wait = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(left).await;
                    let _ = this.update(cx, |working, cx| {
                        if let Some((next, _)) = working.thought.next.take() {
                            working.thought.turn_to(next);
                            cx.notify();
                        }
                    });
                });
                self.next = Some((latest, wait));
            }
        }
        false
    }

    fn turn_to(&mut self, latest: SharedString) {
        self.next = None;
        self.before = (self.shown.replace((latest, motion::now()))).map(|(before, _)| before);
    }

    fn line(&self, window: &Window, cx: &mut Context<Working>) -> Option<impl IntoElement> {
        // Half a line: how far each of the two travels.
        const RISE: f32 = 9.;
        let (shown, since) = self.shown.as_ref()?;
        let ease = motion::THOUGHT_RISE;
        let through = motion::now()
            .saturating_duration_since(*since)
            .as_secs_f32()
            / ease.duration.as_secs_f32();
        let before = (self.before.clone())
            .filter(|_| through < 1. && ease.moves(cx) && ui::clock::tick(window, cx));
        let risen = before.as_ref().map_or(1., |_| ease.at(through));
        let line = |words: SharedString| div().w_full().truncate().child(words);
        Some(
            div()
                .ml(px(LINE_SLOT) + SPACE_2)
                .min_w_0()
                .relative()
                .overflow_hidden()
                .text_size(crate::theme::ui_text(TEXT_XS))
                .text_color(Tokens::get(cx).text_tertiary)
                .child(
                    line(shown.clone())
                        .relative()
                        .top(crate::theme::ui_text(RISE * (1. - risen)))
                        .opacity(risen),
                )
                .children(before.map(|before| {
                    line(before)
                        .absolute()
                        .left_0()
                        .top(crate::theme::ui_text(-RISE * risen))
                        .opacity(1. - risen)
                })),
        )
    }
}

pub struct Working {
    looks: Rc<RefCell<Rc<Looks>>>,
    live: Option<Live>,
    said: Said,
    thought: Thought,
    /// Since when the turn has waited for the person, when it does.
    waits: Option<u64>,
}

impl Working {
    pub(super) fn new(looks: Rc<RefCell<Rc<Looks>>>) -> Self {
        Working {
            looks,
            live: None,
            said: Said::new(),
            thought: Thought::default(),
            waits: None,
        }
    }

    pub(super) fn set(
        &mut self,
        mut live: Option<Live>,
        doing: Option<Doing>,
        waits: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let said = self.said.set(doing);
        let latest = live.as_mut().and_then(|live| live.peek.take());
        let thought = self.thought.set(latest, cx);
        if said || thought || self.live != live || self.waits != waits {
            (self.live, self.waits) = (live, waits);
            cx.notify();
        }
    }
}

impl Render for Working {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(live) = self.live.clone() else {
            return div().into_any_element();
        };
        let looks = self.looks.borrow().clone();
        let reader = looks.reader.clone();
        let open = reader.read(cx).live_open;
        let after = |time: String| format!("· {time}").into_any_element();
        let (slot, says): (AnyElement, Vec<AnyElement>) = match self.waits {
            // Nothing runs while the agent waits, so its mark stands still and so does the time.
            Some(since) => {
                let worked = (live.began)
                    .map(|began| since.saturating_sub(began))
                    .filter(|worked| *worked >= 1000)
                    .map(|worked| t!("{time} of work", time = ui::time::took(worked)));
                let waiting = t!("Waiting for you").into_any_element();
                (
                    looks.mark_of(&looks.agent, &looks.provider, LINE_SLOT, cx),
                    [waiting].into_iter().chain(worked.map(after)).collect(),
                )
            }
            None => {
                ui::clock::second(window, cx);
                let seconds = (live.began)
                    .map(|began| ui::time::now_ms().saturating_sub(began) / 1000)
                    .filter(|seconds| *seconds > 0);
                let time = seconds.map(ui::time::elapsed);
                let says = match self.said.words(cx.entity_id(), None, window, cx) {
                    Some(words) => [words.into_any_element()]
                        .into_iter()
                        .chain(time.map(after))
                        .collect(),
                    None => vec![match time {
                        Some(time) => t!("Working for {time}", time = time).into_any_element(),
                        None => t!("Working").into_any_element(),
                    }],
                };
                let matrix = ui::state_mark::twinkle(
                    SharedString::from(format!("working-matrix:{}", cx.entity_id())),
                    looks.accent,
                    1.,
                );
                (matrix, says)
            }
        };
        let aria = match self.waits {
            Some(_) => t!("Waiting for you").into(),
            None => (self.said.whole()).unwrap_or_else(|| t!("Working").into()),
        };
        let says = [line_slot(slot)].into_iter().chain(says).collect();
        let line = fold_line(&format!("live:{}", live.from), open, says, &looks)
            .clicks(move |_, _, cx| {
                reader.update(cx, |reading, cx| {
                    reading.live_open = !open;
                    cx.notify();
                })
            })
            .role(gpui::Role::Button)
            .aria_label(aria)
            .test_support();
        let thought = (!open && self.waits.is_none())
            .then(|| self.thought.line(window, cx))
            .flatten();
        // Drawn again on its own, it only fits its place at the full width.
        line_ruled(line, looks.rule)
            .w_full()
            .children(thought)
            .into_any_element()
    }
}
