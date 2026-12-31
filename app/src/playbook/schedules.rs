use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, ClipboardItem, Context, Entity, IntoElement, ParentElement,
    SharedString, Styled,
};
use sikemux_calls::call;
use sikemux_calls::triggers::{HoldTriggerParams, TriggerParams};
use sikemux_view::chat::TriggerWhen;
use sikemux_view::playbook::{Playbook, RunsAlone};

use super::layout::{gutter_group, match_row, nothing_matches, setting_row};
use super::PlaybookTab;
use crate::icons::Icon;
use crate::playbook::{new_trigger, said};
use crate::theme::{self, Tokens, SPACE_2, TEXT_XS};
use crate::toast;
use crate::ui::IconButton;
use crate::workbench::Workbench;

pub(super) const WEEKDAYS: [&str; 7] = [
    n!("Sunday"),
    n!("Monday"),
    n!("Tuesday"),
    n!("Wednesday"),
    n!("Thursday"),
    n!("Friday"),
    n!("Saturday"),
];

pub(super) fn filter_count(playbook: Option<&Playbook>, query: &str) -> usize {
    (playbook.into_iter())
        .flat_map(|playbook| &playbook.automation)
        .filter(|line| match line {
            RunsAlone::Trigger { title, when, .. } => format!("{} {}", title, schedule(when))
                .to_lowercase()
                .contains(query),
            _ => false,
        })
        .count()
}

/// The Schedules tab: the work that starts by itself, and the sheet that adds one.
pub(super) fn page(
    bench: &Workbench,
    settings: &PlaybookTab,
    playbook: Option<&Playbook>,
    folder: &str,
    query: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let without_code = super::settings::without_code(bench, folder);
    let narrow = !settings.wide_rows();
    let Some((count, action, rows)) =
        group(playbook, folder, without_code, query, narrow, this, cx)
    else {
        return vec![nothing_matches(t!("Schedules"), query, cx)];
    };
    let list = gutter_group(
        t!("Schedules"),
        count,
        t!("Work that starts by itself, on a clock or an event."),
        action,
        rows,
        settings.wide_gutter(),
        true,
        cx,
    );
    let form =
        (settings.new_trigger.as_ref()).map(|form| new_trigger::sheet(form, folder, this, cx));
    vec![div()
        .w_full()
        .min_w_0()
        .relative()
        .when(form.is_some(), |wrap| wrap.min_h(px(600.)))
        .flex()
        .flex_col()
        .child(list)
        .children(form)
        .into_any_element()]
}

fn group(
    playbook: Option<&Playbook>,
    folder: &str,
    without_code: bool,
    query: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<(Option<SharedString>, Option<AnyElement>, Vec<AnyElement>)> {
    let t = Tokens::get(cx).clone();
    let triggers: Vec<&RunsAlone> = playbook
        .map(|p| {
            p.automation
                .iter()
                .filter(|line| matches!(line, RunsAlone::Trigger { .. }))
                .collect()
        })
        .unwrap_or_default();

    let shown: Vec<&RunsAlone> = triggers
        .iter()
        .copied()
        .filter(|line| {
            let RunsAlone::Trigger { title, when, .. } = line else {
                return false;
            };
            match_row(
                query,
                &format!("{} {} schedule automation trigger", title, schedule(when)),
            )
        })
        .collect();

    if !query.is_empty() && shown.is_empty() {
        return None;
    }

    let action = Some(new_trigger::entry(folder, this));
    let count = (!triggers.is_empty()).then(|| SharedString::from(triggers.len().to_string()));

    let rows: Vec<AnyElement> = if shown.is_empty() {
        vec![div()
            .px(px(10.))
            .py(px(7.))
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_tertiary)
            .child(if without_code {
                t!("Nothing yet. Ask any agent to do something every morning or every week, and it shows here.")
            } else {
                t!("Nothing yet. Ask any agent to do something on a schedule, or when CI ends, and it shows here.")
            })
            .into_any_element()]
    } else {
        shown
            .into_iter()
            .map(|line| trigger_row(line, narrow, this, cx))
            .collect()
    };

    Some((count, action, rows))
}

