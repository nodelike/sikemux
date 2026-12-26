//! Project board sharing with orgs, allowlist auto-connect, rename tracking, and sharing UI views.

mod actions;
mod autoconnect;
mod reconcile;
mod view;

#[cfg(test)]
use std::collections::HashSet;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_git::remote::{ChildRepo, ProjectIdentities};
use sikemux_process::sync::Locked;
use sikemux_view::changed::Topic;
use sikemux_view::device::AccountOrg;
use sikemux_view::teammates::SharedOrg;

use crate::accounts::protocol::ShareRegistry;
use crate::server::account::shares;
use crate::server::board;
use crate::server::board_state::BoardParts;
use crate::server::changed::{ChangedCore, What};
use crate::server::kept::Kept;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

pub(crate) use actions::{dismiss_suggestion, request_repo_approval, set_paused, share, unshare};
pub(crate) use reconcile::{heard, records_changed, renamed, takeover_moved};
pub(crate) use view::{sharing, team_sharing};

use autoconnect::auto_connect_inner;
use reconcile::{told, Held, Takeover};

#[cfg(test)]
use crate::accounts::protocol::{
    OrgRepoRule, OrgRepoRuleKind, OrgShareList, ShareMove, ShareRegistration, ShareRemoval,
};
#[cfg(test)]
use actions::removals;
#[cfg(test)]
use reconcile::{chain, plan, reconcile, takes_before_rename, Step};
#[cfg(test)]
use sikemux_view::teammates::RepoAllowStatus;
#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use view::DetectionContext;

pub(crate) fn key(identity: &str) -> String {
    hex::encode(Sha256::digest(identity.as_bytes()))
}

fn orgs(core: &Core) -> Vec<AccountOrg> {
    core.servers().all_orgs()
}

fn shown_orgs(core: &Core) -> Vec<AccountOrg> {
    core.servers().shown_orgs()
}

