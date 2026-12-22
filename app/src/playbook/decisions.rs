use chrono::{Local, TimeZone};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, SharedString, Styled,
};
use sikemux_calls::board::{BoardUpdateParams, CardStatus, OverruleParams, UndoOverruleParams};
use sikemux_calls::call;
use sikemux_view::chat::{ClosedCard, OverruledDecision};
use sikemux_view::playbook::Playbook;
use sikemux_view::slice::Decision;

use super::said::{self, Moment};
use super::{section_head, PlaybookTab};
use crate::core::Target;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, TEXT_2XS, TEXT_2XS_H, TEXT_3XS_H, TEXT_SM,
    TEXT_XS, TEXT_XS_H,
};
use crate::toast;
use crate::ui::{self, Button, Clicks, Field, Variant};
use crate::workbench::Workbench;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum DecisionFilter {
    #[default]
    All,
    You,
    Agents,
    Overruled,
}

pub(super) fn filter_count(playbook: Option<&Playbook>, query: &str) -> usize {
    if query.is_empty() {
        return 0;
    }
    let Some(playbook) = playbook else {
        return 0;
    };
    playbook
        .decisions
        .iter()
        .filter(|d| matches_query(d, query))
        .count()
}

fn matches_query(decision: &Decision, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    format!("#{}", decision.id).contains(query)
        || decision.says().to_lowercase().contains(query)
        || decision
            .why
            .as_deref()
            .is_some_and(|w| w.to_lowercase().contains(query))
        || decision
            .learned
            .name
            .as_deref()
            .is_some_and(|n| n.to_lowercase().contains(query))
        || (decision.stale.is_some() && "stale".contains(query))
        || (is_overruled(decision) && "overruled".contains(query))
}

fn is_overruled(decision: &Decision) -> bool {
    decision
        .retired
        .as_ref()
        .is_some_and(|by| by.agent.is_none())
}

fn picked_by_you(decision: &Decision) -> bool {
    decision.learned.agent.is_none()
}

