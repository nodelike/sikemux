//! New terminal tabs, and one shell started ahead of time for the project in
//! front, at the size terminals were last given, so a new terminal there
//! opens on a prompt instead of waiting on the person's rc files. At most one
//! runs, and one nobody takes is stopped after a while.

use crate::server::chat_state::ChatParts;
use crate::server::device_view::DeviceViewCore;
use crate::server::parts::Parts;
use crate::server::serving::ServeCore;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::ServerCore;
pub use sikemux_calls::spare::{NewTerminal, RunCommandParams, SshParams};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use sikemux_wire::protocol::{SessionId, SpawnTarget, TerminalSpawn};
use sikemux_wire::pty::launch::{LaunchKind, PtyContext};

use super::connection::blocking;
use super::wake::Wake;
use super::{session, Core, CoreError, CoreResult};
use sikemux_view::layout::{At, OpenTab, PaneKind};

/// How long the front project and the terminal size stay put before a shell
/// starts, so a burst of changes starts one.
const SETTLE_MS: u64 = 1_000;
/// A shell nobody takes in this long is stopped until something changes.
const IDLE_LIMIT_MS: u64 = 10 * 60 * 1_000;

#[derive(Default)]
pub(crate) struct Spares {
    pub(crate) wake: Wake,
    held: Mutex<Held>,
}

#[derive(Default)]
struct Held {
    size: Option<(u16, u16)>,
    spare: Option<Spare>,
    /// The pane id of a shell being started, hidden like a ready one.
    starting: Option<String>,
    changed_at: u64,
}

struct Spare {
    project: String,
    cwd: String,
    size: (u16, u16),
    id: SessionId,
    pane_id: String,
    started_at: u64,
}

impl Spares {
    /// Whether a session's pane is a shell started ahead, which no list shows.
    pub(crate) fn hides(&self, pane_id: Option<&str>) -> bool {
        let held = self.held.locked();
        pane_id.is_some_and(|pane| {
            held.starting.as_deref() == Some(pane)
                || held
                    .spare
                    .as_ref()
                    .is_some_and(|spare| spare.pane_id == pane)
        })
    }

    pub(crate) fn is_spare(&self, id: SessionId) -> bool {
        self.held
            .locked()
            .spare
            .as_ref()
            .is_some_and(|spare| spare.id == id)
    }

    /// A terminal was given this size; the next shell starts at it.
    pub(crate) fn note_size(&self, cols: u16, rows: u16) {
        let mut held = self.held.locked();
        if held.size != Some((cols, rows)) {
            held.size = Some((cols, rows));
            self.changed(&mut held);
        }
    }

    pub(crate) fn front_changed(&self) {
        self.changed(&mut self.held.locked());
    }

    fn changed(&self, held: &mut Held) {
        held.changed_at = epoch_ms();
        self.wake.at(held.changed_at + SETTLE_MS);
    }
}

fn take(core: &Core, target: &ShellTarget, cwd: &str) -> Option<SessionId> {
    if super::yolo_policy::kept_elsewhere(core, Path::new(&target.project_path)).is_some() {
        return None;
    }
    let mut held = core.spares().held.locked();
    let spare = held.spare.as_ref()?;
    let fits = spare.project == target.id && spare.cwd == cwd && Some(spare.size) == held.size;
    let spare = held.spare.take().filter(|_| fits)?;
    core.spares().changed(&mut held);
    Some(spare.id)
}

/// Keeps one shell for the project in front at the last size, starting,
/// replacing or stopping it as they change and when it has gone untaken too long.
pub(crate) fn settle(core: &Arc<Core>) {
    let now = epoch_ms();
    let front = front_project(core);
    let mut held = core.spares().held.locked();
    if now < held.changed_at + SETTLE_MS {
        core.spares().wake.at(held.changed_at + SETTLE_MS);
        return;
    }
    let wanted = front.zip(held.size);
    if let Some(spare) = &held.spare {
        let fits = wanted.as_ref().is_some_and(|(target, size)| {
            target.id == spare.project && target.cwd == spare.cwd && *size == spare.size
        });
        let idle_until = spare.started_at.max(held.changed_at) + IDLE_LIMIT_MS;
        let stale = now >= idle_until;
        if fits && !stale {
            core.spares().wake.at(idle_until);
            return;
        }
        let id = spare.id;
        held.spare = None;
        stop(core, id);
        if stale {
            return;
        }
    }
    let (Some((target, size)), None) = (wanted, &held.starting) else {
        return;
    };
    let pane_id = format!("pane-spare-{}", uuid::Uuid::new_v4().simple());
    held.starting = Some(pane_id.clone());
    drop(held);
    sikemux_base::runtime::spawn_task(start(core.clone(), target, size, pane_id));
}

