//! The workspace on this host: its projects and spaces, and its agents with
//! how each one runs, kept by the core across restarts. Every client reads it
//! in the device view and changes it through the core's calls, so a phone
//! sees what the app sees with or without the app. The core offers each agent
//! on each of the person's accounts and finds its program itself; a launch
//! builds its environment afresh, keys and all.

use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::workspace_state::WorkspaceCore;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::workspace::AddProjectParams;
pub use sikemux_calls::workspace::{AgentPatch, UpdateAgentParams};
pub use sikemux_calls::workspace::{
    AttachProjectFolderParams, AttachProjectRepoParams, CloseAgentsParams, DefaultsParams,
    DetachProjectFolderParams, DetachProjectRepoParams, MoveProjectParams, ProjectReposParams,
    RemoveProjectParams, SetPrimaryProjectRepoParams, SpacesParams, UpdateProjectParams,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use tokio::sync::Notify;

use crate::agent_accounts::status::{self, AgentStatus};
use crate::agent_accounts::{by_hand, Book};
use crate::agent_catalog::AgentKind;
use crate::cli::protocol::is_tool_agent_id;
use crate::launch::providers::{Helper, Providers, Wiring};
use crate::launch::{skills, AgentSpec, PermissionMode};
use crate::sessions::recent::{self as saved_chats, RecentProvider, RecentRequest};
use sikemux_view::device::RecentInfo;
use sikemux_view::prefs::{PreferenceChange, ProjectSort};
use sikemux_view::workspace::{
    AttachedFolder, AttachedRepo, Backdrop, LauncherInfo, PinnedChat, ProjectInfo, RecentModel,
    SpaceInfo, Workspace, WorkspaceAgent,
};
use sikemux_wire::protocol::{ChatAccount, ChatInfo, ChatLaunch, ChatState, SessionInfo};

use super::changed::Topic;
use super::connection::blocking;
use super::followed_spaces::Reaches;
use super::kept;
use super::model_providers::checks::Checks;
use super::wake::Wake;
use super::{Core, CoreError, CoreResult};
use crate::acp::pickers;
pub use place::{ListPlace, Settled, Snooze};

mod agents;
mod launchers;
mod merging;
mod migrate;
mod place;
mod policy;
mod projects;
mod recent;
#[cfg(test)]
mod tests;

use agents::*;
pub use agents::{
    close, close_agent, close_agents, close_gone, create_agent, new_agent, restore, retitle,
    update_agent, AgentPatchExt, CreateAgentParams,
};
pub use merging::{MergedFolder, ProjectsAdded, ProjectsBefore};
use projects::*;
pub use projects::{
    add_project, attach_project_folder, attach_project_repo, detach_project_folder,
    detach_project_repo, is_managed_host_mirror, is_managed_project, is_managed_project_in,
    move_project, project_of, project_repos, remove_project, set_defaults,
    set_primary_project_repo, set_spaces, sort_projects, update_project, AddProjectParamsExt,
};
pub(crate) use projects::{drop_project, is_managed_project_segment, managed_projects_root};

pub use launchers::*;
pub use policy::*;
pub use recent::*;

/// Bumped by a change to what [`Saved`] holds that an earlier file needs
/// carried over to.
const VERSION: u32 = 8;
const MAX_PROJECTS: usize = 512;
const MAX_PROJECT_REPOS: usize = 64;
const MAX_PROJECT_FOLDERS: usize = 64;
const MAX_SPACES: usize = 64;
const MAX_PINNED: usize = 256;
const MAX_LAUNCHERS: usize = 64;
const MAX_AGENTS: usize = 1024;
const MAX_TITLE_CHARS: usize = 200;
/// As long as a provider lists a session's name, so a prompt standing in for one reads back whole.
const STAND_IN_TITLE_CHARS: usize = 72;
const MAX_FIELD_CHARS: usize = 512;
/// Room for a worktree or a buddy, which are a handful of short fields.
const MAX_DETAIL_BYTES: usize = 4096;
/// A phone-sized JPEG is a few hundred kilobytes; this leaves room without letting one fill a frame.
const MAX_IMAGE_BYTES: usize = 3 * 1024 * 1024;
/// Every buddy pack has at least this many colours, so an agent's colour
/// number means the same slot whichever pack the person picks.
const BUDDY_COLOURS: usize = 8;
/// Colour numbers clients read as a buddy's own.
const MAX_BUDDY_COLOUR: u32 = 63;
/// How many of the newest saved chats devices can take up again.
const RECENT_LIMIT: usize = 30;
/// How many chats a device paged or searched to the core remembers to take up again.
const MAX_FOUND: usize = 200;
/// How many chats a device is sent a page of when it asks for none in particular.
const RECENT_PAGE: usize = 12;
/// Saved chats change with every turn, so many ending at once look once.
const RECENT_SETTLE: Duration = Duration::from_secs(2);

/// One agent the core offers, on one of the person's accounts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launcher {
    pub id: String,
    pub label: String,
    pub agent: AgentSpec,
    pub permission_mode: PermissionMode,
    /// Whether the agent is ready, signed out or cannot tell, as the core last checked.
    pub status: Option<AgentStatus>,
    /// The program the core last found for the agent.
    pub program: Option<PathBuf>,
}