fn trigger_row(line: &RunsAlone, narrow: bool, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let RunsAlone::Trigger {
        id,
        title,
        when,
        paused,
        ..
    } = line
    else {
        return div().into_any_element();
    };
    let t = Tokens::get(cx).clone();
    let is_paused = paused.is_some();
    let (label, when_label) = match title.trim().is_empty() {
        true => (schedule(when), None),
        false => (title.clone(), Some(SharedString::from(schedule(when)))),
    };
    let address = match when {
        TriggerWhen::Webhook { url } if !url.is_empty() => Some(address_chip(*id, url, this)),
        _ => None,
    };
    let sw = {
        let (this_sw, id) = (this.clone(), *id);
        Switch::new(SharedString::from(format!("home-trig-sw-{id}")))
            .checked(!is_paused)
            .on_change(move |checked, _, cx| {
                let pause = !*checked;
                this_sw.update(cx, |bench, cx| {
                    let asked =
                        bench
                            .target()
                            .request_typed::<call::HoldTrigger>(HoldTriggerParams {
                                trigger: id,
                                paused: pause,
                            });
                    bench.report(
                        asked,
                        t!("It was not changed"),
                        move |bench, _, cx| {
                            bench.notify(
                                toast::success(if pause { t!("Paused") } else { t!("Resumed") }),
                                cx,
                            );
                        },
                        cx,
                    );
                });
            })
    };
    let rm = {
        let (this_rm, id) = (this.clone(), *id);
        IconButton::new(
            SharedString::from(format!("home-trig-rm-{id}")),
            Icon::Trash,
            t!("Remove"),
        )
        .small()
        .on_click(move |_, _, cx| {
            this_rm.update(cx, |bench, cx| {
                let asked = bench
                    .target()
                    .request_typed::<call::RemoveTrigger>(TriggerParams { trigger: id });
                bench.report(
                    asked,
                    t!("It was not removed"),
                    |bench, _, cx| bench.notify(toast::success(t!("Removed")), cx),
                    cx,
                );
            });
        })
    };

    let controls = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .children(address)
        .children(when_label.clone().filter(|_| !narrow).map(|when| {
            div()
                .max_w(px(220.))
                .truncate()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(when)
        }))
        .child(sw)
        .child(rm)
        .into_any_element();

    setting_row(
        label,
        when_label.filter(|_| narrow),
        true,
        narrow,
        controls,
        cx,
    )
}

fn address_chip(id: u64, url: &str, this: &Entity<Workbench>) -> AnyElement {
    let (copied, this) = (url.to_owned(), this.clone());
    IconButton::new(
        SharedString::from(format!("home-trig-copy-{id}")),
        Icon::Copy,
        t!("Copy webhook address"),
    )
    .small()
    .on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
        this.update(cx, |bench, cx| {
            bench.notify(toast::success(t!("Address copied")), cx)
        });
    })
    .into_any_element()
}

pub(super) fn sentence(when: &TriggerWhen, title: &str) -> String {
    let what = {
        let mut letters = title.trim().chars();
        let first = letters.next().unwrap_or_default();
        let rest: String = letters.collect();
        let shouting = rest.chars().next().is_some_and(char::is_uppercase);
        match shouting {
            true => format!("{first}{rest}"),
            false => format!("{}{rest}", first.to_lowercase()),
        }
    };
    let ends = what.ends_with(['.', '!', '?']);
    t!(
        "{when}, {what}{stop}",
        when = schedule(when),
        what = what,
        stop = if ends { "" } else { "." }
    )
}

fn schedule(when: &TriggerWhen) -> String {
    match when {
        TriggerWhen::Once { at } => t!(
            "On {day} at {time}",
            day = said::day(*at),
            time = clock_of(*at)
        ),
        TriggerWhen::Every { seconds } => every(*seconds),
        TriggerWhen::Daily { minute, weekdays } => {
            let at = format!("{}:{:02}", minute / 60, minute % 60);
            let mut days: Vec<u8> = weekdays.clone();
            days.sort_unstable();
            days.dedup();
            match days.as_slice() {
                [] => t!("Every day at {at}", at = at),
                [1, 2, 3, 4, 5] => t!("Every weekday at {at}", at = at),
                [0, 6] => t!("Every weekend at {at}", at = at),
                days => {
                    let names: Vec<&str> = (days.iter())
                        .filter_map(|day| {
                            WEEKDAYS
                                .get(usize::from(*day))
                                .copied()
                                .map(crate::i18n::tr)
                        })
                        .collect();
                    let named = match names.split_last() {
                        Some((last, [])) => (*last).to_owned(),
                        Some((last, rest)) => {
                            t!("{days} and {last}", days = rest.join(", "), last = last)
                        }
                        None => String::new(),
                    };
                    t!("Every {days} at {at}", days = named, at = at)
                }
            }
        }
        TriggerWhen::Webhook { .. } => t!("When its address is called").to_owned(),
        TriggerWhen::Ci { on } => t!("When CI on {branch} ends", branch = on),
        TriggerWhen::Mod { on } => t!("When {collection} changes", collection = on),
        TriggerWhen::Mail { account, summary } => {
            let safe_account = safe_mail_account(account);
            let safe_summary = scrub_emails(summary);
            let safe_summary = if safe_summary.is_empty() {
                "new mail".to_owned()
            } else {
                safe_summary
            };
            t!(
                "When mail arrives in {account} ({summary})",
                account = safe_account,
                summary = safe_summary
            )
        }
    }
}