struct ShellTarget {
    id: String,
    project_path: String,
    cwd: String,
    name: String,
}

/// The project in front, by id, with its resolved CWD and name.
fn front_project(core: &Core) -> Option<ShellTarget> {
    let id = super::layout::front_project(core)?;
    project_target(core, &id).filter(|target| {
        super::yolo_policy::kept_elsewhere(core, Path::new(&target.project_path)).is_none()
    })
}

/// Resolves a project's default new-terminal CWD deterministically:
/// (a) active chat/file's repo root if inside one of the project's local roots,
/// (b) primary local repo, (c) first attached folder, (d) managed project directory.
fn project_target(core: &Core, id: &str) -> Option<ShellTarget> {
    let project = core
        .workspace_view()
        .projects
        .into_iter()
        .find(|project| project.id == id)?;
    let cwd = resolve_terminal_cwd(core, &project);
    Some(ShellTarget {
        id: project.id,
        project_path: project.path.to_string_lossy().into_owned(),
        cwd: cwd.to_string_lossy().into_owned(),
        name: project.name,
    })
}

fn resolve_terminal_cwd(core: &Core, project: &sikemux_view::workspace::ProjectInfo) -> PathBuf {
    let roots: Vec<PathBuf> = project
        .local_roots()
        .into_iter()
        .map(|root| root.path)
        .filter(|path| path.is_dir())
        .collect();

    if !roots.is_empty() {
        for (kind, target) in super::layout::active_views_in_project(core, &project.id) {
            if let Some(root) = view_local_root(core, kind, &target, &roots) {
                return root;
            }
        }
    }

    if let Some((_, primary)) = project.primary_local_repo() {
        if primary.is_dir() {
            return primary.to_path_buf();
        }
    }
    if let Some((_, local)) = project.local_repos().find(|(_, path)| path.is_dir()) {
        return local.to_path_buf();
    }
    if let Some(folder) = project
        .attached_folders
        .iter()
        .find(|folder| folder.path.is_dir())
    {
        return folder.path.clone();
    }
    if !project.path.is_dir() {
        let _ = std::fs::create_dir_all(&project.path);
    }
    project.path.clone()
}

fn view_local_root(
    core: &Core,
    kind: PaneKind,
    target: &str,
    roots: &[PathBuf],
) -> Option<PathBuf> {
    let candidate = match kind {
        PaneKind::Files | PaneKind::Git if !target.is_empty() => PathBuf::from(target),
        PaneKind::Agent | PaneKind::Desk => {
            let agent = core.workspaces().agent(target)?;
            agent
                .worktree
                .as_ref()
                .map(|wt| wt.path.clone())
                .unwrap_or(agent.cwd)
        }
        PaneKind::Terminal => {
            let sid = target.parse::<SessionId>().ok()?;
            core.session(sid)?.cwd()?
        }
        _ => return None,
    };
    matching_local_root(&candidate, roots)
}

fn matching_local_root(candidate: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    let real_candidate =
        sikemux_process::files::real_path(candidate).unwrap_or_else(|_| candidate.to_path_buf());
    let mut best: Option<(usize, &PathBuf)> = None;
    for root in roots {
        let real_root =
            sikemux_process::files::real_path(root).unwrap_or_else(|_| root.to_path_buf());
        if real_candidate.starts_with(&real_root) {
            let depth = real_root.as_os_str().len();
            if best.is_none_or(|(best_depth, _)| depth > best_depth) {
                best = Some((depth, root));
            }
        }
    }
    if let Some((_, root)) = best {
        return Some(root.clone());
    }
    // An agent running in an isolated git worktree resolves back to its repo's main checkout.
    let main = crate::git::main_checkout(&real_candidate)?;
    let real_main = sikemux_process::files::real_path(&main).unwrap_or(main);
    roots
        .iter()
        .find(|root| {
            let real_root =
                sikemux_process::files::real_path(root).unwrap_or_else(|_| root.to_path_buf());
            real_main == real_root || real_main.starts_with(&real_root)
        })
        .cloned()
}

