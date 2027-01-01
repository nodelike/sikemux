use std::path::Path;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    App, AppContext, Context, Focusable, KeyDownEvent, MouseDownEvent, PathPromptOptions,
    ScrollHandle, Task, Window,
};
use sikemux_calls::call;
use sikemux_calls::new_project::NewProjectParams;
use sikemux_calls::params::NoParams;
use sikemux_calls::project_roots::{ResolveParams, Resolved};
use sikemux_calls::usage::Step;
use sikemux_calls::workspace::UpdateProjectParams;
use sikemux_view::agent_accounts::CliStatus as AgentStatus;
use sikemux_view::layout::{At, OpenTab, PaneKind};
use sikemux_view::prefs::PreferenceChange;
use tokio::sync::oneshot;

use super::layout::{APPEAR_MILLIS, RESOLVE_MILLIS, TILES_ACROSS};
use super::naming::unnamed;
use super::poster::can_continue_projects;
use super::running::{self, Going};
use super::start::{LOCAL, TEAM};
use super::team::{self, chosen_project, needs_agent, settled, team_projects};
use super::{redraw, welcome_in, welcome_of, Beat, Candidate, Stage, Stop, Welcome};
use crate::agents::setup::{self, Found};
use crate::core::Target;
use crate::hosts::Place;
use crate::new_project::{Making, Start};
use crate::pickers::picker::ThenPicked;
use crate::screens::experience;
use crate::toast;
use crate::ui::path::this_home;
use crate::workbench::Workbench;

pub fn opened(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    setup::read(bench, cx);
    let asks = bench.asks.clone();
    cx.spawn(async move |bench, cx| {
        let tools = Target::here(&asks)
            .request_typed::<call::HostTools>(NoParams {})
            .await;
        let _ = bench.update(cx, |bench, cx| {
            if let (Some(welcome), Ok(tools)) = (welcome_of(bench), tools) {
                welcome.git_missing = !tools.git;
                welcome.wsl_agents = tools.wsl_agents;
            }
            redraw(bench, cx);
        });
    })
    .detach();
    let asks = bench.asks.clone();
    cx.spawn(async move |bench, cx| {
        let asked = Target::here(&asks)
            .request_typed::<call::FoundProjects>(NoParams {})
            .await;
        let failed = asked.is_err();
        let found = asked.unwrap_or_default();
        let _ = bench.update(cx, |bench, cx| {
            let Some(welcome) = welcome_of(bench) else {
                return;
            };
            let home = this_home();
            let fresh: Vec<Candidate> = found
                .projects
                .into_iter()
                .filter(|project| !welcome.rows.iter().any(|row| row.path == project.path))
                .map(|project| Candidate::found(project, home.as_deref()))
                .collect();
            welcome.rows.extend(fresh);
            welcome.partial = found.partial;
            welcome.scan_failed = failed;
            welcome.looking = false;
            redraw(bench, cx);
        });
    })
    .detach();
}

fn skip_opening(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    if let Some(welcome) = welcome_of(bench) {
        if matches!(welcome.beat, Beat::Resolving(_)) {
            welcome.beat = Beat::Done;
            welcome.stage_at = Instant::now();
        }
    }
    redraw(bench, cx);
}

fn opening_is_up(bench: &Workbench) -> bool {
    welcome_in(bench).is_some_and(|welcome| matches!(welcome.beat, Beat::Resolving(_)))
}