impl Launcher {
    /// Why it cannot be started now, as the core last checked.
    pub fn refusal(&self) -> Option<String> {
        self.status.as_ref()?.refusal(&self.label)
    }
}

/// An agent as the core keeps it: what every client sees, and the accounts
/// its chat signs in as, which no device sees.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Kept {
    #[serde(flatten)]
    pub agent: WorkspaceAgent,
    pub account: Option<ChatAccount>,
    #[serde(default)]
    pub fallbacks: Vec<ChatAccount>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub accounts: BTreeMap<String, String>,
    /// The program a client started the chat with itself, rather than one of the launchers,
    /// which it wakes with again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<PathBuf>,
    /// It was put to sleep as the person stopped everything, so only the
    /// person opening or messaging it wakes it, never mail waiting for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
    /// It moved to another account, which its agent has yet to open the chat on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moved: bool,
    #[serde(default, skip_serializing_if = "ListPlace::is_empty")]
    pub place: ListPlace,
}

/// What survives a restart of the core.
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    projects: Vec<ProjectInfo>,
    #[serde(default)]
    spaces: Vec<SpaceInfo>,
    #[serde(default)]
    agents: Vec<Kept>,
    #[serde(default)]
    pinned: Vec<PinnedChat>,
    /// The person's agent accounts, absent until the app first says which they are.
    accounts: Option<Book>,
    /// The mode the person starts agents in, absent until they first choose.
    permission_mode: Option<PermissionMode>,
    /// The `configOptions` each launcher's last session offered, by launcher, so a chat that
    /// has not started yet offers the same models and efforts.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    launcher_options: BTreeMap<String, Value>,
    /// Epoch-ms timestamp of each `launcher_options` update so live catalogs beat stale ones.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    launcher_options_at: BTreeMap<String, u64>,
    /// The model and effort the person last picked for each kind of agent, which its new
    /// chats start on.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    model_picks: BTreeMap<String, ModelPick>,
    /// The models new chats of each kind of agent started on lately, newest first.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    recent_models: BTreeMap<String, Vec<RecentModel>>,
    /// The agents closed lately as they stood when they closed, newest first, so reopening one
    /// puts back what its session does not keep: its lead, checkout branch, mode and labels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    closed: Vec<WorkspaceAgent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    merged: Vec<MergedFolder>,
}

/// How the last ask of a launcher's agent for what it offers went.
#[derive(Clone, Debug)]
pub struct OfferRead {
    /// The agent's program and sign-in as they stood when it was asked, so a later look can
    /// tell whether either changed since.
    pub asked_of: String,
    /// Why it could not say, as a chat failure; None when it said.
    pub unread: Option<Value>,
}

