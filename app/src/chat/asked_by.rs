//! Quiet composer footer footprint for teammate asks answered from this chat's work.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::base::{Button as BaseButton, Popover};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window,
};
use gpui_transcript::{Markdown, OnLink, Pen, Style};
use sikemux_calls::board::SetTeammateAskTrustParams;
use sikemux_calls::call;
use sikemux_view::task_list::TeammateAsk;

use crate::agents::rows::AgentRow;
use crate::core::Target;
use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_1H, SPACE_2, SPACE_3, TEXT_2XS_H, TEXT_SM, TEXT_XS, TEXT_XS_H,
};
use crate::toast;
use crate::ui;
use crate::ui::list_picker;
use crate::ui::Clicks;
use crate::workbench::Workbench;

const POPOVER_WIDTH: f32 = 340.;

/// The rows opened in the popover, each with its question and answer ready to draw.
type Opened = HashMap<(u64, String), Rc<(Markdown, Markdown)>>;

fn first_name(name: &str) -> &str {
    name.split_whitespace()
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(name)
}

pub(super) fn item(
    bench: &Workbench,
    agent: &AgentRow,
    asked_by: &[TeammateAsk],
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let latest = asked_by.first()?;
    let t = Tokens::get(cx).clone();
    let this = cx.entity().downgrade();
    let agent_id = agent.id.clone();
    let agent_name = agent.name.clone();
    let latest_person = latest.by.clone();
    let latest_first = first_name(&latest.by.name).to_owned();
    let people: HashSet<&str> = asked_by.iter().map(|ask| ask.by.member.as_str()).collect();
    let others = match people.len() {
        0 | 1 => String::new(),
        count => format!(" +{}", count - 1),
    };
    let latest_age = ui::time::age(latest.at);
    let latest_revoked = latest.revoked;
    let asks_tx = bench.asks.clone();
    let trigger_id = SharedString::from(format!("composer-asked-by-trigger-{}", agent.id));
    let popover_id = SharedString::from(format!("composer-asked-by-{}", agent.id));
    let label = if latest_revoked {
        t!("{name} revoked", name = latest_first) + &others
    } else {
        t!(
            "Asked by {name} · {age}",
            name = latest_first + &others,
            age = latest_age
        )
    };
    let tip = t!("Teammate asks answered from this chat");

    let popover = Popover::new(popover_id)
        .anchor(Anchor::BottomRight)
        .offset(SPACE_2)
        .trigger_with(move |open, _, cx| {
            let hover_ink = t.text_primary;
            let ink = if open { hover_ink } else { t.text_tertiary };
            BaseButton::new(trigger_id.clone())
                .accessibility_label(tip)
                .flex_none()
                .h(px(24.))
                .flex()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(ink)
                .when(!open, |trigger| {
                    trigger
                        .hover(move |style| style.text_color(hover_ink))
                        .map(|trigger| {
                            StatefulInteractiveElement::tooltip(trigger, ui::tooltip(tip))
                        })
                })
                .child(crate::task_list::face(&latest_person, 13., &asks_tx, cx))
                .child(label.clone())
                .into_any_element()
        })
        .content(move |_, window, cx| {
            let popover = cx.entity();
            let close = list_picker::dismiss(popover.clone());
            let opened = window.use_keyed_state(
                SharedString::from(format!("asked-by-open-{agent_id}")),
                cx,
                |_, _| Opened::new(),
            );
            let Some(bench_entity) = this.upgrade() else {
                return div().into_any_element();
            };
            let bench = bench_entity.read(cx);
            let items: Vec<TeammateAsk> = bench
                .chats
                .open
                .get(&agent_id)
                .and_then(|chat| chat.state.as_ref())
                .map_or_else(Vec::new, |state| state.asked_by.clone());
            render_popover(
                &items,
                &agent_id,
                agent_name.as_deref(),
                &this,
                &popover,
                &opened,
                close,
                window,
                cx,
            )
        });

    Some(div().flex_none().child(popover).into_any_element())
}