fn looks_like_path(text: &str) -> bool {
    text.starts_with(['/', '\\', '~', '.'])
        || Path::new(text).is_absolute()
        || matches!(text.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
}

pub(super) fn visible_rows(welcome: &Welcome) -> Vec<usize> {
    let filter = welcome.filter.trim().to_lowercase();
    let is_path = looks_like_path(&filter);
    (welcome.rows.iter().enumerate())
        .filter(|(_, row)| {
            filter.is_empty()
                || is_path
                || row.name.to_lowercase().contains(&filter)
                || row.shown.to_lowercase().contains(&filter)
        })
        .map(|(at, _)| at)
        .collect()
}

pub fn take_keys(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    if welcome_in(bench).is_none() {
        return;
    }
    running::follow(bench, window, cx);
    let busy = running::busy(bench);
    let elsewhere = bench.overlays.adding_server.is_some()
        || running::holds_keys(bench, window, cx)
        || types_a_name(bench, window, cx);
    let tile = welcome_in(bench).and_then(|welcome| pill_row(bench, welcome));
    let space = bench.shown_space();
    let Some(welcome) = welcome_of(bench) else {
        return;
    };
    if welcome._activation.is_none() {
        welcome._activation = Some(cx.observe_window_activation(window, |bench, window, cx| {
            let on_agents = welcome_in(bench).is_some_and(|welcome| welcome.stage == Stage::Agents);
            if window.is_window_active() && on_agents && !running::busy(bench) {
                setup::recheck(bench, cx);
            }
        }));
    }
    if welcome.path.is_none() {
        let path = cx
            .new(|cx| InputState::new(window, cx).placeholder(t!("Find a folder or type a path")));
        let typing = cx.subscribe_in(
            &path,
            window,
            |bench, field, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let typed = field.read(cx).value().to_string();
                    if let Some(welcome) = welcome_of(bench) {
                        welcome.error = None;
                        welcome.filter = typed;
                    }
                    redraw(bench, cx);
                }
                InputEvent::Focus => {
                    if let Some(welcome) = welcome_of(bench) {
                        welcome.at = Some(Stop::Field);
                    }
                    redraw(bench, cx);
                }
                InputEvent::PressEnter { .. } => add_typed(bench, window, cx),
                _ => {}
            },
        );
        welcome.path = Some(path);
        welcome._typing = Some(typing);
    }
    if welcome.making.is_none() {
        let making = Making::new("", Place::This, space, ThenPicked::StartChat, window, cx);
        welcome._naming = Some(cx.subscribe_in(
            &making.name,
            window,
            |bench, _, event: &InputEvent, window, cx| match event {
                InputEvent::Focus => {
                    if let Some(welcome) = welcome_of(bench) {
                        welcome.at = Some(Stop::Name);
                    }
                    redraw(bench, cx);
                }
                InputEvent::PressEnter { .. } => primary(bench, window, cx),
                _ => {}
            },
        ));
        welcome.making = Some(making);
    }
    // The folders were still being looked for when the page opened, and there are none.
    let list_went = welcome.stage == Stage::Projects
        && welcome.names()
        && matches!(
            welcome.at,
            None | Some(Stop::Field | Stop::Browse | Stop::Row(_))
        );
    if let Beat::Resolving(since) = welcome.beat {
        let opening = Duration::from_millis(RESOLVE_MILLIS + APPEAR_MILLIS);
        if cx.reduce_motion() || since.elapsed() >= opening {
            welcome.beat = Beat::Done;
        }
    }
    let finished = std::mem::replace(&mut welcome.was_busy, busy) && !busy;
    if finished && welcome.stage == Stage::Agents {
        welcome.at = tile.map(Stop::Row);
        welcome.root.focus(window, cx);
    }
    if list_went {
        return go(bench, Stop::Name, window, cx);
    }
    if !elsewhere && !welcome.root.contains_focused(window, cx) {
        welcome.root.focus(window, cx);
    }
    if team::is_next(bench) {
        show_team(bench, window, cx);
    }
}

/// Whether the keys are in the new project's name, which may not have been drawn yet.
fn types_a_name(bench: &Workbench, window: &Window, cx: &App) -> bool {
    welcome_in(bench)
        .filter(|welcome| welcome.stage == Stage::Projects && welcome.names())
        .and_then(|welcome| welcome.making.as_ref())
        .is_some_and(|making| making.name.read(cx).focus_handle(cx).is_focused(window))
}

/// On to the projects of the teams already signed in to.
fn show_team(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    if let Some(welcome) = welcome_of(bench) {
        welcome.signed_in = false;
        welcome.team = true;
    }
    team::read(bench, cx);
    show_stage(bench, Stage::Team, window, cx);
}

fn found_agents(bench: &Workbench) -> &[Found] {
    bench.agent_setup.found.as_deref().unwrap_or_default()
}

fn is_ready(agent: &Found) -> bool {
    matches!(agent.status, AgentStatus::Ready { .. })
}

pub(super) fn usable_agents(bench: &Workbench) -> usize {
    found_agents(bench)
        .iter()
        .filter(|agent| setup::usable(&agent.status))
        .count()
}

pub(super) fn recheck_offered(bench: &Workbench) -> bool {
    !running::busy(bench) && bench.agent_setup.found.is_some() && usable_agents(bench) == 0
}

