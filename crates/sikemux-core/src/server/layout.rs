//! The tabs desktop clients draw, kept by the core so every client shows the
//! same ones. Agents' tabs follow the workspace: a new agent gets a tab at the
//! end of its project's strip, and a tab goes once nothing it shows is left.

use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::device_view::DeviceViewCore;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeCore;
use crate::server::workspace::AddProjectParamsExt;
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};
pub use sikemux_calls::layout::{
    ActivateProjectParams, DeskModParams, DeskTerminalParams, HostParams, MovePane,
    OpenDeskTerminalParams, OpenPaths, PaneParams, PathOpened, ResizeSplit, SeparatePane,
    TabParams, TabsParams,
};
pub use sikemux_calls::layout::{Side, SplitPane};
use sikemux_view::layout::At;
use sikemux_view::layout::OpenTab;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use sikemux_process::sync::Locked;

use crate::cli::protocol::{CliOpenTarget, CliTargetKind};
use sikemux_view::layout::{Layout, Pane, PaneKind, ProjectLayout, SplitDir, Tab};
use sikemux_view::workspace::Workspace;
use sikemux_wire::protocol::{SessionId, SessionInfo};

use super::kept::Kept;
use super::project_move::{Items, ProjectMove};
use super::{Core, CoreError, CoreResult};

const FILE: &str = "layout.json";

pub(crate) struct Layouts {
    layout: Mutex<Layout>,
    kept: Kept,
    /// What each paired device has in front, by its id, once it moved anything there. The
    /// tabs are the same for every client; what is in front is each one's own.
    fronts: Mutex<HashMap<String, Front>>,
}

tokio::task_local! {
    /// The paired device whose request is being answered, so a layout edit it causes moves
    /// only what that device has in front.
    static ASKER: Option<String>;
}

/// Answers `request` for `device`, or for this host's own clients when there is none.
pub(crate) async fn asked_by<F: Future>(device: Option<String>, request: F) -> F::Output {
    ASKER.scope(device, request).await
}

fn asker() -> Option<String> {
    ASKER.try_with(Clone::clone).ok().flatten()
}

/// The project, linked host, strip and tabs a client has in front.
#[derive(Clone, Default)]
struct Front {
    active_project: Option<String>,
    chosen_host: Option<String>,
    terminals_in_front: bool,
    active: BTreeMap<String, Option<String>>,
}

impl Front {
    fn of(layout: &Layout) -> Self {
        let projects = layout
            .projects
            .iter()
            .map(|(id, strip)| (format!("project:{id}"), strip.active.clone()));
        Self {
            active_project: layout.active_project.clone(),
            chosen_host: layout.chosen_host.clone(),
            terminals_in_front: layout.terminals_in_front,
            active: projects
                .chain([("terminals".to_owned(), layout.terminals.active.clone())])
                .collect(),
        }
    }

    fn lay_over(&self, layout: &mut Layout) {
        layout.active_project = self.active_project.clone();
        layout.chosen_host = self.chosen_host.clone();
        layout.terminals_in_front = self.terminals_in_front;
        let front = |key: String| self.active.get(&key).cloned();
        for (id, strip) in &mut layout.projects {
            if let Some(active) = front(format!("project:{id}")) {
                strip.active = active;
            }
        }
        if let Some(active) = front("terminals".to_owned()) {
            layout.terminals.active = active;
        }
    }
}

impl Layouts {
    pub(crate) fn new(data_dir: Option<&std::path::Path>) -> Self {
        let kept = Kept::new(data_dir, FILE);
        Self {
            layout: Mutex::new(load(&kept)),
            kept,
            fronts: Mutex::default(),
        }
    }

    pub(crate) fn open_pane_count(&self) -> u32 {
        fn count_pane(pane: &Pane) -> u32 {
            match pane {
                Pane::View { .. } => 1,
                Pane::Split { panes, .. } => panes.iter().map(count_pane).sum(),
            }
        }
        let layout = self.layout.locked();
        let project_panes: u32 = layout
            .projects
            .values()
            .flat_map(|strip| strip.tabs.iter())
            .map(|tab| count_pane(&tab.pane))
            .sum();
        let terminal_panes: u32 = layout
            .terminals
            .tabs
            .iter()
            .map(|tab| count_pane(&tab.pane))
            .sum();
        project_panes.saturating_add(terminal_panes)
    }

    pub(crate) fn rename_project(
        &self,
        old_root: &Path,
        new_root: &Path,
        old_worktrees: &Path,
        new_worktrees: &Path,
    ) -> bool {
        fn rewrite_pane(
            pane: &mut Pane,
            old_root: &Path,
            new_root: &Path,
            old_worktrees: &Path,
            new_worktrees: &Path,
        ) -> bool {
            match pane {
                Pane::View { kind, target, .. } => {
                    if matches!(
                        kind,
                        PaneKind::Files | PaneKind::Git | PaneKind::ProjectSettings
                    ) {
                        if let Some(rebased) = sikemux_process::files::rebase_project_path(
                            Path::new(target.as_str()),
                            old_root,
                            new_root,
                            old_worktrees,
                            new_worktrees,
                        ) {
                            *target = rebased.to_string_lossy().into_owned();
                            return true;
                        }
                    }
                    false
                }
                Pane::Split { panes, .. } => {
                    let mut changed = false;
                    for child in panes {
                        changed |=
                            rewrite_pane(child, old_root, new_root, old_worktrees, new_worktrees);
                    }
                    changed
                }
            }
        }

        let changed = {
            let mut guard = self.layout.locked();
            let layout = &mut *guard;
            let mut changed = false;
            for strip in layout
                .projects
                .values_mut()
                .chain(std::iter::once(&mut layout.terminals))
            {
                for tab in &mut strip.tabs {
                    changed |= rewrite_pane(
                        &mut tab.pane,
                        old_root,
                        new_root,
                        old_worktrees,
                        new_worktrees,
                    );
                }
            }
            if changed {
                self.kept.save_soon(layout);
            }
            changed
        };
        if changed {
            self.kept.flush();
        }
        changed
    }

    /// Moves a merging project's tabs to the end of the other's strip, and what clients have in
    /// front with them.
    pub(crate) fn move_project(&self, moving: &ProjectMove, items: &mut Items) {
        let mut guard = self.layout.locked();
        let layout = &mut *guard;
        let (from, into) = (&moving.from.id, &moving.into.id);
        let Some(strip) = layout.projects.get_mut(from) else {
            return;
        };
        let took: Vec<Tab> = strip
            .tabs
            .extract_if(.., |tab| moving.takes(items, &moving.from.folder, &tab.id))
            .collect();
        if items.looking() {
            return;
        }
        let front = strip.active.clone();
        let front = front.filter(|front| took.iter().any(|tab| tab.id == *front));
        if !moving.back {
            layout.projects.remove(from);
        } else if front.is_some() {
            strip.active = strip.tabs.first().map(|tab| tab.id.clone());
        }
        let strip = layout.projects.entry(into.clone()).or_default();
        strip.tabs.extend(took);
        if front.is_some() || !moving.back {
            if layout.active_project.as_ref() == Some(from) {
                strip.active = front.or(strip.active.take());
                layout.active_project = Some(into.clone());
            }
            for front in self.fronts.locked().values_mut() {
                if front.active_project.as_ref() == Some(from) {
                    front.active_project = Some(into.clone());
                }
            }
        }
        self.kept.save_soon(layout);
    }
}

/// The layout last kept, carried over from how earlier cores wrote it.
fn load(kept: &Kept) -> Layout {
    let Some(saved) = kept.load::<Option<Value>>() else {
        return Layout::default();
    };
    serde_json::from_value(ssh_onto_terminals(mods_onto_desks(saved))).unwrap_or_else(|error| {
        kept.set_aside(&error.to_string());
        Layout::default()
    })
}