/// How many closed agents' records the workspace keeps for reopening them.
const MOST_CLOSED: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelPick {
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl ModelPick {
    /// Marks the picked model and effort as current in a session's `configOptions`, where
    /// they are among its choices.
    fn mark(&self, options: &mut Value) {
        if let Some(model) = &self.model {
            pickers::pick(options, |row| row["id"] == "model", model);
        }
        pickers::fit_effort(options);
        if let Some(effort) = &self.effort {
            pickers::pick(options, sikemux_fold::pickers::is_effort, effort);
        }
    }
}

impl Saved {
    fn kept(&self, agent_id: &str) -> Option<&Kept> {
        self.agents.iter().find(|kept| kept.agent.id == agent_id)
    }

    fn kept_mut(&mut self, agent_id: &str) -> Option<&mut Kept> {
        self.agents
            .iter_mut()
            .find(|kept| kept.agent.id == agent_id)
    }

    fn project(&self, id: &str) -> Option<&ProjectInfo> {
        self.projects.iter().find(|project| project.id == id)
    }
}

/// A saved chat devices may take up again, with the launcher that does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recent {
    launcher: String,
    provider: String,
    session_id: String,
    title: String,
    project: PathBuf,
    /// The folder it ran in: the project, or a worktree of it.
    cwd: PathBuf,
    active_at: u64,
}

impl Published {
    /// The launchers of chat agents, then of those that run only in their own terminal.
    fn every_launcher(&self) -> impl Iterator<Item = &Launcher> {
        self.launchers.iter().chain(&self.terminals)
    }
}

#[derive(Default)]
pub struct Published {
    saved: Saved,
    launchers: Vec<Launcher>,
    /// The agents found that run only in their own terminal.
    terminals: Vec<Launcher>,
    recent: Vec<Recent>,
    /// Every saved chat in each project, by its id.
    saved_chats: HashMap<PathBuf, Vec<String>>,
    /// Older chats a device paged or searched to, newest looked up first, which it may take up
    /// again as it does a recent one.
    found: Vec<Recent>,
    /// The project each pinned chat's folder belongs to, when that folder is a worktree.
    pin_homes: HashMap<PathBuf, PathBuf>,
    texture: bool,
    image: Option<BackdropImage>,
}

/// A picture shown behind the panes, shrunk to suit a phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackdropImage {
    /// Changes whenever the picture does, so a device fetches it only then.
    pub id: String,
    pub data_url: String,
}

/// How an agent is launched, as the workspace keeps it.
#[derive(Clone, Debug)]
pub struct AgentRun {
    pub launcher: String,
    pub permission_mode: PermissionMode,
}

fn too_long(text: &str, chars: usize) -> bool {
    text.chars().count() > chars
}

/// `value` with `patch`'s fields set over its own, a null field cleared, and
/// any of `fixed` refused.
fn patched<T: Serialize + for<'de> Deserialize<'de>>(
    value: &T,
    patch: Map<String, Value>,
    fixed: &[&str],
) -> CoreResult<T> {
    let mut whole = serde_json::to_value(value)?;
    let Some(object) = whole.as_object_mut() else {
        return Err("only a record can be changed".into());
    };
    for (key, field) in patch {
        if fixed.contains(&key.as_str()) {
            return Err(format!("{key} cannot be changed").into());
        }
        if field.is_null() {
            object.remove(&key);
        } else {
            object.insert(key, field);
        }
    }
    serde_json::from_value(whole)
        .map_err(|error| CoreError::from(format!("the change does not fit: {error}")))
}

/// TTL for caching canonicalized paths so external disk renames do not stay stale forever.
const CANONICAL_PATH_TTL: Duration = Duration::from_secs(45);
/// TTL for caching failed `real_path` lookups (e.g. an uncreated managed-projects root).
const MISSING_PATH_CACHE_TTL: Duration = Duration::from_secs(5);

struct CanonicalEntry {
    path: PathBuf,
    expires_at: Instant,
}

#[derive(Default)]
struct CanonicalCache {
    generation: u64,
    entries: HashMap<PathBuf, CanonicalEntry>,
}