pub(super) fn found_agent<'a>(bench: &'a Workbench, kind: &str) -> Option<&'a Found> {
    found_agents(bench).iter().find(|agent| agent.kind == kind)
}

pub(super) fn listed_agents(bench: &Workbench) -> Vec<&Found> {
    let found = found_agents(bench);
    let ready = found.iter().filter(|agent| is_ready(agent));
    let with_step = found
        .iter()
        .filter(|agent| !is_ready(agent) && running::next(bench, agent).is_some());
    let mut listed: Vec<&Found> = ready.chain(with_step).collect();
    let rest: Vec<&Found> = found
        .iter()
        .filter(|agent| !listed.iter().any(|shown| shown.kind == agent.kind))
        .collect();
    let more = !listed.is_empty();
    listed.extend(rest.into_iter().filter(|agent| {
        // One Sikemux cannot install is worth a tile only once it is here.
        !more || !matches!(agent.status, AgentStatus::Missing)
    }));
    listed
}

fn startable_agents(bench: &Workbench) -> Vec<&Found> {
    listed_agents(bench)
        .into_iter()
        .filter(|agent| setup::usable(&agent.status))
        .filter(|agent| bench.launcher_of_kind(&agent.kind).is_some())
        .collect()
}

pub(super) fn pill_row(bench: &Workbench, welcome: &Welcome) -> Option<usize> {
    let kind = welcome.agent.as_deref()?;
    listed_agents(bench)
        .iter()
        .position(|agent| agent.kind == kind)
}

pub(super) fn keyed_tile<'a>(
    bench: &'a Workbench,
    welcome: &Welcome,
) -> Option<(usize, &'a Found)> {
    match (welcome.stage, welcome.at) {
        (Stage::Agents, Some(Stop::Row(row))) => Some((row, *listed_agents(bench).get(row)?)),
        _ => None,
    }
}

/// The agent that starts the first chat.
pub(super) fn start_agent(bench: &Workbench) -> Option<&Found> {
    let startable = startable_agents(bench);
    let chosen = welcome_in(bench).and_then(|welcome| welcome.chosen.as_deref());
    startable
        .iter()
        .find(|agent| Some(agent.kind.as_str()) == chosen)
        .or(startable.first())
        .copied()
}

fn stops(bench: &Workbench, welcome: &Welcome) -> Vec<Stop> {
    let back = (welcome.stage != welcome.first).then_some(Stop::Back);
    match welcome.stage {
        Stage::Start => vec![Stop::Row(TEAM), Stop::Row(LOCAL), Stop::Share],
        Stage::Team => (0..team_projects(bench).len())
            .map(Stop::Row)
            .chain([match team_recheck_offered(bench, welcome) {
                true => Stop::Recheck,
                false => Stop::Local,
            }])
            .chain(back)
            .chain([Stop::Share])
            .collect(),
        Stage::Agents => (0..listed_agents(bench).len())
            .map(Stop::Row)
            .chain(recheck_offered(bench).then_some(Stop::Recheck))
            .chain(back)
            .chain([Stop::Share])
            .collect(),
        Stage::Projects if welcome.names() => {
            let making = welcome.making.as_ref();
            let open = making.is_some_and(|making| making.open);
            let repos = making.is_some_and(|making| making.start == Start::Existing);
            (!welcome.rows.is_empty())
                .then_some(Stop::List)
                .into_iter()
                .chain([Stop::Name, Stop::Attach])
                .chain(open.then_some(Stop::Code))
                .chain((open && repos).then_some(Stop::Repos))
                .chain(open.then_some(Stop::Folder))
                .chain(back)
                .chain([Stop::Share])
                .collect()
        }
        Stage::Projects => [Stop::Field, Stop::Browse]
            .into_iter()
            .chain(visible_rows(welcome).into_iter().map(Stop::Row))
            .chain([Stop::Fresh])
            .chain(back)
            .chain([Stop::Share])
            .collect(),
    }
}

