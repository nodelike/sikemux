use std::path::Path;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    App, AppContext, Context, KeyDownEvent, MouseDownEvent, PathPromptOptions, ScrollHandle, Window,
};
use sikemux_calls::call;
use sikemux_calls::params::NoParams;
use sikemux_calls::project_roots::{ResolveParams, Resolved};
use sikemux_calls::usage::Step;
use sikemux_view::agent_accounts::CliStatus as AgentStatus;
use sikemux_view::layout::{At, OpenTab, PaneKind};
use sikemux_view::prefs::PreferenceChange;
use tokio::sync::oneshot;

use super::layout::{APPEAR_MILLIS, RESOLVE_MILLIS, TILES_ACROSS};
use super::poster::can_continue_projects;
use super::start::{LOCAL, TEAM};
use super::team::{self, chosen_project, needs_agent, settled, team_projects};
use super::{redraw, welcome_in, welcome_of, Beat, Candidate, Shortcut, Stage, Stop, Welcome};
use crate::agents::setup::{self, Found};
use crate::core::Target;
use crate::screens::experience;
use crate::ui::path::this_home;
use crate::workbench::Workbench;

pub fn opened(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    bench.agent_setup.ended = false;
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
    let busy = bench.agent_setup.busy();
    let elsewhere = bench.agent_setup.shown() || bench.overlays.adding_server.is_some();
    let tile = welcome_in(bench).and_then(|welcome| pill_row(bench, welcome));
    let Some(welcome) = welcome_of(bench) else {
        return;
    };
    if welcome._activation.is_none() {
        welcome._activation = Some(cx.observe_window_activation(window, |bench, window, cx| {
            let on_agents = welcome_in(bench).is_some_and(|welcome| welcome.stage == Stage::Agents);
            if window.is_window_active() && on_agents && !bench.agent_setup.busy() {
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
    if !elsewhere && !welcome.root.contains_focused(window, cx) {
        welcome.root.focus(window, cx);
    }
    if team::is_next(bench) {
        if let Some(welcome) = welcome_of(bench) {
            welcome.signed_in = false;
            welcome.team = true;
        }
        team::read(bench, cx);
        show_stage(bench, Stage::Team, window, cx);
    }
    take_shortcut(bench, window, cx);
}

fn take_shortcut(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let Some(welcome) = welcome_in(bench) else {
        return;
    };
    let choosing = welcome.team || matches!(welcome.stage, Stage::Start | Stage::Team);
    if choosing || welcome.shortcut != Shortcut::Undecided {
        return;
    }
    let touched = welcome.at.is_some() || welcome.stage != Stage::Agents;
    let ready = found_agents(bench).iter().any(is_ready);
    let decided = match (&bench.agent_setup.found, welcome.looking) {
        _ if touched || bench.agent_setup.busy() => Some(Shortcut::Declined),
        (None, _) | (_, true) => None,
        (Some(_), false) if !ready || welcome.rows.is_empty() => Some(Shortcut::Declined),
        (Some(_), false) => start_agent(bench)
            .filter(|agent| is_ready(agent))
            .map(|_| Shortcut::Taken),
    };
    let Some(decided) = decided else {
        return;
    };
    let Some(welcome) = welcome_of(bench) else {
        return;
    };
    welcome.shortcut = decided;
    if decided == Shortcut::Taken {
        if welcome.ticked().next().is_none() {
            if let Some(first) = welcome.rows.first_mut() {
                first.ticked = true;
            }
        }
        cx.defer_in(window, finish);
    }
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
    !bench.agent_setup.busy() && bench.agent_setup.found.is_some() && usable_agents(bench) == 0
}

pub(super) fn anyway_offered(bench: &Workbench) -> bool {
    let progress = &bench.agent_setup;
    let Some(found) = &progress.found else {
        return false;
    };
    let nothing_to_try = !found
        .iter()
        .any(|agent| setup::next_step(bench, agent).is_some());
    usable_agents(bench) == 0
        && !progress.busy()
        && (progress.ended
            || bench.preferences().onboarding_tried
            || found.is_empty()
            || nothing_to_try)
}

pub(super) fn listed_agents(bench: &Workbench) -> Vec<&Found> {
    let found = found_agents(bench);
    let ready = found.iter().filter(|agent| is_ready(agent));
    let with_step = found
        .iter()
        .filter(|agent| !is_ready(agent) && setup::next_step(bench, agent).is_some());
    let mut listed: Vec<&Found> = ready.chain(with_step).collect();
    let rest: Vec<&Found> = found
        .iter()
        .filter(|agent| !listed.iter().any(|shown| shown.kind == agent.kind))
        .collect();
    listed.extend(rest);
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

fn start_agent(bench: &Workbench) -> Option<&Found> {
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
            .chain(team_recheck_offered(bench, welcome).then_some(Stop::Recheck))
            .chain((!team_projects(bench).is_empty()).then_some(Stop::Local))
            .chain(back)
            .chain([Stop::Share])
            .collect(),
        Stage::Agents => (0..listed_agents(bench).len())
            .map(Stop::Row)
            .chain(recheck_offered(bench).then_some(Stop::Recheck))
            .chain(anyway_offered(bench).then_some(Stop::Anyway))
            .chain(back)
            .chain([Stop::Share])
            .collect(),
        Stage::Projects => [Stop::Field, Stop::Browse]
            .into_iter()
            .chain(visible_rows(welcome).into_iter().map(Stop::Row))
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
    let Some(welcome) = welcome_of(bench) else {
        return;
    };
    welcome.at = Some(stop);
    match (stop, &welcome.path) {
        (Stop::Field, Some(path)) => path.update(cx, |path, cx| path.focus(window, cx)),
        _ => welcome.root.focus(window, cx),
    }
    if let Stop::Row(row) = stop {
        let showing = match welcome.stage {
            Stage::Projects => visible_rows(welcome).iter().position(|&at| at == row),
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
        Stage::Start | Stage::Team => Some(Stop::Row(0)),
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
    !welcome.joining && team_projects(bench).is_empty()
}

/// Turns to bringing folders from this host.
fn start_locally(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    if let Some(welcome) = welcome_of(bench) {
        welcome.team = false;
    }
    show_stage(bench, Stage::Agents, window, cx);
}

/// Past the agents: the folders to bring, or the team project already chosen.
fn after_agents(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    match welcome_in(bench).is_some_and(|welcome| welcome.team) {
        true => team::finish(bench, cx),
        false => show_stage(bench, Stage::Projects, window, cx),
    }
}

pub(super) fn run_step(bench: &mut Workbench, row: usize, cx: &mut Context<Workbench>) {
    if bench.agent_setup.busy() {
        return;
    }
    let next = listed_agents(bench)
        .get(row)
        .and_then(|agent| Some((agent.kind.clone(), setup::next_step(bench, agent)?)));
    if let Some((kind, (_, sheet))) = next {
        if let Some(welcome) = welcome_of(bench) {
            welcome.agent = Some(kind);
        }
        setup::run(bench, sheet, cx);
    }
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
            let Some(project) = chosen_project(bench, welcome) else {
                return start_locally(bench, window, cx);
            };
            let agent_first = needs_agent(bench, welcome);
            if let Some(welcome) = welcome_of(bench) {
                welcome.joined = Some(project);
            }
            match agent_first {
                true => show_stage(bench, Stage::Agents, window, cx),
                false => team::finish(bench, cx),
            }
        }
        Stage::Agents if usable_agents(bench) > 0 => {
            let chosen = keyed_tile(bench, welcome)
                .map(|(_, agent)| agent.kind.clone())
                .or_else(|| welcome.agent.clone());
            if let Some(welcome) = welcome_of(bench) {
                welcome.chosen = chosen;
            }
            after_agents(bench, window, cx)
        }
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
        (Stage::Start, None | Some(Stop::Row(_))) => bench.add_server(window, cx),
        (Stage::Team, Some(Stop::Recheck)) => {
            team::read(bench, cx);
            redraw(bench, cx);
        }
        (_, Some(Stop::Anyway)) => after_agents(bench, window, cx),
        (_, Some(Stop::Recheck)) => setup::recheck(bench, cx),
        (_, Some(Stop::Browse)) => browse(window, cx),
        (_, Some(Stop::Back)) => back(bench, window, cx),
        (_, Some(Stop::Share)) => share(bench, !bench.preferences().share_usage_data),
        (Stage::Agents, Some(Stop::Row(row))) => {
            let pill = listed_agents(bench)
                .get(row)
                .is_some_and(|agent| setup::next_step(bench, agent).is_some());
            match (pill, space) {
                (true, _) => run_step(bench, row, cx),
                (false, false) => primary(bench, window, cx),
                (false, true) => {}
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
            if !welcome.required {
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
    bench.agent_setup.drop_finished();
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
    }
    redraw(bench, cx);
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
    let ticked: Vec<(String, String)> = welcome
        .ticked()
        .map(|row| (row.path.clone(), row.name.clone()))
        .collect();
    if welcome.opening || ticked.is_empty() {
        return;
    }
    let adding: Vec<_> = ticked
        .into_iter()
        .map(|(path, name)| (name, bench.add_project(&path, cx)))
        .collect();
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
            if let Some(welcome) = welcome_in(bench).filter(|welcome| welcome.required) {
                let skipped = welcome.shortcut == Shortcut::Taken;
                Target::here(&bench.asks)
                    .call_quietly::<call::FirstRunStep>(Step::SetupFinished { skipped });
            }
            let unseen = welcome_in(bench)
                .is_some_and(|welcome| welcome.required && welcome.shortcut == Shortcut::Taken);
            leave(bench, cx);
            if unseen {
                tell_what_is_shared(bench, cx);
            }
            if let Some(agent) = opened {
                bench.open_here(OpenTab::new(At::project(&project), PaneKind::Agent, agent));
            }
            bench.activate_project(&project, cx);
        });
    })
    .detach();
}

fn tell_what_is_shared(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    if !bench.preferences().share_usage_data {
        return;
    }
    let this = cx.weak_entity();
    let note = crate::toast::acting(
        t!("Sikemux shares usage and crash reports, and reads plan limits with each agent's own sign-in."),
        t!("Turn off sharing"),
        move |_, cx| {
            let _ = this.update(cx, |bench, _| share(bench, false));
        },
    );
    bench.notify(note, cx);
}

pub(super) fn keep_press(_: &MouseDownEvent, _: &mut Window, cx: &mut App) {
    cx.stop_propagation();
}
