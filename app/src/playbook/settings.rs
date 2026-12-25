mod attention;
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

use self::attention::{attention_group, outbound_group};
use self::automation::{automation_group, schedule};
use self::general::{general_group, remove_footer};
use self::layout::gutter_group;
use self::setup::checkouts_setup_group;
use self::trust::trust_group;
use self::work::work_landing_group;
use super::{new_trigger, PlaybookTab};
use crate::theme::{self, Tokens, TEXT_XS_H};
use crate::workbench::Workbench;

pub(super) use automation::{sentence, WEEKDAYS};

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
    let static_rows = [
        "name rename project".to_owned(),
        format!("folder path {folder}"),
        "space".to_owned(),
        "repositories git attach detach main".to_owned(),
        "browser profile".to_owned(),
        "language servers lsp trust".to_owned(),
        "new chats start in a worktree".to_owned(),
        "who lands agents you".to_owned(),
        "landed means committed pushed merged".to_owned(),
        "branch git".to_owned(),
        "when a turn ends".to_owned(),
        format!("check command {check_text}"),
        "new checkouts setup verify fresh checkout sikemux.json".to_owned(),
        "ports heavy commands one at a time".to_owned(),
        "attention decision decks quiet hours always rings seen for me daily cap host-wide"
            .to_owned(),
        "outbound limits enabled email slack discord stable releases digest reject limit host-wide"
            .to_owned(),
        "trust graduate decide without asking".to_owned(),
        "remove from sikemux".to_owned(),
    ];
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
    let _ = bench;
    hits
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

    if let Some(general_rows) = general_group(bench, settings, folder, query, narrow_rows, this, cx)
    {
        groups.push(gutter_group(
            t!("General"),
            None,
            t!("What it's called and where it lives on this host."),
            None,
            general_rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some(group) = repos::repos_group(bench, settings, folder, query, narrow_rows, this, cx) {
        groups.push(gutter_group(
            t!("Repositories"),
            group.count,
            t!("The code this project works on, if any."),
            group.action,
            group.rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some(attention_rows) = attention_group(bench, query, narrow_rows, this, cx) {
        groups.push(gutter_group(
            t!("Attention"),
            None,
            t!("Host-wide rules for when agents may reach you."),
            None,
            attention_rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some((outbound_action, outbound_rows)) =
        outbound_group(bench, query, narrow_rows, this, cx)
    {
        groups.push(gutter_group(
            t!("Outbound"),
            None,
            t!("Host-wide limits on what agents may send, and how often."),
            outbound_action,
            outbound_rows,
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
            t!("Work & landing"),
            None,
            t!("Where agents work, and when their work counts."),
            None,
            work_rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some((setup_action, setup_rows)) =
        checkouts_setup_group(settings, folder, query, narrow_rows, this, cx)
    {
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
        automation_group(playbook, folder, query, narrow_rows, this, cx)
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