pub struct Workspaces {
    published: Mutex<Published>,
    /// Where [`Saved`] is kept; nowhere for a core without a data folder.
    file: kept::Kept,
    providers: Option<Providers>,
    /// Whether models on each provider call tools the way agents need.
    pub model_checks: Checks,
    /// Discovers local inference runners via `local-models.d` manifests and loopback probing.
    pub local_models: super::local_models::LocalModelWatcher,
    /// How far the person's project folders carry a space.
    pub reaches: Reaches,
    /// Written by what renames, merges or takes projects apart, for as long as that takes.
    pub moves: tokio::sync::RwLock<()>,
    /// The data folder, which holds the skills library.
    data_dir: Option<PathBuf>,
    /// Counts the looks over the agents, so one that took longer never replaces a newer one.
    asked: AtomicU64,
    /// The newest look whose result is in use.
    applied: AtomicU64,
    /// Why each agent the last look missed was missed, so the log says it once.
    missed: Mutex<BTreeMap<String, String>>,
    /// Tells the core the workspace, or the launchers it offers, changed.
    pub wake: Wake,
    /// The saved chats may have changed.
    recent_stale: Notify,
    /// The launchers whose agents are being asked what they offer.
    offers_asking: Mutex<HashSet<String>>,
    offers_read: Mutex<HashMap<String, OfferRead>>,
    /// Cached canonicalized paths for projects and repos, invalidated on project/repo mutations.
    canonical_paths: Mutex<CanonicalCache>,
}

fn prune_managed_host_mirrors(saved: &mut Saved) -> bool {
    let mut removed = HashSet::new();
    saved.projects.retain(|project| {
        if is_managed_host_mirror(&project.path) {
            removed.insert(project.id.clone());
            false
        } else {
            true
        }
    });
    if removed.is_empty() {
        return false;
    }
    saved
        .agents
        .retain(|kept| !removed.contains(&kept.agent.project));
    saved
        .closed
        .retain(|agent| !removed.contains(&agent.project));
    true
}

/// Summary of portable workspace fields reloaded into live RAM from a hydrated `workspace.json`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PortableWorkspaceReload {
    pub spaces_added: usize,
    pub projects_updated: usize,
    pub changed: bool,
}

