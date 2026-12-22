//! Right-aligned composer footer telemetry and popover for active chat triggers and project automations.

use std::collections::HashSet;

use chrono::TimeZone;
use gpui_kit::base::{Button as BaseButton, Popover};
use gpui_kit::component::popover::PopoverState;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, ClipboardItem, Context, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, WeakEntity,
};
use sikemux_calls::call;
use sikemux_calls::triggers::TriggerParams;
use sikemux_view::chat::{ChatTrigger, TriggerWhen};
use sikemux_view::playbook::RunsAlone;

use crate::agents::rows::AgentRow;
use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_4, TEXT_2XS, TEXT_3XS,
    TEXT_XS, TEXT_XS_H,
};
use crate::toast;
use crate::ui;
use crate::ui::list_picker;
use crate::ui::Clicks;
use crate::workbench::Workbench;

const POPOVER_WIDTH: f32 = 396.;
const ROW_HEIGHT: f32 = 32.;

struct AutomationRow {
    id: u64,
    mark: Icon,
    title: String,
    short_when: String,
    detail: String,
}

/// Right-aligned footer telemetry and popover for active chat triggers and project automations.
pub(super) fn item(
    bench: &Workbench,
    agent: &AgentRow,
    own: &[ChatTrigger],
    project: Option<(&str, &str)>,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    if let Some((_, folder)) = project {
        if !bench.playbooks.contains_key(folder) {
            let (this, folder) = (cx.entity(), folder.to_owned());
            cx.defer(move |cx| this.update(cx, |bench, cx| bench.want_playbook(&folder, cx)));
        }
    }

    let waiting_count = own
        .iter()
        .filter(|trigger| is_waiting(&trigger.when))
        .count();
    let chat_scheduled_count = own.len().saturating_sub(waiting_count);
    let (project_count, project_has_timer, first_project_mark) = project
        .and_then(|(_, folder)| bench.playbook_of(folder))
        .map(|playbook| automation_summary(&playbook.automation, own))
        .unwrap_or((0, false, None));
    let scheduled_total = chat_scheduled_count + project_count;

    if waiting_count == 0 && scheduled_total == 0 {
        return None;
    }

    let has_timer = project_has_timer || own.iter().any(|trigger| is_timed(&trigger.when));
    let scheduled_icon = if has_timer {
        Icon::Timer
    } else {
        first_project_mark.unwrap_or(Icon::Bolt)
    };

    let t = Tokens::get(cx).clone();
    let this = cx.entity().downgrade();
    let agent_id = agent.id.clone();
    let agent_name = agent.name.clone();
    let project_owned = project.map(|(id, folder)| (id.to_owned(), folder.to_owned()));
    let trigger_id = SharedString::from(format!("composer-triggers-trigger-{}", agent.id));
    let popover_id = SharedString::from(format!("composer-triggers-{}", agent.id));
    let trigger_tip = trigger_tooltip(waiting_count, scheduled_total);

    let popover = Popover::new(popover_id)
        .anchor(Anchor::BottomRight)
        .offset(SPACE_2)
        .trigger_with(move |open, _, _| {
            let group = trigger_id.clone();
            let hover_bg = t.surface_hover;
            let chosen_bg = t.surface_chosen;
            let text_primary = t.text_primary;
            let scheduled_active_icon = match scheduled_icon {
                Icon::Timer => t.warn,
                _ => t.text_primary,
            };
            let watching_color = if open {
                t.text_primary
            } else {
                t.text_secondary
            };
            let scheduled_color = if open {
                t.text_primary
            } else {
                t.text_tertiary
            };
            let scheduled_icon_color = if open {
                scheduled_active_icon
            } else {
                t.text_tertiary
            };

            BaseButton::new(trigger_id.clone())
                .accessibility_label(trigger_tip.clone())
                .group(group.clone())
                .flex_none()
                .h(px(24.))
                .px(px(7.))
                .flex()
                .items_center()
                .gap(SPACE_2H)
                .rounded(theme::radius_2())
                .cursor_pointer()
                .when(open, |trigger| trigger.bg(chosen_bg))
                .when(!open, |trigger| {
                    let tip = trigger_tip.clone();
                    trigger
                        .hover(move |style| style.bg(hover_bg))
                        .map(|trigger| {
                            gpui_kit::StatefulInteractiveElement::tooltip(trigger, ui::tooltip(tip))
                        })
                })
                .when(waiting_count > 0, |trigger| {
                    let group = group.clone();
                    trigger.child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(SPACE_1)
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(10.))
                                    .rounded_full()
                                    .bg(t.live.opacity(0.14))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(div().size(px(6.)).rounded_full().bg(t.live)),
                            )
                            .child(
                                ui::text(
                                    t!("{count} watching", count = waiting_count),
                                    TEXT_XS,
                                    FontWeight::MEDIUM,
                                )
                                .font_features(theme::tabular())
                                .text_color(watching_color)
                                .when(!open, |label| {
                                    label.group_hover(group, move |style| {
                                        style.text_color(text_primary)
                                    })
                                }),
                            ),
                    )
                })
                .when(scheduled_total > 0, |trigger| {
                    let icon_group = group.clone();
                    let label_group = group.clone();
                    trigger.child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                ui::icon(scheduled_icon, 11.5)
                                    .text_color(scheduled_icon_color)
                                    .when(!open, |icon| {
                                        icon.group_hover(icon_group, move |style| {
                                            style.text_color(scheduled_active_icon)
                                        })
                                    }),
                            )
                            .child(
                                ui::text(
                                    t!("{count} scheduled", count = scheduled_total),
                                    TEXT_XS,
                                    FontWeight::NORMAL,
                                )
                                .font_features(theme::tabular())
                                .text_color(scheduled_color)
                                .when(!open, |label| {
                                    label.group_hover(label_group, move |style| {
                                        style.text_color(text_primary)
                                    })
                                }),
                            ),
                    )
                })
                .into_any_element()
        })
        .content(move |_, window, cx| {
            let popover = cx.entity();
            let close = list_picker::dismiss(popover.clone());
            let removing = window.use_keyed_state(
                SharedString::from(format!("triggers-removing-{agent_id}")),
                cx,
                |_, _| HashSet::<u64>::new(),
            );
            let Some(bench_entity) = this.upgrade() else {
                return div().into_any_element();
            };
            let bench = bench_entity.read(cx);
            let all_own = bench
                .chats
                .open
                .get(&agent_id)
                .and_then(|chat| chat.state.as_ref())
                .map_or(&[][..], |state| state.triggers.as_slice());
            let hiding = removing.read(cx);
            let mut waiting: Vec<ChatTrigger> = Vec::new();
            let mut scheduled: Vec<ChatTrigger> = Vec::new();
            for trigger in all_own {
                if hiding.contains(&trigger.id) {
                    continue;
                }
                if is_waiting(&trigger.when) {
                    waiting.push(trigger.clone());
                } else {
                    scheduled.push(trigger.clone());
                }
            }
            let automations = project_owned
                .as_ref()
                .and_then(|(_, folder)| bench.playbook_of(folder))
                .map(|playbook| active_automations(&playbook.automation, all_own))
                .unwrap_or_default();

            render_popover(
                PopoverData {
                    agent_id: agent_id.clone(),
                    agent_name: agent_name.clone(),
                    waiting,
                    scheduled,
                    automations,
                    project: project_owned.clone(),
                },
                &this,
                &popover,
                &removing,
                close,
                cx,
            )
        });

    Some(div().flex_none().child(popover).into_any_element())
}