fn canonical_path(path: &Path) -> PathBuf {
    sikemux_process::files::real_path(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Resolves the `ServerContext` owning `folder` (via its shared org or org-bound workspace space).
/// If the folder belongs to an org, this NEVER falls back to Cloud or another server when that
/// org's server is disconnected or missing. Personal/solo folders route to the primary server.
pub(crate) fn server_for_project(
    core: &Core,
    folder: &Path,
) -> crate::server::CoreResult<std::sync::Arc<crate::server::registry::ServerContext>> {
    let canonical = canonical_path(folder);
    let resolved = core.workspaces().project_of(&canonical);
    let canonical_str = canonical.to_string_lossy();
    let raw_str = folder.to_string_lossy();
    let org_id = effective_shared_with(core, &resolved)
        .or_else(|| {
            (canonical_str.as_ref() != resolved)
                .then(|| effective_shared_with(core, &canonical_str))
                .flatten()
        })
        .or_else(|| {
            (raw_str.as_ref() != resolved && raw_str.as_ref() != canonical_str.as_ref())
                .then(|| effective_shared_with(core, &raw_str))
                .flatten()
        })
        .or_else(|| {
            core.workspaces()
                .space_of_path(&canonical)
                .and_then(|space| space.org_id)
                .filter(|org| !org.trim().is_empty())
        });
    match org_id {
        Some(org) => core
            .servers()
            .for_org_str(&org)
            .map(|(server, _)| server)
            .ok_or_else(|| {
                crate::server::CoreError::from("no connected server owns that organization")
            }),
        None => Ok(core.servers().primary()),
    }
}

pub(crate) fn org_name(core: &Core, org: &str) -> Option<String> {
    shown_orgs(core)
        .into_iter()
        .find(|known| known.id == org)
        .map(|known| known.name)
}

fn shown_org(core: &Core, org: String) -> SharedOrg {
    match shown_orgs(core).into_iter().find(|known| known.id == org) {
        Some(known) => SharedOrg {
            org,
            name: known.name,
            logo: known.logo,
            paused: false,
        },
        None => SharedOrg {
            org,
            name: String::new(),
            logo: None,
            paused: false,
        },
    }
}

pub(crate) fn hidden(core: &Core, org: &str) -> bool {
    orgs(core)
        .iter()
        .any(|known| known.id == org && known.hidden)
}

pub(crate) fn org_of_route(core: &Core, route: &str) -> Option<AccountOrg> {
    (orgs(core).into_iter()).find(|org| crate::launch::providers::route_of_org(route, &org.id))
}

pub(crate) fn active(core: &Core, org: &str) -> bool {
    orgs(core)
        .iter()
        .any(|known| known.id == org && known.active)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShareTarget {
    pub(crate) key: String,
    pub(crate) identity: String,
    pub(crate) child: Option<ChildRepo>,
}

#[derive(Default)]
struct IdentitiesCache {
    entries: HashMap<PathBuf, ProjectIdentities>,
    #[cfg(test)]
    pinned: HashSet<PathBuf>,
}

fn apply_identities(
    core: &Core,
    discovered: &[(PathBuf, Option<ProjectIdentities>)],
    #[cfg_attr(not(test), allow(unused_variables))] pin: bool,
) -> (Vec<(String, String)>, bool) {
    let mut cache = core.peer().shares.identities.locked();
    let mut child_renamed = Vec::new();
    let mut changed = false;
    for (path, found) in discovered {
        #[cfg(test)]
        if !pin && cache.pinned.contains(path) {
            continue;
        }
        #[cfg(test)]
        if pin {
            cache.pinned.insert(path.clone());
        }
        let prev = cache.entries.get(path).cloned();
        if prev != *found {
            changed = true;
            if let (
                Some(ProjectIdentities::Children(old_children)),
                Some(ProjectIdentities::Children(new_children)),
            ) = (&prev, found)
            {
                for old in old_children {
                    if let Some(new) = new_children.iter().find(|c| c.rel_path == old.rel_path) {
                        if old.identity != new.identity {
                            child_renamed.push((old.identity.clone(), new.identity.clone()));
                        }
                    }
                }
            }
            match found {
                Some(identities) => {
                    cache.entries.insert(path.clone(), identities.clone());
                }
                None => {
                    cache.entries.remove(path);
                }
            }
        }
    }
    (child_renamed, changed)
}

pub(crate) fn set_discovered_identities(
    core: &Core,
    discovered: &[(PathBuf, Option<ProjectIdentities>)],
) -> (Vec<(String, String)>, bool) {
    apply_identities(core, discovered, false)
}

/// Pins synthetic test identities so async `git.follow_projects` discovery does not wipe them.
#[cfg(test)]
pub(crate) fn set_identities(
    core: &Core,
    discovered: &[(PathBuf, Option<ProjectIdentities>)],
) -> (Vec<(String, String)>, bool) {
    apply_identities(core, discovered, true)
}

pub(crate) fn project_removed(core: &Core, project: &str) {
    let mut cache = core.peer().shares.identities.locked();
    let path = Path::new(project);
    cache.entries.remove(path);
    #[cfg(test)]
    cache.pinned.remove(path);
}

pub(crate) fn project_renamed(core: &Core, old_root: &Path, new_root: &Path) {
    let mut cache = core.peer().shares.identities.locked();
    if let Some(identities) = cache.entries.remove(old_root) {
        cache.entries.insert(new_root.to_path_buf(), identities);
    }
    #[cfg(test)]
    if cache.pinned.remove(old_root) {
        cache.pinned.insert(new_root.to_path_buf());
    }
}

pub(crate) fn schedule_auto_connect(core: &Core) {
    if !core
        .servers()
        .list()
        .iter()
        .any(|server| server.remote.core_id().is_some())
    {
        return;
    }
    let Some(core) = core.arc() else {
        return;
    };
    tokio::spawn(async move {
        let _running = core.peer().shares.running.lock().await;
        let Some(registry) = shares::read(&core).await else {
            return;
        };
        if auto_connect_inner(&core, &registry).await {
            super::peer::changed(&core);
            told(&core);
            core.changed(What::Read(Topic::Boards));
        }
    });
}

pub(crate) fn identities_changed(core: &Core) {
    let Some(core) = core.arc() else {
        return;
    };
    super::peer::changed(&core);
    told(&core);
    core.changed(What::Read(Topic::Boards));
    schedule_auto_connect(&core);
}

pub(crate) fn project_identities(core: &Core, path: &Path) -> Option<ProjectIdentities> {
    {
        let cache = core.peer().shares.identities.locked();
        if let Some(found) = cache.entries.get(path).cloned() {
            return Some(found);
        }
        #[cfg(test)]
        if cache.pinned.contains(path) {
            return None;
        }
    }
    if let Some(known) = (core.workspaces().projects().into_iter())
        .find(|known| known.path == path)
        .and_then(|known| known.identity)
        .filter(|id| !sikemux_view::workspace::is_workspace_identity(id))
    {
        return Some(ProjectIdentities::Single(known));
    }
    let found = crate::git::remote::project_identities(&path.to_string_lossy());
    if let Some(identities) = &found {
        let mut cache = core.peer().shares.identities.locked();
        #[cfg(test)]
        if cache.pinned.contains(path) {
            return cache.entries.get(path).cloned();
        }
        cache.entries.insert(path.to_path_buf(), identities.clone());
    }
    found
}

pub(crate) fn org_space_key(org: &str) -> String {
    key(&format!("org-space:{org}"))
}

/// Active org bound to a folderless org space (`space-org-<id>` home project).
/// Regular local git repos inside an org space still require explicit share opt-in (Decision #94).
pub(crate) fn space_org_of_folder(core: &Core, folder: &str) -> Option<String> {
    let folder_path = canonical_path(Path::new(folder));
    let known = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|project| canonical_path(&project.path) == folder_path)?;
    if !known.space_home {
        return None;
    }
    let space_id = known.space?;
    let org = core
        .workspaces()
        .spaces()
        .into_iter()
        .find(|space| space.id == space_id)?
        .org_id?;
    active(core, &org).then_some(org)
}

/// Share target for a folderless org-space home or a non-git workspace (`ws:<uuid>`).
pub(crate) fn non_git_share_target(
    core: &Core,
    path: &Path,
    org_hint: Option<&str>,
) -> Option<ShareTarget> {
    if project_identities(core, path).is_some() {
        return None;
    }
    let canonical = canonical_path(path);
    let known = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|project| canonical_path(&project.path) == canonical)?;
    if known.space_home {
        let folder = path.to_string_lossy();
        let org = org_hint
            .map(str::to_owned)
            .or_else(|| space_org_of_folder(core, &folder))
            .or_else(|| shared_with(core, &folder))?;
        let identity = format!("org-space:{org}");
        return Some(ShareTarget {
            key: org_space_key(&org),
            identity,
            child: None,
        });
    }
    let ws_id = known
        .identity
        .filter(|id| sikemux_view::workspace::is_workspace_identity(id))?;
    Some(ShareTarget {
        key: key(&ws_id),
        identity: ws_id,
        child: None,
    })
}

pub(crate) fn org_project_of_folder(
    core: &Core,
    path: &Path,
) -> Option<sikemux_view::org_catalog::OrgProjectLink> {
    let canonical = canonical_path(path);
    core.workspaces()
        .projects()
        .into_iter()
        .find(|project| project.path == path || canonical_path(&project.path) == canonical)
        .and_then(|project| project.org_project)
}

pub(crate) fn opted_in_identities(core: &Core, path: &Path) -> Vec<ShareTarget> {
    if let Some(link) = org_project_of_folder(core, path) {
        if !link.is_active() {
            return Vec::new();
        }
        let identity =
            sikemux_view::workspace::org_project_identity(&link.org_id, &link.org_project_id);
        return vec![ShareTarget {
            key: key(&identity),
            identity,
            child: None,
        }];
    }
    let Some(identities) = project_identities(core, path) else {
        let folder = path.to_string_lossy();
        let Some(org) = shared_with(core, &folder) else {
            return Vec::new();
        };
        return non_git_share_target(core, path, Some(&org))
            .into_iter()
            .collect();
    };
    match identities {
        ProjectIdentities::Single(identity) => vec![ShareTarget {
            key: key(&identity),
            identity,
            child: None,
        }],
        ProjectIdentities::Children(children) => {
            let folder = path.to_string_lossy();
            let selected = board::shared_children(core, &folder);
            children
                .into_iter()
                .filter(|child| {
                    selected
                        .as_ref()
                        .is_none_or(|list| list.iter().any(|rel| rel == &child.rel_path))
                })
                .map(|child| ShareTarget {
                    key: key(&child.identity),
                    identity: child.identity.clone(),
                    child: Some(child),
                })
                .collect()
        }
    }
}

pub(crate) fn share_keys(core: &Core, path: &Path) -> Vec<String> {
    opted_in_identities(core, path)
        .into_iter()
        .map(|target| target.key)
        .collect()
}

pub(crate) fn match_share_key(core: &Core, path: &Path, project_key: &str) -> Option<ShareTarget> {
    opted_in_identities(core, path)
        .into_iter()
        .find(|target| target.key == project_key)
}

fn project_folder(core: &Core, project: &str) -> Option<String> {
    let folder = core.workspaces().project_of(std::path::Path::new(project));
    (core.workspaces().projects().into_iter())
        .find(|known| {
            known.path.as_os_str() == folder.as_str() || known.identity.as_deref() == Some(project)
        })
        .map(|known| known.path.to_string_lossy().into_owned())
}

pub(crate) fn shared_with(core: &Core, folder: &str) -> Option<String> {
    let state = core.boards().state.locked();
    state.of(folder)?.settings.shared_with.clone()
}

/// Snapshot of cached share identities without touching disk or running git.
pub(crate) fn cached_identities_snapshot(core: &Core) -> HashMap<PathBuf, ProjectIdentities> {
    core.peer().shares.identities.locked().entries.clone()
}

/// Cached identities without touching disk, safe on hot UI snapshot paths.
fn cached_identities(core: &Core, path: &Path) -> Option<ProjectIdentities> {
    if let Some(found) = core
        .peer()
        .shares
        .identities
        .locked()
        .entries
        .get(path)
        .cloned()
    {
        return Some(found);
    }
    (core.workspaces().projects().into_iter())
        .find(|known| known.path == path)
        .and_then(|known| known.identity)
        .filter(|id| !sikemux_view::workspace::is_workspace_identity(id))
        .map(ProjectIdentities::Single)
}

fn shared_via_polyrepo_parent(core: &Core, folder: &str) -> Option<(String, String, String)> {
    let raw_path = Path::new(folder);
    let folder_path = canonical_path(raw_path);
    let child_key =
        match cached_identities(core, &folder_path).or_else(|| cached_identities(core, raw_path)) {
            Some(ProjectIdentities::Single(identity)) => Some(key(&identity)),
            Some(ProjectIdentities::Children(_)) => return None,
            None => None,
        };
    for other in core.workspaces().projects() {
        let other_canonical = canonical_path(&other.path);
        if other_canonical == folder_path || core.hosts().copies.home_of(core, &other).is_some() {
            continue;
        }
        let other_folder = other.path.to_string_lossy();
        let Some(parent_org) = shared_with(core, &other_folder) else {
            continue;
        };
        let Some(ProjectIdentities::Children(children)) = cached_identities(core, &other.path)
        else {
            continue;
        };
        let selected = board::shared_children(core, &other_folder);
        for child in children {
            let opted_in = selected
                .as_ref()
                .is_none_or(|list| list.iter().any(|rel| rel == &child.rel_path));
            if !opted_in {
                continue;
            }
            let path_matches = canonical_path(&other.path.join(&child.rel_path)) == folder_path;
            let key_matches = child_key
                .as_deref()
                .is_some_and(|k| k == key(&child.identity));
            if path_matches || key_matches {
                return Some((other_folder.into_owned(), parent_org, child.rel_path));
            }
        }
    }
    None
}

fn effective_shared_with(core: &Core, folder: &str) -> Option<String> {
    if let Some(link) = org_project_of_folder(core, Path::new(folder)) {
        return link.is_active().then_some(link.org_id);
    }
    shared_with(core, folder)
        .or_else(|| shared_via_polyrepo_parent(core, folder).map(|(_, org, _)| org))
}

pub(crate) fn paused(core: &Core, folder: &str) -> bool {
    if shared_with(core, folder).is_some() {
        board::share_paused(core, folder)
    } else if let Some((parent_folder, _, _)) = shared_via_polyrepo_parent(core, folder) {
        board::share_paused(core, &parent_folder)
    } else {
        false
    }
}

pub(crate) fn project_org(core: &Core, path: &Path) -> Option<String> {
    let folder = core.workspaces().project_of(path);
    if let Some(link) = org_project_of_folder(core, Path::new(&folder)) {
        return (link.is_active() && active(core, &link.org_id)).then_some(link.org_id);
    }
    if let Some(org) = effective_shared_with(core, &folder).filter(|org| active(core, org)) {
        if !opted_in_identities(core, Path::new(&folder)).is_empty() {
            return Some(org);
        }
    }
    space_org_of_folder(core, &folder)
}

fn has_org_id(org_id: Option<&str>) -> bool {
    org_id.is_some_and(|id| !id.trim().is_empty())
}

fn folder_is_org_project(core: &Core, path: &Path) -> bool {
    if let Some(link) = org_project_of_folder(core, path) {
        return link.is_active();
    }
    if core
        .workspaces()
        .space_of_path(path)
        .is_some_and(|space| has_org_id(space.org_id.as_deref()))
    {
        return true;
    }
    let folder = core.workspaces().project_of(path);
    effective_shared_with(core, &folder).is_some()
        || super::peer::connected_org(core, &folder).is_some()
}

/// Whether `agent_id` working in `cwd` belongs to an org space or an org-shared/connected project.
pub(crate) fn is_org_project(core: &Core, agent_id: &str, cwd: &Path) -> bool {
    if !agent_id.is_empty() {
        if core.workspaces().spaces().iter().any(|space| {
            space.chief.as_deref() == Some(agent_id) && has_org_id(space.org_id.as_deref())
        }) {
            return true;
        }
        if let Some(agent) = core.workspaces().agent(agent_id) {
            if let Some(project) = (core.workspaces().projects().into_iter())
                .find(|project| project.id == agent.project)
            {
                if project.space.as_deref().is_some_and(|space_id| {
                    core.workspaces()
                        .space_info(space_id)
                        .is_some_and(|space| has_org_id(space.org_id.as_deref()))
                }) {
                    return true;
                }
                if project.path != cwd && folder_is_org_project(core, &project.path) {
                    return true;
                }
            }
        }
    }
    folder_is_org_project(core, cwd)
}

/// Whether inline reaction GIFs (`[gif: ...]`) are enabled for `agent_id` in `cwd`.
pub(crate) fn gifs_enabled(core: &Core, agent_id: &str, cwd: &Path) -> bool {
    match core.preferences().get().reaction_gifs {
        sikemux_view::prefs::ReactionGifs::Always => true,
        sikemux_view::prefs::ReactionGifs::Off => false,
        sikemux_view::prefs::ReactionGifs::PersonalOnly => !is_org_project(core, agent_id, cwd),
    }
}

pub(crate) fn shared_org(core: &Core, folder: &str) -> Option<SharedOrg> {
    let org = effective_shared_with(core, folder).filter(|org| !hidden(core, org))?;
    Some(SharedOrg {
        paused: paused(core, folder),
        ..shown_org(core, org)
    })
}

pub(crate) fn effective_shared_org(core: &Core, folder: &str) -> Option<SharedOrg> {
    if let Some(org) = shared_org(core, folder) {
        return Some(org);
    }
    let keys = share_keys(core, Path::new(folder));
    if !keys.is_empty() {
        for known in core.workspaces().projects() {
            let known_folder = known.path.to_string_lossy();
            let Some(org) = shared_org(core, &known_folder) else {
                continue;
            };
            let known_keys = share_keys(core, &known.path);
            if keys.iter().any(|k| known_keys.contains(k)) {
                return Some(org);
            }
        }
    }
    space_org_of_folder(core, folder)
        .filter(|org| !hidden(core, org))
        .map(|org| SharedOrg {
            paused: false,
            ..shown_org(core, org)
        })
}

type Waiting = (ShareRegistry, Option<Takeover>);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutoConnectState {
    #[serde(default)]
    opt_out: BTreeSet<(String, String)>,
}

pub(crate) struct Reconciling {
    running: tokio::sync::Mutex<()>,
    renames: Mutex<Vec<(String, String)>>,
    renames_kept: Kept,
    held_elsewhere: Mutex<HashMap<(String, String), Waiting>>,
    asking_again: AtomicBool,
    held: Mutex<Vec<Held>>,
    identities: Mutex<IdentitiesCache>,
    dismissed: Mutex<BTreeSet<(String, String)>>,
    dismissed_kept: Kept,
    autoconnect: Mutex<AutoConnectState>,
    autoconnect_kept: Kept,
}

impl Reconciling {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let renames_kept = Kept::new(data_dir, "share-renames.json");
        let dismissed_kept = Kept::new(data_dir, "share-dismissed.json");
        let autoconnect_kept = Kept::new(data_dir, "share-autoconnect.json");
        Self {
            running: tokio::sync::Mutex::default(),
            renames: Mutex::new(renames_kept.load()),
            renames_kept,
            held_elsewhere: Mutex::default(),
            asking_again: AtomicBool::new(false),
            held: Mutex::default(),
            identities: Mutex::default(),
            dismissed: Mutex::new(dismissed_kept.load()),
            dismissed_kept,
            autoconnect: Mutex::new(autoconnect_kept.load()),
            autoconnect_kept,
        }
    }

    fn change_renames(&self, change: impl FnOnce(&mut Vec<(String, String)>)) {
        let mut renames = self.renames.locked();
        change(&mut renames);
        self.renames_kept.save(&*renames);
    }

    fn dismiss(&self, org: String, project_key: String) {
        let mut dismissed = self.dismissed.locked();
        if dismissed.insert((org, project_key)) {
            self.dismissed_kept.save(&*dismissed);
        }
    }

    fn dismissed_snapshot(&self) -> BTreeSet<(String, String)> {
        self.dismissed.locked().clone()
    }

    fn opt_out_snapshot(&self) -> BTreeSet<(String, String)> {
        self.autoconnect.locked().opt_out.clone()
    }

    fn opt_out_auto_connect(&self, org: &str, keys: &[String]) {
        if keys.is_empty() {
            return;
        }
        let mut state = self.autoconnect.locked();
        let mut changed = false;
        for key in keys {
            changed |= state.opt_out.insert((org.to_owned(), key.clone()));
        }
        if changed {
            self.autoconnect_kept.save(&*state);
        }
    }

    fn clear_opt_out_and_dismissed(&self, org: &str, keys: &[String]) {
        if keys.is_empty() {
            return;
        }
        {
            let mut state = self.autoconnect.locked();
            let mut changed = false;
            for key in keys {
                changed |= state.opt_out.remove(&(org.to_owned(), key.clone()));
            }
            if changed {
                self.autoconnect_kept.save(&*state);
            }
        }
        {
            let mut dismissed = self.dismissed.locked();
            let mut changed = false;
            for key in keys {
                changed |= dismissed.remove(&(org.to_owned(), key.clone()));
            }
            if changed {
                self.dismissed_kept.save(&*dismissed);
            }
        }
    }
}

#[cfg(test)]
#[path = "shares_tests.rs"]
mod tests;