impl Workspaces {
    /// Merges portable metadata from a newly hydrated `workspace.json` on disk into live RAM
    /// without overwriting host-local paths, running agents, launchers, or clobbering any
    /// newly hydrated portable fields on disk.
    pub fn reload_portable_from_disk(&self) -> PortableWorkspaceReload {
        let read: Value = self.file.load();
        if read.is_null() {
            return PortableWorkspaceReload::default();
        }
        let Ok(disk) = Saved::deserialize(&read) else {
            return PortableWorkspaceReload::default();
        };

        let mut summary = PortableWorkspaceReload::default();
        let mut published = self.published.locked();
        let saved = &mut published.saved;

        // 1. Merge spaces (add new ones and fill missing portable fields on existing ones).
        for remote_space in disk.spaces {
            if let Some(existing) = saved
                .spaces
                .iter_mut()
                .find(|space| space.id == remote_space.id)
            {
                if existing.icon.is_empty() && !remote_space.icon.is_empty() {
                    existing.icon = remote_space.icon;
                    summary.changed = true;
                }
                if existing.browser_profile.is_none() && remote_space.browser_profile.is_some() {
                    existing.browser_profile = remote_space.browser_profile;
                    summary.changed = true;
                }
                if existing.org_id.is_none() && remote_space.org_id.is_some() {
                    existing.org_id = remote_space.org_id;
                    summary.changed = true;
                }
                for overlap in remote_space.overlap_spaces {
                    if !existing.overlap_spaces.contains(&overlap) {
                        existing.overlap_spaces.push(overlap);
                        summary.changed = true;
                    }
                }
            } else if saved.spaces.len() < MAX_SPACES {
                saved.spaces.push(remote_space);
                summary.spaces_added += 1;
                summary.changed = true;
            }
        }

        // 2. Merge portable default permission mode, model picks, and recent models.
        if saved.permission_mode.is_none() && disk.permission_mode.is_some() {
            saved.permission_mode = disk.permission_mode;
            summary.changed = true;
        }
        for (kind, pick) in disk.model_picks {
            if let std::collections::btree_map::Entry::Vacant(e) = saved.model_picks.entry(kind) {
                e.insert(pick);
                summary.changed = true;
            }
        }
        for (kind, models) in disk.recent_models {
            let entry = saved.recent_models.entry(kind).or_default();
            for model in models {
                if !entry.contains(&model) {
                    entry.push(model);
                    summary.changed = true;
                }
            }
        }

        // 3. Merge portable project metadata while strictly preserving host-local paths,
        //    attached repos, and attached folders.
        for remote_proj in disk.projects {
            if let Some(lp) = saved.projects.iter_mut().find(|lp| {
                (lp.identity.is_some() && lp.identity == remote_proj.identity)
                    || (lp
                        .org_project
                        .as_ref()
                        .zip(remote_proj.org_project.as_ref()))
                    .is_some_and(|(a, b)| {
                        a.org_id == b.org_id && a.org_project_id == b.org_project_id
                    })
                    || (!lp.id.is_empty() && lp.id == remote_proj.id)
                    || (!lp.path.as_os_str().is_empty() && lp.path == remote_proj.path)
            }) {
                let mut touched = false;
                if lp.space.is_none() && remote_proj.space.is_some() {
                    lp.space = remote_proj.space;
                    touched = true;
                }
                if lp.space_parent.is_none() && remote_proj.space_parent.is_some() {
                    lp.space_parent = remote_proj.space_parent;
                    touched = true;
                }
                if !lp.space_followed && remote_proj.space_followed {
                    lp.space_followed = true;
                    touched = true;
                }
                if !lp.space_unassigned && remote_proj.space_unassigned {
                    lp.space_unassigned = true;
                    touched = true;
                }
                if !lp.pinned && remote_proj.pinned {
                    lp.pinned = true;
                    touched = true;
                }
                if !lp.worktree_default && remote_proj.worktree_default {
                    lp.worktree_default = true;
                    touched = true;
                }
                if lp.org_project.is_none() && remote_proj.org_project.is_some() {
                    lp.org_project = remote_proj.org_project;
                    touched = true;
                }
                if lp.org_match_hint.is_none() && remote_proj.org_match_hint.is_some() {
                    lp.org_match_hint = remote_proj.org_match_hint;
                    touched = true;
                }
                if lp.browser_profile.is_none() && remote_proj.browser_profile.is_some() {
                    lp.browser_profile = remote_proj.browser_profile;
                    touched = true;
                }
                for (host, choice) in remote_proj.code_hosts {
                    if let std::collections::btree_map::Entry::Vacant(e) = lp.code_hosts.entry(host)
                    {
                        e.insert(choice);
                        touched = true;
                    }
                }
                for separate in remote_proj.kept_separate {
                    if !lp.kept_separate.contains(&separate) {
                        lp.kept_separate.push(separate);
                        touched = true;
                    }
                }
                if touched {
                    summary.projects_updated += 1;
                    summary.changed = true;
                }
            } else if !remote_proj.path.as_os_str().is_empty()
                && !is_managed_host_mirror(&remote_proj.path)
                && saved.projects.len() < MAX_PROJECTS
                && !saved.projects.iter().any(|p| p.path == remote_proj.path)
            {
                saved.projects.push(remote_proj);
                summary.projects_updated += 1;
                summary.changed = true;
            }
        }

        if summary.changed {
            self.file.save_soon(&published.saved);
            drop(published);
            self.invalidate_canonical_paths();
            self.wake.now();
        }
        summary
    }

    /// The workspace kept in `data_dir`, taking over what the earlier app last saved, `app`,
    /// the first time.
    pub fn new(data_dir: Option<&Path>, app: Option<Value>) -> Self {
        Self::with_local_model_discovery(data_dir, app, true)
    }