pub(super) fn go(
    bench: &mut Workbench,
    stop: Stop,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let pointed = match (welcome_in(bench).map(|welcome| welcome.stage), stop) {
        (Some(Stage::Team), Stop::Row(at)) => {
            (team_projects(bench).get(at)).map(|project| project.id.clone())
        }
        _ => None,
    };
    let Some(welcome) = welcome_of(bench) else {
        return;
    };
    welcome.at = Some(stop);
    welcome.joined = pointed.or(welcome.joined.take());
    match (stop, &welcome.path) {
        (Stop::Field, Some(path)) => path.update(cx, |path, cx| path.focus(window, cx)),
        (Stop::Name, _) => {
            if let Some(making) = &welcome.making {
                making.name.update(cx, |name, cx| name.focus(window, cx));
            }
        }
        _ => welcome.root.focus(window, cx),
    }
    if let Stop::Row(row) = stop {
        let showing = match welcome.stage {
            Stage::Projects => visible_rows(welcome).iter().position(|&at| at == row),
            Stage::Agents => Some(row / TILES_ACROSS),
            _ => Some(row),
        };
        if let Some(at) = showing {
            welcome.scroll.scroll_to_item(at);
        }
    }
    redraw(bench, cx);
}

pub(super) fn step(
    bench: &mut Workbench,
    forward: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if opening_is_up(bench) {
        return skip_opening(bench, cx);
    }
    let Some(welcome) = welcome_in(bench) else {
        return;
    };
    let here = welcome.at;
    let stops = stops(bench, welcome);
    let Some(last) = stops.len().checked_sub(1) else {
        return;
    };
    let from = here.and_then(|at| stops.iter().position(|stop| *stop == at));
    let to = match (from, forward) {
        (None, true) => 0,
        (None, false) => last,
        (Some(at), true) => (at + 1) % stops.len(),
        (Some(at), false) => (at + last) % stops.len(),
    };
    let Some(&stop) = stops.get(to) else {
        return;
    };
    go(bench, stop, window, cx);
}

pub(super) fn step_row(
    bench: &mut Workbench,
    down: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if opening_is_up(bench) {
        return skip_opening(bench, cx);
    }
    let tile = welcome_in(bench).and_then(|welcome| match (welcome.stage, welcome.at) {
        (Stage::Agents, Some(Stop::Row(row))) => Some(row),
        _ => None,
    });
    let Some(at) = tile else {
        return step(bench, down, window, cx);
    };
    let last = listed_agents(bench).len().saturating_sub(1);
    let to = match down {
        true => (at + TILES_ACROSS).min(last),
        false => at.checked_sub(TILES_ACROSS).unwrap_or(at),
    };
    go(bench, Stop::Row(to), window, cx);
}

fn show_stage(
    bench: &mut Workbench,
    stage: Stage,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let joined = (welcome_in(bench).and_then(|welcome| welcome.joined.as_ref()))
        .and_then(|id| (team_projects(bench).iter()).position(|project| &project.id == id))
        .unwrap_or_default();
    let Some(welcome) = welcome_of(bench) else {
        return;
    };
    welcome.stage = stage;
    welcome.stage_at = Instant::now();
    welcome.error = None;
    welcome.open_error = None;
    welcome.scroll = ScrollHandle::new();
    let first = match stage {
        Stage::Agents => None,
        Stage::Start => Some(Stop::Row(TEAM)),
        Stage::Team => Some(Stop::Row(joined)),
        Stage::Projects if welcome.names() => Some(Stop::Name),
        Stage::Projects => Some(
            visible_rows(welcome)
                .first()
                .map_or(Stop::Field, |&at| Stop::Row(at)),
        ),
    };
    match first {
        Some(first) => go(bench, first, window, cx),
        None => {
            welcome.at = None;
            welcome.root.focus(window, cx);
            redraw(bench, cx);
        }
    }
}

fn back(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let Some(welcome) = welcome_of(bench) else {
        return;
    };
    let before = match welcome.stage {
        stage if stage == welcome.first => return,
        Stage::Projects => Stage::Agents,
        Stage::Agents if welcome.team => Stage::Team,
        Stage::Start | Stage::Team | Stage::Agents => Stage::Start,
    };
    welcome.team = before == Stage::Team;
    show_stage(bench, before, window, cx);
}

pub(super) fn team_recheck_offered(bench: &Workbench, welcome: &Welcome) -> bool {
    !welcome.joining && (welcome.join_failed || team_projects(bench).is_empty())
}

/// Turns to bringing folders from this host.
fn start_locally(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    if let Some(welcome) = welcome_of(bench) {
        welcome.team = false;
    }
    show_stage(bench, Stage::Agents, window, cx);
}

/// Turns the last page between the folders found and naming a new project.
fn show_naming(
    bench: &mut Workbench,
    fresh: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if let Some(welcome) = welcome_of(bench) {
        welcome.fresh = fresh;
    }
    show_stage(bench, Stage::Projects, window, cx);
}