struct PopoverData {
    agent_id: String,
    agent_name: Option<String>,
    waiting: Vec<ChatTrigger>,
    scheduled: Vec<ChatTrigger>,
    automations: Vec<AutomationRow>,
    project: Option<(String, String)>,
}

fn render_popover(
    data: PopoverData,
    bench: &WeakEntity<Workbench>,
    popover: &Entity<PopoverState>,
    removing: &Entity<HashSet<u64>>,
    close: list_picker::Dismiss,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let title = match &data.agent_name {
        Some(name) => t!("Triggers on @{name}", name = name),
        None => t!("Triggers").to_owned(),
    };

    let mut sections: Vec<AnyElement> = Vec::new();
    let mut section_at = 0usize;

    if !data.waiting.is_empty() {
        let rows: Vec<AnyElement> = data
            .waiting
            .iter()
            .map(|trigger| {
                chat_trigger_row(trigger, true, &data.agent_id, bench, popover, removing, &t)
            })
            .collect();
        sections.push(section_block(
            t!("Waiting now"),
            data.waiting.len(),
            true,
            section_at > 0,
            rows,
            &t,
            cx,
        ));
        section_at += 1;
    }

    if !data.scheduled.is_empty() {
        let rows: Vec<AnyElement> = data
            .scheduled
            .iter()
            .map(|trigger| {
                chat_trigger_row(trigger, false, &data.agent_id, bench, popover, removing, &t)
            })
            .collect();
        sections.push(section_block(
            t!("Scheduled in this chat"),
            data.scheduled.len(),
            false,
            section_at > 0,
            rows,
            &t,
            cx,
        ));
        section_at += 1;
    }

    if !data.automations.is_empty() {
        let rows: Vec<AnyElement> = data
            .automations
            .iter()
            .map(|auto| automation_row(auto, data.project.as_ref(), bench, close.clone(), &t))
            .collect();
        sections.push(section_block(
            t!("Project automations"),
            data.automations.len(),
            false,
            section_at > 0,
            rows,
            &t,
            cx,
        ));
    }

    let empty = sections.is_empty();
    let footer = data.project.as_ref().map(|(project_id, folder)| {
        let count = data.automations.len();
        let summary = match count {
            0 => t!("Project automations").to_owned(),
            1 => t!("1 project automation active").to_owned(),
            n => t!("{count} project automations active", count = n),
        };
        let (bench, close, project_id, folder) = (
            bench.clone(),
            close.clone(),
            project_id.clone(),
            folder.clone(),
        );
        let accent = t.accent;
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
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .child(
                        ui::icon(Icon::Bolt, 12.)
                            .flex_none()
                            .text_color(t.text_tertiary),
                    )
                    .child(
                        ui::text(summary, TEXT_XS, FontWeight::NORMAL)
                            .truncate()
                            .text_color(t.text_secondary),
                    ),
            )
            .child(
                BaseButton::new("triggers-open-automation")
                    .accessibility_label(t!("Open Playbook Automation"))
                    .flex_none()
                    .h(px(22.))
                    .px(SPACE_1H)
                    .flex()
                    .items_center()
                    .gap(SPACE_1)
                    .rounded(theme::radius_1())
                    .hover(move |style| style.bg(Hsla { a: 0.12, ..accent }))
                    .on_click(move |_, window, cx| {
                        close(window, cx);
                        bench
                            .update(cx, |bench, cx| {
                                bench.open_automation(&project_id, &folder, window, cx)
                            })
                            .ok();
                    })
                    .child(
                        ui::text(t!("Automation"), TEXT_XS, FontWeight::MEDIUM).text_color(accent),
                    )
                    .child(ui::icon(Icon::ExternalLink, 11.).text_color(accent)),
            )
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
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(SPACE_1H)
                        .child(ui::icon(Icon::Timer, 13.).flex_none().text_color(t.warn))
                        .child(
                            ui::text(title, TEXT_XS_H, FontWeight::SEMIBOLD)
                                .truncate()
                                .text_color(t.text_primary),
                        ),
                )
                .child(
                    BaseButton::new("triggers-popover-close")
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
                .id("triggers-popover-body")
                .max_h(px(340.))
                .overflow_y_scroll()
                .p(SPACE_1H)
                .flex()
                .flex_col()
                .when(empty, |body| {
                    body.child(
                        div().py(SPACE_4).px(SPACE_3).flex().justify_center().child(
                            ui::text(t!("No active triggers"), TEXT_XS, FontWeight::NORMAL)
                                .text_color(t.text_tertiary),
                        ),
                    )
                })
                .children(sections),
        )
        .children(footer)
        .into_any_element()
}

