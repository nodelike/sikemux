//! The projects a person's team already shares with them, which need no folder to begin.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Div, Entity, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, SharedString, StatefulInteractiveElement, Styled,
};
use sikemux_calls::call;
use sikemux_calls::org_catalog::OrgCatalogSyncParams;
use sikemux_calls::usage::Step;
use sikemux_view::prefs::{PreferenceChange, TabRailPage};
use sikemux_view::workspace::ProjectInfo;

use super::layout::Room;
use super::nav::{activate, go, keep_press, leave, usable_agents};
use super::{redraw, welcome_in, welcome_of, Stage, Stop, Welcome};
use crate::core::Target;
use crate::hosts::Place;
use crate::org_projects::{elsewhere, org_of, Access};
use crate::theme::{self, Tokens};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

pub(super) fn team_projects(bench: &Workbench) -> Vec<&ProjectInfo> {
    let projects = bench
        .this_view()
        .map_or(&[][..], |view| view.workspace.projects.as_slice());
    let mut projects: Vec<_> = (projects.iter())
        .filter(|project| project.org_project.is_some() && !Access::of(project).ended())
        .collect();
    projects.sort_by_cached_key(|project| project.name.to_lowercase());
    projects
}

/// Asks for the team's projects.
pub(super) fn read(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    if let Some(welcome) = welcome_of(bench) {
        welcome.joining = true;
        welcome.join_failed = false;
    }
    let here = Target::here(&bench.asks);
    cx.spawn(async move |bench, cx| {
        let synced = here
            .request_typed::<call::OrgCatalogSync>(OrgCatalogSyncParams { org_id: None })
            .await;
        let _ = bench.update(cx, |bench, cx| {
            if let Some(welcome) = welcome_of(bench) {
                welcome.joining = false;
                welcome.join_failed = !synced.as_ref().is_ok_and(|synced| synced.unread == 0);
                welcome.refused = synced.map(|synced| synced.forbidden).unwrap_or_default();
            }
            redraw(bench, cx);
        });
    })
    .detach();
}

/// Whether everything needed to say what comes next has been read.
pub(super) fn settled(bench: &Workbench, welcome: &Welcome) -> bool {
    if team_projects(bench).is_empty() {
        return !welcome.joining;
    }
    bench.agent_setup.found.is_some() || !needs_agent(bench, welcome)
}

/// Whether an agent still has to be set up here, as it does unless the team's own host runs the
/// project.
pub(super) fn needs_agent(bench: &Workbench, welcome: &Welcome) -> bool {
    usable_agents(bench) == 0
        && !chosen_project(bench, welcome)
            .is_some_and(|project| bench.org_host_ready(&Place::This, &project.id))
}

/// The project the person pointed at last, or the first one listed.
pub(super) fn chosen_project<'a>(
    bench: &'a Workbench,
    welcome: &Welcome,
) -> Option<&'a ProjectInfo> {
    let projects = team_projects(bench);
    (projects.iter())
        .find(|project| Some(&project.id) == welcome.joined.as_ref())
        .or(projects.first())
        .copied()
}

/// Opens the team project the person chose, with nothing to pick on this host.
pub(super) fn finish(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let Some(welcome) = welcome_in(bench) else {
        return;
    };
    let Some((project, wants_code)) = chosen_project(bench, welcome).map(|project| {
        let runs_here = bench.runs_there(&Place::This, &project.id);
        let away = runs_here && elsewhere(project).next().is_some();
        (project.id.clone(), away)
    }) else {
        return;
    };
    let (required, agent) = (welcome.required, welcome.chosen.clone());
    if required {
        Target::here(&bench.asks)
            .call_quietly::<call::FirstRunStep>(Step::SetupFinished { skipped: false });
    }
    if agent.is_some() {
        crate::settings::set(bench, PreferenceChange::LastAgentType(agent));
    }
    leave(bench, cx);
    if wants_code {
        bench.activate_without_chat(&project, cx);
        bench.open_repositories(&project);
    } else {
        bench.activate_project(&project, cx);
        bench.open_rail_on(TabRailPage::Agents, cx);
    }
}