/// Moves the SSH terminals earlier cores kept in a strip per address in with the other terminals.
fn ssh_onto_terminals(mut saved: Value) -> Value {
    let Some(layout) = saved.as_object_mut() else {
        return saved;
    };
    let Some(Value::Object(strips)) = layout.remove("hosts") else {
        return saved;
    };
    let moved: Vec<Value> = strips
        .into_iter()
        .filter_map(|(_, mut strip)| strip.get_mut("tabs").map(Value::take))
        .filter_map(|tabs| match tabs {
            Value::Array(tabs) => Some(tabs),
            _ => None,
        })
        .flatten()
        .collect();
    if moved.is_empty() {
        return saved;
    }
    let terminals = layout
        .entry("terminals")
        .or_insert_with(|| serde_json::json!({}));
    if let Some(terminals) = terminals.as_object_mut() {
        match terminals.get_mut("tabs") {
            Some(Value::Array(tabs)) => tabs.extend(moved),
            _ => {
                terminals.insert("tabs".into(), Value::Array(moved));
            }
        }
    }
    saved
}

/// Moves the mods earlier cores showed as tabs onto the desk of an agent: the one in the same
/// tab, else the one in front in the mod's strip, else the strip's first. A mod in a strip
/// without an agent is let go.
fn mods_onto_desks(mut saved: Value) -> Value {
    let mut moved: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let groups = ["projects", "hosts"];
    for group in groups {
        for strip in saved
            .get_mut(group)
            .and_then(Value::as_object_mut)
            .into_iter()
            .flat_map(|strips| strips.values_mut())
        {
            take_mods(strip, &mut moved);
        }
    }
    if let Some(strip) = saved.get_mut("terminals") {
        take_mods(strip, &mut moved);
    }
    if moved.is_empty() {
        return saved;
    }
    if let Some(layout) = saved.as_object_mut() {
        layout.insert("mods".into(), json!(moved));
    }
    saved
}

/// Drops the mod views of a saved strip, adding each to the desk of the agent it moves to.
fn take_mods(strip: &mut Value, moved: &mut BTreeMap<String, Vec<String>>) {
    let active = strip.get("active").cloned();
    let Some(tabs) = strip.get_mut("tabs").and_then(Value::as_array_mut) else {
        return;
    };
    let agent_in = |tab: &Value| saved_targets(tab.get("pane"), "agent").into_iter().next();
    let nearest = (tabs.iter())
        .filter(|tab| tab.get("id") == active.as_ref())
        .chain(tabs.iter())
        .find_map(agent_in);
    tabs.retain_mut(|tab| {
        let mods = saved_targets(tab.get("pane"), "mod");
        if mods.is_empty() {
            return true;
        }
        if let Some(agent) = agent_in(tab).or_else(|| nearest.clone()) {
            let desk = moved.entry(agent).or_default();
            for id in mods {
                if !desk.contains(&id) {
                    desk.push(id);
                }
            }
        }
        tab.get_mut("pane").is_some_and(keep_saved)
    });
}

/// What the views of `kind` in a saved pane show.
fn saved_targets(pane: Option<&Value>, kind: &str) -> Vec<String> {
    let Some(pane) = pane else {
        return Vec::new();
    };
    if let Some(panes) = pane.get("panes").and_then(Value::as_array) {
        return (panes.iter())
            .flat_map(|pane| saved_targets(Some(pane), kind))
            .collect();
    }
    let held = pane.get("kind").and_then(Value::as_str) == Some(kind);
    (pane.get("target").and_then(Value::as_str))
        .filter(|_| held)
        .map(str::to_owned)
        .into_iter()
        .collect()
}

/// Drops the mod views inside a saved pane, answering whether anything remains.
fn keep_saved(pane: &mut Value) -> bool {
    let Ok(mut kept) = serde_json::from_value::<Pane>(pane.take()) else {
        return false;
    };
    let remains = keep_shown(&mut kept, &|kind, _| kind != PaneKind::Unknown);
    *pane = json!(kept);
    remains
}

impl super::part::Part for Layouts {
    fn flush(&self) {
        self.kept.flush();
    }
}

/// The layout as `device` is sent it, or this host's own clients when there is none, fitted
/// to the workspace and sessions.
pub(crate) fn view(
    core: &Core,
    workspace: &Workspace,
    sessions: &[SessionInfo],
    device: Option<&str>,
) -> Layout {
    let mut layout = core.layouts().layout.locked().clone();
    if let Some(front) =
        device.and_then(|device| core.layouts().fronts.locked().get(device).cloned())
    {
        front.lay_over(&mut layout);
    }
    let remote_workers = remote_worker_projects(core, workspace);
    let desk_agents = desk_terminal_agents(core);
    on_linked_host(
        core,
        fitted(layout, workspace, sessions, &remote_workers, &desk_agents),
    )
}

fn desk_terminal_agents(core: &Core) -> HashSet<String> {
    let mut open = core.open_agents();
    for tree in core.hosts().team.trees() {
        open.insert(tree.agent_id);
    }
    open
}

fn agent_on_host(core: &Core, agent_id: &str) -> bool {
    core.workspaces().agent(agent_id).is_some()
        || core.open_agents().contains(agent_id)
        || core.hosts().team.tree(agent_id).is_some()
}

fn remote_worker_projects(core: &Core, workspace: &Workspace) -> HashMap<String, String> {
    core.hosts()
        .team
        .all()
        .into_iter()
        .filter(|foreign| foreign.role == crate::server::hosts::team::Role::Worker)
        .filter_map(|foreign| {
            let project =
                crate::server::hosts::team::find_project(&workspace.projects, &foreign.project)?;
            Some((foreign.agent_id, project.id.clone()))
        })
        .collect()
}

pub(crate) fn fronted(core: &Core) -> HashSet<String> {
    core.layouts().fronts.locked().keys().cloned().collect()
}

/// The layout, with the chosen host dropped once it is no longer linked with this one.
fn on_linked_host(core: &Core, mut layout: Layout) -> Layout {
    if let Some(chosen) = &layout.chosen_host {
        if !core
            .servers()
            .all_links()
            .iter()
            .any(|link| &link.id == chosen)
        {
            layout.chosen_host = None;
        }
    }
    layout
}

fn fitted(
    mut layout: Layout,
    workspace: &Workspace,
    sessions: &[SessionInfo],
    remote_workers: &HashMap<String, String>,
    desk_agents: &HashSet<String>,
) -> Layout {
    let agents: HashMap<&str, &str> = workspace
        .agents
        .iter()
        .map(|agent| (agent.id.as_str(), agent.project.as_str()))
        .collect();
    let live_sessions: HashSet<SessionId> = sessions.iter().map(|session| session.id).collect();
    let terminals: HashSet<String> = sessions
        .iter()
        .map(|session| session.id.to_string())
        .collect();
    let shown_in = |project: Option<&str>, kind: PaneKind, target: &str| match kind {
        PaneKind::Agent | PaneKind::Desk => agents
            .get(target)
            .copied()
            .or_else(|| remote_workers.get(target).map(String::as_str))
            .is_some_and(|held| project.is_none_or(|project| held == project)),
        PaneKind::Terminal => terminals.contains(target),
        // A kind no core makes any more, saved in an older layout.
        PaneKind::Unknown => false,
        PaneKind::Files
        | PaneKind::Git
        | PaneKind::ProjectSettings
        | PaneKind::InstallSikemux
        | PaneKind::Stash => true,
    };
    let shown = |kind: PaneKind, target: &str| shown_in(None, kind, target);
    layout.mods.retain(|agent, mods| {
        (agents.contains_key(agent.as_str()) || remote_workers.contains_key(agent.as_str()))
            && !mods.is_empty()
    });
    layout.desk_terminals.retain(|agent, ids| {
        if !agents.contains_key(agent.as_str())
            && !remote_workers.contains_key(agent.as_str())
            && !desk_agents.contains(agent.as_str())
        {
            return false;
        }
        ids.retain(|id| live_sessions.contains(id));
        !ids.is_empty()
    });
    layout
        .projects
        .retain(|id, _| workspace.projects.iter().any(|project| &project.id == id));
    for project in &workspace.projects {
        let strip = layout.projects.entry(project.id.clone()).or_default();
        // An agent moved to another project leaves this strip for that one's.
        let shown_here = |kind: PaneKind, target: &str| shown_in(Some(&project.id), kind, target);
        strip
            .tabs
            .retain_mut(|tab| keep_shown(&mut tab.pane, &shown_here));
        let mut created: Vec<_> = workspace
            .agents
            .iter()
            .filter(|agent| agent.project == project.id)
            .filter(|agent| {
                !strip
                    .tabs
                    .iter()
                    .any(|tab| holds(&tab.pane, PaneKind::Agent, &agent.id))
            })
            .collect();
        sikemux_base::sort::by_key(&mut created, |agent| agent.created_at);
        for agent in created {
            strip.tabs.push(tab(
                format!("agent:{}", agent.id),
                PaneKind::Agent,
                agent.id.clone(),
            ));
        }
        let active_shown = strip
            .active
            .as_ref()
            .is_some_and(|active| strip.tabs.iter().any(|tab| &tab.id == active));
        if !active_shown {
            strip.active = latest_in(strip, &layout.recent)
                .or_else(|| strip.tabs.first().map(|tab| tab.id.clone()));
        }
    }
    let active_shown = layout
        .active_project
        .as_ref()
        .is_some_and(|active| layout.projects.contains_key(active));
    if !active_shown {
        layout.active_project = workspace.projects.first().map(|project| project.id.clone());
    }
    let terminals = &mut layout.terminals;
    terminals
        .tabs
        .retain_mut(|tab| keep_shown(&mut tab.pane, &shown));
    if !terminals
        .active
        .as_ref()
        .is_some_and(|active| terminals.tabs.iter().any(|tab| &tab.id == active))
    {
        terminals.active = latest_in(terminals, &layout.recent)
            .or_else(|| terminals.tabs.first().map(|tab| tab.id.clone()));
    }
    layout.terminals_in_front &= !terminals.tabs.is_empty();
    layout
}