    /// Same as [`Self::new`], with explicit control over whether local inference runner
    /// discovery (`local-models.d` manifests and loopback port probing) is enabled.
    pub fn with_local_model_discovery(
        data_dir: Option<&Path>,
        app: Option<Value>,
        discover_local_models: bool,
    ) -> Self {
        let file = kept::Kept::new(data_dir, "workspace.json");
        let read: Value = file.load();
        let mut saved = if read.is_null() {
            Saved::default()
        } else {
            Saved::deserialize(&read).unwrap_or_else(|error| {
                file.set_aside(&error.to_string());
                Saved::default()
            })
        };
        let upgraded = saved.version < VERSION;
        if saved.version < 1 {
            migrate::carry_over(&mut saved, &read, app);
        }
        if saved.version < 2 {
            migrate::dress_agents(&mut saved);
        }
        if saved.version < 3 {
            migrate::mark_terminals(&mut saved);
        }
        if saved.version < 4 {
            migrate::name_accounts(&mut saved, |agent| agent.accounts);
        }
        if saved.version < 5 {
            migrate::untitle_chiefs(&mut saved);
        }
        if saved.version < 6 {
            migrate::unsettle_by_core(&mut saved, &read);
        }
        if saved.version < 7 {
            migrate::name_accounts(&mut saved, |agent| agent.accounts_by_hand);
        }
        let pruned = prune_managed_host_mirrors(&mut saved);
        let reconciled = projects::reconcile_worktree_projects(&mut saved);
        let stripped = saved
            .accounts
            .as_mut()
            .is_some_and(Book::strip_custom_names);
        if saved.version < 8 {
            migrate::populate_project_repos(&mut saved);
        }
        saved.version = VERSION;
        let workspaces = Self {
            published: Mutex::new(Published {
                saved,
                ..Published::default()
            }),
            file,
            providers: data_dir.map(Providers::new),
            model_checks: Checks::new(data_dir),
            local_models: super::local_models::LocalModelWatcher::with_enabled(
                discover_local_models,
            ),
            reaches: Reaches::with_data_dir(data_dir),
            moves: tokio::sync::RwLock::default(),
            data_dir: data_dir.map(Path::to_path_buf),
            asked: AtomicU64::new(0),
            applied: AtomicU64::new(0),
            missed: Mutex::default(),
            wake: Wake::default(),
            recent_stale: Notify::new(),
            offers_asking: Mutex::default(),
            offers_read: Mutex::default(),
            canonical_paths: Mutex::default(),
        };
        if upgraded || pruned || reconciled || stripped {
            workspaces.file.save(&workspaces.published.locked().saved);
        }
        workspaces
    }