fn section_block(
    label: &str,
    count: usize,
    live: bool,
    bordered: bool,
    rows: Vec<AnyElement>,
    t: &Tokens,
    cx: &App,
) -> AnyElement {
    div()
        .py(px(3.))
        .when(bordered, |section| {
            section
                .mt(SPACE_1)
                .pt(SPACE_1H)
                .border_t(theme::border())
                .border_color(t.border)
        })
        .flex()
        .flex_col()
        .child(
            div()
                .px(SPACE_2)
                .pt(px(2.))
                .pb(SPACE_1)
                .flex()
                .items_center()
                .gap(SPACE_2)
                .when(live, |head| {
                    head.child(div().size(px(6.)).rounded_full().bg(t.live).flex_none())
                })
                .child(ui::caps(label, cx).flex_none())
                .child(
                    div()
                        .flex_none()
                        .font_family(theme::mono_font())
                        .font_features(theme::tabular())
                        .text_size(theme::ui_text(TEXT_3XS))
                        .text_color(t.text_secondary)
                        .child(count.to_string()),
                )
                .child(div().flex_1().h(px(1.)).bg(t.border)),
        )
        .children(rows)
        .into_any_element()
}

fn chat_trigger_row(
    trigger: &ChatTrigger,
    live: bool,
    agent_id: &str,
    bench: &WeakEntity<Workbench>,
    popover: &Entity<PopoverState>,
    removing: &Entity<HashSet<u64>>,
    t: &Tokens,
) -> AnyElement {
    let (icon, icon_color) = match &trigger.when {
        TriggerWhen::Ci { .. } => (Icon::Github, t.live),
        TriggerWhen::Mod { .. } => (Icon::Bolt, t.live),
        TriggerWhen::Mail { .. } => (Icon::Inbox, t.live),
        TriggerWhen::Webhook { .. } => (Icon::Bolt, t.text_secondary),
        TriggerWhen::Once { .. } | TriggerWhen::Every { .. } | TriggerWhen::Daily { .. } => {
            (Icon::Timer, t.warn)
        }
    };
    let timing = short_when(&trigger.when, trigger.next_at);
    let tip = detail_tooltip(trigger);
    let hover_bg = t.surface_hover;
    let danger = t.danger;

    let copy = match &trigger.when {
        TriggerWhen::Webhook { url } => {
            let url = url.clone();
            let bench = bench.clone();
            Some(
                BaseButton::new(SharedString::from(format!(
                    "popover-trigger-copy-{}",
                    trigger.id
                )))
                .accessibility_label(t!(
                    "Copy the address of trigger {title}",
                    title = trigger.title
                ))
                .flex_none()
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme::radius_1())
                .hover(move |style| style.bg(hover_bg))
                .tooltip(ui::tooltip(t!("Copy webhook address")))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                    bench
                        .update(cx, |bench, cx| {
                            bench.notify(toast::success(t!("Address copied")), cx)
                        })
                        .ok();
                })
                .child(ui::icon(Icon::Copy, 11.).text_color(t.text_tertiary)),
            )
        }
        _ => None,
    };

    let remove = {
        let id = trigger.id;
        let agent = agent_id.to_owned();
        let bench = bench.clone();
        let popover = popover.clone();
        let removing = removing.clone();
        let cancel_tip = if live {
            t!("Cancel waiter")
        } else {
            t!("Remove schedule")
        };
        BaseButton::new(SharedString::from(format!(
            "popover-trigger-remove-{}",
            trigger.id
        )))
        .accessibility_label(t!("Remove trigger {title}", title = trigger.title))
        .flex_none()
        .size(px(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::radius_1())
        .text_color(t.text_tertiary)
        .hover(move |style| style.bg(Hsla { a: 0.16, ..danger }).text_color(danger))
        .tooltip(ui::tooltip(cancel_tip))
        .on_click(move |_, _, cx| {
            removing.update(cx, |set, _| {
                set.insert(id);
            });
            popover.update(cx, |_, cx| cx.notify());
            let (removing, popover, agent) = (removing.clone(), popover.clone(), agent.clone());
            bench
                .update(cx, |bench, cx| {
                    let asked = bench
                        .chat_target(&agent)
                        .request_typed::<call::RemoveTrigger>(TriggerParams { trigger: id });
                    cx.spawn(async move |bench, cx| match asked.await {
                        Ok(_) => {
                            let _ = bench.update(cx, |bench, cx| {
                                bench.notify(toast::success(t!("Removed")), cx);
                                bench.redraw_composer(&agent, cx);
                            });
                        }
                        Err(_) => {
                            removing.update(cx, |set, _| {
                                set.remove(&id);
                            });
                            popover.update(cx, |_, cx| cx.notify());
                            let _ = bench.update(cx, |bench, cx| {
                                bench.notify(toast::error(t!("It was not removed")), cx);
                            });
                        }
                    })
                    .detach();
                })
                .ok();
        })
        .child(ui::icon(Icon::Close, 11.))
    };

    div()
        .id(SharedString::from(format!(
            "popover-trigger-row-{}",
            trigger.id
        )))
        .h(px(ROW_HEIGHT))
        .px(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .rounded(theme::radius_2())
        .hover(move |style| style.bg(hover_bg))
        .tooltip(ui::tooltip(tip))
        .child(ui::icon(icon, 13.).flex_none().text_color(icon_color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_XS_H))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(trigger.title.clone()),
        )
        .when(!timing.is_empty(), |row| {
            row.child(
                div()
                    .flex_none()
                    .max_w(px(124.))
                    .truncate()
                    .font_family(theme::mono_font())
                    .font_features(theme::tabular())
                    .text_size(theme::ui_text(TEXT_2XS))
                    .text_color(if live {
                        t.text_secondary
                    } else {
                        t.text_tertiary
                    })
                    .child(timing),
            )
        })
        .children(copy)
        .child(remove)
        .into_any_element()
}