/// Drops the views nothing is left for, answering whether any remain.
fn keep_shown(pane: &mut Pane, shown: &impl Fn(PaneKind, &str) -> bool) -> bool {
    let keep = |view: &Pane| match view {
        Pane::View { kind, target, .. } => shown(*kind, target),
        Pane::Split { .. } => true,
    };
    keep(pane) && prune(pane, &keep)
}

/// Drops the views inside `pane` that `keep` refuses. A split left with one pane
/// becomes that pane, and its share goes to the panes that stay. Answers whether
/// anything remains.
fn prune(pane: &mut Pane, keep: &impl Fn(&Pane) -> bool) -> bool {
    let Pane::Split { panes, sizes, .. } = pane else {
        return true;
    };
    let mut kept = Vec::with_capacity(panes.len());
    let mut kept_sizes = Vec::with_capacity(panes.len());
    for (mut child, size) in panes.drain(..).zip(sizes.iter().copied()) {
        if keep(&child) && prune(&mut child, keep) {
            kept.push(child);
            kept_sizes.push(size);
        }
    }
    match kept.len() {
        0 => false,
        1 => {
            *pane = kept.remove(0);
            true
        }
        _ => {
            *panes = kept;
            *sizes = shares(&kept_sizes);
            true
        }
    }
}

/// `sizes` scaled to thousandths, every pane keeping some room.
fn shares(sizes: &[u16]) -> Vec<u16> {
    let total: u32 = sizes.iter().map(|&size| u32::from(size.max(1))).sum();
    let mut scaled: Vec<u16> = sizes
        .iter()
        .map(|&size| (u32::from(size.max(1)) * 1000 / total).max(1) as u16)
        .collect();
    let spare = 1000 - scaled.iter().map(|&size| i32::from(size)).sum::<i32>();
    if let Some(last) = scaled.last_mut() {
        *last = (i32::from(*last) + spare).max(1) as u16;
    }
    scaled
}

fn holds(pane: &Pane, kind: PaneKind, target: &str) -> bool {
    match pane {
        Pane::View {
            kind: held,
            target: held_target,
            ..
        } => *held == kind && held_target == target,
        Pane::Split { panes, .. } => panes.iter().any(|pane| holds(pane, kind, target)),
    }
}

pub(super) fn view_id() -> String {
    format!("pane-{}", uuid::Uuid::new_v4().simple())
}

pub(super) fn window_id() -> String {
    format!("win-{}", uuid::Uuid::new_v4().simple())
}

/// Puts `new` beside the view `beside`, answering whether that view is in `pane`.
/// A split already running the same way takes it as one more pane.
fn insert_beside(
    pane: &mut Pane,
    beside: &str,
    dir: SplitDir,
    after: bool,
    new: &mut Option<Pane>,
) -> bool {
    match pane {
        Pane::View { id, .. } if id == beside => {
            let Some(new) = new.take() else {
                return true;
            };
            let old = std::mem::replace(
                pane,
                Pane::Split {
                    id: view_id(),
                    dir,
                    panes: Vec::new(),
                    sizes: vec![500, 500],
                },
            );
            if let Pane::Split { panes, .. } = pane {
                *panes = if after {
                    vec![old, new]
                } else {
                    vec![new, old]
                };
            }
            true
        }
        Pane::View { .. } => false,
        Pane::Split {
            dir: running,
            panes,
            sizes,
            ..
        } => {
            let at = panes
                .iter()
                .position(|child| matches!(child, Pane::View { id, .. } if id == beside));
            if let (Some(at), true) = (at, *running == dir) {
                let Some(new) = new.take() else {
                    return true;
                };
                let half = sizes.get_mut(at).map_or(0, |size| {
                    let half = *size / 2;
                    *size -= half;
                    half
                });
                let to = if after { at + 1 } else { at };
                panes.insert(to, new);
                sizes.insert(to, half);
                *sizes = shares(sizes);
                return true;
            }
            panes
                .iter_mut()
                .any(|child| insert_beside(child, beside, dir, after, new))
        }
    }
}

/// Puts `new` in place of the view `view`, answering whether that view is in `pane`.
fn replace_view(pane: &mut Pane, view: &str, new: &mut Option<Pane>) -> bool {
    match pane {
        Pane::View { id, .. } if id == view => {
            if let Some(new) = new.take() {
                *pane = new;
            }
            true
        }
        Pane::View { .. } => false,
        Pane::Split { panes, .. } => panes.iter_mut().any(|child| replace_view(child, view, new)),
    }
}

/// Shows the terminal `id` to the right of the view `pane` of `tab`, or in its place, and
/// brings the tab to the front. Answers the tab's id.
pub(crate) fn place_terminal(
    core: &Core,
    at: At,
    tab: String,
    pane: &str,
    id: SessionId,
    replace: bool,
) -> CoreResult<String> {
    edit(core, |layout| {
        let strip = strip_at(layout, &at)?;
        let held = tab_in(strip, &tab)?;
        let mut new = Some(Pane::View {
            id: view_id(),
            kind: PaneKind::Terminal,
            target: id.to_string(),
        });
        let placed = match replace {
            true => replace_view(&mut held.pane, pane, &mut new),
            false => insert_beside(&mut held.pane, pane, SplitDir::Row, true, &mut new),
        };
        if !placed {
            return Err("that view is not in the tab".into());
        }
        strip.active = Some(tab.clone());
        bring_forward(layout, &at);
        Ok(tab)
    })
}

fn find_split<'a>(pane: &'a mut Pane, split: &str) -> Option<&'a mut Pane> {
    match pane {
        Pane::Split { id, .. } if id == split => Some(pane),
        Pane::Split { panes, .. } => panes.iter_mut().find_map(|child| find_split(child, split)),
        Pane::View { .. } => None,
    }
}

fn find_view<'a>(pane: &'a Pane, view: &str) -> Option<&'a Pane> {
    match pane {
        Pane::View { id, .. } if id == view => Some(pane),
        Pane::View { .. } => None,
        Pane::Split { panes, .. } => panes.iter().find_map(|child| find_view(child, view)),
    }
}