fn project_row(
    bench: &Workbench,
    at: usize,
    project: &ProjectInfo,
    lit: bool,
    room: Room,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let this = this.clone();
    let lift = t.surface_sunken.blend(t.surface_chosen);
    let hovered = t.surface_sunken.blend(t.surface_hover);
    let org = org_of(bench, project);
    div()
        .id(SharedString::from(format!("welcome-team-{at}")))
        .flex_none()
        .h(px(room.row_height()))
        .px(px(room.list_edge()))
        .flex()
        .items_center()
        .gap(px(room.fit(14., 10.)))
        .cursor_pointer()
        .map(|row| match lit {
            true => row.bg(lift),
            false => row.hover(move |row| row.bg(hovered)),
        })
        .on_mouse_down(MouseButton::Left, keep_press)
        .clicks(move |_, window, cx| {
            this.update(cx, |bench, cx| {
                go(bench, Stop::Row(at), window, cx);
                activate(bench, false, window, cx);
            })
        })
        .children(org.map(|(id, name)| ui::org_mark(name, id, room.fit(22., 18.), cx)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(room.fit(17., 13.5)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(project.name.clone()),
        )
        .children(org.map(|(_, name)| {
            div()
                .flex_none()
                .max_w(px(room.pane_width() * 0.4))
                .truncate()
                .text_size(theme::ui_text(room.fit(14., 12.5)))
                .text_color(t.text_tertiary)
                .child(name.to_owned())
        }))
        .into_any_element()
}

/// Says which organizations kept their projects from the person.
fn refused_words(orgs: &[String]) -> String {
    t!(
        "You don't have access to projects in {orgs}.",
        orgs = orgs.join(", ")
    )
}

fn note(words: AnyElement, room: Room, t: &Tokens) -> AnyElement {
    div()
        .min_h(px(room.row_height()))
        .px(px(room.list_edge()))
        .flex()
        .items_center()
        .text_size(theme::ui_text(room.fit(15., 12.5)))
        .text_color(t.text_tertiary)
        .child(div().flex_1().min_w_0().child(words))
        .into_any_element()
}

pub(super) fn team_pane(
    bench: &Workbench,
    welcome: &Welcome,
    room: Room,
    this: &Entity<Workbench>,
    cx: &App,
) -> Div {
    let t = Tokens::get(cx).clone();
    let chosen = chosen_project(bench, welcome).map(|project| project.id.as_str());
    let mut rows: Vec<AnyElement> = (team_projects(bench).into_iter().enumerate())
        .map(|(at, project)| {
            let on = chosen == Some(project.id.as_str());
            project_row(bench, at, project, on, room, this, cx)
        })
        .collect();
    if rows.is_empty() {
        let refused = (!welcome.refused.is_empty()).then(|| refused_words(&welcome.refused));
        let words = match (welcome.joining, welcome.join_failed) {
            (true, _) => {
                ui::shimmer::shimmer("welcome-team-looking", t!("Getting your team's projects…"))
                    .into_any_element()
            }
            (false, true) => t!("Couldn't get your team's projects.").into_any_element(),
            (false, false) => refused
                .unwrap_or_else(|| t!("No projects are shared with you yet.").to_owned())
                .into_any_element(),
        };
        rows.push(note(words, room, &t));
    } else if !welcome.refused.is_empty() {
        let words = refused_words(&welcome.refused).into_any_element();
        rows.push(note(words, room, &t));
    }
    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(t.surface_sunken)
        .child(
            div()
                .flex_none()
                .pt(px(room.fit(40., 14.)))
                .pb(px(room.fit(14., 6.)))
                .px(px(room.list_edge()))
                .text_size(theme::ui_text(room.fit(15., 12.5)))
                .text_color(t.text_secondary)
                .child(t!("Your team's projects")),
        )
        .child(
            div()
                .id("welcome-team-rows")
                .track_scroll(&welcome.scroll)
                .flex_1()
                .min_h_0()
                .pb(px(room.list_inset()))
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .children(rows),
        )
}

/// A sign-in that went through while the welcome is up leads on to the team's projects, unless
/// the person gave up on it (`waited` is false) and has moved on since.
pub fn signed_in(bench: &mut Workbench, waited: bool, cx: &mut Context<Workbench>) {
    if let Some(welcome) = welcome_of(bench) {
        welcome.signed_in |= waited || welcome.stage == Stage::Start;
        redraw(bench, cx);
    }
}

/// Whether the welcome should move to the team's projects now.
pub(super) fn is_next(bench: &Workbench) -> bool {
    let Some(welcome) = welcome_in(bench) else {
        return false;
    };
    let already = welcome.required
        && welcome.stage == Stage::Start
        && welcome.at.is_none()
        && !crate::servers::orgs(bench).is_empty();
    already || welcome.signed_in
}