async fn start(core: Arc<Core>, target: ShellTarget, size: (u16, u16), pane_id: String) {
    let window_id = format!("win-spare-{}", uuid::Uuid::new_v4().simple());
    let project_id = target.id.clone();
    let cwd = target.cwd.clone();
    let started = shell(&core, target, size, (&window_id, &pane_id), None).await;
    let id = match started {
        Ok(id) => id,
        Err(error) => {
            eprintln!("sikemux core: a spare shell did not start: {error}");
            core.spares().held.locked().starting = None;
            return;
        }
    };
    let mut held = core.spares().held.locked();
    held.starting = None;
    held.spare = Some(Spare {
        project: project_id,
        cwd,
        size,
        id,
        pane_id,
        started_at: epoch_ms(),
    });
    drop(held);
    core.spares().wake.now();
}

async fn shell(
    core: &Arc<Core>,
    target: ShellTarget,
    size: (u16, u16),
    (window_id, pane_id): (&str, &str),
    startup: Option<String>,
) -> CoreResult<SessionId> {
    if !Path::new(&target.cwd).is_dir() {
        let _ = std::fs::create_dir_all(&target.cwd);
    }
    let context = in_project(
        &target.id,
        target.project_path,
        target.name,
        (window_id, pane_id),
    );
    terminal(core, size, Some(target.cwd), context, startup).await
}

fn in_project(
    project: &str,
    path: String,
    name: String,
    (window_id, pane_id): (&str, &str),
) -> PtyContext {
    PtyContext {
        session_id: project.to_owned(),
        session_name: name,
        session_kind: LaunchKind::Project,
        project: Some(path),
        window_id: Some(window_id.to_owned()),
        pane_id: Some(pane_id.to_owned()),
        agent_id: None,
        agent_type: None,
        initial_prompt_submitted: false,
        shell_integration: true,
    }
}

/// Starts a terminal at `size` in `cwd`, as `context` describes it, typing
/// `startup` into its shell.
async fn terminal(
    core: &Arc<Core>,
    size: (u16, u16),
    cwd: Option<String>,
    context: PtyContext,
    startup: Option<String>,
) -> CoreResult<SessionId> {
    let spawn = TerminalSpawn {
        cols: size.0,
        rows: size.1,
        cwd,
        startup,
        context: Some(context),
        ..TerminalSpawn::default()
    };
    let target = Box::new(SpawnTarget::Terminal(spawn));
    let pending =
        super::launching::spawn(core.clone(), core.launch_identity(), target, None).await?;
    let id = pending.id();
    pending.start(core);
    Ok(id)
}

/// The size a terminal opened by the core starts at: the last one a client gave.
pub(crate) fn opening_size(core: &Core) -> (u16, u16) {
    core.spares().held.locked().size.unwrap_or((80, 24))
}

/// Opens a terminal tab in `project` on the shell started ahead when it fits,
/// or on a new one, or among the terminals of no project. Answers the tab's id.
pub(crate) async fn new_terminal(core: &Arc<Core>, params: NewTerminal) -> CoreResult<String> {
    if params.terminals {
        let id = home_shell(core).await?;
        return super::layout::show_terminal(core, At::terminals(), id, None);
    }
    let id = match params.folder {
        Some(folder) => shell_in(core, folder_target(core, &params.project, folder)?).await?,
        None => project_shell(core, &params.project).await?,
    };
    super::layout::show_terminal(core, At::project(&params.project), id, None)
}

/// Brings the terminals of no project to the front, opening one when there are none.
pub(crate) async fn show_terminals(core: &Arc<Core>) -> CoreResult<()> {
    if !super::layout::show_terminals(core)? {
        let id = home_shell(core).await?;
        super::layout::show_terminal(core, At::terminals(), id, None)?;
    }
    Ok(())
}

async fn home_shell(core: &Arc<Core>) -> CoreResult<SessionId> {
    shell_at_home(core, "terminals".into(), String::new(), None).await
}

/// A shell in the home folder typing `startup` when given. One with no name and no startup is
/// plain, so the rail numbers it among the terminals.
async fn shell_at_home(
    core: &Arc<Core>,
    session_id: String,
    session_name: String,
    startup: Option<String>,
) -> CoreResult<SessionId> {
    let context = at_home(session_id, session_name);
    let home = sikemux_process::user_environment::var_os("HOME")
        .map(|home| home.to_string_lossy().into_owned());
    terminal(core, opening_size(core), home, context, startup).await
}