fn targets_in(pane: &Pane, kind: PaneKind, found: &mut Vec<String>) {
    match pane {
        Pane::View {
            kind: held, target, ..
        } if *held == kind => found.push(target.clone()),
        Pane::View { .. } => {}
        Pane::Split { panes, .. } => panes.iter().for_each(|pane| targets_in(pane, kind, found)),
    }
}

fn terminal_shown(layout: &Layout, target: &str) -> bool {
    let in_tabs = layout
        .projects
        .values()
        .chain(std::iter::once(&layout.terminals))
        .flat_map(|strip| &strip.tabs)
        .any(|tab| holds(&tab.pane, PaneKind::Terminal, target));
    if in_tabs {
        return true;
    }
    target.parse::<SessionId>().ok().is_some_and(|id| {
        layout
            .desk_terminals
            .values()
            .any(|sessions| sessions.contains(&id))
    })
}

/// Ends the shells of terminals whose last view closed. A process's output and an agent's
/// terminal keep running without a view.
fn stop_shells(core: &Arc<Core>, terminals: &[String]) {
    let ids: Vec<SessionId> = terminals
        .iter()
        .filter_map(|target| target.parse().ok())
        .collect();
    stop_plain_shells(core, &ids);
}

fn stop_plain_shells(core: &Core, ids: &[SessionId]) {
    let targets: Vec<_> = ids
        .iter()
        .filter_map(|&id| {
            let session = core.session(id)?;
            (!session.is_task() && session.agent.is_none()).then_some(id)
        })
        .filter_map(|id| core.take_session_for_kill(id))
        .collect();
    if targets.is_empty() {
        return;
    }
    if let (Some(killing), Ok(runtime)) = (core.arc(), tokio::runtime::Handle::try_current()) {
        runtime.spawn_blocking(move || {
            for target in targets {
                super::session::kill(&killing, &target);
            }
        });
    } else {
        for target in targets {
            super::session::kill(core, &target);
        }
    }
}

/// Drops desk state for closed agents and stops any plain desk shells not shown elsewhere.
pub(crate) fn agents_gone(core: &Core, gone: &[&String]) {
    if gone.is_empty() {
        return;
    }
    let gone_set: HashSet<&str> = gone.iter().map(|id| id.as_str()).collect();
    let (changed, orphaned) = {
        let mut kept = core.layouts().layout.locked();
        let mut changed = false;
        let mut orphaned = Vec::new();
        for id in &gone_set {
            if kept.mods.remove(*id).is_some() {
                changed = true;
            }
            if let Some(sessions) = kept.desk_terminals.remove(*id) {
                changed = true;
                orphaned.extend(sessions);
            }
        }
        if changed {
            orphaned.retain(|session| !terminal_shown(&kept, &session.to_string()));
            core.layouts().kept.save_soon(&*kept);
        }
        (changed, orphaned)
    };
    if !orphaned.is_empty() {
        stop_plain_shells(core, &orphaned);
    }
    if changed {
        notify_changed(core);
    }
}

fn tab(id: String, kind: PaneKind, target: String) -> Tab {
    Tab {
        id: id.clone(),
        title: None,
        pane: Pane::View { id, kind, target },
        preview: false,
    }
}

/// Changes the layout as clients see it now, keeps it and tells them.
/// An edit a paired device asked for moves only what it has in front; the tabs it opens,
/// closes or moves change for everyone.
/// The latest tab the person had in front that `strip` still shows.
fn latest_in(strip: &sikemux_view::layout::ProjectLayout, recent: &[String]) -> Option<String> {
    recent
        .iter()
        .find(|id| strip.tabs.iter().any(|tab| &tab.id == *id))
        .cloned()
}

/// The strip that shows tab `id`.
fn strip_of(layout: &Layout, id: &str) -> Option<At> {
    let holds =
        |strip: &sikemux_view::layout::ProjectLayout| strip.tabs.iter().any(|tab| tab.id == id);
    if holds(&layout.terminals) {
        return Some(At::terminals());
    }
    (layout.projects.iter().find(|(_, strip)| holds(strip)))
        .map(|(project, _)| At::project(project))
}

fn front_tab(layout: &Layout) -> Option<&String> {
    if layout.chosen_host.is_some() {
        return None;
    }
    let strip = if layout.terminals_in_front {
        &layout.terminals
    } else {
        layout.projects.get(layout.active_project.as_ref()?)?
    };
    strip.active.as_ref()
}

const RECENT_TABS: usize = 32;

/// Puts the tab in front at the head of the tabs the person had in front, forgetting closed ones.
fn remember_front(layout: &mut Layout) {
    let front = front_tab(layout).cloned();
    let mut recent = std::mem::take(&mut layout.recent);
    if let Some(front) = front {
        recent.retain(|id| id != &front);
        recent.insert(0, front);
    }
    recent.retain(|id| strip_of(layout, id).is_some());
    recent.truncate(RECENT_TABS);
    layout.recent = recent;
}

/// Brings forward the latest tab the person had in front that is still open, in whichever strip.
fn bring_back_latest(layout: &mut Layout) {
    let Some((at, id)) =
        (layout.recent.iter()).find_map(|id| strip_of(layout, id).map(|at| (at, id.clone())))
    else {
        return;
    };
    if let Ok(strip) = strip_at(layout, &at) {
        strip.active = Some(id);
        bring_forward(layout, &at);
    }
}

fn edit<T>(core: &Core, change: impl FnOnce(&mut Layout) -> CoreResult<T>) -> CoreResult<T> {
    let answer = edit_silent(core, change)?;
    notify_changed(core);
    Ok(answer)
}

fn notify_changed(core: &Core) {
    core.changed(What::ViewNow);
    core.spares().front_changed();
}

fn layout_workspace(core: &Core) -> Workspace {
    let preferences = core.preferences().get();
    let mut workspace = core.workspaces().view();
    super::workspace::sort_projects(
        &mut workspace.projects,
        preferences.project_sort,
        &core.workspaces().last_active(core.seen()),
    );
    workspace
}

fn edit_silent<T>(core: &Core, change: impl FnOnce(&mut Layout) -> CoreResult<T>) -> CoreResult<T> {
    let workspace = layout_workspace(core);
    let sessions = core.session_infos();
    let device = asker();
    let answer = {
        let mut kept = core.layouts().layout.locked();
        let mut fronts = core.layouts().fronts.locked();
        let remote_workers = remote_worker_projects(core, &workspace);
        let desk_agents = desk_terminal_agents(core);
        let shared = on_linked_host(
            core,
            fitted(
                kept.clone(),
                &workspace,
                &sessions,
                &remote_workers,
                &desk_agents,
            ),
        );
        let mut layout = shared.clone();
        if let Some(front) = device.as_ref().and_then(|device| fronts.get(device)) {
            front.lay_over(&mut layout);
        }
        let answer = change(&mut layout)?;
        if device.is_none() {
            remember_front(&mut layout);
        }
        if let Some(device) = device {
            fronts.insert(device, Front::of(&layout));
            Front::of(&shared).lay_over(&mut layout);
        }
        let paired: HashSet<String> = core
            .servers()
            .all()
            .into_iter()
            .flat_map(|server| {
                server
                    .remote
                    .status()
                    .devices
                    .into_iter()
                    .map(|paired| paired.id)
            })
            .collect();
        fronts.retain(|device, _| paired.contains(device));
        *kept = layout;
        core.layouts().kept.save_soon(&*kept);
        answer
    };
    Ok(answer)
}

/// Whether whoever asks has the agent `id` in front, in the tab in front of `project`'s strip.
pub(crate) fn agent_in_front(core: &Core, id: &str, project: &str) -> bool {
    let layout = view(
        core,
        &layout_workspace(core),
        &core.session_infos(),
        asker().as_deref(),
    );
    let at = At::project(project);
    let active = layout.projects.get(project).and_then(|strip| {
        let active = strip.active.as_ref()?;
        strip.tabs.iter().find(|tab| &tab.id == active)
    });
    in_front(&layout, &at) && active.is_some_and(|tab| holds(&tab.pane, PaneKind::Agent, id))
}

