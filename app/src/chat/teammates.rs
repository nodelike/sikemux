//! The agents a chat spawned that have something going on, listed on its composer. A press on
//! one opens its chat.

use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::ThemeStyled;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Pixels, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window,
};
use sikemux_view::turn::{TurnPhase, TurnState};

use super::live::{counted, kind_count, reveal, scrolls, Group, Says, RING, TEAMMATES};
use super::Chat;
use crate::agents::rows::AgentRow;
use crate::icons::Icon;
use crate::motion;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2H, SPACE_3, TEXT_2XS, TEXT_2XS_H, TEXT_XS_H};
use crate::turn_line;
use crate::ui::{self, clock::Slot};
use crate::workbench::Workbench;

/// How many teammates show before the rest wait behind a row that counts them.
const FEW: usize = 4;
/// Room for the tails of a cut-short line's letters.
const LINE: Pixels = px(20.);
const ROW: &str = "teammate-row";

/// Each state with how a screen reader says it, in the order a folded header counts them.
const STATES: [(TurnPhase, &str); 6] = [
    (TurnPhase::NeedsYou, crate::n!("Needs you")),
    (TurnPhase::Working, crate::n!("Working")),
    (TurnPhase::Waiting, crate::n!("Waiting")),
    (TurnPhase::Failed, crate::n!("Failed")),
    (TurnPhase::Stopped, crate::n!("Stopped")),
    (TurnPhase::Done, crate::n!("Done")),
];