#[allow(clippy::too_many_arguments)]
fn render_popover(
    items: &[TeammateAsk],
    agent_id: &str,
    agent_name: Option<&str>,
    bench: &WeakEntity<Workbench>,
    popover: &Entity<gpui_kit::component::popover::PopoverState>,
    opened: &Entity<Opened>,
    close: list_picker::Dismiss,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let asks_tx = bench.upgrade().map(|b| b.read(cx).asks.clone());
    let open_rows = opened.read(cx).clone();
    let on_link: OnLink = {
        let (agent_id, bench, close) = (agent_id.to_owned(), bench.clone(), close.clone());
        Rc::new(move |href, window, cx| {
            close(window, cx);
            super::link::open(href, &agent_id, &bench, window, cx);
        })
    };
    let answer_style = Style {
        line_height: 1.5,
        gap: px(6.),
        on_link: Some(on_link),
        ..crate::reading::reading_style(TEXT_XS, cx)
    };
    let question_pen = Pen::new(Rc::new(Style {
        ink: t.text_secondary,
        ..answer_style.clone()
    }));
    let answer_pen = Pen::new(Rc::new(answer_style));
    let rows: Vec<AnyElement> = items
        .iter()
        .map(|ask| {
            let key = (ask.at, ask.by.member.clone());
            let words = open_rows.get(&key).cloned();
            let is_open = words.is_some();
            let sources = (ask.question.clone(), ask.answer.clone());
            let row_id = format!("asked-by-row-{}-{}", ask.at, ask.by.member);
            let said = match words {
                Some(words) => {
                    let question = SharedString::from(format!("{row_id}-question"));
                    let answer = SharedString::from(format!("{row_id}-answer"));
                    vec![
                        question_pen.markdown(question, &words.0, window, cx),
                        answer_pen.markdown(answer, &words.1, window, cx),
                    ]
                }
                None => vec![div()
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_secondary)
                    .child(ask.headline.clone())
                    .into_any_element()],
            };
            let said = said
                .into_iter()
                .map(|words| div().pl(px(20.)).min_w_0().child(words));
            let hover_bg = t.surface_hover;
            let opened = opened.clone();
            let popover = popover.clone();
            let face = asks_tx
                .as_ref()
                .map(|tx| crate::task_list::face(&ask.by, 14., tx, cx));
            let who = format!("{} · @{}", first_name(&ask.by.name), ask.agent);
            div()
                .id(SharedString::from(row_id))
                .px(SPACE_2)
                .py(px(6.))
                .rounded(theme::radius_2())
                .cursor_pointer()
                .when(is_open, |row| row.bg(hover_bg))
                .hover(move |style| style.bg(hover_bg))
                .flex()
                .flex_col()
                .gap(px(4.))
                .clicks(move |_, _, cx| {
                    opened.update(cx, |rows, _| {
                        if rows.remove(&key).is_none() {
                            let words = (
                                crate::reading::render(&sources.0),
                                crate::reading::render(&sources.1),
                            );
                            rows.insert(key.clone(), Rc::new(words));
                        }
                    });
                    popover.update(cx, |_, cx| cx.notify());
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_1H)
                        .children(face)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(theme::ui_text(TEXT_XS_H))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .child(who),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_features(theme::tabular())
                                .text_size(theme::ui_text(TEXT_2XS_H))
                                .text_color(t.text_tertiary)
                                .child(ui::time::age(ask.at)),
                        ),
                )
                .children(said)
                .into_any_element()
        })
        .collect();

    let latest = items.first();
    let note = match agent_name {
        Some(name) => t!("@{name} was not told.", name = name),
        None => t!("This agent was not told.").to_owned(),
    };
    let trust_button = latest.map(|ask| {
        let first = first_name(&ask.by.name).to_owned();
        let allow = ask.revoked;
        let label = if allow {
            t!("Allow {name}", name = first)
        } else {
            t!("Revoke {name}", name = first)
        };
        let bench = bench.clone();
        let close = close.clone();
        let org = ask.org.clone();
        let member = ask.by.member.clone();
        let full_name = ask.by.name.clone();
        ui::Button::new("asked-by-popover-trust", label, ui::Variant::Ghost)
            .sized(22., 7., TEXT_2XS_H)
            .on_click(move |_, window, cx| {
                close(window, cx);
                let _ = bench.update(cx, |bench, cx| {
                    let asked = Target::here(&bench.asks)
                        .request_typed::<call::SetTeammateAskTrust>(SetTeammateAskTrustParams {
                            org: org.clone(),
                            member: member.clone(),
                            allow,
                            name: Some(full_name.clone()),
                            work_intake: None,
                        });
                    let name = first.clone();
                    bench.report(
                        asked,
                        t!("Could not update teammate access"),
                        move |bench, _, cx| {
                            let done = if allow {
                                t!("Allowed {name}", name = name)
                            } else {
                                t!("Revoked {name}", name = name)
                            };
                            bench.notify(toast::success(done), cx);
                        },
                        cx,
                    );
                });
            })
    });

    let (close_hover, close_hover_ink) = (t.surface_hover, t.text_primary);
    div()
        .w(px(POPOVER_WIDTH))
        .max_w(px(POPOVER_WIDTH))
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(t.surface_overlay)
        .backdrop_blur(px(20.))
        .border(theme::border())
        .border_color(t.border)
        .rounded(theme::radius_3())
        .shadow(t.shadow_float())
        .child(
            div()
                .px(SPACE_3)
                .py(SPACE_2)
                .bg(t.surface_sunken)
                .border_b(theme::border())
                .border_color(t.border)
                .flex()
                .items_center()
                .justify_between()
                .gap(SPACE_2)
                .child(ui::caps(t!("Asked about this chat"), cx))
                .child(
                    BaseButton::new("asked-by-popover-close")
                        .accessibility_label(t!("Close"))
                        .flex_none()
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(theme::radius_1())
                        .text_color(t.text_tertiary)
                        .hover(move |style| style.bg(close_hover).text_color(close_hover_ink))
                        .on_click(move |_, window, cx| close(window, cx))
                        .child(ui::icon(Icon::Close, 11.)),
                ),
        )
        .child(
            div()
                .id("asked-by-popover-body")
                .max_h(px(300.))
                .overflow_y_scroll()
                .p(SPACE_1H)
                .flex()
                .flex_col()
                .gap(px(2.))
                .when(rows.is_empty(), |body| {
                    body.child(
                        div()
                            .py(SPACE_3)
                            .px(SPACE_2)
                            .text_size(theme::ui_text(TEXT_SM))
                            .text_color(t.text_tertiary)
                            .child(t!("No teammate asks yet.")),
                    )
                })
                .children(rows),
        )
        .child(
            div()
                .px(SPACE_3)
                .py(SPACE_2)
                .bg(t.surface_sunken)
                .border_t(theme::border())
                .border_color(t.border)
                .flex()
                .items_center()
                .justify_between()
                .gap(SPACE_2)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::ui_text(TEXT_XS))
                        .text_color(t.text_tertiary)
                        .child(note),
                )
                .children(trust_button),
        )
        .into_any_element()
}