/// Past the agents: the folders to bring, or the team project already chosen.
fn after_agents(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    match welcome_in(bench).is_some_and(|welcome| welcome.team) {
        true => team::finish(bench, cx),
        false => show_stage(bench, Stage::Projects, window, cx),
    }
}

pub(super) fn run_step(bench: &mut Workbench, row: usize, cx: &mut Context<Workbench>) {
    let kind = (listed_agents(bench).get(row)).map(|agent| agent.kind.clone());
    if let Some(kind) = kind {
        running::begin(bench, &kind, cx);
    }
}

/// Makes the ready agent at `row` the one that starts the first chat.
pub(super) fn choose(bench: &mut Workbench, row: usize, cx: &mut Context<Workbench>) {
    let ready = (listed_agents(bench).get(row))
        .filter(|agent| setup::usable(&agent.status))
        .map(|agent| agent.kind.clone());
    if let (Some(kind), Some(welcome)) = (ready, welcome_of(bench)) {
        welcome.chosen = Some(kind);
    }
    redraw(bench, cx);
}

pub(super) fn toggle(bench: &mut Workbench, row: usize, cx: &mut Context<Workbench>) {
    if let Some(found) = welcome_of(bench).and_then(|welcome| welcome.rows.get_mut(row)) {
        found.ticked = !found.ticked;
    }
    redraw(bench, cx);
}

pub(super) fn primary(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let Some(welcome) = welcome_in(bench) else {
        return;
    };
    match welcome.stage {
        Stage::Start => {}
        Stage::Team if !settled(bench, welcome) => {}
        Stage::Team => {
            if chosen_project(bench, welcome).is_none() {
                return start_locally(bench, window, cx);
            }
            match needs_agent(bench, welcome) {
                true => show_stage(bench, Stage::Agents, window, cx),
                false => team::finish(bench, cx),
            }
        }
        Stage::Agents if usable_agents(bench) > 0 => after_agents(bench, window, cx),
        Stage::Agents => {}
        Stage::Projects if can_continue_projects(welcome) => finish(bench, window, cx),
        Stage::Projects => {}
    }
}

pub(super) fn share(bench: &mut Workbench, on: bool) {
    crate::settings::set(bench, PreferenceChange::ShareUsageData(on));
}

pub(super) fn activate(
    bench: &mut Workbench,
    space: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let Some(welcome) = welcome_in(bench) else {
        return;
    };
    match (welcome.stage, welcome.at) {
        (Stage::Start, Some(Stop::Row(LOCAL))) | (_, Some(Stop::Local)) => {
            start_locally(bench, window, cx)
        }
        (Stage::Start, None | Some(Stop::Row(_))) => match crate::servers::orgs(bench).is_empty() {
            true => bench.add_server(window, cx),
            false => show_team(bench, window, cx),
        },
        (Stage::Team, Some(Stop::Recheck)) => {
            team::read(bench, cx);
            redraw(bench, cx);
        }
        (_, Some(Stop::Recheck)) => setup::recheck(bench, cx),
        (_, Some(Stop::Browse)) => browse(window, cx),
        (_, Some(Stop::Fresh)) => show_naming(bench, true, window, cx),
        (_, Some(Stop::List)) => show_naming(bench, false, window, cx),
        (_, Some(Stop::Attach)) => bench.change_making(cx, Making::toggle_choices),
        (_, Some(Stop::Code)) => {
            bench.change_making(cx, |making| making.start = making.start.next())
        }
        (_, Some(Stop::Repos)) => bench.add_making_repos(window, cx),
        (_, Some(Stop::Folder)) => bench.choose_making_folder(window, cx),
        (_, Some(Stop::Back)) => back(bench, window, cx),
        (_, Some(Stop::Share)) => share(bench, !bench.preferences().share_usage_data),
        (Stage::Agents, Some(Stop::Row(row))) => {
            let next = (listed_agents(bench).get(row).copied()).map(|agent| {
                let going = running::going(bench).filter(|(kind, _)| *kind == agent.kind);
                (
                    agent.kind.clone(),
                    going.map(|(_, going)| going),
                    running::next(bench, agent).is_some(),
                )
            });
            match next {
                Some((_, Some(Going::OnPage), _)) => running::paste(bench, window, cx),
                Some((kind, Some(Going::Installing), _)) => {
                    running::toggle_details(bench, &kind, cx)
                }
                Some((_, Some(Going::Asking), _)) | None => {}
                Some((_, None, true)) => run_step(bench, row, cx),
                Some((_, None, false)) => {
                    choose(bench, row, cx);
                    if !space {
                        primary(bench, window, cx);
                    }
                }
            }
        }
        (Stage::Projects, Some(Stop::Row(row))) if space => toggle(bench, row, cx),
        _ if !space => primary(bench, window, cx),
        _ => {}
    }
}