fn at_home(session_id: String, session_name: String) -> PtyContext {
    PtyContext {
        session_id,
        session_name,
        session_kind: LaunchKind::Command,
        project: None,
        window_id: Some(super::layout::window_id()),
        pane_id: Some(super::layout::view_id()),
        agent_id: None,
        agent_type: None,
        initial_prompt_submitted: false,
        shell_integration: true,
    }
}

/// A shell in `project`'s folder for a new terminal: the one started ahead
/// when it fits, or a new one.
pub(crate) async fn project_shell(core: &Arc<Core>, project: &str) -> CoreResult<SessionId> {
    let target = project_target(core, project)
        .ok_or_else(|| CoreError::from("that project is not on this host"))?;
    shell_in(core, target).await
}

/// `project` with its shell in `folder`, which has to be in one of the project's own folders.
fn folder_target(core: &Core, project: &str, folder: PathBuf) -> CoreResult<ShellTarget> {
    let target = project_target(core, project)
        .ok_or_else(|| CoreError::from("that project is not on this host"))?;
    let held = (core.workspace_view().projects.iter())
        .find(|held| held.id == project)
        .is_some_and(|held| (held.local_roots().iter()).any(|root| folder.starts_with(&root.path)));
    if !held || !folder.is_dir() {
        return Err("that folder is not in this project".into());
    }
    Ok(ShellTarget {
        cwd: folder.to_string_lossy().into_owned(),
        ..target
    })
}

async fn shell_in(core: &Arc<Core>, target: ShellTarget) -> CoreResult<SessionId> {
    if let Some(id) = take(core, &target, &target.cwd) {
        return Ok(id);
    }
    let size = opening_size(core);
    let window_id = super::layout::window_id();
    let pane_id = super::layout::view_id();
    shell(core, target, size, (&window_id, &pane_id), None).await
}

/// Opens a terminal tab titled `title` in `project`, running `startup` in a
/// new shell. Answers the tab's id.
pub(crate) async fn command_terminal(
    core: &Arc<Core>,
    project: String,
    title: String,
    startup: String,
) -> CoreResult<String> {
    let id = command_shell(core, &project, startup).await?;
    super::layout::show_terminal(core, At::project(&project), id, Some(title))
}

pub(crate) async fn command_shell(
    core: &Arc<Core>,
    project: &str,
    startup: String,
) -> CoreResult<SessionId> {
    let target = project_target(core, project)
        .ok_or_else(|| CoreError::from("that project is not on this host"))?;
    let window_id = super::layout::window_id();
    let pane_id = super::layout::view_id();
    let size = opening_size(core);
    shell(core, target, size, (&window_id, &pane_id), Some(startup)).await
}

/// Runs a command in the terminal it was suggested for while that waits at its prompt, else in a
/// new terminal in the same folder. Answers the terminal it runs in. Nothing is ever run over ssh.
pub(crate) async fn run_command(
    core: &Arc<Core>,
    params: RunCommandParams,
) -> CoreResult<SessionId> {
    let RunCommandParams { id, command } = params;
    if command.trim().is_empty() || command.chars().any(char::is_control) {
        return Err("only a command on one line can be run".into());
    }
    let session = core.session(id).ok_or(session::NOT_HERE)?;
    let owner = session.owner();
    if owner.ssh_host.is_some() || owner.agent_id.is_some() || session.in_setup() {
        return Err("commands are not run in this terminal".into());
    }
    let waiting = {
        let session = session.clone();
        blocking(move || Ok(!session.is_task() && session.shell_at_prompt())).await?
    };
    if waiting {
        // Ctrl+U first, so a line the person left half typed does not run with it.
        let bytes = format!("\x15{command}\r").into_bytes();
        super::requests::send_terminal_bytes(core, &session, session::Typist::Other, bytes).await?;
        return Ok(id);
    }
    let project = (owner.project.as_deref()).and_then(|path| {
        (core.workspace_view().projects.into_iter())
            .find(|project| project.path.to_string_lossy() == path)
    });
    let cwd = (session.cwd()).map(|cwd| cwd.to_string_lossy().into_owned());
    let (at, context) = match project {
        Some(project) => {
            let path = project.path.to_string_lossy().into_owned();
            let ids = (super::layout::window_id(), super::layout::view_id());
            let context = in_project(&project.id, path, project.name, (&ids.0, &ids.1));
            (At::project(&project.id), context)
        }
        None => (
            At::terminals(),
            at_home("terminals".into(), "Terminals".into()),
        ),
    };
    let started = terminal(core, opening_size(core), cwd, context, Some(command)).await?;
    let tab = OpenTab::new(at, PaneKind::Terminal, started.to_string()).behind(true);
    super::layout::open_tab(core, tab)?;
    Ok(started)
}