fn automation_row(
    auto: &AutomationRow,
    project: Option<&(String, String)>,
    bench: &WeakEntity<Workbench>,
    close: list_picker::Dismiss,
    t: &Tokens,
) -> AnyElement {
    let icon_color = match auto.mark {
        Icon::Timer => t.warn,
        _ => t.text_secondary,
    };
    let hover_bg = t.surface_hover;
    let tip = format!("{} · {}", auto.detail, t!("Opens Automation"));
    let row = div()
        .id(SharedString::from(format!(
            "popover-automation-{}",
            auto.id
        )))
        .h(px(ROW_HEIGHT))
        .px(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .rounded(theme::radius_2())
        .hover(move |style| style.bg(hover_bg))
        .tooltip(ui::tooltip(tip))
        .child(ui::icon(auto.mark, 13.).flex_none().text_color(icon_color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_XS_H))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(auto.title.clone()),
        )
        .when(!auto.short_when.is_empty(), |row| {
            row.child(
                div()
                    .flex_none()
                    .max_w(px(124.))
                    .truncate()
                    .font_family(theme::mono_font())
                    .font_features(theme::tabular())
                    .text_size(theme::ui_text(TEXT_2XS))
                    .text_color(t.text_tertiary)
                    .child(auto.short_when.clone()),
            )
        });

    match project {
        Some((project_id, folder)) => {
            let (bench, project_id, folder) = (bench.clone(), project_id.clone(), folder.clone());
            row.clicks(move |_, window, cx| {
                close(window, cx);
                bench
                    .update(cx, |bench, cx| {
                        bench.open_automation(&project_id, &folder, window, cx)
                    })
                    .ok();
            })
            .into_any_element()
        }
        None => row.into_any_element(),
    }
}

