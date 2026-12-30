use std::rc::Rc;

use gpui_kit::base::Scrollbar;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement,
    SharedString, StyleRefinement, Styled, WeakEntity, Window,
};
use sikemux_view::questions::QuestionState;

use super::cards::{asked_most, permission};
use super::composing::Waiting;
use super::questions::{question_keys, questions, waiting_answers, Question};
use super::{
    app, attach, composer, composing, find, live, status, Chat, FindInChat, Press, LATEST_RISE,
};
use crate::agents::rows::AgentRow;
use crate::icons::Icon;
use crate::theme::Tokens;
use crate::ui::{self, IconButton};
use crate::workbench::actions::{TextSizeDecrease, TextSizeIncrease, TextSizeReset};
use crate::workbench::Workbench;
use crate::{motion, theme};

const TOP_FADE: f32 = 16.;

pub fn pane(
    bench: &Workbench,
    agent: &AgentRow,
    chat: &Chat,
    welcome: Option<AnyElement>,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    if let Some(saved) = bench.view_at(&agent.place).and_then(|view| {
        view.workspace
            .agents
            .iter()
            .find(|saved| saved.id == agent.id)
    }) {
        let cwd = saved.cwd.to_string_lossy();
        let home = bench.home_at(chat.target.place());
        (chat.looks.borrow().files.borrow_mut()).place(&cwd, &chat.target, home, &chat.reader);
    }
    let file_menu = chat.file_menu.as_ref().map(|open| {
        gpui_kit::deferred(
            gpui_kit::anchored()
                .position(open.at)
                .snap_to_window_with_margin(px(8.))
                .child(open.menu.clone()),
        )
        .with_priority(1)
    });
    let list = chat.transcript.read(cx).list().clone();
    // Hide the auto-appearing scrollbar while tail-following so streaming lines do not flash a thumb.
    let shown = chat.transcript.read(cx).away() || crate::theme::scrollbars_always(cx);
    let scrollbar = shown.then(|| {
        div()
            .absolute()
            .top_0()
            .right_0()
            .bottom_0()
            .child(Scrollbar::vertical(&list))
    });
    let rows = div()
        .flex_1()
        .min_h_0()
        .relative()
        .child(
            div().size_full().fade_edges(px(TOP_FADE), px(0.)).child(
                chat.transcript
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            ),
        )
        .children(scrollbar)
        .children(chat.finding.as_ref().map(|finding| {
            let transcript = chat.transcript.read(cx);
            let (found, local) = (transcript.found(), transcript.found_at());
            let local = local.map(|(row, part, nth)| (row.to_owned(), part.to_owned(), nth));
            let local = local
                .as_ref()
                .map(|(row, part, nth)| (row.as_str(), part.as_str(), *nth));
            find::bar(&agent.id, finding, found, local, cx)
        }))
        .child({
            let away = chat.transcript.read(cx).away();
            let latest = cx.listener({
                let agent = agent.id.clone();
                move |bench, _, _, cx| bench.show_latest(&agent, cx)
            });
            let t = Tokens::get(cx);
            let (line, ground) = (t.line, crate::see_through::overlay(t.surface_composer, t));
            motion::animated(
                "chat-latest-shown",
                if away { 1. } else { 0. },
                motion::POP_UP,
                move |shown| {
                    if shown <= 0. {
                        return div().into_any_element();
                    }
                    div()
                        .absolute()
                        .bottom(px(8. - LATEST_RISE * (1. - shown)))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .opacity(shown)
                        .child(
                            div()
                                .block_mouse_except_scroll()
                                .rounded(theme::radius_2())
                                .border(crate::theme::border())
                                .border_color(line)
                                .bg(ground)
                                .shadow(theme::shadow_medium())
                                .child(
                                    IconButton::new(
                                        "chat-latest",
                                        Icon::ArrowDown,
                                        t!("Jump to latest message"),
                                    )
                                    .glyph(14.)
                                    .on_click(latest),
                                ),
                        )
                        .into_any_element()
                },
            )
        })
        .children(welcome.map(|welcome| crate::home::over_composer(welcome).absolute().inset_0()))
        .children(app::expanded(&agent.id, cx))
        .children(app::scrolls(cx));
    let open: Vec<&Question> = bench
        .feeds
        .questions_outside_calls()
        .filter(|question| question.asks(&agent.id))
        .collect();
    let permissions = chat
        .state
        .as_ref()
        .map_or(&[][..], |head| head.permissions.as_slice());
    let mut waiting: Vec<(String, Waiting)> = permissions
        .iter()
        .map(|ask| {
            let key = format!("permission:{}", ask.request_id);
            (key, Waiting::Permission(Box::new(ask.clone())))
        })
        .collect();
    if chat.current(&open).is_some() {
        let asked = open.iter().map(|question| (*question).clone()).collect();
        waiting.push(("questions".into(), Waiting::Questions(asked)));
    }
    let answered: Vec<&Question> = bench
        .feeds
        .questions_outside_calls()
        .filter(|question| question.of(&agent.id, QuestionState::Answered))
        .collect();
    if !answered.is_empty() {
        let sent = answered
            .iter()
            .map(|question| (*question).clone())
            .collect();
        waiting.push(("answered".into(), Waiting::Answered(sent)));
    }
    let lasting = motion::CARD_ARRIVAL
        .lasts()
        .max(motion::CARD_DEPARTURE.close.duration);
    let mut seen = chat.waiting_seen.borrow_mut();
    let (arrived, left) = seen.update(agent.id.clone(), waiting, usize::MAX, lasting);
    let comes_in = |key: &str, card: AnyElement| match arrived.iter().any(|at| at == key) {
        true => {
            let id = SharedString::from(format!("arrive:{key}"));
            motion::arriving(id, motion::CARD_ARRIVAL, card).into_any_element()
        }
        false => card,
    };
    let cards = permissions.len();
    let most = asked_most(chat.tall.get(), cards);
    let measured = (cards > 0).then(|| {
        let tall = Rc::clone(&chat.tall);
        canvas(
            move |bounds, window, cx| {
                tall.set(Some(bounds.size.height));
                if asked_most(tall.get(), cards) != most {
                    ui::redraw_after_paint(window, cx);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    });
    let mut permissions: Vec<AnyElement> = permissions
        .iter()
        .map(|ask| {
            let busy = chat.replying.is_some();
            let card = permission(&agent.id, ask, busy, most, cx).into_any_element();
            comes_in(&format!("permission:{}", ask.request_id), card)
        })
        .collect();
    let mut asking = questions(&agent.id, chat, &open, cx).map(|card| comes_in("questions", card));
    let mut sending =
        waiting_answers(&agent.id, &answered, cx).map(|card| comes_in("answered", card));
    for gone in left {
        let card = match &gone.item {
            Waiting::Permission(ask) => {
                permission(&agent.id, ask, true, most, cx).into_any_element()
            }
            Waiting::Questions(asked) => {
                let asked: Vec<&Question> = asked.iter().collect();
                match questions(&agent.id, chat, &asked, cx) {
                    Some(card) => card,
                    None => continue,
                }
            }
            Waiting::Answered(sent) => {
                let sent: Vec<&Question> = sent.iter().collect();
                match waiting_answers(&agent.id, &sent, cx) {
                    Some(card) => card,
                    None => continue,
                }
            }
        };
        let id = SharedString::from(format!("depart:{}", gone.id));
        let card =
            motion::departing(id, gone.since, motion::CARD_DEPARTURE, card).into_any_element();
        match gone.item {
            Waiting::Permission(_) => permissions.insert(gone.at.min(permissions.len()), card),
            Waiting::Questions(_) => asking = asking.or(Some(card)),
            Waiting::Answered(_) => sending = sending.or(Some(card)),
        }
    }
    drop(seen);
    let asks: Vec<AnyElement> = asking.into_iter().chain(sending).collect();
    let dock = live::dock(bench, agent, chat, asks, cx);
    let notice = composing::notice(bench, &agent.id, cx).map(|notice| {
        div()
            .w_full()
            .px(theme::SPACE_4)
            .flex()
            .justify_center()
            .child(composer::notice_line(notice, cx))
    });
    let empty = chat
        .composer
        .as_ref()
        .is_some_and(|composing| composing.draft.read(cx).value().is_empty());
    let asking = empty && chat.current(&open).is_some() && !chat.is_folded(&open);
    let id = &agent.id;
    let composing = chat.composer.is_some();
    let pane = div()
        .size_full()
        .relative()
        .flex()
        .flex_col()
        .when(composing, |pane| {
            let bench = cx.weak_entity();
            crate::stash::takes_drops(attach::takes_drops(pane, id, bench.clone()), id, bench)
        })
        .when(asking, |pane| {
            question_keys(
                pane.key_context("QuestionDock"),
                id,
                true,
                &cx.weak_entity(),
            )
        })
        .children(measured)
        .child(rows)
        .children(file_menu)
        .children(status::plan(agent, chat, cx))
        .children(status::trouble(bench, agent, chat, cx))
        .children(permissions)
        .children(notice)
        .children(dock)
        .children(chat.composer.as_ref().map(|composing| {
            let composer = composing.view.clone().into_element().isolated();
            attach::takes_chats(composer.into_any_element(), id, bench, cx)
        }))
        .child({
            let gone = chat.welcome_gone(cx);
            crate::motion::replay(
                SharedString::from(format!("composer-rise:{id}")),
                chat.first_sent.get(),
                crate::motion::WELCOME_LEAVES,
                move |_| {
                    let mut room = div();
                    room.style().flex_grow = Some(gone.map_or(0., |gone| 1. - gone));
                    room.into_any_element()
                },
            )
        })
        .when(composing && cx.has_active_drag(), |pane| {
            let hint = attach::drop_hint(t!("Drop files or folders into this session"), cx);
            pane.child(gpui_kit::deferred(hint))
        });
    let subagent = super::subagent::pane(agent, chat, cx);
    let this = cx.weak_entity();
    let agent = id.to_owned();
    div()
        .size_full()
        .key_context("Chat")
        .on_action({
            let this = this.clone();
            move |_: &FindInChat, window, cx| {
                this.update(cx, |bench, cx| bench.open_find(&agent, window, cx))
                    .ok();
            }
        })
        .on_pinch({
            let this = this.clone();
            move |event, _, cx| {
                this.update(cx, |bench, _| {
                    crate::text_size::resize(bench, crate::text_size::Surface::Chat, event)
                })
                .ok();
            }
        })
        .on_action(text_size::<TextSizeIncrease>(&this, Some(true)))
        .on_action(text_size::<TextSizeDecrease>(&this, Some(false)))
        .on_action(text_size::<TextSizeReset>(&this, None))
        .relative()
        .child(pane)
        .children(subagent)
        .child(chat.announcer.clone())
}

fn text_size<A: gpui_kit::Action>(
    this: &WeakEntity<Workbench>,
    grow: Option<bool>,
) -> impl Fn(&A, &mut Window, &mut App) + use<A> {
    let this = this.clone();
    move |_, _, cx| {
        this.update(cx, |bench, _| {
            crate::text_size::Surface::Chat.step(bench, grow)
        })
        .ok();
    }
}

pub(super) fn pressed<A: gpui::Action, F: Fn(&A) -> Press + 'static>(
    agent: &str,
    press: F,
    bench: &WeakEntity<Workbench>,
) -> impl Fn(&A, &mut Window, &mut App) + use<A, F> {
    let (agent, this) = (agent.to_owned(), bench.clone());
    move |action: &A, _window: &mut Window, cx: &mut App| {
        let taken = this.update(cx, |bench, cx| {
            let open: Vec<&Question> = bench
                .feeds
                .questions_outside_calls()
                .filter(|question| question.asks(&agent))
                .collect();
            if open.is_empty() {
                return None;
            }
            let chat = bench.chats.open.get_mut(&agent)?;
            let (taken, ask) = chat.press(press(action), &open);
            if let Some(ask) = ask {
                bench.ask_answering(&agent, ask, cx);
            }
            taken.then(|| {
                bench.redraw_composer(&agent, cx);
                bench.parts.redraw(&bench.parts.stage, cx);
            })
        });
        if !matches!(taken, Ok(Some(()))) {
            cx.propagate();
        }
    }
}

pub(super) fn column() -> gpui_kit::Div {
    div().w_full().px(px(22.)).flex().justify_center()
}