/// Opens a terminal tab connected to `host`, an address or its alias in the person's SSH
/// config, in the strip `at` names, else with the terminals of no project. Answers the tab's id.
pub(crate) async fn open_ssh_terminal(core: &Arc<Core>, params: SshParams) -> CoreResult<String> {
    let at = params.at.unwrap_or_else(At::terminals);
    if !at.terminals {
        if let Some(target) = project_target(core, &at.project) {
            let project_path = PathBuf::from(&target.project_path);
            super::yolo_policy::refresh_if_expired_for_project_or_cwd(
                core,
                Some(&at.project),
                &project_path,
            )
            .await;
            let policy = super::exec_policy::resolve_for_project_or_cwd(
                core,
                Some(&at.project),
                &project_path,
                None,
            );
            if let Some(reason) = policy.evaluate_ssh_execution().denied_reason() {
                return Err(CoreError::from(reason));
            }
        }
    }
    let host = checked_address(&params.host)?;
    let context = to_host(host, &at, LaunchKind::Ssh);
    let id = terminal(core, opening_size(core), None, context, None).await?;
    super::layout::show_terminal(core, at, id, None)
}

/// A new shell running `startup` for a view in the strip `at` names: in the project's folder,
/// else in the home folder of this host.
pub(crate) async fn strip_command_shell(
    core: &Arc<Core>,
    at: &At,
    startup: String,
) -> CoreResult<SessionId> {
    if at.terminals {
        shell_at_home(core, "terminals".into(), "Terminals".into(), Some(startup)).await
    } else {
        command_shell(core, &at.project, startup).await
    }
}

/// A new shell for a view beside the others of the strip `at` names: in the project's
/// folder, or in the home folder for the terminals of no project.
pub(crate) async fn strip_shell(core: &Arc<Core>, at: At) -> CoreResult<SessionId> {
    if at.terminals {
        home_shell(core).await
    } else {
        project_shell(core, &at.project).await
    }
}

fn existing_dir(path: PathBuf) -> Option<PathBuf> {
    path.is_dir().then_some(path)
}

fn same_dir(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    matches!(
        (
            sikemux_process::files::real_path(a),
            sikemux_process::files::real_path(b),
        ),
        (Ok(a), Ok(b)) if a == b
    )
}

fn agent_checkout_dir(
    core: &Core,
    agent_id: &str,
    ws_agent: Option<&sikemux_view::workspace::WorkspaceAgent>,
) -> Option<PathBuf> {
    if let Some(path) = ws_agent
        .and_then(|agent| agent.worktree.as_ref())
        .map(|wt| wt.path.clone())
        .and_then(existing_dir)
    {
        return Some(path);
    }
    if let Some(path) = core
        .hosts()
        .team
        .tree(agent_id)
        .map(|tree| tree.path)
        .and_then(existing_dir)
    {
        return Some(path);
    }
    if let Some(path) = core
        .chats()
        .get(agent_id)
        .map(|chat| chat.current_launch().cwd)
        .and_then(existing_dir)
    {
        return Some(path);
    }
    if let Some(path) = core
        .chats()
        .resting
        .locked()
        .iter()
        .find(|resting| resting.agent_id == agent_id)
        .and_then(|resting| resting.launch.as_ref())
        .map(|launch| launch.cwd.clone())
        .and_then(existing_dir)
    {
        return Some(path);
    }
    if let Some(path) = core
        .all_sessions()
        .into_iter()
        .find(|session| {
            !session.is_task()
                && session
                    .agent
                    .as_ref()
                    .is_some_and(|agent| agent.agent_id() == agent_id)
        })
        .and_then(|session| session.cwd())
        .and_then(existing_dir)
    {
        return Some(path);
    }
    ws_agent
        .map(|agent| agent.cwd.clone())
        .and_then(existing_dir)
}