pub(super) fn key_down(
    bench: &mut Workbench,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if opening_is_up(bench) {
        cx.stop_propagation();
        return skip_opening(bench, cx);
    }
    let Some(welcome) = welcome_in(bench) else {
        return;
    };
    if !welcome.root.is_focused(window) || event.keystroke.modifiers.modified() {
        return;
    }
    match event.keystroke.key.as_str() {
        "escape" => {
            cx.stop_propagation();
            if welcome.stage == Stage::Agents && running::busy(bench) {
                running::cancel(bench, cx);
            } else if !welcome.required {
                leave(bench, cx);
            }
        }
        "enter" => {
            cx.stop_propagation();
            activate(bench, false, window, cx);
        }
        "space" => {
            cx.stop_propagation();
            activate(bench, true, window, cx);
        }
        _ => {}
    }
}

pub(super) fn leave(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    setup::put_behind(bench, cx);
    experience::close(bench, cx);
}

fn path_problem(typed: &str, resolved: &Resolved) -> Option<String> {
    if !Path::new(&resolved.path).is_absolute() {
        let hint = if cfg!(windows) {
            t!("Type the whole path, e.g. C:\\Users\\me\\work")
        } else {
            t!("Type the whole path, starting with / or ~")
        };
        return Some(hint.to_owned());
    }
    match resolved.kind.as_deref() {
        Some("dir") => None,
        Some("denied") => Some(t!("Sikemux isn't allowed to read {path}", path = typed)),
        Some(_) => Some(t!("{path} is a file, not a folder", path = typed)),
        None => Some(t!(
            "Nothing at {path}. Check the path or use Choose folder…",
            path = typed
        )),
    }
}

fn add_typed(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let typed = welcome_in(bench)
        .and_then(|welcome| welcome.path.as_ref())
        .map(|path| path.read(cx).value().trim().to_owned())
        .unwrap_or_default();
    if typed.is_empty() {
        return primary(bench, window, cx);
    }
    if !looks_like_path(&typed) {
        let first = welcome_in(bench).and_then(|welcome| visible_rows(welcome).first().copied());
        if let Some(at) = first {
            toggle(bench, at, cx);
            if let Some(path) = welcome_in(bench).and_then(|welcome| welcome.path.clone()) {
                path.update(cx, |path, cx| path.set_value("", window, cx));
            }
        }
        return;
    }
    let asked = Target::here(&bench.asks).request_typed::<call::ResolvePath>(ResolveParams {
        path: typed.clone(),
    });
    cx.spawn_in(window, async move |bench, cx| {
        let resolved = asked.await;
        let _ = bench.update_in(cx, |bench, window, cx| {
            let Some(welcome) = welcome_of(bench) else {
                return;
            };
            let problem = match &resolved {
                Ok(resolved) => path_problem(&typed, resolved),
                Err(error) => Some(t!("Could not check that path: {error}", error = error)),
            };
            match (problem, resolved) {
                (Some(problem), _) => welcome.error = Some(problem),
                (None, Ok(resolved)) => {
                    welcome.take_folder(resolved.path);
                    if let Some(path) = welcome.path.clone() {
                        path.update(cx, |path, cx| path.set_value("", window, cx));
                    }
                }
                (None, Err(_)) => {}
            }
            redraw(bench, cx);
        });
    })
    .detach();
}

fn browse(window: &mut Window, cx: &mut Context<Workbench>) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: None,
    });
    cx.spawn_in(window, async move |bench, cx| {
        let Ok(Ok(Some(paths))) = picked.await else {
            return;
        };
        let Some(path) = paths.first() else {
            return;
        };
        let path = path.to_string_lossy().into_owned();
        let _ = bench.update(cx, |bench, cx| {
            if let Some(welcome) = welcome_of(bench) {
                welcome.take_folder(path);
            }
            redraw(bench, cx);
        });
    })
    .detach();
}

