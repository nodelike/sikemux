//! ⌘1 to ⌘9 open the rail's first nine rows, pinned ones first, and holding ⌘ numbers them.

use std::cell::RefCell;
use std::time::Duration;

use gpui_kit::{
    div, px, AnimationExt, AnyElement, App, Context, FontWeight, IntoElement, Modifiers,
    ParentElement, SharedString, Styled, Task,
};
use sikemux_view::device::RecentInfo;

use super::agent_row::ChiefLink;
use super::derive::FeedTree;
use super::{derived_pins, shows, OPEN, PINNED};
use crate::hosts::Place;
use crate::motion;
use crate::rail::Rail;
use crate::theme::{self, Tokens};
use crate::ui;
use crate::workbench::Workbench;

const NUMBERED: usize = 9;
/// Long enough that a quick ⌘C never flashes the numbers.
const HOLD: Duration = Duration::from_millis(180);

#[derive(Default)]
pub(crate) struct Numbers {
    shown: bool,
    waiting: Option<Task<()>>,
    /// The numbered rows' keys in order, worked out each time the rail draws with ⌘ held.
    rows: RefCell<Vec<String>>,
}

impl Numbers {
    pub(super) fn badge(&self, key: &str, cx: &App) -> Option<AnyElement> {
        let at = self.rows.borrow().iter().position(|row| row == key)?;
        let t = Tokens::get(cx);
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .min_w(px(20.))
                .h(px(20.))
                .px(px(5.))
                .rounded(px(5.))
                .bg(t.surface_tooltip)
                .border(theme::border())
                .border_color(t.border_strong)
                .child(
                    ui::text((at + 1).to_string(), 11.5, FontWeight::SEMIBOLD)
                        .text_color(t.text_primary)
                        .font_features(theme::tabular()),
                )
                .with_animation(
                    SharedString::from(format!("row-number:{key}")),
                    motion::entrance(motion::ROW_TINT),
                    |badge, share| badge.opacity(share),
                )
                .into_any_element(),
        )
    }
}

enum Leads {
    Agent(String, Place),
    Chief(ChiefLink),
    Saved(Box<RecentInfo>),
}

/// The rail's first nine rows as it draws them, each with the key its badge goes by.
fn numbered(bench: &Workbench) -> Vec<(String, Leads)> {
    let pins = derived_pins(bench);
    let derived = bench.rails.derived.borrow();
    let Some(derived) = derived.as_ref() else {
        return Vec::new();
    };
    let agent = |row: &super::rows::AgentRow| {
        let leads = Leads::Agent(row.id.clone(), row.place.clone());
        (row.id.clone(), leads)
    };
    let mut rows = Vec::new();
    if shows(bench, PINNED) {
        for pin in pins {
            let held = (pin.agent_id.as_deref()).filter(|id| derived.held_ids.contains(*id));
            match held {
                Some(id) => rows.extend(
                    (derived.pinned_teams.get(id).into_iter().flatten())
                        .map(|placed| agent(&placed.row)),
                ),
                None if bench.rails.tag.is_none() => {
                    rows.push((pin.id.clone(), Leads::Saved(Box::new(pin.clone()))));
                }
                None => {}
            }
        }
    }
    let open = shows(bench, OPEN);
    for tree in derived.trees.iter().filter(|_| open) {
        if rows.len() >= NUMBERED {
            break;
        }
        match tree {
            FeedTree::Chief(section) => {
                rows.push((
                    section.fold_id.clone(),
                    Leads::Chief(ChiefLink::of(section)),
                ));
                rows.extend(section.team.iter().map(|placed| agent(&placed.row)));
            }
            FeedTree::Own(placed) => rows.extend(placed.iter().map(|placed| agent(&placed.row))),
        }
    }
    rows.truncate(NUMBERED);
    rows
}

pub(super) fn count_rows(bench: &Workbench) {
    let keys = match bench.rails.numbers.shown {
        true => numbered(bench).into_iter().map(|(key, _)| key).collect(),
        false => Vec::new(),
    };
    *bench.rails.numbers.rows.borrow_mut() = keys;
}

impl Workbench {
    /// Opens the rail's row `number`, counted from one.
    pub(crate) fn open_numbered(&mut self, number: usize, cx: &mut Context<Self>) {
        let Some((_, leads)) = numbered(self).into_iter().nth(number - 1) else {
            return;
        };
        match leads {
            Leads::Agent(id, place) => self.open_found_agent_at(&id, place, cx),
            Leads::Chief(chief) => chief.open(self, cx),
            Leads::Saved(chat) => self.take_up_chat(&chat, cx),
        }
    }

    /// Numbers the rows once ⌘ alone has been held a moment, and stops when it is let go.
    pub(crate) fn number_rows(&mut self, held: &Modifiers, cx: &mut Context<Self>) {
        let alone = held.secondary(cx) && held.number_of_modifiers() == 1;
        if !alone {
            return self.hide_numbers(cx);
        }
        if self.rails.numbers.shown || self.rails.numbers.waiting.is_some() {
            return;
        }
        self.rails.numbers.waiting = Some(cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(HOLD).await;
            let _ = bench.update(cx, |bench, cx| {
                bench.rails.numbers.waiting = None;
                bench.rails.numbers.shown = true;
                bench.redraw_rail(Rail::Agents, cx);
            });
        }));
    }

    /// Another key makes the held ⌘ a shortcut, so numbers not yet out stay away.
    pub(crate) fn keep_numbers_away(&mut self) {
        self.rails.numbers.waiting = None;
    }

    pub(crate) fn hide_numbers(&mut self, cx: &mut Context<Self>) {
        self.rails.numbers.waiting = None;
        if std::mem::take(&mut self.rails.numbers.shown) {
            self.redraw_rail(Rail::Agents, cx);
        }
    }
}