fn is_waiting(when: &TriggerWhen) -> bool {
    matches!(
        when,
        TriggerWhen::Ci { .. } | TriggerWhen::Mod { .. } | TriggerWhen::Mail { .. }
    )
}

fn is_timed(when: &TriggerWhen) -> bool {
    matches!(
        when,
        TriggerWhen::Once { .. } | TriggerWhen::Every { .. } | TriggerWhen::Daily { .. }
    )
}

fn automation_mark(when: &TriggerWhen, from_github: bool) -> Option<Icon> {
    match when {
        TriggerWhen::Webhook { .. } => Some(if from_github {
            Icon::Github
        } else {
            Icon::Bolt
        }),
        TriggerWhen::Once { .. } | TriggerWhen::Every { .. } | TriggerWhen::Daily { .. } => {
            Some(Icon::Timer)
        }
        TriggerWhen::Mail { .. } => Some(Icon::Inbox),
        TriggerWhen::Ci { .. } | TriggerWhen::Mod { .. } => None,
    }
}

fn automation_summary(lines: &[RunsAlone], own: &[ChatTrigger]) -> (usize, bool, Option<Icon>) {
    let mut count = 0usize;
    let mut has_timer = false;
    let mut first_mark = None;
    for line in lines {
        let RunsAlone::Trigger {
            id,
            when,
            paused: None,
            from_github,
            ..
        } = line
        else {
            continue;
        };
        if own.iter().any(|trigger| trigger.id == *id) {
            continue;
        }
        let Some(mark) = automation_mark(when, *from_github) else {
            continue;
        };
        count += 1;
        has_timer |= mark == Icon::Timer;
        if first_mark.is_none() {
            first_mark = Some(mark);
        }
    }
    (count, has_timer, first_mark)
}