fn failed(bench: &mut Workbench, why: String, cx: &mut Context<Workbench>) {
    if let Some(welcome) = welcome_of(bench) {
        welcome.opening = false;
        welcome.open_error = Some(why);
        if let Some(making) = welcome.making.as_mut() {
            making.working = false;
        }
    }
    redraw(bench, cx);
}

/// Makes the project named on the last page, or takes the one already made for it.
fn make_named(
    bench: &mut Workbench,
    cx: &mut Context<Workbench>,
) -> Option<(String, Task<Option<String>>)> {
    let welcome = welcome_of(bench)?;
    let making = welcome.making.as_mut()?;
    let name = Some(making.typed(cx))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(unnamed);
    let params = making.params(name.clone());
    if let Some((id, made)) = welcome.made.take() {
        let was = made.name.clone();
        let renamed = NewProjectParams {
            name: name.clone(),
            ..made
        };
        if renamed == params {
            welcome.made = Some((id.clone(), renamed));
            if was != name {
                Target::here(&bench.asks).call_typed::<call::UpdateProject>(
                    UpdateProjectParams::name(id.as_str(), name.clone()),
                );
            }
            return Some((name, Task::ready(Some(id))));
        }
    }
    making.working = true;
    let sent = params.clone();
    let asked = Target::here(&bench.asks).request_typed::<call::NewProject>(params);
    let task = cx.spawn(async move |bench, cx| {
        let made = asked.await;
        let _ = bench.update(cx, |bench, cx| match (&made, welcome_of(bench)) {
            (Ok(project), Some(welcome)) => welcome.made = Some((project.id.clone(), sent)),
            (Ok(_), None) => {}
            (Err(error), _) => {
                let note = toast::error(t!("No project made: {error}", error = error));
                bench.notify(note, cx);
            }
        });
        made.ok().map(|project| project.id)
    });
    Some((name, task))
}

fn finish(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let Some(welcome) = welcome_in(bench) else {
        return;
    };
    let agent = start_agent(bench);
    let kind = agent.map(|agent| agent.kind.clone());
    let launcher = agent
        .and_then(|agent| bench.launcher_of_kind(&agent.kind))
        .map(|launcher| launcher.id.clone());
    let names = welcome.names();
    let ticked: Vec<(String, String)> = welcome
        .ticked()
        .map(|row| (row.path.clone(), row.name.clone()))
        .collect();
    if welcome.opening {
        return;
    }
    let adding: Vec<_> = match names {
        true => make_named(bench, cx).into_iter().collect(),
        false => ticked
            .into_iter()
            .map(|(path, name)| (name, bench.add_project(&path, cx)))
            .collect(),
    };
    if adding.is_empty() {
        return;
    }
    if let Some(welcome) = welcome_of(bench) {
        welcome.opening = true;
        welcome.open_error = None;
    }
    redraw(bench, cx);
    let here = Target::here(&bench.asks);
    cx.spawn_in(window, async move |bench, cx| {
        let mut first = None;
        for (name, added) in adding {
            let Some(added) = added.await else {
                let why = t!("{name} couldn't be added as a project.", name = name);
                let _ = bench.update(cx, |bench, cx| failed(bench, why, cx));
                return;
            };
            first.get_or_insert(added);
        }
        let Some(project) = first else {
            return;
        };
        let mut opened = None;
        if let Some(launcher) = launcher {
            let (started, agent) = oneshot::channel();
            here.start_chat(launcher, project.clone(), None, Some(started));
            let Ok(agent) = agent.await else {
                let _ = bench.update(cx, |bench, cx| {
                    failed(bench, t!("The agent did not start.").to_owned(), cx)
                });
                return;
            };
            opened = Some(agent);
        }
        let _ = bench.update(cx, |bench, cx| {
            if opened.is_some() {
                crate::settings::set(bench, PreferenceChange::LastAgentType(kind));
            }
            if welcome_in(bench).is_some_and(|welcome| welcome.required) {
                Target::here(&bench.asks)
                    .call_quietly::<call::FirstRunStep>(Step::SetupFinished { skipped: false });
            }
            leave(bench, cx);
            if let Some(agent) = opened {
                bench.open_here(OpenTab::new(At::project(&project), PaneKind::Agent, agent));
            }
            bench.activate_project(&project, cx);
        });
    })
    .detach();
}

pub(super) fn keep_press(_: &MouseDownEvent, _: &mut Window, cx: &mut App) {
    cx.stop_propagation();
}