pub(super) fn group(
    lead: &str,
    team: Vec<AgentRow>,
    chat: &Chat,
    says: Says,
    cx: &mut Context<Workbench>,
) -> Option<Group> {
    if team.is_empty() {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let count = team.len();
    let icon = ui::icon(Icon::Users, 12.)
        .text_color(t.text_tertiary)
        .into_any_element();
    let words = match (says.narrow(), count) {
        (true, _) => count.to_string(),
        (_, 1) => t!("1 teammate").to_owned(),
        _ => t!("{count} teammates", count = count),
    };
    let mut words = vec![counted(icon, words, &t)];
    let told = match says {
        Says::Open => 0,
        Says::Folded => STATES.len(),
        Says::Shared { .. } => 1,
    };
    let tallies: Vec<AnyElement> = (STATES.iter().take(told))
        .filter_map(|(state, _)| {
            let mut stand = team.iter().filter(|row| phase(row) == Some(*state));
            let first = stand.next()?;
            let mark = ui::turn_mark(&format!("dock-tally:{lead}:{state:?}"), first.turn.as_ref())?;
            Some(kind_count(mark, stand.count() + 1, &t))
        })
        .collect();
    if !tallies.is_empty() {
        words.push(
            div()
                .flex()
                .items_center()
                .gap(SPACE_3)
                .children(tallies)
                .into_any_element(),
        );
    }

    let all = chat.all_teammates && count > FEW;
    let shown = if all { count } else { FEW };
    let rows = (team.into_iter().take(shown).enumerate())
        .map(|(at, row)| teammate(at, row, &chat.teammates_scroll, &t, cx));
    let list = div().id("chat-teammates").flex().flex_col().children(rows);
    let list = match all {
        true => scrolls(list.p(RING), &chat.teammates_scroll),
        false => list.into_any_element(),
    };
    let more = (count > FEW).then(|| more(lead, count - FEW, all, &t, cx));
    Some(Group {
        key: TEAMMATES,
        words,
        action: None,
        rows: std::iter::once(list).chain(more).collect(),
    })
}

fn phase(row: &AgentRow) -> Option<TurnPhase> {
    row.turn.as_ref().map(|turn| turn.state)
}

/// What a teammate's row says after its name: what it asks the person, why it failed or stopped,
/// else what it works on.
fn detail(row: &AgentRow, cx: &gpui_kit::App) -> Option<String> {
    let title = || row.titled.then(|| row.title.clone());
    let Some(turn) = &row.turn else {
        return title();
    };
    match turn.state {
        TurnPhase::NeedsYou => (turn.call.as_ref())
            .map(|call| call.question.clone())
            .filter(|question| !question.is_empty())
            .or_else(title),
        TurnPhase::Failed | TurnPhase::Stopped => {
            let maker = turn_line::maker(&row.provider, cx);
            turn_line::said(turn, &maker, ui::time::now_ms())
                .map(|said| said.parts.join(" · "))
                .filter(|why| !why.is_empty())
                .or_else(title)
        }
        _ => title(),
    }
}

fn teammate(
    at: usize,
    row: AgentRow,
    scroll: &ScrollHandle,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let (t, scroll) = (t.clone(), scroll.clone());
    let name = match &row.name {
        Some(name) => format!("@{name}"),
        None => row.title.clone(),
    };
    let detail = detail(&row, cx).filter(|detail| *detail != name);
    let state = STATES
        .iter()
        .find(|(state, _)| phase(&row) == Some(*state))
        .map_or("", |(_, word)| crate::i18n::tr(word));
    let label = match &detail {
        Some(detail) => t!(
            "Open {name}, {state}: {detail}",
            name = name,
            state = state,
            detail = detail
        ),
        None => t!("Open {name}, {state}", name = name, state = state),
    };
    let open = cx.listener({
        let (id, place) = (row.id.clone(), row.place.clone());
        move |bench, _: &gpui_kit::ClickEvent, _, cx| {
            crate::keymap::counted("chat.openWorker", cx);
            bench.open_found_agent_at(&id, place.clone(), cx);
        }
    });
    motion::with_window(move |window, cx| {
        let key = SharedString::from(format!("teammate:{}", row.id));
        let held = window.use_keyed_state(key.clone(), cx, |_, cx| (cx.focus_handle(), false));
        let (focus, was_keyed) = held.read(cx).clone();
        let keyed = focus.is_focused(window) && window.last_input_was_keyboard();
        if keyed != was_keyed {
            held.update(cx, |held, _| held.1 = keyed);
            if keyed {
                reveal(&scroll, at);
            }
        }
        let end = row.turn.clone().map(|turn| {
            Slot::new(
                SharedString::from(format!("teammate-stands:{}", row.id)),
                Stands { turn },
            )
        });
        let mark = ui::turn_mark(&format!("dock:{}", row.id), row.turn.as_ref());
        let (rest, lit) = (t.text_disabled, t.text_primary);
        BaseButton::new(key)
            .accessibility_label(label)
            .track_focus(&focus)
            .group(ROW)
            .relative()
            .flex_none()
            .w_full()
            .min_w_0()
            .h(px(30.))
            .pl(SPACE_2H)
            .pr(SPACE_1H)
            .gap(SPACE_2H)
            .justify_start()
            .rounded(theme::radius_2())
            .hover(|style| style.bg(t.surface_hover))
            .active(|style| style.bg(t.surface_chosen))
            .when(keyed, |button| {
                button.bg(t.surface_hover).focus_ring_style(window, cx)
            })
            .on_click(open)
            .child(ui::mark_box(16., row.mark(16., cx)))
            .child(
                ui::text(name, TEXT_XS_H, FontWeight::MEDIUM)
                    .line_height(LINE)
                    .text_color(t.text_primary)
                    .min_w_0()
                    .truncate()
                    .map(|name| match detail.is_some() {
                        true => name.flex_none().max_w(gpui_kit::relative(0.5)),
                        false => name.flex_1(),
                    }),
            )
            .children(detail.map(|detail| {
                ui::text(detail, TEXT_2XS, FontWeight::NORMAL)
                    .line_height(LINE)
                    .text_color(t.text_tertiary)
                    .group_hover(ROW, |detail| detail.text_color(t.text_secondary))
                    .flex_1()
                    .min_w_0()
                    .truncate()
            }))
            .children(end)
            .child(ui::mark_box(16., div().children(mark)))
            .child(
                div().w(px(18.)).flex_none().flex().justify_center().child(
                    ui::icon(Icon::Chevron, 10.)
                        .text_color(if keyed { lit } else { rest })
                        .group_hover(ROW, move |chevron| chevron.text_color(lit)),
                ),
            )
            .into_any_element()
    })
    .into_any_element()
}

/// How long a teammate has worked, or how it stands, kept to the second on its own.
struct Stands {
    turn: TurnState,
}

impl Render for Stands {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if turn_line::ticks(self.turn.state) {
            ui::clock::second(window, cx);
        }
        let t = Tokens::get(cx);
        let now = ui::time::now_ms();
        let says = match self.turn.state {
            TurnPhase::Working => Some(ui::time::elapsed(
                now.saturating_sub(self.turn.since) / 1000,
            )),
            _ => turn_line::brief(&self.turn, now),
        };
        let ink = match self.turn.state {
            TurnPhase::NeedsYou => t.warn,
            TurnPhase::Failed => t.danger,
            _ => t.text_tertiary,
        };
        div()
            .flex_none()
            .whitespace_nowrap()
            .font_features(theme::tabular())
            .text_size(theme::ui_text(TEXT_2XS_H))
            .text_color(ink)
            .children(says)
    }
}

/// The row that shows the teammates past the first few, or folds them away again.
fn more(lead: &str, rest: usize, all: bool, t: &Tokens, cx: &mut Context<Workbench>) -> AnyElement {
    let lead = lead.to_owned();
    let words = match all {
        true => t!("Show fewer").to_owned(),
        false => t!("{count} more", count = rest),
    };
    let (wash, lit) = (t.surface_hover, t.text_primary);
    BaseButton::new("teammates-more")
        .accessibility_label(words.clone())
        .w_full()
        .h(px(30.))
        .pl(px(36.))
        .justify_start()
        .rounded(theme::radius_2())
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(t.text_tertiary)
        .hover(move |row| row.bg(wash).text_color(lit))
        .on_click(cx.listener(move |bench, _, _, cx| {
            if let Some(chat) = bench.chats.open.get_mut(&lead) {
                chat.all_teammates = !all;
                chat.teammates_scroll.set_offset(Default::default());
            }
            bench.parts.redraw(&bench.parts.stage, cx);
        }))
        .child(words)
        .into_any_element()
}