    /// Keeps projects from being renamed or merged while the guard lives. Refused at once when
    /// one already is.
    pub fn standing_still(&self) -> CoreResult<tokio::sync::RwLockReadGuard<'_, ()>> {
        (self.moves.try_read())
            .map_err(|_| "Projects are being merged or renamed. Try again in a moment.".into())
    }

    /// Whether a project with `id` exists on this host.
    pub fn has_project(&self, id: &str) -> bool {
        self.published.locked().saved.project(id).is_some()
    }

    /// Canonical path for `path`, cached across view builds until TTL expiry or path mutations.
    pub fn canonical_path(&self, path: &Path) -> PathBuf {
        let now = Instant::now();
        let generation = {
            let cache = self.canonical_paths.locked();
            if let Some(entry) = cache.entries.get(path) {
                if now < entry.expires_at {
                    return entry.path.clone();
                }
            }
            cache.generation
        };
        let entry = match sikemux_process::files::real_path(path) {
            Ok(real) => CanonicalEntry {
                path: real,
                expires_at: Instant::now() + CANONICAL_PATH_TTL,
            },
            Err(_) => CanonicalEntry {
                path: path.to_path_buf(),
                expires_at: Instant::now() + MISSING_PATH_CACHE_TTL,
            },
        };
        let resolved = entry.path.clone();
        let mut cache = self.canonical_paths.locked();
        if cache.generation == generation {
            if cache.entries.len() >= 4096 {
                cache.entries.clear();
            }
            cache.entries.insert(path.to_path_buf(), entry);
        }
        resolved
    }

    pub(super) fn invalidate_canonical_paths(&self) {
        {
            let mut cache = self.canonical_paths.locked();
            cache.generation = cache.generation.wrapping_add(1);
            cache.entries.clear();
        }
        self.reaches.invalidate();
    }

    /// Changes what is saved, keeps it, and tells the core when anything
    /// changed.
    fn change<T>(&self, change: impl FnOnce(&mut Saved) -> CoreResult<T>) -> CoreResult<T> {
        let mut published = self.published.locked();
        let changed = change(&mut published.saved)?;
        let saved = self.file.save_soon(&published.saved);
        drop(published);
        if saved {
            self.wake.now();
        }
        Ok(changed)
    }

    pub fn publish_backdrop(&self, texture: bool, image: Option<BackdropImage>) -> CoreResult<()> {
        if let Some(image) = &image {
            if image.data_url.len() > MAX_IMAGE_BYTES {
                return Err("the backdrop picture is larger than the core keeps".into());
            }
        }
        let mut published = self.published.locked();
        published.texture = texture;
        published.image = image;
        Ok(())
    }

    pub fn backdrop_image_id(&self) -> Option<String> {
        self.published
            .locked()
            .image
            .as_ref()
            .map(|image| image.id.clone())
    }

    pub fn backdrop_image(&self) -> Option<String> {
        self.published
            .locked()
            .image
            .as_ref()
            .map(|image| image.data_url.clone())
    }

    pub fn view(&self) -> Workspace {
        let published = self.published.locked();
        let saved = &published.saved;
        let offered = |id: &String| {
            published
                .launchers
                .iter()
                .any(|launcher| &launcher.id == id)
        };
        let launcher = |project: &ProjectInfo| {
            saved
                .agents
                .iter()
                .filter(|kept| kept.agent.project == project.id)
                .max_by_key(|kept| kept.agent.created_at)
                .map(|kept| launcher_of(&kept.agent))
                .filter(offered)
                .or_else(|| {
                    let kind = &published.launchers.first()?.agent.provider;
                    let ids = published
                        .launchers
                        .iter()
                        .map(|launcher| (launcher.id.as_str(), launcher.agent.provider.as_str()));
                    launcher_for(ids, saved.accounts.as_ref(), kind)
                })
        };
        Workspace {
            projects: saved
                .projects
                .iter()
                .map(|project| ProjectInfo {
                    launcher: launcher(project),
                    saved_chats: unheld_chats(&published, &project.path),
                    agents: (saved.agents.iter())
                        .filter(|kept| kept.agent.project == project.id && !kept.agent.asleep)
                        .count() as u32,
                    ..project.clone()
                })
                .collect(),
            elsewhere: Vec::new(),
            spaces: saved.spaces.clone(),
            agents: (saved.agents.iter())
                .map(|kept| {
                    let mut agent = kept.agent.clone();
                    agent.titled = agent.renamed || !untitled(saved, &agent);
                    agent
                })
                .collect(),
            pinned: saved.pinned.clone(),
            permission_mode: saved.permission_mode.unwrap_or(PermissionMode::Bypass),
            disabled_plugins: Default::default(),
            launchers: published
                .launchers
                .iter()
                .map(|launcher| launcher_info(saved, launcher))
                .collect(),
            terminal_launchers: published
                .terminals
                .iter()
                .map(|launcher| launcher_info(saved, launcher))
                .collect(),
            palette: BTreeMap::new(),
            backdrop: Backdrop {
                texture: published.texture,
                image: published.image.as_ref().map(|image| image.id.clone()),
                look: None,
            },
        }
    }
}

/// Runs whenever the workspace changes: agents in it keep their names while
/// nothing of them runs.
pub fn settle(core: &Arc<Core>) {
    settle_names(core);
    (core.workspace_above().settled)(core);
    core.changed(What::Agents);
}

impl super::part::Part for Workspaces {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        let mut tasks = vec![
            super::part::on_wake(core, |core| &core.workspaces().wake, settle),
            tokio::spawn(recents(core.clone())),
        ];
        if self.local_models.is_enabled() {
            tasks.push(tokio::spawn(super::local_models::LocalModelWatcher::run(
                core.clone(),
            )));
        }
        tasks
    }

    fn flush(&self) {
        self.file.flush();
    }
}