/// The project the person has in front, by id, as the layout last said.
pub(crate) fn front_project(core: &Core) -> Option<String> {
    core.layouts().layout.locked().active_project.clone()
}

/// Leaf views `(kind, target)` inside `project_id`'s currently active tab.
pub(crate) fn active_views_in_project(core: &Core, project_id: &str) -> Vec<(PaneKind, String)> {
    fn collect_views(pane: &Pane, out: &mut Vec<(PaneKind, String)>) {
        match pane {
            Pane::View { kind, target, .. } => out.push((*kind, target.clone())),
            Pane::Split { panes, .. } => {
                for child in panes {
                    collect_views(child, out);
                }
            }
        }
    }
    let active_override = asker().and_then(|device| {
        core.layouts()
            .fronts
            .locked()
            .get(&device)
            .and_then(|front| front.active.get(&format!("project:{project_id}")).cloned())
            .flatten()
    });
    let layout = core.layouts().layout.locked();
    let Some(strip) = layout.projects.get(project_id) else {
        return Vec::new();
    };
    let active_tab_id = active_override.as_deref().or(strip.active.as_deref());
    let Some(tab) = active_tab_id.and_then(|id| strip.tabs.iter().find(|tab| tab.id == id)) else {
        return Vec::new();
    };
    let mut views = Vec::new();
    collect_views(&tab.pane, &mut views);
    views
}

fn strip<'a>(
    layout: &'a mut Layout,
    project: &str,
) -> CoreResult<&'a mut sikemux_view::layout::ProjectLayout> {
    layout
        .projects
        .get_mut(project)
        .ok_or_else(|| CoreError::from("that project is not on this host"))
}

/// Brings the tab showing `target` to the front, opening one at the end of
/// the strip when none does, or in place of the strip's preview when it
/// opens to look at. A tab brought forward to keep is kept. Answers its id.
pub(crate) fn open_tab(core: &Core, params: OpenTab) -> CoreResult<String> {
    let at = params.at();
    edit(core, |layout| {
        let in_sight = in_front(layout, &at);
        let strip = strip_at(layout, &at)?;
        let shown = strip
            .tabs
            .iter()
            .position(|tab| holds(&tab.pane, params.kind, &params.target));
        let replaced = (strip.tabs.iter().position(|tab| tab.preview)).filter(|_| params.preview);
        let id = if let Some(tab) = shown.and_then(|at| strip.tabs.get_mut(at)) {
            tab.preview &= params.preview;
            tab.id.clone()
        } else if let Some(tab) = replaced.and_then(|at| strip.tabs.get_mut(at)) {
            let view = format!("view-{}", uuid::Uuid::new_v4().simple());
            tab.pane = Pane::View {
                id: view,
                kind: params.kind,
                target: params.target,
            };
            tab.title = params.title;
            tab.id.clone()
        } else {
            let mut opened = tab(
                format!("tab-{}", uuid::Uuid::new_v4().simple()),
                params.kind,
                params.target,
            );
            opened.title = params.title;
            opened.preview = params.preview;
            let id = opened.id.clone();
            strip.tabs.push(opened);
            id
        };
        if !(params.behind && in_sight) {
            strip.active = Some(id.clone());
        }
        if !params.behind {
            bring_forward(layout, &at);
        }
        Ok(id)
    })
}

/// Puts a mod on an agent's desk, last, unless it is there already.
pub(crate) fn open_desk_mod(core: &Core, params: DeskModParams) -> CoreResult<()> {
    let known_remote = core.hosts().team.all().iter().any(|foreign| {
        foreign.role == crate::server::hosts::team::Role::Worker && foreign.agent_id == params.agent
    });
    if !(core.workspaces().agent_projects()).contains_key(&params.agent) && !known_remote {
        return Err("that agent is not on this host".into());
    }
    edit(core, |layout| {
        let mods = layout.mods.entry(params.agent).or_default();
        if !mods.contains(&params.id) {
            mods.push(params.id);
        }
        Ok(())
    })
}

pub(crate) fn close_desk_mod(core: &Core, params: DeskModParams) -> CoreResult<()> {
    edit(core, |layout| {
        if let Some(mods) = layout.mods.get_mut(&params.agent) {
            mods.retain(|id| *id != params.id);
        }
        layout.mods.retain(|_, mods| !mods.is_empty());
        Ok(())
    })
}

/// Starts a shell in the agent's checkout/worktree folder and records it on the agent's desk
/// so clients re-attach it across app restarts.
pub(crate) async fn open_desk_terminal(
    core: &Arc<Core>,
    params: OpenDeskTerminalParams,
) -> CoreResult<SessionId> {
    if !agent_on_host(core, &params.agent) {
        return Err("that agent is not on this host".into());
    }
    let id = super::spare::agent_desk_shell(core, &params.agent).await?;
    let recorded = edit(core, |layout| {
        let sessions = layout
            .desk_terminals
            .entry(params.agent.clone())
            .or_default();
        if !sessions.contains(&id) {
            sessions.push(id);
        }
        Ok(())
    });
    if let Err(err) = recorded {
        super::spare::stop(core, id);
        return Err(err);
    }
    Ok(id)
}

/// Removes a terminal from an agent's desk and stops its plain shell if no other view shows it.
pub(crate) fn close_desk_terminal(core: &Arc<Core>, params: DeskTerminalParams) -> CoreResult<()> {
    let (changed, stop) = edit_silent(core, |layout| {
        let mut removed = false;
        if let Some(sessions) = layout.desk_terminals.get_mut(&params.agent) {
            let before = sessions.len();
            sessions.retain(|&id| id != params.session);
            removed = sessions.len() != before;
        }
        layout
            .desk_terminals
            .retain(|_, sessions| !sessions.is_empty());
        let stop = (removed && !terminal_shown(layout, &params.session.to_string()))
            .then_some(params.session);
        Ok((removed, stop))
    })?;
    if let Some(id) = stop {
        stop_plain_shells(core, &[id]);
    }
    if changed {
        notify_changed(core);
    }
    Ok(())
}

fn strip_at<'a>(
    layout: &'a mut Layout,
    at: &At,
) -> CoreResult<&'a mut sikemux_view::layout::ProjectLayout> {
    if at.terminals {
        Ok(&mut layout.terminals)
    } else {
        strip(layout, &at.project)
    }
}

/// Whether the strip `at` names is the one the person has in front.
fn in_front(layout: &Layout, at: &At) -> bool {
    if layout.chosen_host.is_some() {
        return false;
    }
    layout.terminals_in_front == at.terminals
        && (at.terminals || layout.active_project.as_ref() == Some(&at.project))
}

fn bring_forward(layout: &mut Layout, at: &At) {
    layout.chosen_host = None;
    layout.terminals_in_front = at.terminals;
    if !at.terminals {
        layout.active_project = Some(at.project.clone());
    }
}

fn tab_in<'a>(
    strip: &'a mut sikemux_view::layout::ProjectLayout,
    tab: &str,
) -> CoreResult<&'a mut Tab> {
    strip
        .tabs
        .iter_mut()
        .find(|held| held.id == tab)
        .ok_or_else(|| CoreError::from("that tab is not open"))
}

/// Brings the terminals' strip to the front when it has a tab, answering whether it had one.
pub(crate) fn show_terminals(core: &Core) -> CoreResult<bool> {
    edit(core, |layout| {
        let shown = !layout.terminals.tabs.is_empty();
        if shown {
            bring_forward(layout, &At::terminals());
        }
        Ok(shown)
    })
}

/// Brings the tab showing the terminal `id` to the front in the strip `at` names,
/// opening one when none does. Answers its id.
pub(crate) fn show_terminal(
    core: &Core,
    at: At,
    id: SessionId,
    title: Option<String>,
) -> CoreResult<String> {
    open_tab(
        core,
        OpenTab {
            project: at.project,
            terminals: at.terminals,
            kind: PaneKind::Terminal,
            target: id.to_string(),
            title,
            preview: false,
            behind: false,
        },
    )
}