fn safe_mail_account(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "mail".to_owned();
    }
    if trimmed.contains('@') {
        if let Some((display, _)) = trimmed.split_once('<') {
            let label = display.trim().trim_matches('"').trim_matches('\'').trim();
            if !label.is_empty() && !label.contains('@') {
                return label.to_owned();
            }
        }
        return "mail account".to_owned();
    }
    trimmed.to_owned()
}

fn scrub_emails(raw: &str) -> String {
    let trimmed = raw.trim();
    if !trimmed.contains('@') {
        return trimmed.to_owned();
    }
    let mut out = String::with_capacity(trimmed.len());
    let mut first = true;
    for token in trimmed.split_whitespace() {
        if !first {
            out.push(' ');
        }
        first = false;
        if looks_like_email_token(token) {
            let prefix: String = token
                .chars()
                .take_while(|c| matches!(c, '<' | '(' | '[' | '"' | '\''))
                .collect();
            let rest = token.strip_prefix(prefix.as_str()).unwrap_or(token);
            let suffix: String = rest
                .chars()
                .rev()
                .take_while(|c| matches!(c, '>' | ')' | ']' | '"' | '\'' | ',' | '.' | ';' | ':'))
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            out.push_str(&prefix);
            out.push_str("[redacted]");
            out.push_str(&suffix);
        } else {
            out.push_str(token);
        }
    }
    out
}

fn looks_like_email_token(token: &str) -> bool {
    let core = token.trim_matches(|c: char| {
        matches!(
            c,
            '<' | '>' | '(' | ')' | '[' | ']' | '"' | '\'' | ',' | '.' | ';' | ':'
        )
    });
    let Some((local, domain)) = core.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

fn every(seconds: u64) -> String {
    match seconds {
        604_800 => t!("Every week").to_owned(),
        86_400 => t!("Every day").to_owned(),
        3600 => t!("Every hour").to_owned(),
        s if s % 604_800 == 0 => t!("Every {count} weeks", count = s / 604_800),
        s if s % 86_400 == 0 => t!("Every {count} days", count = s / 86_400),
        s if s % 3600 == 0 => t!("Every {count} hours", count = s / 3600),
        s => match s.div_ceil(60) {
            1 => t!("Every minute").to_owned(),
            count => t!("Every {count} minutes", count = count),
        },
    }
}

fn clock_of(at: u64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_millis_opt(at as i64)
        .single()
        .map(|at| at.format("%-H:%M").to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_automation_summary_never_exposes_raw_emails() {
        let bare = schedule(&TriggerWhen::Mail {
            account: "alice@acme.com".into(),
            summary: "from bob@example.org about invoice".into(),
        });
        assert!(!bare.contains("alice@acme.com"), "leaked account: {bare}");
        assert!(!bare.contains("bob@example.org"), "leaked summary: {bare}");
        assert!(bare.contains("mail account"));
        assert!(bare.contains("[redacted]"));

        let named = schedule(&TriggerWhen::Mail {
            account: "Alice Smith <alice@acme.com>".into(),
            summary: "subject: \"urgent\" (<ceo@acme.com>,)".into(),
        });
        assert!(!named.contains("alice@acme.com"), "leaked account: {named}");
        assert!(!named.contains("ceo@acme.com"), "leaked summary: {named}");
        assert!(named.contains("Alice Smith"));

        let alias = schedule(&TriggerWhen::Mail {
            account: "work".into(),
            summary: "label:inbox".into(),
        });
        assert!(alias.contains("work"));
        assert!(alias.contains("label:inbox"));
    }
}
