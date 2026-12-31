use gpui_kit::component::switch::Switch;
use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, IntoElement, ParentElement, SharedString, Styled,
};
use sikemux_calls::board::{BoardSettingsParams, Landing};
use sikemux_calls::call;
use sikemux_calls::landing::SetLandedMeansParams;
use sikemux_tasks::config::ConfigLoad;
use sikemux_view::playbook::{Lands, Playbook};
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::turn::{Landed, LandedMeans, LandingHistory};

use super::layout::{match_row, setting_row, value_pill, value_row};
use crate::playbook::PlaybookTab;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, TEXT_2XS_H};
use crate::toast;
use crate::ui::{Field, Segmented};
use crate::workbench::Workbench;

const MEANS: [(Landed, &str); 3] = [
    (Landed::Committed, n!("Committed")),
    (Landed::Pushed, n!("Pushed")),
    (Landed::Merged, n!("Merged")),
];

#[allow(clippy::too_many_arguments)]
pub(super) fn work_landing_group(
    bench: &Workbench,
    settings: &PlaybookTab,
    playbook: Option<&Playbook>,
    folder: &str,
    query: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<Vec<AnyElement>> {
    let mut rows = Vec::new();
    let project = bench.project_at(folder);
    let has_code = !super::without_code(bench, folder);
    let has_repos = project.is_some_and(|project| project.has_local_repos());

    if has_repos && match_row(query, "new chats start in a worktree edits branch") {
        let on = project.is_some_and(|p| p.worktree_default);
        let preferences = bench.preferences();
        let (this_wt, folder_wt, map_wt) = (
            this.clone(),
            folder.to_owned(),
            preferences.agent_worktree_defaults.clone(),
        );
        let sw = Switch::new("home-set-worktree")
            .checked(on)
            .on_change(move |checked, _, cx| {
                let (folder, map) = (folder_wt.clone(), map_wt.clone());
                let val = *checked;
                this_wt.update(cx, |bench, cx| {
                    bench.set_project_map(
                        PreferenceChange::AgentWorktreeDefaults,
                        map,
                        &folder,
                        val.then_some(true),
                    );
                    bench.notify(
                        toast::success(if val {
                            t!("New chats will start in a worktree")
                        } else {
                            t!("New chats will start on the current branch")
                        }),
                        cx,
                    );
                });
            })
            .into_any_element();
        rows.push(setting_row(
            t!("New chats start in a worktree"),
            Some(t!("Edits stay off your branch until merged").into()),
            false,
            narrow,
            sw,
            cx,
        ));
    }

    if let Some(playbook) = playbook {
        let lands = playbook.landing.lands;
        let means = playbook.landing.means.as_ref();
        let history = means.and_then(|m| m.history.as_ref());

        if match_row(query, who_row(!has_code)) {
            let (this_l, folder_l) = (this.clone(), folder.to_owned());
            let seg = Segmented::words(
                "home-set-who-lands",
                vec![
                    (SharedString::from(t!("Agents")), None),
                    (SharedString::from(t!("You")), None),
                ],
                usize::from(lands == Lands::Person),
            )
            .on_select(move |at, _, cx| {
                let landing = if *at == 1 {
                    Landing::Person
                } else {
                    Landing::Core
                };
                let folder = folder_l.clone();
                this_l.update(cx, |bench, cx| set_landing(bench, folder, landing, cx));
            })
            .into_any_element();
            let hint = match lands {
                Lands::Agents if !has_code => t!("They mark their own work done"),
                Lands::Person if !has_code => t!("Nothing counts as done until you say so"),
                Lands::Agents => t!("They land their own work once its checks pass"),
                Lands::Person => t!("Nothing counts as landed until you land it"),
            };
            rows.push(setting_row(
                if has_code {
                    t!("Who lands")
                } else {
                    t!("Who finishes")
                },
                Some(hint.into()),
                false,
                narrow,
                seg,
                cx,
            ));
        }

        if let Some(means) =
            means.filter(|_| has_repos && match_row(query, "landed means committed pushed merged"))
        {
            let chosen = MEANS
                .iter()
                .position(|(l, _)| *l == means.means)
                .unwrap_or(usize::MAX);
            let (this_m, folder_m) = (this.clone(), folder.to_owned());
            let seg = Segmented::words(
                "home-set-landed-means",
                MEANS
                    .iter()
                    .map(|(_, word)| (SharedString::from(crate::i18n::tr(word)), None))
                    .collect(),
                chosen,
            )
            .on_select(move |at, _, cx| {
                let Some((landed, _)) = MEANS.get(*at) else {
                    return;
                };
                let (folder, landed) = (folder_m.clone(), *landed);
                this_m.update(cx, |bench, cx| {
                    let asked = bench.target().request_typed::<call::SetLandedMeans>(
                        SetLandedMeansParams {
                            project: folder,
                            means: Some(landed),
                        },
                    );
                    bench.report(
                        asked,
                        t!("What landed means was not changed"),
                        |bench, _, cx| bench.notify(toast::success(t!("Landing changed")), cx),
                        cx,
                    );
                });
            })
            .into_any_element();
            let hint = means_hint(means);
            rows.push(setting_row(
                t!("Landed means"),
                Some(hint.into()),
                false,
                narrow,
                seg,
                cx,
            ));
        }

        let branch = history
            .filter(|_| has_code)
            .map(|h| h.branch.as_str())
            .or_else(|| {
                project
                    .and_then(|p| p.git.as_ref())
                    .map(|g| g.branch.as_str())
            })
            .filter(|b| !b.is_empty());
        if let Some(branch) = branch.filter(|b| match_row(query, &format!("branch {b}"))) {
            rows.push(value_row(
                t!("Branch"),
                None,
                narrow,
                value_pill(branch.to_owned(), true, cx).into_any_element(),
                cx,
            ));
        }

        if has_code && match_row(query, "when a turn ends done checks pass") {
            rows.push(value_row(
                t!("When a turn ends"),
                None,
                narrow,
                done_chip(lands, means.map(|m| m.means), cx),
                cx,
            ));
        }
    }

    let check_val = settings.check.read(cx).value().to_string();
    let checks = has_code || !check_val.is_empty();
    if checks && match_row(query, &format!("check command {check_val}")) {
        let invalid = settings
            .config
            .as_ref()
            .is_some_and(|c| matches!(c.load, ConfigLoad::Invalid { .. }));
        let hint = invalid.then(|| {
            SharedString::from(t!(
                "sikemux.json has mistakes; fix them to change the check."
            ))
        });
        rows.push(setting_row(
            t!("Check command"),
            hint,
            invalid,
            narrow,
            div()
                .w(px(220.))
                .child(Field::new(&settings.check).small().mono().aligned())
                .into_any_element(),
            cx,
        ));
    }

    (!rows.is_empty()).then_some(rows)
}

fn means_hint(means: &LandedMeans) -> String {
    match (&means.history, means.chosen) {
        (Some(history), false) => history_words(history),
        (Some(history), true) => t!(
            "You chose this · {history}",
            history = history_words(history)
        ),
        (None, true) => t!("You chose this").to_owned(),
        (None, false) => t!("Read from the project's history once it has commits").to_owned(),
    }
}

fn history_words(history: &LandingHistory) -> String {
    let branch = &history.branch;
    match (history.means, history.count, history.of) {
        (Landed::Committed, 1, 1) => t!(
            "The one change so far was committed on {branch}",
            branch = branch
        ),
        (Landed::Committed, count, of) if count == of => t!(
            "All {of} of the last changes were committed on {branch}",
            of = of,
            branch = branch
        ),
        (Landed::Committed, count, of) => t!(
            "{count} of the last {of} changes were committed on {branch}",
            count = count,
            of = of,
            branch = branch
        ),
        (Landed::Pushed, 1, 1) => t!(
            "The one change so far was pushed straight to {branch}",
            branch = branch
        ),
        (Landed::Pushed, count, of) if count == of => t!(
            "All {of} of the last changes were pushed straight to {branch}",
            of = of,
            branch = branch
        ),
        (Landed::Pushed, count, of) => t!(
            "{count} of the last {of} changes were pushed straight to {branch}",
            count = count,
            of = of,
            branch = branch
        ),
        (Landed::Merged, 1, 1) => t!(
            "The one change so far was merged into {branch}",
            branch = branch
        ),
        (Landed::Merged, count, of) if count == of => t!(
            "All {of} of the last changes were merged into {branch}",
            of = of,
            branch = branch
        ),
        (Landed::Merged, count, of) => t!(
            "{count} of the last {of} changes were merged into {branch}",
            count = count,
            of = of,
            branch = branch
        ),
        (Landed::Unknown, 1, 1) => t!(
            "The one change so far was brought to {branch}",
            branch = branch
        ),
        (Landed::Unknown, count, of) if count == of => t!(
            "All {of} of the last changes were brought to {branch}",
            of = of,
            branch = branch
        ),
        (Landed::Unknown, count, of) => t!(
            "{count} of the last {of} changes were brought to {branch}",
            count = count,
            of = of,
            branch = branch
        ),
    }
}

fn done_chip(lands: Lands, means: Option<Landed>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let words = match (lands, means) {
        (Lands::Person, _) => t!("Done · ready to land · checks pass"),
        (Lands::Agents, Some(Landed::Committed)) => t!("Done · committed · checks pass"),
        (Lands::Agents, Some(Landed::Merged)) => t!("Done · merged · checks pass"),
        (Lands::Agents, _) => t!("Done · landed · checks pass"),
    };
    div()
        .h(px(24.))
        .px(SPACE_2)
        .min_w_0()
        .max_w_full()
        .overflow_hidden()
        .rounded(theme::radius_2())
        .bg(t.surface_hover.opacity(0.75))
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(t.text_secondary)
        .child(div().size(px(6.)).flex_none().rounded_full().bg(t.accent))
        .child(div().min_w_0().truncate().child(words))
        .into_any_element()
}

/// What a search finds the row naming who finishes work by.
pub(super) fn who_row(without_code: bool) -> &'static str {
    match without_code {
        true => "who finishes agents you",
        false => "who lands agents you",
    }
}

fn set_landing(
    bench: &mut Workbench,
    folder: String,
    landing: Landing,
    cx: &mut Context<Workbench>,
) {
    let (refused, changed) = match super::without_code(bench, &folder) {
        true => (
            t!("Who finishes was not changed"),
            t!("Who finishes changed"),
        ),
        false => (t!("Who lands was not changed"), t!("Landing changed")),
    };
    let asked = bench
        .target()
        .request_typed::<call::BoardSettings>(BoardSettingsParams {
            project: folder,
            landing: Some(landing),
            ..BoardSettingsParams::default()
        });
    bench.report(
        asked,
        refused,
        move |bench, _, cx| bench.notify(toast::success(changed), cx),
        cx,
    );
}
