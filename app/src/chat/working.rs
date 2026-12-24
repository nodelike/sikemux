//! The line that heads the work of a turn still running: what the agent is doing and for how
//! long, in the place and the shape of the line that work folds behind once the turn ends.
//! Each second the app's clock draws this line again in place, leaving the chat around it as
//! it was.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, Context, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window,
};

use super::rows::{fold_line, line_ruled, line_slot, LINE_SLOT};
use super::status::{Doing, Said};
use super::Looks;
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

pub struct Working {
    looks: Rc<RefCell<Rc<Looks>>>,
    live: Option<Live>,
    said: Said,
    /// Since when the turn has waited for the person, when it does.
    waits: Option<u64>,
}

impl Working {
    pub(super) fn new(looks: Rc<RefCell<Rc<Looks>>>) -> Self {
        Working {
            looks,
            live: None,
            said: Said::new(),
            waits: None,
        }
    }

    pub(super) fn set(
        &mut self,
        live: Option<Live>,
        doing: Option<Doing>,
        waits: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let said = self.said.set(doing);
        if said || self.live != live || self.waits != waits {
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
        let open = reader.read(cx).live_open.as_ref() == Some(&live.from);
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
        let aria = (self.said.whole()).unwrap_or_else(|| t!("Working").into());
        let from = live.from.clone();
        let says = [line_slot(slot)].into_iter().chain(says).collect();
        let line = fold_line(&format!("live:{}", live.from), open, says, &looks)
            .clicks(move |_, _, cx| {
                reader.update(cx, |reading, cx| {
                    reading.live_open = (!open).then(|| from.clone());
                    cx.notify();
                })
            })
            .role(gpui::Role::Button)
            .aria_label(aria)
            .test_support();
        let peek = live.peek.filter(|_| !open).map(|peek| {
            div()
                .pl(px(LINE_SLOT) + SPACE_2)
                .min_w_0()
                .truncate()
                .text_size(crate::theme::ui_text(TEXT_XS))
                .text_color(Tokens::get(cx).text_tertiary)
                .child(peek)
        });
        line_ruled(line, looks.rule)
            .children(peek)
            .into_any_element()
    }
}