/// Closes a tab. Agents it shows close with it, since an agent always has a
/// tab; terminals keep running until a client ends them.
pub(crate) fn close_tab(core: &Arc<Core>, params: TabParams) -> CoreResult<()> {
    close(core, &params.at, &[params.tab])
}

/// Closes several tabs of one strip at once, as `closeTab` closes one.
pub(crate) fn close_tabs(core: &Arc<Core>, params: TabsParams) -> CoreResult<()> {
    close(core, &params.at, &params.tabs)
}

/// A tab already gone, such as one closed twice before the window heard of the first, is
/// closed already, so closing it does nothing.
fn close(core: &Arc<Core>, at: &At, tabs: &[String]) -> CoreResult<()> {
    let (changed, mut agents, terminals) = edit_silent(core, |layout| {
        let Ok(strip) = strip_at(layout, at) else {
            return Ok((false, Vec::new(), Vec::new()));
        };
        let closing = |tab: &Tab| tabs.contains(&tab.id);
        if !strip.tabs.iter().any(closing) {
            return Ok((false, Vec::new(), Vec::new()));
        }
        let front = in_front(layout, at);
        let strip = strip_at(layout, at)?;
        let active = strip
            .active
            .as_ref()
            .and_then(|active| strip.tabs.iter().position(|tab| &tab.id == active));
        let mut agents = Vec::new();
        let mut terminals = Vec::new();
        let mut kept_before_active = 0;
        let mut active_closed = false;
        for (at, tab) in std::mem::take(&mut strip.tabs).into_iter().enumerate() {
            if closing(&tab) {
                targets_in(&tab.pane, PaneKind::Agent, &mut agents);
                targets_in(&tab.pane, PaneKind::Terminal, &mut terminals);
                active_closed |= Some(at) == active;
            } else {
                kept_before_active += usize::from(active.is_some_and(|active| at < active));
                strip.tabs.push(tab);
            }
        }
        if active_closed {
            strip.active = strip
                .tabs
                .get(kept_before_active.min(strip.tabs.len().saturating_sub(1)))
                .map(|tab| tab.id.clone());
            if front {
                bring_back_latest(layout);
            }
        }
        terminals.retain(|target| !terminal_shown(layout, target));
        Ok((true, agents, terminals))
    })?;
    stop_shells(core, &terminals);
    agents.retain(|id| core.workspaces().agent(id).is_some());
    let result = if !agents.is_empty() {
        super::workspace::close(core, &agents)
    } else {
        Ok(())
    };
    if changed {
        notify_changed(core);
    }
    result
}

/// Keeps a tab opened to look at, so the next one opens beside it.
pub(crate) fn keep_tab(core: &Core, params: TabParams) -> CoreResult<()> {
    edit(core, |layout| {
        let strip = strip_at(layout, &params.at)?;
        let tab = strip
            .tabs
            .iter_mut()
            .find(|tab| tab.id == params.tab)
            .ok_or("that tab is not open")?;
        tab.preview = false;
        Ok(())
    })
}

/// Names a tab, or gives it back the name its view gives it.
pub(crate) fn rename_tab(core: &Core, params: TabParams) -> CoreResult<()> {
    edit(core, |layout| {
        let strip = strip_at(layout, &params.at)?;
        let tab = strip
            .tabs
            .iter_mut()
            .find(|tab| tab.id == params.tab)
            .ok_or("that tab is not open")?;
        tab.title = params
            .title
            .map(|title| title.trim().to_owned())
            .filter(|title| !title.is_empty());
        Ok(())
    })
}

/// Opens a copy of a project's tab beside it, with a new shell in place of
/// each terminal it shows. Answers the copy's id.
pub(crate) async fn duplicate_tab(core: &Arc<Core>, params: TabParams) -> CoreResult<String> {
    if params.at.terminals {
        return Err("only a project's tabs are copied".into());
    }
    let project = &params.at.project;
    let source = view(core, &layout_workspace(core), &core.session_infos(), None)
        .projects
        .get(project)
        .and_then(|strip| strip.tabs.iter().find(|tab| tab.id == params.tab))
        .cloned()
        .ok_or("that tab is not open")?;
    let mut agents = Vec::new();
    targets_in(&source.pane, PaneKind::Agent, &mut agents);
    if !agents.is_empty() {
        return Err("an agent's tab is not copied".into());
    }
    let mut shells = Vec::new();
    for _ in 0..terminals_in(&source.pane) {
        shells.push(super::spare::project_shell(core, project).await?);
    }
    let mut shells = shells.into_iter();
    let copy = Tab {
        id: format!("tab-{}", uuid::Uuid::new_v4().simple()),
        title: source.title.as_ref().map(|title| format!("{title} copy")),
        preview: false,
        pane: copied(&source.pane, &mut shells),
    };
    edit(core, |layout| {
        let strip = strip(layout, project)?;
        let at = strip
            .tabs
            .iter()
            .position(|tab| tab.id == params.tab)
            .map_or(strip.tabs.len(), |at| at + 1);
        let id = copy.id.clone();
        strip.tabs.insert(at, copy);
        strip.active = Some(id.clone());
        bring_forward(layout, &params.at);
        Ok(id)
    })
}

/// Lays out at the end of `project`'s strip the tabs another host's project at `from` had,
/// carried to this one: its agents swapped for the ones made here from theirs, paths moved
/// under this project's folder, terminals opened afresh, and what holds nothing here left out.
/// The tabs the new agents got of their own give way to these. Answers how many it laid out.
pub(crate) async fn lay_out_carried(
    core: &Arc<Core>,
    project: &str,
    from: &str,
    tabs: Vec<Tab>,
    agents: &HashMap<String, String>,
) -> CoreResult<usize> {
    let to = core
        .workspaces()
        .project_info(project)
        .ok_or_else(|| CoreError::from("that project is not on this host"))?
        .path
        .to_string_lossy()
        .into_owned();
    let made: HashSet<&str> = agents.values().map(String::as_str).collect();
    let shown = |kind: PaneKind, target: &str| match kind {
        PaneKind::Agent => made.contains(target),
        PaneKind::Desk | PaneKind::InstallSikemux | PaneKind::Unknown => false,
        PaneKind::Terminal
        | PaneKind::Files
        | PaneKind::Git
        | PaneKind::ProjectSettings
        | PaneKind::Stash => true,
    };
    let mut carried = Vec::new();
    for mut tab in tabs {
        moved_into(&mut tab.pane, agents, from, &to);
        if keep_shown(&mut tab.pane, &shown) {
            carried.push(tab);
        }
    }
    let mut shells = Vec::new();
    for _ in 0..carried
        .iter()
        .map(|tab| terminals_in(&tab.pane))
        .sum::<usize>()
    {
        shells.push(super::spare::project_shell(core, project).await?);
    }
    let mut shells = shells.into_iter();
    let laid = carried.len();
    let carried: Vec<Tab> = carried
        .into_iter()
        .map(|tab| Tab {
            id: format!("tab-{}", uuid::Uuid::new_v4().simple()),
            title: tab.title,
            preview: false,
            pane: copied(&tab.pane, &mut shells),
        })
        .collect();
    edit(core, |layout| {
        let strip = strip(layout, project)?;
        strip.tabs.retain(|tab| {
            !matches!(&tab.pane, Pane::View { kind: PaneKind::Agent, target, .. } if made.contains(target.as_str()))
        });
        strip.tabs.extend(carried);
        Ok(laid)
    })
}

/// `pane` pointing at what it showed as this host knows it: an agent by the one made here,
/// a path under `from` by the same path under `to`.
fn moved_into(pane: &mut Pane, agents: &HashMap<String, String>, from: &str, to: &str) {
    match pane {
        Pane::View { kind, target, .. } => match kind {
            PaneKind::Agent => {
                if let Some(made) = agents.get(target.as_str()) {
                    target.clone_from(made);
                }
            }
            PaneKind::Terminal => {}
            _ => {
                if let Some(rest) = target
                    .strip_prefix(from)
                    .filter(|rest| rest.is_empty() || rest.starts_with('/'))
                {
                    *target = format!("{to}{rest}");
                }
            }
        },
        Pane::Split { panes, .. } => {
            for pane in panes {
                moved_into(pane, agents, from, to);
            }
        }
    }
}