pub(super) fn page(
    bench: &Workbench,
    settings: &PlaybookTab,
    playbook: Option<&Playbook>,
    folder: &str,
    query: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let t = Tokens::get(cx).clone();
    let Some(playbook) = playbook else {
        return vec![div()
            .py(px(24.))
            .text_size(theme::ui_text(TEXT_XS_H))
            .text_color(t.text_tertiary)
            .child(t!("Reading…"))
            .into_any_element()];
    };

    let all: Vec<&Decision> = playbook
        .decisions
        .iter()
        .filter(|d| d.retired.is_none() || is_overruled(d))
        .collect();
    let total_n = all.len();
    let you_n = all.iter().filter(|d| picked_by_you(d)).count();
    let agents_n = all.iter().filter(|d| !picked_by_you(d)).count();
    let over_n = all.iter().filter(|d| is_overruled(d)).count();

    let filtered: Vec<&Decision> = all
        .into_iter()
        .filter(|d| match settings.dec_filter {
            DecisionFilter::All => true,
            DecisionFilter::You => picked_by_you(d),
            DecisionFilter::Agents => !picked_by_you(d),
            DecisionFilter::Overruled => is_overruled(d),
        })
        .filter(|d| matches_query(d, query))
        .collect();

    let chip = |filter: DecisionFilter, label: &str, count: usize| {
        let on = settings.dec_filter == filter;
        let (this, folder) = (this.clone(), folder.to_owned());
        BaseButton::new(SharedString::from(format!("home-dec-chip-{filter:?}")))
            .h(px(24.))
            .px(px(10.))
            .rounded(theme::radius_2())
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .when(on, |btn| btn.bg(t.surface_chosen))
            .text_size(theme::ui_text(TEXT_XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if on { t.text_primary } else { t.text_tertiary })
            .hover({
                let hover = t.surface_hover;
                let ink = t.text_primary;
                move |s| s.bg(hover).text_color(ink)
            })
            .on_click(move |_, _, cx| {
                let folder = folder.clone();
                this.update(cx, |bench, cx| {
                    if let Some(tab) = bench.settings_of(&folder) {
                        tab.dec_filter = filter;
                    }
                    bench.parts.redraw_stage(cx);
                });
            })
            .child(label.to_owned())
            .child(
                div()
                    .text_size(theme::ui_text(TEXT_2XS_H))
                    .font_weight(FontWeight::NORMAL)
                    .font_features(theme::tabular())
                    .text_color(t.text_tertiary)
                    .child(count.to_string()),
            )
    };

    let bar = div()
        .mx(px(-10.))
        .flex()
        .items_center()
        .flex_wrap()
        .gap(px(2.))
        .child(chip(DecisionFilter::All, t!("All"), total_n))
        .child(chip(DecisionFilter::You, t!("You picked"), you_n))
        .child(chip(DecisionFilter::Agents, t!("Agents decided"), agents_n))
        .when(
            over_n > 0 || settings.dec_filter == DecisionFilter::Overruled,
            |row| row.child(chip(DecisionFilter::Overruled, t!("Overruled"), over_n)),
        )
        .into_any_element();

    let mut out = vec![bar];

    if filtered.is_empty() {
        out.push(
            div()
                .py(px(18.))
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(if !query.is_empty() {
                    t!("Nothing in Decisions matches “{query}”.", query = query)
                } else {
                    t!("Nothing here yet.").to_owned()
                })
                .into_any_element(),
        );
        return out;
    }

    let mut groups: Vec<(String, Vec<&Decision>)> = Vec::new();
    for decision in filtered {
        let day = day_group(decision.learned.at);
        if let Some((_, list)) = groups.last_mut().filter(|(label, _)| *label == day) {
            list.push(decision);
        } else {
            groups.push((day, vec![decision]));
        }
    }

    for (day, list) in groups {
        out.push(
            div()
                .mt(px(16.))
                .flex()
                .flex_col()
                .child(section_head(&day, None, None, None, cx))
                .child(
                    div().mx(px(-10.)).flex().flex_col().children(
                        list.into_iter().map(|decision| {
                            decision_row(bench, settings, decision, folder, this, cx)
                        }),
                    ),
                )
                .into_any_element(),
        );
    }

    out
}

fn decision_row(
    bench: &Workbench,
    settings: &PlaybookTab,
    decision: &Decision,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let key = (decision.goal, decision.id);
    let open = settings.open_decision == Some(key);
    let overruling = settings.overruling_decision == Some(key);
    let over = is_overruled(decision);
    let picked = picked_by_you(decision);

    let status_el: AnyElement = if over {
        div()
            .flex_none()
            .flex()
            .items_center()
            .h(px(18.))
            .px(px(6.))
            .rounded(theme::radius_1())
            .bg(t.surface_hover)
            .text_size(theme::ui_text(TEXT_3XS_H))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_secondary)
            .child(t!("Overruled"))
            .into_any_element()
    } else if decision.stale.is_some() {
        div()
            .flex_none()
            .flex()
            .items_center()
            .h(px(18.))
            .px(px(6.))
            .rounded(theme::radius_1())
            .bg(t.warn.opacity(0.11))
            .text_size(theme::ui_text(TEXT_3XS_H))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.warn)
            .child(t!("Stale"))
            .into_any_element()
    } else {
        div()
            .flex_none()
            .text_size(theme::ui_text(TEXT_2XS_H))
            .text_color(t.text_tertiary)
            .whitespace_nowrap()
            .child(if picked {
                t!("you picked")
            } else {
                t!("decided")
            })
            .into_any_element()
    };

    let who_pill: Option<AnyElement> = {
        let agent_info = decision
            .learned
            .agent
            .as_deref()
            .map(|id| (id, decision.learned.name.as_deref()))
            .or_else(|| {
                decision
                    .learned
                    .with
                    .as_ref()
                    .map(|w| (w.agent.as_str(), w.name.as_deref()))
            });
        agent_info.map(|(agent_id, name)| {
            let label = name.unwrap_or(t!("Agent"));
            let known = bench.agent_by_id(agent_id);
            let provider = known.as_ref().map(|a| a.provider.as_str());
            let mark = ui::mark(provider.unwrap_or("claude"), 12., cx);
            let target = bench.target();
            let bench_weak = this.downgrade();
            div()
                .w(px(96.))
                .flex_none()
                .flex()
                .items_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(match known {
                    Some(known) => {
                        crate::chat::agent_pill(&known, 11.5, &bench_weak, cx).into_any_element()
                    }
                    None => crate::chat::unknown_agent_pill(
                        agent_id,
                        label,
                        mark,
                        11.5,
                        target,
                        &bench_weak,
                        cx,
                    ),
                })
                .into_any_element()
        })
    };

    let (this_toggle, folder_toggle) = (this.clone(), folder.to_owned());
    let header = div()
        .id(SharedString::from(format!(
            "home-dec-{}-{}",
            decision.goal.unwrap_or(0),
            decision.id
        )))
        .h(px(32.))
        .px(px(10.))
        .rounded(theme::radius_2())
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .cursor_pointer()
        .hover(move |s| s.bg(t.surface_hover))
        .clicks(move |_, _, cx| {
            let folder = folder_toggle.clone();
            this_toggle.update(cx, |bench, cx| {
                if let Some(tab) = bench.settings_of(&folder) {
                    tab.open_decision = if tab.open_decision == Some(key) {
                        None
                    } else {
                        Some(key)
                    };
                    if tab.overruling_decision != tab.open_decision {
                        tab.overruling_decision = None;
                    }
                }
                bench.parts.redraw_stage(cx);
            });
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_SM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if over {
                    t.text_secondary
                } else {
                    t.text_primary
                })
                .when(over, |el| el.line_through())
                .child(decision.says()),
        )
        .child(status_el)
        .children(who_pill)
        .child(
            div()
                .w(px(46.))
                .flex_none()
                .flex()
                .justify_end()
                .text_size(theme::ui_text(TEXT_2XS_H))
                .font_features(theme::tabular())
                .text_color(t.text_tertiary)
                .whitespace_nowrap()
                .child(short_time(decision.learned.at)),
        );

    let fold = open.then(|| {
        let moment = Moment::of(&decision.learned);
        let note_who = match (&decision.learned.agent, &decision.learned.with) {
            (None, Some(with)) => t!(
                "You picked it on {name}'s ask",
                name = said::at_name(with.name.as_deref())
            ),
            (None, None) => t!("You decided").to_owned(),
            (Some(_), _) => t!(
                "{name} decided without asking",
                name = said::at_name(decision.learned.name.as_deref())
            ),
        };

        let footer_actions: AnyElement = if over {
            let (this_undo, folder_undo, goal, id) =
                (this.clone(), folder.to_owned(), decision.goal, decision.id);
            Button::new(
                SharedString::from(format!("home-dec-undo-{id}")),
                t!("Undo overrule"),
                Variant::Ghost,
            )
            .sized(24., 8., TEXT_XS)
            .on_click(move |_, _, cx| {
                let folder = folder_undo.clone();
                this_undo.update(cx, |bench, cx| {
                    let target = bench.target();
                    let asked = target.request_typed::<call::UndoOverrule>(UndoOverruleParams {
                        project: folder.clone(),
                        goal,
                        decision: id,
                    });
                    bench.report(
                        asked,
                        t!("It was not put back"),
                        move |bench, _, cx| {
                            bench.reload_playbook(&folder, cx);
                            bench.notify(toast::success(t!("The decision stands again")), cx);
                        },
                        cx,
                    );
                });
            })
            .into_any_element()
        } else if overruling {
            let (this_go, folder_go, goal, id) =
                (this.clone(), folder.to_owned(), decision.goal, decision.id);
            let (this_cancel, folder_cancel) = (this.clone(), folder.to_owned());
            div()
                .flex_1()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(div().flex_1().child(Field::new(&settings.overrule_input)))
                .child(
                    Button::new("home-dec-overrule-submit", t!("Overrule"), Variant::Primary)
                        .sized(26., 10., TEXT_XS)
                        .on_click(move |_, _, cx| {
                            let folder = folder_go.clone();
                            this_go.update(cx, |bench, cx| {
                                let instead = bench
                                    .project_settings
                                    .get(&folder)
                                    .map(|tab| tab.overrule_input.read(cx).value().trim().to_owned())
                                    .filter(|s| !s.is_empty());
                                let target = bench.target();
                                let asked = target.request_typed::<call::OverruleDecision>(
                                    OverruleParams {
                                        project: folder.clone(),
                                        goal,
                                        decision: id,
                                        instead,
                                    },
                                );
                                bench.report(
                                    asked,
                                    t!("It was not overruled"),
                                    move |bench, _, cx| {
                                        if let Some(tab) = bench.settings_of(&folder) {
                                            tab.overruling_decision = None;
                                        }
                                        bench.reload_playbook(&folder, cx);
                                        bench.notify(toast::success(t!("Overruled")), cx);
                                    },
                                    cx,
                                );
                            });
                        }),
                )
                .child(
                    Button::new("home-dec-overrule-cancel", t!("Cancel"), Variant::Ghost)
                        .sized(26., 8., TEXT_XS)
                        .on_click(move |_, _, cx| {
                            let folder = folder_cancel.clone();
                            this_cancel.update(cx, |bench, cx| {
                                if let Some(tab) = bench.settings_of(&folder) {
                                    tab.overruling_decision = None;
                                }
                                bench.parts.redraw_stage(cx);
                            });
                        }),
                )
                .into_any_element()
        } else {
            let (this_start, folder_start) = (this.clone(), folder.to_owned());
            div()
                .flex()
                .items_center()
                .gap(SPACE_1)
                .child(
                    Button::new(
                        SharedString::from(format!("home-dec-overrule-{}", decision.id)),
                        t!("Overrule"),
                        Variant::Ghost,
                    )
                    .sized(24., 8., TEXT_XS)
                    .on_click(move |_, window, cx| {
                        let folder = folder_start.clone();
                        this_start.update(cx, |bench, cx| {
                            if let Some(tab) = bench.settings_of(&folder) {
                                tab.overruling_decision = Some(key);
                                tab.overrule_input
                                    .update(cx, |input, cx| input.set_value("", window, cx));
                                tab.overrule_input.update(cx, |input, cx| input.focus(window, cx));
                            }
                            bench.parts.redraw_stage(cx);
                        });
                    }),
                )
                .children(moment.map(|moment| {
                    let this_open = this.clone();
                    Button::new(
                        SharedString::from(format!("home-dec-open-{}", decision.id)),
                        t!("Open in chat"),
                        Variant::Ghost,
                    )
                    .sized(24., 8., TEXT_XS)
                    .on_click(move |_, _, cx| {
                        let moment = moment.clone();
                        this_open.update(cx, |bench, cx| said::open_moment(bench, moment, cx));
                    })
                }))
                .into_any_element()
        };

        div()
            .px(px(10.))
            .pt(px(4.))
            .pb(px(12.))
            .flex()
            .flex_col()
            .gap(SPACE_2)
            .children(decision.why.as_ref().map(|why| {
                div()
                    .max_w(px(620.))
                    .text_size(theme::ui_text(TEXT_SM))
                    .line_height(theme::ui_text(19.))
                    .text_color(t.text_secondary)
                    .whitespace_normal()
                    .child(why.clone())
            }))
            .when(decision.stale.is_some(), |col| {
                col.child(
                    div()
                        .max_w(px(620.))
                        .text_size(theme::ui_text(TEXT_XS))
                        .text_color(t.warn)
                        .whitespace_normal()
                        .child(t!(
                            "Stale: anchored code changed since this was decided. It stays in force until reviewed."
                        )),
                )
            })
            .child(
                div()
                    .mt(SPACE_1)
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(footer_actions)
                    .when(!overruling, |row| {
                        row.child(div().flex_1())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(SPACE_2)
                                    .text_size(theme::ui_text(TEXT_XS))
                                    .text_color(t.text_tertiary)
                                    .child(note_who)
                                    .child(
                                        div()
                                            .font_family(theme::mono_font())
                                            .text_size(theme::ui_text(TEXT_2XS))
                                            .child(format!("#{}", decision.id)),
                                    ),
                            )
                    }),
            )
    });

    div()
        .rounded(theme::radius_2())
        .when(open, |item| item.bg(t.surface_hover.opacity(0.55)))
        .flex()
        .flex_col()
        .child(header)
        .children(fold)
        .into_any_element()
}