fn active_automations(lines: &[RunsAlone], own: &[ChatTrigger]) -> Vec<AutomationRow> {
    lines
        .iter()
        .filter_map(|line| automation_of(line, own))
        .collect()
}

fn automation_of(line: &RunsAlone, own: &[ChatTrigger]) -> Option<AutomationRow> {
    let RunsAlone::Trigger {
        id,
        title,
        when,
        next_at,
        paused: None,
        from_github,
        ..
    } = line
    else {
        return None;
    };
    if own.iter().any(|trigger| trigger.id == *id) {
        return None;
    }
    let mark = automation_mark(when, *from_github)?;
    let short = short_when(when, *next_at);
    let detail = detail_of(when, *next_at);
    Some(AutomationRow {
        id: *id,
        mark,
        title: title.clone(),
        short_when: short,
        detail,
    })
}

fn trigger_tooltip(waiting: usize, scheduled: usize) -> String {
    match (waiting, scheduled) {
        (w, s) if w > 0 && s > 0 => {
            t!(
                "{waiting} watching · {scheduled} scheduled",
                waiting = w,
                scheduled = s
            )
        }
        (w, _) if w > 0 => t!("{waiting} watching", waiting = w),
        (_, s) => t!("{scheduled} scheduled", scheduled = s),
    }
}

fn detail_tooltip(trigger: &ChatTrigger) -> String {
    match &trigger.when {
        TriggerWhen::Webhook { url } => {
            format!("{} · {url}", super::live::fires(trigger))
        }
        _ => super::live::fires(trigger),
    }
}

fn detail_of(when: &TriggerWhen, next_at: Option<u64>) -> String {
    match when {
        TriggerWhen::Webhook { .. } => t!("on each request").to_owned(),
        TriggerWhen::Ci { on } => t!("when CI on {on} ends", on = on),
        TriggerWhen::Mod { on } => t!("when {on} changes", on = on),
        TriggerWhen::Mail { account, summary } => t!(
            "on mail in {account} ({summary})",
            account = account,
            summary = summary
        ),
        _ => {
            let next = next_at
                .and_then(|at| i64::try_from(at).ok())
                .and_then(chrono::DateTime::from_timestamp_millis)
                .map(crate::agents::limits::day_and_time)
                .unwrap_or_default();
            match super::live::repeats(when) {
                Some(repeats) if !next.is_empty() => {
                    t!("{repeats} · next {next}", repeats = repeats, next = next)
                }
                Some(repeats) => repeats,
                None => next,
            }
        }
    }
}

fn short_when(when: &TriggerWhen, next_at: Option<u64>) -> String {
    match when {
        TriggerWhen::Ci { on } | TriggerWhen::Mod { on } => on.clone(),
        TriggerWhen::Mail { account, .. } => account.clone(),
        TriggerWhen::Webhook { .. } => t!("webhook").to_owned(),
        TriggerWhen::Every { .. } => super::live::repeats(when).unwrap_or_default(),
        TriggerWhen::Daily { minute, .. } => {
            let repeats = super::live::repeats(when).unwrap_or_default();
            let clock = format!("{:02}:{:02}", minute / 60, minute % 60);
            if repeats.is_empty() {
                clock
            } else {
                format!("{repeats} {clock}")
            }
        }
        TriggerWhen::Once { at } => short_next(next_at.unwrap_or(*at)),
    }
}

fn short_next(at: u64) -> String {
    let Ok(millis) = i64::try_from(at) else {
        return String::new();
    };
    let Some(at) = chrono::Local.timestamp_millis_opt(millis).single() else {
        return String::new();
    };
    let days = (at.date_naive() - chrono::Local::now().date_naive()).num_days();
    match days {
        ..=0 => at.format("%H:%M").to_string(),
        1 => t!("tomorrow {time}", time = at.format("%H:%M")),
        2..=6 => at.format("%a %H:%M").to_string(),
        _ => at.format("%-d %b %H:%M").to_string(),
    }
}