fn terminals_in(pane: &Pane) -> usize {
    match pane {
        Pane::View { kind, .. } => usize::from(*kind == PaneKind::Terminal),
        Pane::Split { panes, .. } => panes.iter().map(terminals_in).sum(),
    }
}

/// `pane` with new ids, its terminals swapped in turn for `shells`.
fn copied(pane: &Pane, shells: &mut impl Iterator<Item = SessionId>) -> Pane {
    match pane {
        Pane::View { kind, target, .. } => Pane::View {
            id: view_id(),
            kind: *kind,
            target: match kind {
                PaneKind::Terminal => shells
                    .next()
                    .map_or_else(|| target.clone(), |shell| shell.to_string()),
                _ => target.clone(),
            },
        },
        Pane::Split {
            dir, panes, sizes, ..
        } => Pane::Split {
            id: view_id(),
            dir: *dir,
            panes: panes.iter().map(|pane| copied(pane, shells)).collect(),
            sizes: sizes.clone(),
        },
    }
}

pub(crate) fn activate_tab(core: &Core, params: TabParams) -> CoreResult<()> {
    edit(core, |layout| {
        bring_forward(layout, &params.at);
        let strip = strip_at(layout, &params.at)?;
        if !strip.tabs.iter().any(|tab| tab.id == params.tab) {
            return Err("that tab is not open".into());
        }
        strip.active = Some(params.tab);
        Ok(())
    })
}

pub(crate) fn move_tab(core: &Core, params: TabParams) -> CoreResult<()> {
    edit(core, |layout| {
        let strip = strip_at(layout, &params.at)?;
        let at = strip
            .tabs
            .iter()
            .position(|tab| tab.id == params.tab)
            .ok_or("that tab is not open")?;
        let moved = strip.tabs.remove(at);
        let to = params.to.unwrap_or(strip.tabs.len()).min(strip.tabs.len());
        strip.tabs.insert(to, moved);
        Ok(())
    })
}

/// Puts the asking client on a host: this one, or another on the account.
pub(crate) fn choose_host(core: &Core, params: HostParams) -> CoreResult<()> {
    edit(core, |layout| {
        layout.terminals_in_front = false;
        match params.host.split_once(':') {
            None if params.host == "this" => layout.chosen_host = None,
            Some(("host", key)) => {
                if !core.servers().all_links().iter().any(|link| link.id == key) {
                    return Err("that host is not linked with this one".into());
                }
                layout.chosen_host = Some(key.to_owned());
            }
            _ => return Err("that is not a host".into()),
        }
        Ok(())
    })
}

/// Opens what `sikemux open` or an agent's `ui_open` names: a folder's project, or a file
/// in its project's editor, in the project holding it, else in the target's project root
/// made a project. Answers each target's project and tab, or why it did not open.
pub(crate) async fn open_paths(core: &Arc<Core>, params: OpenPaths) -> CoreResult<Vec<PathOpened>> {
    let mut answers = Vec::new();
    for target in params.targets {
        let target_id = target.id.clone();
        answers.push(match open_path(core, &target, params.behind).await {
            Ok((project, tab)) => PathOpened {
                target_id,
                project: Some(project),
                tab,
                error: None,
            },
            Err(error) => PathOpened {
                target_id,
                project: None,
                tab: None,
                error: Some(error.to_string()),
            },
        });
    }
    Ok(answers)
}

async fn open_path(
    core: &Arc<Core>,
    target: &CliOpenTarget,
    behind: bool,
) -> CoreResult<(String, Option<String>)> {
    let project = owning_project(core, Path::new(&target.path), &target.project_root).await?;
    match target.kind {
        CliTargetKind::Directory => {
            if !behind {
                activate_project(
                    core,
                    ActivateProjectParams {
                        project: project.clone(),
                    },
                )?;
            }
            Ok((project, None))
        }
        CliTargetKind::File => {
            let tab = open_tab(
                core,
                OpenTab {
                    project: project.clone(),
                    terminals: false,
                    kind: PaneKind::Files,
                    target: target.path.clone(),
                    title: None,
                    preview: false,
                    behind,
                },
            )?;
            Ok((project, Some(tab)))
        }
    }
}

async fn owning_project(core: &Arc<Core>, path: &Path, root: &str) -> CoreResult<String> {
    let projects = core.workspaces().projects();
    let canonical = |p: &Path| core.workspaces().canonical_path(p);
    let mut candidate_roots: Vec<(PathBuf, String)> = Vec::new();
    for project in &projects {
        candidate_roots.push((canonical(&project.path), project.id.clone()));
        for (_, repo_path) in project.local_repos() {
            candidate_roots.push((canonical(repo_path), project.id.clone()));
        }
    }
    let paths: Vec<PathBuf> = candidate_roots.iter().map(|(p, _)| p.clone()).collect();
    let owner = super::workspace::project_of(path, &paths);
    if let Some((_, id)) = candidate_roots
        .iter()
        .find(|(candidate, _)| candidate.to_string_lossy() == owner)
    {
        return Ok(id.clone());
    }
    let home = PathBuf::from(core.workspaces().project_of(path));
    if let Some(project) = projects.iter().find(|known| canonical(&known.path) == home) {
        return Ok(project.id.clone());
    }
    let params = super::workspace::AddProjectParams::at(root.into());
    Ok(super::workspace::add_project(core, params).await?.id)
}

pub(crate) fn activate_project(core: &Core, params: ActivateProjectParams) -> CoreResult<()> {
    if !core.workspaces().has_project(&params.project) {
        return Err("that project is not on this host".into());
    }
    let device = asker();
    {
        let mut kept = core.layouts().layout.locked();
        let mut fronts = core.layouts().fronts.locked();
        if let Some(device) = device {
            let front = fronts.entry(device).or_insert_with(|| Front::of(&kept));
            front.chosen_host = None;
            front.terminals_in_front = false;
            front.active_project = Some(params.project.clone());
        } else {
            kept.projects.entry(params.project.clone()).or_default();
            bring_forward(&mut kept, &At::project(&params.project));
            remember_front(&mut kept);
            core.layouts().kept.save_soon(&*kept);
        }
    }
    notify_changed(core);
    super::git::prioritize_project(core, &params.project);
    Ok(())
}

/// Puts a view beside one of a tab's views: a new view of `kind` showing
/// `target`, or the pane of `from_tab`. Brings the tab to the front unless
/// `keep_front`, and answers the id of the view it added, or of the first moved one.
pub(crate) fn split_pane(core: &Core, params: SplitPane) -> CoreResult<String> {
    edit(core, |layout| {
        if let (None, Some(PaneKind::Desk), Some(agent)) =
            (&params.from_tab, params.kind, &params.target)
        {
            if let Some((project, tab, view)) = desk_of(layout, agent) {
                match layout.projects.get_mut(&project) {
                    Some(strip) if !params.keep_front => strip.active = Some(tab),
                    _ => {}
                }
                return Ok(view);
            }
        }
        let strip = strip_at(layout, &params.at)?;
        let new = match (&params.from_tab, params.kind, &params.target) {
            (Some(from), _, _) => {
                if from == &params.tab {
                    return Err("a tab cannot be split into itself".into());
                }
                let at = strip
                    .tabs
                    .iter()
                    .position(|tab| &tab.id == from)
                    .ok_or("that tab is not open")?;
                strip.tabs.remove(at).pane
            }
            (None, Some(kind), Some(target)) => Pane::View {
                id: view_id(),
                kind,
                target: target.clone(),
            },
            _ => return Err("a split needs a kind and target, or a tab to move".into()),
        };
        let added = first_view_id(&new);
        let tab = tab_in(strip, &params.tab)?;
        let (dir, after) = placing(params.side);
        let mut new = Some(new);
        if !insert_beside(&mut tab.pane, &params.pane, dir, after, &mut new) {
            return Err("that view is not in the tab".into());
        }
        if !params.keep_front {
            strip.active = Some(params.tab.clone());
        }
        Ok(added)
    })
}

