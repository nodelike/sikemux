mod automation;
mod general;
mod layout;
mod repos;
mod setup;
mod trust;
mod work;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{div, px, AnyElement, App, Context, Entity, IntoElement, ParentElement, Styled};
use sikemux_view::playbook::{Playbook, RunsAlone};
use sikemux_view::workspace::ProjectInfo;

use self::automation::{automation_group, schedule};
use self::general::{general_group, remove_footer};
use self::layout::gutter_group;
use self::setup::checkouts_setup_group;
use self::trust::trust_group;
use self::work::work_landing_group;
use super::{new_trigger, PlaybookTab};
use crate::theme::{self, Tokens, TEXT_XS_H};
use crate::ui::{Button, Variant};
use crate::workbench::Workbench;

pub(super) use automation::{sentence, WEEKDAYS};
pub(crate) use layout::{clickable_pill, quiet_word_pill};

pub(super) fn filter_count(
    bench: &Workbench,
    settings: &PlaybookTab,
    playbook: Option<&Playbook>,
    folder: &str,
    query: &str,
    cx: &App,
) -> usize {
    if query.is_empty() {
        return 0;
    }
    let mut hits = 0usize;
    let check_text = settings.check.read(cx).value().to_lowercase();
    let kept_by_sikemux = (bench.project_at(folder)).is_some_and(ProjectInfo::kept_by_sikemux);
    let static_rows = [
        "name rename project".to_owned(),
        "space".to_owned(),
        "browser profile".to_owned(),
        work::who_row(without_code(bench, folder)).to_owned(),
        "same for every project notifications limits quiet hours outbound host-wide".to_owned(),
        "trust graduate decide without asking".to_owned(),
        "remove from sikemux".to_owned(),
    ];
    let check_row = format!("check command {check_text}");
    let code_rows = [
        "when a turn ends done checks pass",
        "branch git",
        "new checkouts setup verify fresh checkout sikemux.json",
        "ports heavy commands one at a time",
        "code repositories git attach detach main",
        "new chats start in a worktree",
        "landed means committed pushed merged",
        "language servers lsp trust",
    ];
    hits += usize::from(!kept_by_sikemux && format!("folder path {folder}").contains(query));
    if without_code(bench, folder) {
        hits += usize::from(repos::NO_CODE_ROW.contains(query));
        hits += usize::from(!check_text.is_empty() && check_row.contains(query));
    } else {
        hits += code_rows.iter().filter(|hay| hay.contains(query)).count();
        hits += usize::from(check_row.contains(query));
    }
    for hay in &static_rows {
        if hay.contains(query) {
            hits += 1;
        }
    }
    if let Some(playbook) = playbook {
        for line in &playbook.automation {
            if let RunsAlone::Trigger { title, when, .. } = line {
                let hay = format!("{} {}", title, schedule(when)).to_lowercase();
                if hay.contains(query) {
                    hits += 1;
                }
            }
        }
        for candidate in &playbook.graduation_candidates {
            let hay = format!(
                "{} {} {}",
                candidate.proposed_rule, candidate.sample_question, candidate.picked_label
            )
            .to_lowercase();
            if hay.contains(query) {
                hits += 1;
            }
        }
    }
    hits
}

/// Whether the project in `folder` has no repository at all, so nothing here should talk of one.
fn without_code(bench: &Workbench, folder: &str) -> bool {
    (bench.project_at(folder))
        .is_some_and(|project| project.repos.is_empty() && project.cloning.is_none())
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
    let wide = settings.wide_gutter();
    let narrow_rows = !settings.wide_rows();
    let mut groups: Vec<AnyElement> = Vec::new();
    let without_code = without_code(bench, folder);

    if let Some(general_rows) = general_group(bench, settings, folder, query, narrow_rows, this, cx)
    {
        groups.push(gutter_group(
            t!("General"),
            None,
            if without_code {
                t!("Its name and who can see it.")
            } else {
                t!("What it's called and where it lives on this host.")
            },
            None,
            general_rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some(group) = repos::repos_group(bench, settings, folder, query, narrow_rows, this, cx) {
        groups.push(gutter_group(
            if without_code {
                t!("Code")
            } else {
                t!("Repositories")
            },
            group.count,
            if without_code {
                t!("Optional. Everything else works without it.")
            } else {
                t!("The code this project works on, if any.")
            },
            group.action,
            group.rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some(trust_rows) = trust_group(bench, playbook, folder, query, narrow_rows, this, cx) {
        groups.push(gutter_group(
            t!("Trust"),
            None,
            t!("What agents decide without asking."),
            None,
            trust_rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some(work_rows) = work_landing_group(
        bench,
        settings,
        playbook,
        folder,
        query,
        narrow_rows,
        this,
        cx,
    ) {
        groups.push(gutter_group(
            if without_code {
                t!("Finished work")
            } else {
                t!("Work & landing")
            },
            None,
            if without_code {
                t!("When an agent's work counts as done.")
            } else {
                t!("Where agents work, and when their work counts.")
            },
            None,
            work_rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    let setup = (!without_code)
        .then(|| checkouts_setup_group(settings, folder, query, narrow_rows, this, cx))
        .flatten();
    if let Some((setup_action, setup_rows)) = setup {
        groups.push(gutter_group(
            t!("Checkouts & setup"),
            None,
            t!("How a fresh checkout gets ready."),
            setup_action,
            setup_rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some((auto_count, auto_action, auto_rows)) =
        automation_group(playbook, folder, without_code, query, narrow_rows, this, cx)
    {
        groups.push(gutter_group(
            t!("Automation"),
            auto_count,
            t!("Work that starts by itself, on a clock or an event."),
            auto_action,
            auto_rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some(host_rows) = host_wide_group(query, narrow_rows, this, cx) {
        groups.push(gutter_group(
            t!("Same for every project"),
            None,
            t!("Set once for this host."),
            None,
            host_rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some(remove_el) =
        remove_footer(bench, settings, folder, query, wide, narrow_rows, this, cx)
    {
        groups.push(remove_el);
    }

    if groups.is_empty() && !query.is_empty() {
        return vec![div()
            .py(px(24.))
            .text_size(theme::ui_text(TEXT_XS_H))
            .text_color(t.text_tertiary)
            .child(t!("Nothing in Settings matches “{query}”.", query = query))
            .into_any_element()];
    }

    let form = settings
        .new_trigger
        .as_ref()
        .map(|form| new_trigger::sheet(form, folder, this, cx));

    vec![div()
        .w_full()
        .min_w_0()
        .relative()
        .when(form.is_some(), |wrap| wrap.min_h(px(600.)))
        .flex()
        .flex_col()
        .children(groups)
        .children(form)
        .into_any_element()]
}

/// Host-wide rows that live in Settings, linked from here rather than repeated.
fn host_wide_group(
    query: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<Vec<AnyElement>> {
    if !layout::match_row(
        query,
        "same for every project notifications limits quiet hours outbound host-wide",
    ) {
        return None;
    }
    let this = this.clone();
    let open = Button::new("home-open-limits", t!("Open in Settings"), Variant::Outline)
        .sized(26., 10., 12.)
        .on_click(move |_, window, cx| {
            this.update(cx, |bench, cx| {
                crate::settings::open(bench, crate::settings::Page::Notifications, window, cx)
            })
        })
        .into_any_element();
    Some(vec![layout::setting_row(
        t!("Notifications & limits"),
        Some(t!("Quiet hours, daily limits, what agents may send").into()),
        false,
        narrow,
        open,
        cx,
    )])
}