fn day_group(at: u64) -> String {
    let Some(dt) = Local.timestamp_millis_opt(at as i64).single() else {
        return String::new();
    };
    let today = Local::now().date_naive();
    let date = dt.date_naive();
    if date == today {
        t!("Today").to_owned()
    } else if date + chrono::Duration::days(1) == today {
        t!("Yesterday").to_owned()
    } else {
        dt.format("%-d %b").to_string()
    }
}

fn short_time(at: u64) -> String {
    let Some(dt) = Local.timestamp_millis_opt(at as i64).single() else {
        return String::new();
    };
    let today = Local::now().date_naive();
    if dt.date_naive() == today {
        dt.format("%H:%M").to_string()
    } else {
        dt.format("%-d %b").to_string()
    }
}

pub(crate) fn overrule(
    bench: &mut Workbench,
    target: &Target,
    (project, goal, decision): (String, Option<u64>, u64),
    cx: &mut Context<Workbench>,
) {
    let asked = target.request_typed::<call::OverruleDecision>(OverruleParams {
        project,
        goal,
        decision,
        instead: None,
    });
    bench.report(
        asked,
        t!("It was not overruled"),
        |bench, _, cx| bench.notify(toast::success(t!("Overruled")), cx),
        cx,
    );
}

pub(crate) fn undo_overrule(
    bench: &mut Workbench,
    target: &Target,
    overruled: OverruledDecision,
    cx: &mut Context<Workbench>,
) {
    let asked = target.request_typed::<call::UndoOverrule>(UndoOverruleParams {
        project: overruled.project,
        goal: overruled.goal,
        decision: overruled.decision,
    });
    bench.report(
        asked,
        t!("It was not put back"),
        |bench, _, cx| bench.notify(toast::success(t!("The decision stands again")), cx),
        cx,
    );
}

pub(crate) fn reopen_card(
    bench: &mut Workbench,
    target: &Target,
    closed: ClosedCard,
    cx: &mut Context<Workbench>,
) {
    let asked = target.request_typed::<call::BoardUpdate>(BoardUpdateParams {
        project: closed.project,
        id: closed.card,
        title: None,
        details: None,
        acceptance: None,
        promise: None,
        asserts: None,
        status: Some(CardStatus::Progress),
        lifecycle: None,
        result: None,
        depends_on: None,
        parent: None,
        undrop: false,
        opened: false,
    });
    bench.report(
        asked,
        t!("It was not reopened"),
        |bench, _, cx| bench.notify(toast::success(t!("Reopened")), cx),
        cx,
    );
}