/// Where the agent's desk already shows, as its project, tab and view: an agent has one desk.
fn desk_of(layout: &Layout, agent: &str) -> Option<(String, String, String)> {
    layout.projects.iter().find_map(|(project, strip)| {
        strip.tabs.iter().find_map(|tab| {
            view_holding(&tab.pane, PaneKind::Desk, agent)
                .map(|view| (project.clone(), tab.id.clone(), view))
        })
    })
}

fn view_holding(pane: &Pane, kind: PaneKind, target: &str) -> Option<String> {
    match pane {
        Pane::View {
            id,
            kind: held,
            target: held_target,
            ..
        } => (*held == kind && held_target == target).then(|| id.clone()),
        Pane::Split { panes, .. } => panes
            .iter()
            .find_map(|pane| view_holding(pane, kind, target)),
    }
}

fn first_view_id(pane: &Pane) -> String {
    match pane {
        Pane::View { id, .. } => id.clone(),
        Pane::Split { panes, .. } => panes.first().map(first_view_id).unwrap_or_default(),
    }
}

/// Closes one view of a tab; a tab left with nothing closes as `closeTab` does.
/// An agent shown in it closes with it. A view already gone is closed already.
pub(crate) fn close_pane(core: &Arc<Core>, params: PaneParams) -> CoreResult<()> {
    let closed = edit_silent(core, |layout| {
        let Some(tab) = strip_at(layout, &params.at)
            .ok()
            .and_then(|strip| tab_in(strip, &params.tab).ok())
        else {
            return Ok(None);
        };
        let Some(view) = find_view(&tab.pane, &params.pane).cloned() else {
            return Ok(None);
        };
        let keep = |pane: &Pane| !matches!(pane, Pane::View { id, .. } if id == &params.pane);
        let left = keep(&tab.pane) && prune(&mut tab.pane, &keep);
        let mut terminals = Vec::new();
        targets_in(&view, PaneKind::Terminal, &mut terminals);
        terminals.retain(|target| !terminal_shown(layout, target));
        Ok(Some((view, left, terminals)))
    })?;
    match closed {
        None => Ok(()),
        Some((_, false, _)) => close_tab(
            core,
            TabParams {
                at: params.at,
                tab: params.tab,
                to: None,
                title: None,
            },
        ),
        Some((view, true, terminals)) => {
            stop_shells(core, &terminals);
            let mut agents = Vec::new();
            targets_in(&view, PaneKind::Agent, &mut agents);
            agents.retain(|id| core.workspaces().agent(id).is_some());
            let result = if !agents.is_empty() {
                super::workspace::close(core, &agents)
            } else {
                Ok(())
            };
            notify_changed(core);
            result
        }
    }
}

/// Takes one view of a split tab out into a tab of its own, beside the tab it was in, and
/// brings that one to the front unless `keep_front`. An agent's desk shuts as it leaves.
/// Answers the new tab's id.
pub(crate) fn separate_pane(core: &Core, params: SeparatePane) -> CoreResult<String> {
    edit(core, |layout| {
        let strip = strip_at(layout, &params.at)?;
        let at = place_of(strip, &params.tab)?;
        let tab = strip.tabs.get_mut(at).ok_or("that tab is not open")?;
        if matches!(tab.pane, Pane::View { .. }) {
            return Err("that tab shows only that view".into());
        }
        let view = take_view(&mut tab.pane, &params.pane)?.0;
        let id = add_tab(strip, at + 1, view);
        if !params.keep_front {
            strip.active = Some(id.clone());
        }
        Ok(id)
    })
}

/// Moves a view from its tab into another of the strip, beside one of that tab's views or in
/// exchange for it, and brings that tab to the front. Desks shut: a split of chats has none.
pub(crate) fn move_pane(core: &Core, params: MovePane) -> CoreResult<()> {
    edit(core, |layout| {
        let strip = strip_at(layout, &params.at)?;
        if params.tab == params.to_tab {
            return Err("that view is in the tab already".into());
        }
        let from = place_of(strip, &params.tab)?;
        let to = &mut tab_in(strip, &params.to_tab)?.pane;
        prune(
            to,
            &|pane| !matches!(pane, Pane::View { id, kind: PaneKind::Desk, .. } if id != &params.to_pane),
        );
        if find_view(to, &params.to_pane).is_none() {
            return Err("that view is not in the tab".into());
        }
        let source = strip.tabs.get_mut(from).ok_or("that tab is not open")?;
        let (view, emptied) = take_view(&mut source.pane, &params.pane)?;
        let to = &mut tab_in(strip, &params.to_tab)?.pane;
        let back = match params.side {
            Some(side) => {
                let (dir, after) = placing(side);
                insert_beside(to, &params.to_pane, dir, after, &mut Some(view));
                None
            }
            None => {
                let back = find_view(to, &params.to_pane).cloned();
                replace_view(to, &params.to_pane, &mut Some(view));
                back
            }
        };
        match (emptied, back) {
            (true, Some(back)) => {
                if let Some(source) = strip.tabs.get_mut(from) {
                    source.pane = back;
                    source.title = None;
                }
            }
            (true, None) => {
                strip.tabs.remove(from);
            }
            (false, Some(back)) => {
                add_tab(strip, from + 1, back);
            }
            (false, None) => {}
        }
        strip.active = Some(params.to_tab.clone());
        Ok(())
    })
}

fn place_of(strip: &ProjectLayout, tab: &str) -> CoreResult<usize> {
    let at = strip.tabs.iter().position(|open| open.id == tab);
    Ok(at.ok_or("that tab is not open")?)
}

fn add_tab(strip: &mut ProjectLayout, at: usize, pane: Pane) -> String {
    let id = format!("tab-{}", uuid::Uuid::new_v4().simple());
    let tab = Tab {
        id: id.clone(),
        title: None,
        pane,
        preview: false,
    };
    strip.tabs.insert(at, tab);
    id
}

/// Takes a view out of a tab, and its desk with it when it is an agent's. Answers the view, and
/// whether the tab has nothing left.
fn take_view(pane: &mut Pane, view: &str) -> CoreResult<(Pane, bool)> {
    let taken = find_view(pane, view)
        .cloned()
        .ok_or("that view is not in the tab")?;
    let agent = match &taken {
        Pane::View {
            kind: PaneKind::Agent,
            target,
            ..
        } => Some(target.as_str()),
        _ => None,
    };
    let keep = |pane: &Pane| match pane {
        Pane::View { id, kind, target } => {
            id != view && !(*kind == PaneKind::Desk && Some(target.as_str()) == agent)
        }
        Pane::Split { .. } => true,
    };
    let left = keep(pane) && prune(pane, &keep);
    Ok((taken, !left))
}

fn placing(side: Side) -> (SplitDir, bool) {
    match side {
        Side::Left => (SplitDir::Row, false),
        Side::Right => (SplitDir::Row, true),
        Side::Top => (SplitDir::Column, false),
        Side::Bottom => (SplitDir::Column, true),
        Side::Stack => (SplitDir::Stack, true),
    }
}

pub(crate) fn resize_split(core: &Core, params: ResizeSplit) -> CoreResult<()> {
    edit(core, |layout| {
        let strip = strip_at(layout, &params.at)?;
        let tab = tab_in(strip, &params.tab)?;
        let Some(Pane::Split { panes, sizes, .. }) = find_split(&mut tab.pane, &params.split)
        else {
            return Err("that split is not in the tab".into());
        };
        if params.sizes.len() != panes.len() {
            return Err("a split needs one size for each of its panes".into());
        }
        *sizes = shares(&params.sizes);
        Ok(())
    })
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