/// A shell in `agent_id`'s checkout or worktree folder for its desk. Reuses the project's
/// warm spare shell only when the agent runs in the project's main folder.
pub(crate) async fn agent_desk_shell(core: &Arc<Core>, agent_id: &str) -> CoreResult<SessionId> {
    let ws_agent = core.workspaces().agent(agent_id);
    let checkout = agent_checkout_dir(core, agent_id, ws_agent.as_ref());
    let project = ws_agent
        .as_ref()
        .and_then(|agent| project_target(core, &agent.project))
        .or_else(|| {
            let tree = core.hosts().team.tree(agent_id)?;
            core.workspace_view()
                .projects
                .into_iter()
                .find(|project| {
                    same_dir(&project.path, &tree.repo)
                        || project
                            .local_roots()
                            .iter()
                            .any(|root| same_dir(&root.path, &tree.repo))
                })
                .map(|project| {
                    let cwd = resolve_terminal_cwd(core, &project);
                    ShellTarget {
                        id: project.id,
                        project_path: project.path.to_string_lossy().into_owned(),
                        cwd: cwd.to_string_lossy().into_owned(),
                        name: project.name,
                    }
                })
        });

    if let Some(target) = project {
        let cwd = checkout.unwrap_or_else(|| PathBuf::from(&target.cwd));
        let cwd_str = cwd.to_string_lossy().into_owned();
        if let Some(id) = take(core, &target, &cwd_str) {
            return Ok(id);
        }
        let window_id = super::layout::window_id();
        let pane_id = super::layout::view_id();
        let context = in_project(
            &target.id,
            target.project_path,
            target.name,
            (&window_id, &pane_id),
        );
        return terminal(core, opening_size(core), Some(cwd_str), context, None).await;
    }

    if let Some(cwd) = checkout {
        let name = cwd
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let context = at_home(format!("desk:{agent_id}"), name);
        return terminal(
            core,
            opening_size(core),
            Some(cwd.to_string_lossy().into_owned()),
            context,
            None,
        )
        .await;
    }

    Err("that agent is not on this host".into())
}

/// A shell in the home folder for the strip `at` names, running `startup`, which sets `host` up
/// over ssh. It is not one of the host's ssh terminals, so nothing reconnects it.
pub(crate) async fn setup_shell(
    core: &Arc<Core>,
    host: &str,
    at: &At,
    startup: String,
) -> CoreResult<SessionId> {
    let context = to_host(host, at, LaunchKind::Setup);
    terminal(core, opening_size(core), None, context, Some(startup)).await
}

/// A terminal on `host` over ssh, in a window and pane of its own.
fn to_host(host: &str, at: &At, session_kind: LaunchKind) -> PtyContext {
    PtyContext {
        session_id: format!("ssh:{host}"),
        session_name: host.to_owned(),
        session_kind,
        project: (!at.terminals).then(|| at.project.clone()),
        window_id: Some(super::layout::window_id()),
        pane_id: Some(super::layout::view_id()),
        agent_id: None,
        agent_type: None,
        initial_prompt_submitted: false,
        shell_integration: false,
    }
}

/// A host in the SSH config or an address, never something ssh would read as an option.
pub(crate) fn checked_address(host: &str) -> CoreResult<&str> {
    let plain = !host.is_empty()
        && !host.starts_with('-')
        && !host.chars().any(|c| c.is_whitespace() || c.is_control());
    if plain {
        Ok(host)
    } else {
        Err("that is not an SSH address".into())
    }
}

/// Stops the shell started ahead, as before the core hands itself over.
#[cfg(unix)]
pub(crate) fn discard(core: &Arc<Core>) {
    let spare = core.spares().held.locked().spare.take();
    if let Some(spare) = spare {
        stop(core, spare.id);
    }
}

pub(crate) fn stop(core: &Arc<Core>, id: SessionId) {
    if let Some(target) = core.take_session_for_kill(id) {
        let core = core.clone();
        sikemux_base::runtime::spawn_blocking(move || session::kill(&core, &target));
    }
}

impl super::part::Part for Spares {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        vec![super::part::on_wake(
            core,
            |core| &core.spares().wake,
            settle,
        )]
    }
}
