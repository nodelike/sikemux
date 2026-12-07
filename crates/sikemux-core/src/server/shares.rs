//! A project's board shared with one org the account is in. The project's home keeps the share in
//! the board's settings and tells the account server it is the host to dial for it. A share starts
//! only at the person's Share tap. Nothing is shared, registered or served for an org whose Team
//! plan is unpaid; the share stays in place.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_git::remote::{identity_git_org, identity_git_repo, ChildRepo, ProjectIdentities};
use sikemux_process::sync::Locked;
use sikemux_view::changed::Topic;
use sikemux_view::device::AccountOrg;
use sikemux_view::teammates::{
    AutoConnectPrefix, ConnectOrgReposResult, OrgChoice, OrgOnboardingOffer, ProjectOrgAccess,
    ProjectSharing, RepoAllowStatus, ShareSuggestion, SharedChildRepo, SharedOrg, SharedWith,
    SuggestionReason, TeamOrg, TeamProject, TeamSharing, Teammate,
};

use crate::accounts::protocol::{
    OrgRepoRule, OrgRepoRuleKind, OrgShareList, ShareMove, ShareRegistration, ShareRegistry,
    ShareRemoval, ShareRename,
};
use crate::server::account::shares::{self, Renamed};
use crate::server::board;
use crate::server::board_state::BoardParts;
use crate::server::changed::{ChangedCore, What};
use crate::server::kept::Kept;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

/// What the account server knows a project by: never its remote's address.
pub(crate) fn key(identity: &str) -> String {
    hex::encode(Sha256::digest(identity.as_bytes()))
}

fn orgs(core: &Core) -> Vec<AccountOrg> {
    sikemux_corekit::accounts::orgs(core.account().shown().as_ref()).to_vec()
}

fn shown_orgs(core: &Core) -> Vec<AccountOrg> {
    sikemux_corekit::accounts::shown_orgs(core.account().shown().as_ref())
        .cloned()
        .collect()
}

/// The name of org `org` the account is in, while this host shows it.
pub(crate) fn org_name(core: &Core, org: &str) -> Option<String> {
    shown_orgs(core)
        .into_iter()
        .find(|known| known.id == org)
        .map(|known| known.name)
}

/// Org `org` as a project's row shows it: its name and logo while this host shows it.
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

/// The org whose key `route` names, among those the account is in.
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

/// Updates cached discovered identities for open projects, returning any renamed child
/// repository identities and whether any discovered project identity changed.
pub(crate) fn set_identities(
    core: &Core,
    discovered: &[(PathBuf, Option<ProjectIdentities>)],
) -> (Vec<(String, String)>, bool) {
    let mut cache = core.peer().shares.identities.locked();
    let mut child_renamed = Vec::new();
    let mut changed = false;
    for (path, found) in discovered {
        let prev = cache.get(path).cloned();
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
                    cache.insert(path.clone(), identities.clone());
                }
                None => {
                    cache.remove(path);
                }
            }
        }
    }
    (child_renamed, changed)
}

pub(crate) fn identities_changed(core: &Core) {
    let Some(core) = core.arc() else {
        return;
    };
    super::peer::changed(&core);
    told(&core);
    core.changed(What::Read(Topic::Boards));
    if core.peer().shares.has_auto_connect_prefixes() {
        let core = core.clone();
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
}

/// Discovered single or child git repository identities for `path`.
pub(crate) fn project_identities(core: &Core, path: &Path) -> Option<ProjectIdentities> {
    if let Some(found) = core.peer().shares.identities.locked().get(path).cloned() {
        return Some(found);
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
        core.peer()
            .shares
            .identities
            .locked()
            .insert(path.to_path_buf(), identities.clone());
    }
    found
}

/// Share targets opted into for `path`: the single repository identity, or the checked child
/// repositories of a polyrepo folder (defaulting to all discovered child repositories).
pub(crate) fn opted_in_identities(core: &Core, path: &Path) -> Vec<ShareTarget> {
    let Some(identities) = project_identities(core, path) else {
        return Vec::new();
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

/// The folder of the open project named by its folder or by its repository identity.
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

/// Cached identities without touching the filesystem, safe for hot paths such as `DeviceView`.
fn cached_identities(core: &Core, path: &Path) -> Option<ProjectIdentities> {
    if let Some(found) = core.peer().shares.identities.locked().get(path).cloned() {
        return Some(found);
    }
    (core.workspaces().projects().into_iter())
        .find(|known| known.path == path)
        .and_then(|known| known.identity)
        .filter(|id| !sikemux_view::workspace::is_workspace_identity(id))
        .map(ProjectIdentities::Single)
}

/// If `folder` is a directly-opened single repository whose identity or path is opted into
/// sharing via an open polyrepo parent project on this host, returns `(parent_folder, org_id, child_rel)`.
fn shared_via_polyrepo_parent(core: &Core, folder: &str) -> Option<(String, String, String)> {
    let folder_path = Path::new(folder);
    let child_key = match cached_identities(core, folder_path) {
        Some(ProjectIdentities::Single(identity)) => Some(key(&identity)),
        Some(ProjectIdentities::Children(_)) => return None,
        None => None,
    };
    for other in core.workspaces().projects() {
        if other.path == folder_path || core.hosts().copies.home_of(core, &other).is_some() {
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
            let path_matches = other.path.join(&child.rel_path) == folder_path;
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
    let org = effective_shared_with(core, &folder).filter(|org| active(core, org))?;
    (!opted_in_identities(core, Path::new(&folder)).is_empty()).then_some(org)
}

/// The org the project's board is shared with, as both the rail and the Share control show it.
pub(crate) fn shared_org(core: &Core, folder: &str) -> Option<SharedOrg> {
    let org = effective_shared_with(core, folder).filter(|org| !hidden(core, org))?;
    Some(SharedOrg {
        paused: paused(core, folder),
        ..shown_org(core, org)
    })
}

/// The org `folder` is shared with directly, or through an open parent polyrepo sharing one of its
/// repository keys.
pub(crate) fn effective_shared_org(core: &Core, folder: &str) -> Option<SharedOrg> {
    if let Some(org) = shared_org(core, folder) {
        return Some(org);
    }
    let keys = share_keys(core, Path::new(folder));
    if keys.is_empty() {
        return None;
    }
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
    None
}

/// The registry and this host's standing when a rename was found held elsewhere.
type Waiting = (ShareRegistry, Option<Takeover>);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutoConnectState {
    #[serde(default)]
    prefixes: BTreeSet<AutoConnectPrefix>,
    #[serde(default)]
    opt_out: BTreeSet<(String, String)>,
}

/// One reconcile at a time, the renames still to move, and the shares it last acted on.
pub(crate) struct Reconciling {
    running: tokio::sync::Mutex<()>,
    /// What renamed projects were known by before and are known by now, kept across restarts so
    /// a rename never ends a share.
    renames: Mutex<Vec<(String, String)>>,
    renames_kept: Kept,
    /// Renames another of the person's hosts holds the share of, with the registry and this
    /// host's standing as they were then: asked again only once either changes. A project gone
    /// from the workspace has no standing, and waits for the registry alone.
    held_elsewhere: Mutex<HashMap<(String, String), Waiting>>,
    asking_again: AtomicBool,
    held: Mutex<Vec<Held>>,
    identities: Mutex<HashMap<PathBuf, ProjectIdentities>>,
    /// Dismissed local share suggestions, keyed by `(org_id, project_key)`, kept across restarts.
    dismissed: Mutex<BTreeSet<(String, String)>>,
    dismissed_kept: Kept,
    /// Explicitly approved per-host `(org_id, git_host, git_owner)` auto-connect prefixes and
    /// per-repo opt-outs for repos the person disconnected, kept across restarts.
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

    fn dismiss_many(&self, org: &str, keys: impl IntoIterator<Item = String>) {
        let mut dismissed = self.dismissed.locked();
        let mut changed = false;
        for project_key in keys {
            changed |= dismissed.insert((org.to_owned(), project_key));
        }
        if changed {
            self.dismissed_kept.save(&*dismissed);
        }
    }

    fn dismissed_snapshot(&self) -> BTreeSet<(String, String)> {
        self.dismissed.locked().clone()
    }

    fn has_auto_connect_prefixes(&self) -> bool {
        !self.autoconnect.locked().prefixes.is_empty()
    }

    fn auto_connect_snapshot(&self) -> AutoConnectState {
        self.autoconnect.locked().clone()
    }

    fn add_auto_connect_prefixes(&self, prefixes: impl IntoIterator<Item = AutoConnectPrefix>) {
        let mut state = self.autoconnect.locked();
        let mut changed = false;
        for prefix in prefixes {
            changed |= state.prefixes.insert(prefix);
        }
        if changed {
            self.autoconnect_kept.save(&*state);
        }
    }

    fn set_auto_connect_prefix(&self, prefix: AutoConnectPrefix, enabled: bool) {
        let mut state = self.autoconnect.locked();
        let changed = if enabled {
            state.prefixes.insert(prefix)
        } else {
            state.prefixes.remove(&prefix)
        };
        if changed {
            self.autoconnect_kept.save(&*state);
        }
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

/// A project this host keeps the record of: its key, the org its board is shared with, and
/// whether its chief is here.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Held {
    project: String,
    org: Option<String>,
    chief_here: bool,
}

fn held(core: &Core) -> Vec<Held> {
    let mut by_key: HashMap<String, Held> = HashMap::new();
    for known in core.workspaces().projects() {
        if core.hosts().copies.home_of(core, &known).is_some() {
            continue;
        }
        let folder = known.path.to_string_lossy().into_owned();
        let org = shared_with(core, &folder);
        let chief_here = known.chief.is_some();
        for target in opted_in_identities(core, &known.path) {
            by_key
                .entry(target.key.clone())
                .and_modify(|existing| {
                    if existing.org.is_none() && org.is_some() {
                        existing.org = org.clone();
                    }
                    existing.chief_here |= chief_here;
                })
                .or_insert_with(|| Held {
                    project: target.key,
                    org: org.clone(),
                    chief_here,
                });
        }
    }
    let mut out: Vec<Held> = by_key.into_values().collect();
    out.sort_by(|a, b| a.project.cmp(&b.project));
    out
}

/// Checks whether any other open project on this host already shares one of `candidate_keys`
/// with a different org, guarding the server's one-share-per-person-per-project invariant.
fn local_conflict(
    core: &Core,
    folder: &str,
    org: &str,
    candidate_keys: &[String],
) -> Option<(String, String)> {
    let folder_path = Path::new(folder);
    for other in core.workspaces().projects() {
        if other.path == folder_path {
            continue;
        }
        let other_folder = other.path.to_string_lossy();
        let Some(other_org) = shared_with(core, &other_folder) else {
            continue;
        };
        if other_org == org {
            continue;
        }
        let other_keys = share_keys(core, &other.path);
        if candidate_keys.iter().any(|k| other_keys.contains(k)) {
            let label = org_name(core, &other_org).unwrap_or(other_org);
            let name = other
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&other_folder)
                .to_owned();
            return Some((label, name));
        }
    }
    None
}

fn keys_held_by_others(core: &Core, exclude_folder: &str) -> HashSet<String> {
    let exclude = Path::new(exclude_folder);
    let mut held = HashSet::new();
    for other in core.workspaces().projects() {
        if other.path == exclude {
            continue;
        }
        let other_folder = other.path.to_string_lossy();
        if shared_with(core, &other_folder).is_none() {
            continue;
        }
        held.extend(share_keys(core, &other.path));
    }
    held
}

/// Whether this host acts for a registration `other` made: it holds the project's chief, or
/// `other` is no longer one of the person's linked hosts. While no host holds the chief, a linked
/// host's registration is left to that host.
fn takes_over(chief_here: bool, other: &str, linked: &[String]) -> bool {
    chief_here || !linked.iter().any(|link| link == other)
}

/// The keys of renamed projects whose shares have yet to move: what each was known by, and is
/// known by now.
fn renaming(core: &Core) -> Vec<(String, String)> {
    (core.peer().shares.renames.locked().iter())
        .map(|(old, new)| (key(old), key(new)))
        .collect()
}

fn linked(core: &Core) -> Vec<String> {
    (core.remote().links().into_iter())
        .map(|link| link.id)
        .collect()
}

/// What decides whether this host takes a renamed project's registration before renaming it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Takeover {
    /// This host keeps the board, judged as if the project still had its old name, so a copy
    /// that saw the rename before its home never counts itself the home.
    home: bool,
    chief_here: bool,
    linked: Vec<String>,
}

fn takeover(core: &Core, old: &str, new: &str, linked: &[String]) -> Option<Takeover> {
    let project = (core.workspaces().projects().into_iter())
        .find(|known| known.identity.as_deref() == Some(new))?;
    Some(Takeover {
        home: (core.hosts().copies)
            .home_by(core, &project, &[old, new])
            .is_none(),
        chief_here: project.chief.is_some(),
        linked: linked.to_vec(),
    })
}

/// A link, a chief or a copy's home may have changed: a rename kept waiting on another host
/// asks again if what it waited on no longer holds.
pub(crate) fn takeover_moved(core: &Core) {
    let shares = &core.peer().shares;
    let waiting = shares.held_elsewhere.locked().clone();
    if waiting.is_empty() {
        return;
    }
    let linked = linked(core);
    let moved = (waiting.iter()).any(|((old, new), (_, then))| {
        takeover(core, old, new, &linked).is_some_and(|now| Some(now) != *then)
    });
    let Some(core) = core.arc() else {
        return;
    };
    if !moved || shares.asking_again.swap(true, Ordering::AcqRel) {
        return;
    }
    tokio::spawn(async move {
        if let Some(registry) = shares::refresh(&core).await {
            reconcile(&core, registry).await;
        }
        core.peer()
            .shares
            .asking_again
            .store(false, Ordering::Release);
    });
}

/// The keys the account may list the project by: its name, and the old names of a rename whose
/// share has yet to move.
fn keys(core: &Core, identity: &str) -> Vec<String> {
    let mut keys = vec![key(identity)];
    keys.extend(
        (core.peer().shares.renames.locked().iter())
            .filter(|(_, new)| new == identity)
            .map(|(old, _)| key(old)),
    );
    keys
}

/// The account's registry or orgs were read again, with the registry if the account answered.
pub(crate) fn heard(core: &Arc<Core>, registry: Option<ShareRegistry>) {
    if let Some(registry) = &registry {
        super::peer::note_registry(core, registry.clone());
    }
    told(core);
    let Some(registry) = registry else {
        return;
    };
    let core = core.clone();
    tokio::spawn(async move { reconcile(&core, registry).await });
}

fn told(core: &Arc<Core>) {
    super::peer::heard(core);
    super::memory::shares_changed(core);
    super::org_routes::sweep(core);
    super::org_spaces::link(core);
    core.changed(What::View);
}

/// A board this host keeps was saved. Teammates look again when one of them is shared, and the
/// registry is read again only when what this host shares, or where, changed.
pub(crate) fn records_changed(core: &Arc<Core>, keys: &[String]) {
    super::org_routes::sweep(core);
    let state = core.boards().state.locked();
    let shared = (keys.iter())
        .any(|key| (state.of(key)).is_some_and(|board| board.settings.shared_with.is_some()));
    drop(state);
    if !shared {
        return;
    }
    super::peer::changed(core);
    told(core);
    let now = held(core);
    if *core.peer().shares.held.locked() == now {
        return;
    }
    let core = core.clone();
    tokio::spawn(async move {
        if let Some(registry) = shares::refresh(&core).await {
            reconcile(&core, registry).await;
        }
    });
}

/// What reconcile asks of the account, or of a board this host keeps.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    Move(ShareMove),
    /// The board's setting follows the account, unless it changed from `was` meanwhile.
    Setting {
        project: String,
        was: Option<String>,
        now: Option<String>,
    },
}

/// What this host does about the registry for the projects it keeps the boards of. The account
/// is the fact: a board takes the org the account lists its project under, whatever a board sent
/// late said, and the registration moves to this host. While a rename has yet to move, the board
/// follows what the account lists under the old name, and that registration stays where it is.
/// A share the registry no longer lists with an org it lists has ended; an org the registry
/// leaves out, as it does one whose Team plan is unpaid, keeps its share. It never starts a share
/// and never removes a registration.
fn plan(
    held: &[Held],
    registry: &ShareRegistry,
    host: &str,
    linked: &[String],
    renaming: &[(String, String)],
) -> Vec<Step> {
    let listed = |project: &str| -> Vec<(&str, &str)> {
        (registry.orgs.iter())
            .filter_map(|list| {
                let mine = (list.mine.iter()).find(|mine| mine.project == project)?;
                Some((list.org.as_str(), mine.host.as_str()))
            })
            .collect()
    };
    let mut steps = Vec::new();
    for item in held {
        let account = |listed: &[(&str, &str)]| {
            (listed.iter())
                .find(|(org, _)| item.org.as_deref() == Some(*org))
                .or(listed.first())
                .map(|&(org, at)| (org.to_owned(), at.to_owned()))
        };
        let old_names: Vec<&str> = (renaming.iter())
            .filter(|(_, new)| *new == item.project)
            .map(|(old, _)| old.as_str())
            .collect();
        let before_rename = account(
            &old_names
                .iter()
                .flat_map(|old| listed(old))
                .collect::<Vec<_>>(),
        );
        let now = match account(&listed(&item.project)) {
            Some((org, at)) => {
                if at != host && takes_over(item.chief_here, &at, linked) {
                    steps.push(Step::Move(ShareMove {
                        org: org.clone(),
                        project: item.project.clone(),
                        host: host.to_owned(),
                    }));
                }
                Some(org)
            }
            None => match before_rename {
                Some((org, _)) => Some(org),
                None => item.org.clone().filter(|org| {
                    !old_names.is_empty() || !(registry.orgs.iter()).any(|list| list.org == *org)
                }),
            },
        };
        if now != item.org {
            steps.push(Step::Setting {
                project: item.project.clone(),
                was: item.org.clone(),
                now,
            });
        }
    }
    steps
}

/// Acts on the registry as the account answered it, once renamed projects' shares have moved.
/// A registry read before the boards were may be stale, so before acting it is read once more.
async fn reconcile(core: &Arc<Core>, mut registry: ShareRegistry) {
    let Some(host) = core.remote().core_id() else {
        return;
    };
    let _running = core.peer().shares.running.lock().await;
    let linked = linked(core);
    if move_renamed(core, &registry, &host, &linked).await {
        let Some(again) = shares::refresh(core).await else {
            return;
        };
        registry = again;
    }
    let held = held(core);
    *core.peer().shares.held.locked() = held.clone();
    if plan(&held, &registry, &host, &linked, &renaming(core)).is_empty() {
        if auto_connect_inner(core, &registry).await {
            super::peer::changed(core);
            told(core);
            core.changed(What::Read(Topic::Boards));
        }
        return;
    }
    let Some(registry) = shares::refresh(core).await else {
        return;
    };
    let mut followed = false;
    for step in plan(&held, &registry, &host, &linked, &renaming(core)) {
        match step {
            Step::Move(share) => {
                if let Err(error) = shares::move_share(core, &share).await {
                    eprintln!("sikemux core: a shared project did not move here: {error}");
                }
            }
            Step::Setting { project, was, now } => {
                followed = true;
                follow_account(core, &registry, &project, was, now).await;
            }
        }
    }
    let auto_connected = auto_connect_inner(core, &registry).await;
    if followed || auto_connected {
        super::peer::changed(core);
        told(core);
        if auto_connected {
            core.changed(What::Read(Topic::Boards));
        }
    }
}

/// Sets the board's share to what the account lists, so a share made or ended on one of the
/// person's hosts holds on all of them.
async fn follow_account(
    core: &Arc<Core>,
    registry: &ShareRegistry,
    project: &str,
    was: Option<String>,
    now: Option<String>,
) {
    let matching: Vec<(String, bool, Vec<String>)> = core
        .workspaces()
        .projects()
        .into_iter()
        .filter_map(|known| {
            let identities = project_identities(core, &known.path)?;
            let keys = share_keys(core, &known.path);
            if !keys.iter().any(|k| k == project) {
                return None;
            }
            let is_polyrepo = matches!(identities, ProjectIdentities::Children(_));
            Some((known.path.to_string_lossy().into_owned(), is_polyrepo, keys))
        })
        .collect();
    for (folder, is_polyrepo, proj_keys) in matching {
        if is_polyrepo {
            if let Some(target_org) = &now {
                if local_conflict(core, &folder, target_org, &proj_keys).is_some() {
                    continue;
                }
            } else if let Some(prev_org) = &was {
                let any_still_listed = registry.orgs.iter().any(|list| {
                    list.org == *prev_org
                        && list
                            .mine
                            .iter()
                            .any(|mine| proj_keys.contains(&mine.project))
                });
                if any_still_listed {
                    continue;
                }
            }
        }
        if let Err(error) =
            board::share_follows_account(core, folder, was.clone(), now.clone()).await
        {
            eprintln!("sikemux core: a board's share did not follow the account: {error}");
        }
    }
}

/// What this host moves to itself before renaming a share: the old name's registrations it acts
/// for, and only if it was the board's home under the old name. A copy that sees the rename first
/// takes nothing, even with a chief, so a rename seen on a copy never ends its home's share.
fn takes_before_rename(
    old: &str,
    takeover: &Takeover,
    registry: &ShareRegistry,
    host: &str,
) -> Vec<ShareMove> {
    if !takeover.home {
        return Vec::new();
    }
    (registry.orgs.iter())
        .filter_map(|list| {
            let mine = (list.mine.iter()).find(|mine| mine.project == old)?;
            let takes = takes_over(takeover.chief_here, &mine.host, &takeover.linked);
            (mine.host != host && takes).then(|| ShareMove {
                org: list.org.clone(),
                project: old.to_owned(),
                host: host.to_owned(),
            })
        })
        .collect()
}

/// Moves each renamed project's share to its new name. Only the host a share names moves it, so
/// the account settles each rename: moved, or nothing under the old name, takes it off the list;
/// held by another of the person's hosts keeps it until `registry` or this host's takeover
/// changes; a failed call keeps it for the next try. Answers whether a share moved.
async fn move_renamed(
    core: &Arc<Core>,
    registry: &ShareRegistry,
    host: &str,
    linked: &[String],
) -> bool {
    let shares = &core.peer().shares;
    let renames = shares.renames.locked().clone();
    (shares.held_elsewhere.locked()).retain(|rename, _| renames.contains(rename));
    let mut moved = false;
    for (old, new) in renames {
        let pending = (old.clone(), new.clone());
        let takeover = takeover(core, &old, &new, linked);
        let waiting = shares.held_elsewhere.locked().get(&pending).cloned();
        if let Some((then_registry, then)) = waiting {
            if then_registry == *registry && (takeover.is_none() || takeover == then) {
                continue;
            }
        }
        let rename = ShareRename {
            from: key(&old),
            project: key(&new),
        };
        if let Some(takeover) = &takeover {
            for share in takes_before_rename(&rename.from, takeover, registry, host) {
                if let Err(error) = shares::move_share(core, &share).await {
                    eprintln!("sikemux core: a renamed project's share did not move here: {error}");
                }
            }
        }
        match shares::rename_share(core, &rename).await {
            Ok(Renamed::HeldElsewhere) => {
                (shares.held_elsewhere.locked()).insert(pending, (registry.clone(), takeover));
            }
            Ok(answer) => {
                moved |= answer == Renamed::Moved;
                shares.held_elsewhere.locked().remove(&pending);
                shares.change_renames(|renames| renames.retain(|rename| *rename != pending));
            }
            Err(error) => {
                if let Some(waiting) = shares.held_elsewhere.locked().get_mut(&pending) {
                    *waiting = (registry.clone(), takeover);
                }
                eprintln!(
                    "sikemux core: a renamed project's share did not move on the account: {error}"
                );
            }
        }
    }
    moved
}

/// Adds renames to the pending ones. A pending rename to a name now renamed again moves straight
/// to the newest name, so a project renamed twice before its share moved keeps it.
fn chain(pending: &mut Vec<(String, String)>, renamed: &[(String, String)]) {
    for (old, new) in renamed {
        for rename in pending.iter_mut().filter(|rename| rename.1 == *old) {
            rename.1 = new.clone();
        }
        pending.push((old.clone(), new.clone()));
    }
    let mut kept: Vec<(String, String)> = Vec::new();
    for rename in pending.drain(..) {
        if rename.0 != rename.1 && !kept.contains(&rename) {
            kept.push(rename);
        }
    }
    *pending = kept;
}

/// Projects are about to be known by new names: their shares move at the next reconcile, which
/// starts now.
pub(crate) fn renamed(core: &Core, renamed: &[(String, String)]) {
    (core.peer().shares).change_renames(|renames| chain(renames, renamed));
    let Some(core) = core.arc() else {
        return;
    };
    tokio::spawn(async move {
        if let Some(registry) = shares::refresh(&core).await {
            reconcile(&core, registry).await;
        }
    });
}

/// Shares the project's board with `org`, in place of any org it was shared with from any of the
/// person's hosts. For polyrepo folders, fans out one share registration per opted-in child repo.
pub(crate) async fn share(
    core: &Arc<Core>,
    params: sikemux_calls::board::ShareProjectParams,
) -> Result<ProjectSharing, String> {
    if !active(core, &params.org) {
        return Err("the board can be shared only with an org whose Team plan is paid".into());
    }
    let folder =
        project_folder(core, &params.project).ok_or("the project folder is not open in Sikemux")?;
    let identities = project_identities(core, Path::new(&folder)).ok_or(
        "this folder is not a git repository and contains no child git repositories to share",
    )?;
    let host = (core.remote().core_id())
        .ok_or("this computer isn't signed in to the account, so the board can't be shared")?;
    let running = core.peer().shares.running.lock().await;
    let prev_keys = share_keys(core, Path::new(&folder));
    let prev_org = shared_with(core, &folder);
    let current_registry = match shares::read(core).await {
        Some(existing) => Some(existing),
        None => shares::refresh(core).await,
    };
    let org_rules = current_registry
        .as_ref()
        .and_then(|r| r.orgs.iter().find(|list| list.org == params.org))
        .and_then(|list| list.allowed_repos.as_deref())
        .filter(|rules| !rules.is_empty());
    let (targets, saved_children) = match &identities {
        ProjectIdentities::Single(identity) => (
            vec![ShareTarget {
                key: key(identity),
                identity: identity.clone(),
                child: None,
            }],
            None,
        ),
        ProjectIdentities::Children(all_children) => {
            let requested = params
                .children
                .clone()
                .or_else(|| board::shared_children(core, &folder));
            let selected: Vec<&ChildRepo> = match &requested {
                Some(list) => all_children
                    .iter()
                    .filter(|child| list.iter().any(|rel| rel == &child.rel_path))
                    .collect(),
                None => match org_rules {
                    Some(rules) => {
                        let allowed: Vec<&ChildRepo> = all_children
                            .iter()
                            .filter(|child| {
                                rules.iter().any(|rule| {
                                    rule_matches_identity(rule, &child.identity).is_some()
                                })
                            })
                            .collect();
                        if allowed.is_empty() {
                            all_children.iter().collect()
                        } else {
                            allowed
                        }
                    }
                    None => all_children.iter().collect(),
                },
            };
            if selected.is_empty() {
                return Err(
                    "select at least one child repository to share, or choose Stop sharing".into(),
                );
            }
            let saved = if org_rules.is_none() && selected.len() == all_children.len() {
                None
            } else {
                Some(selected.iter().map(|c| c.rel_path.clone()).collect())
            };
            let targets = selected
                .into_iter()
                .map(|child| ShareTarget {
                    key: key(&child.identity),
                    identity: child.identity.clone(),
                    child: Some(child.clone()),
                })
                .collect();
            (targets, saved)
        }
    };
    let mut target_keys: Vec<String> = targets.iter().map(|t| t.key.clone()).collect();
    target_keys.sort();
    target_keys.dedup();
    if let Some((other_org, other_name)) = local_conflict(core, &folder, &params.org, &target_keys)
    {
        return Err(format!(
            "a repository in this folder is already shared with {other_org} via {other_name}; stop sharing it there first"
        ));
    }
    if let Some(rules) = org_rules {
        let blocked = targets.iter().any(|target| {
            !rules
                .iter()
                .any(|rule| rule_matches_identity(rule, &target.identity).is_some())
        });
        if blocked {
            let org_label = org_name(core, &params.org).unwrap_or_else(|| "this org".to_owned());
            return Err(format!(
                "This repository is not on {org_label}'s allowed list. Request approval from an org admin."
            ));
        }
    }
    let mut seen_keys = HashSet::new();
    for target in &targets {
        if !seen_keys.insert(target.key.clone()) {
            continue;
        }
        let registration = ShareRegistration {
            org: params.org.clone(),
            project: target.key.clone(),
            host: host.clone(),
            repo: identity_repo_slug(&target.identity),
        };
        shares::register(core, &registration)
            .await
            .map_err(|error| {
                format!("the account didn't take the share, so the board isn't shared: {error}")
            })?;
    }
    let others = keys_held_by_others(core, &folder);
    let dropped_keys: Vec<String> = prev_keys
        .into_iter()
        .filter(|k| !target_keys.contains(k) && !others.contains(k))
        .collect();
    if !dropped_keys.is_empty() {
        if let Some(registry) = shares::refresh(core).await {
            let org_ids = (orgs(core).into_iter().map(|org| org.id)).chain(prev_org.clone());
            for removal in removals(&registry, &dropped_keys, org_ids) {
                let _ = shares::remove(core, &removal).await;
            }
        }
        if prev_org.as_deref() == Some(params.org.as_str()) {
            core.peer()
                .shares
                .opt_out_auto_connect(&params.org, &dropped_keys);
        }
    }
    core.peer()
        .shares
        .clear_opt_out_and_dismissed(&params.org, &target_keys);
    board::set_shared_children(core, folder.clone(), saved_children).await?;
    if prev_org.as_deref() != Some(params.org.as_str()) {
        board::set_share_paused(core, folder.clone(), false).await?;
    }
    board::person_share(core, folder, Some(params.org.clone())).await?;
    shares::refresh(core).await;
    drop(running);
    super::peer::changed(core);
    told(core);
    core.changed(What::Read(Topic::Boards));
    Ok(sharing(core, &params.project).await)
}

/// What taking a share back removes from the account: the project under each of `keys` from every org the
/// registry lists it with, and from every org the registry leaves out, as it does one whose Team
/// plan is unpaid, since another host may have registered it there.
fn removals(
    registry: &ShareRegistry,
    keys: &[String],
    orgs: impl IntoIterator<Item = String>,
) -> Vec<ShareRemoval> {
    let mut removals: Vec<ShareRemoval> = (registry.orgs.iter())
        .flat_map(|list| {
            (list.mine.iter())
                .filter(|mine| keys.contains(&mine.project))
                .map(|mine| ShareRemoval {
                    org: list.org.clone(),
                    project: mine.project.clone(),
                })
        })
        .collect();
    let mut unlisted: Vec<String> = Vec::new();
    for org in orgs {
        if !(registry.orgs.iter()).any(|list| list.org == org) && !unlisted.contains(&org) {
            unlisted.push(org);
        }
    }
    for org in unlisted {
        removals.extend(keys.iter().map(|project| ShareRemoval {
            org: org.clone(),
            project: project.clone(),
        }));
    }
    removals
}

/// Stops sharing the project's board, at once and whether or not its org is paid. The account
/// drops the share first, under the project's name and any older name it has yet to move from,
/// skipping any child key still held by another open project on this host; the board's setting is
/// cleared only once that took, so the board never shows "Only you" while an org still holds it.
pub(crate) async fn unshare(
    core: &Arc<Core>,
    params: sikemux_calls::board::BoardParams,
) -> Result<ProjectSharing, String> {
    let folder =
        project_folder(core, &params.project).ok_or("the project folder is not open in Sikemux")?;
    if shared_with(core, &folder).is_none() {
        if let Some((parent_folder, parent_org, child_rel)) =
            shared_via_polyrepo_parent(core, &folder)
        {
            let remaining: Vec<String> = opted_in_identities(core, Path::new(&parent_folder))
                .into_iter()
                .filter_map(|target| target.child.map(|c| c.rel_path))
                .filter(|rel| rel != &child_rel)
                .collect();
            if remaining.is_empty() {
                Box::pin(unshare(
                    core,
                    sikemux_calls::board::BoardParams {
                        project: parent_folder,
                    },
                ))
                .await?;
            } else {
                share(
                    core,
                    sikemux_calls::board::ShareProjectParams {
                        project: parent_folder,
                        org: parent_org,
                        children: Some(remaining),
                    },
                )
                .await?;
            }
            return Ok(sharing(core, &params.project).await);
        }
    }
    let identities = project_identities(core, Path::new(&folder))
        .ok_or("the project has no repository to share it by")?;
    let running = core.peer().shares.running.lock().await;
    let registry = shares::refresh(core)
        .await
        .ok_or("the account couldn't be reached, so the board is still shared")?;
    let others = keys_held_by_others(core, &folder);
    let mut drop_keys: Vec<String> = match &identities {
        ProjectIdentities::Single(identity) => keys(core, identity),
        ProjectIdentities::Children(children) => children
            .iter()
            .flat_map(|child| keys(core, &child.identity))
            .collect(),
    };
    drop_keys.sort();
    drop_keys.dedup();
    drop_keys.retain(|k| !others.contains(k));
    let prev_org = shared_with(core, &folder);
    let orgs = (orgs(core).into_iter().map(|org| org.id)).chain(prev_org.clone());
    for removal in removals(&registry, &drop_keys, orgs) {
        shares::remove(core, &removal).await.map_err(|error| {
            format!("the account didn't drop the share, so the board is still shared: {error}")
        })?;
    }
    if let Some(org_id) = prev_org {
        core.peer().shares.opt_out_auto_connect(&org_id, &drop_keys);
    }
    board::set_share_paused(core, folder.clone(), false).await?;
    board::person_share(core, folder, None).await?;
    shares::refresh(core).await;
    drop(running);
    super::peer::changed(core);
    told(core);
    core.changed(What::Read(Topic::Boards));
    Ok(sharing(core, &params.project).await)
}

/// Pauses or resumes sharing on an already-shared project without losing its org or child selection.
pub(crate) async fn set_paused(
    core: &Arc<Core>,
    params: sikemux_calls::board::SetSharePausedParams,
) -> Result<ProjectSharing, String> {
    let folder =
        project_folder(core, &params.project).ok_or("the project folder is not open in Sikemux")?;
    let target_folder = if shared_with(core, &folder).is_some() {
        folder
    } else if let Some((parent_folder, _, _)) = shared_via_polyrepo_parent(core, &folder) {
        parent_folder
    } else {
        return Err("only a shared project can be paused".into());
    };
    board::set_share_paused(core, target_folder, params.paused).await?;
    super::peer::changed(core);
    told(core);
    core.changed(What::Read(Topic::Boards));
    Ok(sharing(core, &params.project).await)
}

/// Persistently dismisses a local share suggestion for one repository in one org.
pub(crate) async fn dismiss_suggestion(
    core: &Arc<Core>,
    params: sikemux_calls::board::DismissShareSuggestionParams,
) -> TeamSharing {
    core.peer().shares.dismiss(params.org, params.project_key);
    core.changed(What::Read(Topic::Boards));
    core.changed(What::View);
    team_sharing(core).await
}

/// Dismisses all currently offered allowlist matches for `org` on this host. New repos cloned
/// later or new prefixes added by an admin will still be offered.
pub(crate) async fn dismiss_org_onboarding(
    core: &Arc<Core>,
    params: sikemux_calls::board::DismissOrgOnboardingParams,
) -> TeamSharing {
    let registry = shares::read(core).await;
    let shown = shown_orgs(core);
    let detection = DetectionContext::build(core, registry.as_ref(), &shown);
    let keys = collect_onboarding_keys(core, registry.as_ref(), &detection, &params.org);
    core.peer().shares.dismiss_many(&params.org, keys);
    core.changed(What::Read(Topic::Boards));
    core.changed(What::View);
    team_sharing(core).await
}

/// Enables or removes an approved `(org, git_host, git_owner)` auto-connect prefix on this host.
pub(crate) async fn set_auto_connect_prefix(
    core: &Arc<Core>,
    params: sikemux_calls::board::SetAutoConnectPrefixParams,
) -> Result<TeamSharing, String> {
    if params.enabled && !active(core, &params.org) {
        return Err("auto-connect can only be enabled for an active org".into());
    }
    let prefix = AutoConnectPrefix {
        org: params.org,
        git_host: params.git_host.trim().to_lowercase(),
        git_owner: params.git_owner.trim().to_lowercase(),
    };
    core.peer()
        .shares
        .set_auto_connect_prefix(prefix, params.enabled);
    core.changed(What::View);
    Ok(team_sharing(core).await)
}

/// Submits one or more unallowed repositories for org admin allowlist approval.
pub(crate) async fn request_repo_approval(
    core: &Arc<Core>,
    params: sikemux_calls::board::RequestOrgRepoApprovalParams,
) -> Result<TeamSharing, String> {
    if !active(core, &params.org) {
        return Err("approval can only be requested for an org whose Team plan is active".into());
    }
    let targets: Vec<String> = if let Some(repo) = params
        .repo
        .as_deref()
        .map(str::trim)
        .filter(|repo| !repo.is_empty())
    {
        vec![repo.to_owned()]
    } else {
        let folder = project_folder(core, &params.project)
            .ok_or("the project folder is not open in Sikemux")?;
        let identities = project_identities(core, Path::new(&folder))
            .ok_or("this folder has no git repository to request approval for")?;
        let registry = shares::read(core).await;
        let shown = shown_orgs(core);
        let detection = DetectionContext::build(core, registry.as_ref(), &shown);
        let (status, blocked) = detection.project_allow_status(&params.org, Some(&identities));
        match status {
            RepoAllowStatus::Allowed => {
                return Err("this repository is already allowed by the org".into());
            }
            RepoAllowStatus::ApprovalPending => {
                return Ok(team_sharing(core).await);
            }
            RepoAllowStatus::NoRemote => {
                return Err("add a git remote URL before requesting org approval".into());
            }
            RepoAllowStatus::ApprovalRequired => {
                let pending = detection.pending_requests.get(&params.org);
                blocked
                    .into_iter()
                    .filter(|slug| pending.is_none_or(|set| !set.contains(slug)))
                    .collect()
            }
        }
    };
    if targets.is_empty() {
        return Ok(team_sharing(core).await);
    }
    for target in &targets {
        shares::request_repo_approval(core, &params.org, target)
            .await
            .map_err(|error| error.to_string())?;
    }
    shares::refresh(core).await;
    told(core);
    core.changed(What::Read(Topic::Boards));
    Ok(team_sharing(core).await)
}

/// Connects every non-conflicting unshared local repository (single or polyrepo child) matching
/// `params.org`'s admin allowlist in one batch, optionally saving approved per-host auto-connect
/// prefixes strictly bound to `(org, git_host, git_owner)`.
pub(crate) async fn connect_org_repos(
    core: &Arc<Core>,
    params: sikemux_calls::board::ConnectOrgReposParams,
) -> Result<ConnectOrgReposResult, String> {
    if !active(core, &params.org) {
        return Err(
            "repositories can only be connected to an org whose Team plan is active".into(),
        );
    }
    let host = (core.remote().core_id())
        .ok_or("this host isn't signed in to the account, so repositories can't be connected")?;
    let running = core.peer().shares.running.lock().await;
    let registry = match shares::refresh(core).await {
        Some(fresh) => Some(fresh),
        None => shares::read(core).await,
    };
    let shown = shown_orgs(core);
    let detection = DetectionContext::build(core, registry.as_ref(), &shown);

    let approved_prefixes: Vec<AutoConnectPrefix> = params
        .auto_connect_prefixes
        .into_iter()
        .filter(|prefix| {
            prefix.org == params.org
                && detection
                    .allowed_repos
                    .get(&params.org)
                    .is_some_and(|rules| {
                        rules.iter().any(|rule| {
                            rule.host == prefix.git_host && rule.owner == prefix.git_owner
                        })
                    })
        })
        .collect();

    let (connected, skipped_conflicts) = connect_matching_projects(
        core,
        registry.as_ref(),
        &detection,
        &params.org,
        &host,
        None,
    )
    .await?;

    if !approved_prefixes.is_empty() {
        core.peer()
            .shares
            .add_auto_connect_prefixes(approved_prefixes);
    }

    if connected > 0 {
        shares::refresh(core).await;
    }
    drop(running);
    if connected > 0 {
        super::peer::changed(core);
        told(core);
        core.changed(What::Read(Topic::Boards));
    } else {
        core.changed(What::View);
    }
    Ok(ConnectOrgReposResult {
        connected,
        skipped_conflicts,
        sharing: team_sharing(core).await,
    })
}

fn identity_repo_slug(identity: &str) -> Option<String> {
    let (host, owner, repo) = identity_git_repo(identity)?;
    Some(format!("{host}/{owner}/{repo}"))
}

fn rule_matches_identity(
    rule: &OrgRepoRule,
    identity: &str,
) -> Option<(String, String, Option<String>)> {
    let (host, owner, repo) = identity_git_repo(identity)?;
    if rule.host != host || rule.owner != owner {
        return None;
    }
    match rule.kind {
        OrgRepoRuleKind::GitOrg => Some((host, owner, None)),
        OrgRepoRuleKind::Repo => {
            (rule.repo.as_deref() == Some(repo.as_str())).then_some((host, owner, Some(repo)))
        }
        OrgRepoRuleKind::Unknown => None,
    }
}

fn pending_requests_by_org(
    registry: Option<&ShareRegistry>,
    orgs: &[AccountOrg],
) -> HashMap<String, HashSet<String>> {
    let mut map: HashMap<String, HashSet<String>> = HashMap::new();
    let Some(registry) = registry else {
        return map;
    };
    for list in &registry.orgs {
        let shown = orgs
            .iter()
            .any(|org| org.id == list.org && org.active && !org.hidden);
        if !shown {
            continue;
        }
        if let Some(pending) = &list.pending_repo_requests {
            if !pending.is_empty() {
                map.insert(list.org.clone(), pending.iter().cloned().collect());
            }
        }
    }
    map
}

fn allowed_repos_by_org(
    registry: Option<&ShareRegistry>,
    orgs: &[AccountOrg],
) -> HashMap<String, Vec<OrgRepoRule>> {
    let mut map: HashMap<String, Vec<OrgRepoRule>> = HashMap::new();
    let Some(registry) = registry else {
        return map;
    };
    for list in &registry.orgs {
        let shown = orgs
            .iter()
            .any(|org| org.id == list.org && org.active && !org.hidden);
        if !shown {
            continue;
        }
        if let Some(rules) = &list.allowed_repos {
            if !rules.is_empty() {
                map.insert(list.org.clone(), rules.clone());
            }
        }
    }
    map
}

fn registry_mine_org<'a>(
    registry: Option<&'a ShareRegistry>,
    project_key: &str,
) -> Option<&'a str> {
    registry?.orgs.iter().find_map(|list| {
        list.mine
            .iter()
            .any(|mine| mine.project == project_key)
            .then_some(list.org.as_str())
    })
}

async fn connect_matching_projects(
    core: &Arc<Core>,
    registry: Option<&ShareRegistry>,
    detection: &DetectionContext,
    org_id: &str,
    host: &str,
    auto_filter: Option<&AutoConnectState>,
) -> Result<(u32, u32), String> {
    if !detection.allowed_repos.contains_key(org_id) {
        return Ok((0, 0));
    }
    let mut local_projects: Vec<_> = core
        .workspaces()
        .projects()
        .into_iter()
        .filter(|known| core.hosts().copies.home_of(core, known).is_none())
        .collect();
    // Connect polyrepo folders before standalone projects so directly-opened children covered by
    // a polyrepo parent inherit the share without duplicate board registrations.
    local_projects.sort_by(|a, b| {
        let a_poly = matches!(
            project_identities(core, &a.path),
            Some(ProjectIdentities::Children(_))
        );
        let b_poly = matches!(
            project_identities(core, &b.path),
            Some(ProjectIdentities::Children(_))
        );
        b_poly.cmp(&a_poly).then_with(|| a.path.cmp(&b.path))
    });

    let mut registered_keys: HashSet<String> = HashSet::new();
    let mut connected_keys: HashSet<String> = HashSet::new();
    let mut conflict_keys: HashSet<String> = HashSet::new();

    for known in local_projects {
        let folder = known.path.to_string_lossy().into_owned();
        let Some(identities) = project_identities(core, &known.path) else {
            continue;
        };
        let current_org = resolved_shared_org(core, registry, &folder, Some(&identities));
        match identities {
            ProjectIdentities::Single(identity) => {
                let project_key = key(&identity);
                if current_org.is_some() {
                    if current_org.as_deref() != Some(org_id)
                        && detection.matching_rule(org_id, &identity).is_some()
                    {
                        conflict_keys.insert(project_key);
                    }
                    continue;
                }
                if detection.matching_rule(org_id, &identity).is_none() {
                    continue;
                }
                if detection
                    .dismissed
                    .contains(&(org_id.to_owned(), project_key.clone()))
                {
                    continue;
                }
                if let Some(auto) = auto_filter {
                    if auto
                        .opt_out
                        .contains(&(org_id.to_owned(), project_key.clone()))
                    {
                        continue;
                    }
                    let Some((git_host, git_owner)) = identity_git_org(&identity) else {
                        continue;
                    };
                    if !auto.prefixes.contains(&AutoConnectPrefix {
                        org: org_id.to_owned(),
                        git_host,
                        git_owner,
                    }) {
                        continue;
                    }
                }
                let mine_elsewhere =
                    registry_mine_org(registry, &project_key).is_some_and(|other| other != org_id);
                if mine_elsewhere
                    || detection.allowlist_conflict(org_id, &identity)
                    || local_conflict(core, &folder, org_id, std::slice::from_ref(&project_key))
                        .is_some()
                {
                    conflict_keys.insert(project_key);
                    continue;
                }
                if !registered_keys.contains(&project_key) {
                    let registration = ShareRegistration {
                        org: org_id.to_owned(),
                        project: project_key.clone(),
                        host: host.to_owned(),
                        repo: identity_repo_slug(&identity),
                    };
                    shares::register(core, &registration)
                        .await
                        .map_err(|error| {
                            format!("the account didn't accept the connection: {error}")
                        })?;
                    registered_keys.insert(project_key.clone());
                }
                board::set_share_paused(core, folder.clone(), false).await?;
                board::person_share(core, folder, Some(org_id.to_owned())).await?;
                core.peer()
                    .shares
                    .clear_opt_out_and_dismissed(org_id, std::slice::from_ref(&project_key));
                connected_keys.insert(project_key);
            }
            ProjectIdentities::Children(all_children) => {
                if let Some(other) = current_org.as_deref() {
                    if other != org_id {
                        for child in &all_children {
                            if detection.matching_rule(org_id, &child.identity).is_some() {
                                conflict_keys.insert(key(&child.identity));
                            }
                        }
                        continue;
                    }
                }
                let parent_already_shared = current_org.as_deref() == Some(org_id);
                let existing_selected: Vec<String> = if parent_already_shared {
                    match board::shared_children(core, &folder) {
                        Some(list) => list,
                        None => all_children.iter().map(|c| c.rel_path.clone()).collect(),
                    }
                } else {
                    Vec::new()
                };
                let mut merged = existing_selected.clone();
                let mut new_children: Vec<(String, String, String)> = Vec::new();
                for child in &all_children {
                    if existing_selected.iter().any(|rel| rel == &child.rel_path) {
                        continue;
                    }
                    if detection.matching_rule(org_id, &child.identity).is_none() {
                        continue;
                    }
                    let project_key = key(&child.identity);
                    if detection
                        .dismissed
                        .contains(&(org_id.to_owned(), project_key.clone()))
                    {
                        continue;
                    }
                    if let Some(auto) = auto_filter {
                        if auto
                            .opt_out
                            .contains(&(org_id.to_owned(), project_key.clone()))
                        {
                            continue;
                        }
                        let Some((git_host, git_owner)) = identity_git_org(&child.identity) else {
                            continue;
                        };
                        if !auto.prefixes.contains(&AutoConnectPrefix {
                            org: org_id.to_owned(),
                            git_host,
                            git_owner,
                        }) {
                            continue;
                        }
                    }
                    let mine_elsewhere = registry_mine_org(registry, &project_key)
                        .is_some_and(|other| other != org_id);
                    if mine_elsewhere
                        || detection.allowlist_conflict(org_id, &child.identity)
                        || local_conflict(core, &folder, org_id, std::slice::from_ref(&project_key))
                            .is_some()
                    {
                        conflict_keys.insert(project_key);
                        continue;
                    }
                    merged.push(child.rel_path.clone());
                    new_children.push((
                        child.rel_path.clone(),
                        project_key,
                        child.identity.clone(),
                    ));
                }
                if new_children.is_empty() {
                    continue;
                }
                let mut folder_keys = Vec::with_capacity(new_children.len());
                for (_, project_key, child_identity) in &new_children {
                    if !registered_keys.contains(project_key) {
                        let registration = ShareRegistration {
                            org: org_id.to_owned(),
                            project: project_key.clone(),
                            host: host.to_owned(),
                            repo: identity_repo_slug(child_identity),
                        };
                        shares::register(core, &registration)
                            .await
                            .map_err(|error| {
                                format!("the account didn't accept the connection: {error}")
                            })?;
                        registered_keys.insert(project_key.clone());
                    }
                    folder_keys.push(project_key.clone());
                }
                // Always save explicit child rel paths so unrelated repos cloned into the
                // polyrepo folder later are never silently connected.
                board::set_shared_children(core, folder.clone(), Some(merged)).await?;
                if !parent_already_shared {
                    board::set_share_paused(core, folder.clone(), false).await?;
                    board::person_share(core, folder, Some(org_id.to_owned())).await?;
                }
                core.peer()
                    .shares
                    .clear_opt_out_and_dismissed(org_id, &folder_keys);
                connected_keys.extend(folder_keys);
            }
        }
    }

    Ok((connected_keys.len() as u32, conflict_keys.len() as u32))
}

async fn auto_connect_inner(core: &Arc<Core>, registry: &ShareRegistry) -> bool {
    let state = core.peer().shares.auto_connect_snapshot();
    if state.prefixes.is_empty() {
        return false;
    }
    let Some(host) = core.remote().core_id() else {
        return false;
    };
    let shown = shown_orgs(core);
    let detection = DetectionContext::build(core, Some(registry), &shown);
    let org_ids: BTreeSet<String> = state
        .prefixes
        .iter()
        .map(|prefix| prefix.org.clone())
        .filter(|org| active(core, org) && !hidden(core, org))
        .collect();
    let mut connected_any = false;
    for org_id in org_ids {
        match connect_matching_projects(
            core,
            Some(registry),
            &detection,
            &org_id,
            &host,
            Some(&state),
        )
        .await
        {
            Ok((connected, _)) if connected > 0 => {
                connected_any = true;
            }
            Ok(_) => {}
            Err(error) => {
                eprintln!("sikemux core: auto-connect did not finish for {org_id}: {error}");
            }
        }
    }
    if connected_any {
        shares::refresh(core).await;
    }
    connected_any
}

fn collect_onboarding_keys(
    core: &Core,
    registry: Option<&ShareRegistry>,
    detection: &DetectionContext,
    org_id: &str,
) -> Vec<String> {
    let mut keys = Vec::new();
    for known in core.workspaces().projects() {
        if core.hosts().copies.home_of(core, &known).is_some() {
            continue;
        }
        let folder = known.path.to_string_lossy().into_owned();
        let Some(identities) = project_identities(core, &known.path) else {
            continue;
        };
        let current_org = resolved_shared_org(core, registry, &folder, Some(&identities));
        match identities {
            ProjectIdentities::Single(identity) => {
                if current_org.is_some() {
                    continue;
                }
                if detection.matching_rule(org_id, &identity).is_some() {
                    keys.push(key(&identity));
                }
            }
            ProjectIdentities::Children(all_children) => {
                if current_org.as_deref().is_some_and(|other| other != org_id) {
                    continue;
                }
                let parent_shared = current_org.as_deref() == Some(org_id);
                let selected = board::shared_children(core, &folder);
                for child in all_children {
                    let is_checked = parent_shared
                        && selected
                            .as_ref()
                            .is_none_or(|list| list.iter().any(|rel| rel == &child.rel_path));
                    if !is_checked && detection.matching_rule(org_id, &child.identity).is_some() {
                        keys.push(key(&child.identity));
                    }
                }
            }
        }
    }
    keys
}

fn build_onboarding_offers(
    core: &Core,
    registry: Option<&ShareRegistry>,
    orgs: &[AccountOrg],
    detection: &DetectionContext,
) -> Vec<OrgOnboardingOffer> {
    let mut local_projects: Vec<_> = core
        .workspaces()
        .projects()
        .into_iter()
        .filter(|known| core.hosts().copies.home_of(core, known).is_none())
        .collect();
    local_projects.sort_by(|a, b| {
        folder_display_name(&a.path)
            .to_lowercase()
            .cmp(&folder_display_name(&b.path).to_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });

    let mut offers = Vec::new();
    for org in orgs.iter().filter(|org| org.active && !org.hidden) {
        if !detection.allowed_repos.contains_key(&org.id) {
            continue;
        }
        let mut matched_keys: HashSet<String> = HashSet::new();
        let mut conflict_keys: HashSet<String> = HashSet::new();
        let mut repo_names: Vec<String> = Vec::new();
        let mut prefixes: BTreeSet<AutoConnectPrefix> = BTreeSet::new();

        for known in &local_projects {
            let folder = known.path.to_string_lossy().into_owned();
            let display_name = folder_display_name(&known.path);
            let Some(identities) = project_identities(core, &known.path) else {
                continue;
            };
            let current_org = resolved_shared_org(core, registry, &folder, Some(&identities));
            match identities {
                ProjectIdentities::Single(identity) => {
                    if current_org.is_some() {
                        continue;
                    }
                    if detection.matching_rule(&org.id, &identity).is_none() {
                        continue;
                    }
                    let project_key = key(&identity);
                    if detection
                        .dismissed
                        .contains(&(org.id.clone(), project_key.clone()))
                    {
                        continue;
                    }
                    let mine_elsewhere = registry_mine_org(registry, &project_key)
                        .is_some_and(|other| other != org.id);
                    if mine_elsewhere
                        || detection.allowlist_conflict(&org.id, &identity)
                        || local_conflict(
                            core,
                            &folder,
                            &org.id,
                            std::slice::from_ref(&project_key),
                        )
                        .is_some()
                    {
                        conflict_keys.insert(project_key);
                        continue;
                    }
                    if matched_keys.insert(project_key) {
                        if repo_names.len() < 6 {
                            repo_names.push(display_name);
                        }
                        if let Some((git_host, git_owner)) = identity_git_org(&identity) {
                            prefixes.insert(AutoConnectPrefix {
                                org: org.id.clone(),
                                git_host,
                                git_owner,
                            });
                        }
                    }
                }
                ProjectIdentities::Children(all_children) => {
                    if current_org.as_deref().is_some_and(|other| other != org.id) {
                        for child in &all_children {
                            if detection.matching_rule(&org.id, &child.identity).is_some() {
                                conflict_keys.insert(key(&child.identity));
                            }
                        }
                        continue;
                    }
                    let parent_shared = current_org.as_deref() == Some(org.id.as_str());
                    let selected = board::shared_children(core, &folder);
                    for child in all_children {
                        let is_checked = parent_shared
                            && selected
                                .as_ref()
                                .is_none_or(|list| list.iter().any(|rel| rel == &child.rel_path));
                        if is_checked {
                            continue;
                        }
                        if detection.matching_rule(&org.id, &child.identity).is_none() {
                            continue;
                        }
                        let project_key = key(&child.identity);
                        if detection
                            .dismissed
                            .contains(&(org.id.clone(), project_key.clone()))
                        {
                            continue;
                        }
                        let mine_org = registry_mine_org(registry, &project_key);
                        if mine_org == Some(org.id.as_str()) {
                            continue;
                        }
                        if mine_org.is_some()
                            || detection.allowlist_conflict(&org.id, &child.identity)
                            || local_conflict(
                                core,
                                &folder,
                                &org.id,
                                std::slice::from_ref(&project_key),
                            )
                            .is_some()
                        {
                            conflict_keys.insert(project_key);
                            continue;
                        }
                        if matched_keys.insert(project_key) {
                            if repo_names.len() < 6 {
                                repo_names.push(child.name);
                            }
                            if let Some((git_host, git_owner)) = identity_git_org(&child.identity) {
                                prefixes.insert(AutoConnectPrefix {
                                    org: org.id.clone(),
                                    git_host,
                                    git_owner,
                                });
                            }
                        }
                    }
                }
            }
        }

        if !matched_keys.is_empty() {
            offers.push(OrgOnboardingOffer {
                org: org.id.clone(),
                org_name: org.name.clone(),
                repo_count: matched_keys.len() as u32,
                repo_names,
                prefixes: prefixes.into_iter().collect(),
                conflict_count: conflict_keys.len() as u32,
            });
        }
    }
    offers
}

fn folder_display_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn short_member_name(name: &str) -> String {
    name.split_whitespace()
        .next()
        .filter(|first| !first.is_empty())
        .unwrap_or(name)
        .to_owned()
}

fn teammate_shares_by_org_key(
    registry: Option<&ShareRegistry>,
    orgs: &[AccountOrg],
) -> HashMap<(String, String), Vec<String>> {
    let mut map: HashMap<(String, String), Vec<String>> = HashMap::new();
    let Some(registry) = registry else {
        return map;
    };
    for list in &registry.orgs {
        let shown = orgs
            .iter()
            .any(|org| org.id == list.org && org.active && !org.hidden);
        if !shown {
            continue;
        }
        let members: HashMap<&str, String> = list
            .members
            .iter()
            .filter(|member| !member.you)
            .map(|member| (member.id.as_str(), short_member_name(&member.name)))
            .collect();
        for share in &list.shares {
            let Some(name) = members.get(share.member.as_str()) else {
                continue;
            };
            let entry = map
                .entry((list.org.clone(), share.project.clone()))
                .or_default();
            if !entry.contains(name) {
                entry.push(name.clone());
            }
        }
    }
    for names in map.values_mut() {
        names.sort();
    }
    map
}

fn resolved_shared_org(
    core: &Core,
    registry: Option<&ShareRegistry>,
    folder: &str,
    identities: Option<&ProjectIdentities>,
) -> Option<String> {
    let identities = identities?;
    let setting = effective_shared_with(core, folder);
    let Some(registry) = registry else {
        return setting;
    };
    let project_keys: Vec<String> = match identities {
        ProjectIdentities::Single(identity) => keys(core, identity),
        ProjectIdentities::Children(_) => {
            let others = keys_held_by_others(core, folder);
            opted_in_identities(core, Path::new(folder))
                .into_iter()
                .flat_map(|t| keys(core, &t.identity))
                .filter(|k| setting.is_some() || !others.contains(k))
                .collect()
        }
    };
    let held = (registry.orgs.iter())
        .find(|list| {
            list.mine
                .iter()
                .any(|mine| project_keys.contains(&mine.project))
        })
        .map(|list| list.org.clone());
    let list_of = |org: &str| registry.orgs.iter().find(|list| list.org == org);
    held.or(setting.filter(|org| list_of(org).is_none()))
}

struct DetectionContext {
    teammates: HashMap<(String, String), Vec<String>>,
    allowed_repos: HashMap<String, Vec<OrgRepoRule>>,
    pending_requests: HashMap<String, HashSet<String>>,
    shared_git_orgs: HashMap<(String, String, String), String>,
    dismissed: BTreeSet<(String, String)>,
}

impl DetectionContext {
    fn build(core: &Core, registry: Option<&ShareRegistry>, orgs: &[AccountOrg]) -> Self {
        let teammates = teammate_shares_by_org_key(registry, orgs);
        let allowed_repos = allowed_repos_by_org(registry, orgs);
        let pending_requests = pending_requests_by_org(registry, orgs);
        let dismissed = core.peer().shares.dismissed_snapshot();
        let mut shared_git_orgs: HashMap<(String, String, String), String> = HashMap::new();
        let mut local_projects: Vec<_> = core
            .workspaces()
            .projects()
            .into_iter()
            .filter(|known| core.hosts().copies.home_of(core, known).is_none())
            .collect();
        local_projects.sort_by(|a, b| a.path.cmp(&b.path));
        for known in local_projects {
            let folder = known.path.to_string_lossy().into_owned();
            let identities = project_identities(core, &known.path);
            let Some(org_id) = resolved_shared_org(core, registry, &folder, identities.as_ref())
                .filter(|org| active(core, org) && !hidden(core, org))
            else {
                continue;
            };
            for target in opted_in_identities(core, &known.path) {
                if let Some((git_host, git_owner)) = identity_git_org(&target.identity) {
                    let sibling = target
                        .child
                        .as_ref()
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| folder_display_name(&known.path));
                    shared_git_orgs
                        .entry((org_id.clone(), git_host, git_owner))
                        .or_insert(sibling);
                }
            }
        }
        Self {
            teammates,
            allowed_repos,
            pending_requests,
            shared_git_orgs,
            dismissed,
        }
    }

    fn org_has_allowlist(&self, org_id: &str) -> bool {
        self.allowed_repos
            .get(org_id)
            .is_some_and(|rules| !rules.is_empty())
    }

    fn identity_allow_status(
        &self,
        org_id: &str,
        identity: &str,
    ) -> (RepoAllowStatus, Option<String>) {
        if !self.org_has_allowlist(org_id) || self.matching_rule(org_id, identity).is_some() {
            return (RepoAllowStatus::Allowed, None);
        }
        match identity_repo_slug(identity) {
            None => (RepoAllowStatus::NoRemote, None),
            Some(slug) => {
                let pending = self
                    .pending_requests
                    .get(org_id)
                    .is_some_and(|set| set.contains(&slug));
                let status = if pending {
                    RepoAllowStatus::ApprovalPending
                } else {
                    RepoAllowStatus::ApprovalRequired
                };
                (status, Some(slug))
            }
        }
    }

    fn project_allow_status(
        &self,
        org_id: &str,
        identities: Option<&ProjectIdentities>,
    ) -> (RepoAllowStatus, Vec<String>) {
        if !self.org_has_allowlist(org_id) {
            return (RepoAllowStatus::Allowed, Vec::new());
        }
        match identities {
            None => (RepoAllowStatus::Allowed, Vec::new()),
            Some(ProjectIdentities::Single(identity)) => {
                let (status, slug) = self.identity_allow_status(org_id, identity);
                (status, slug.into_iter().collect())
            }
            Some(ProjectIdentities::Children(children)) => {
                let mut any_allowed = false;
                let mut any_required = false;
                let mut any_pending = false;
                let mut any_no_remote = false;
                let mut blocked = Vec::new();
                for child in children {
                    let (status, slug) = self.identity_allow_status(org_id, &child.identity);
                    match status {
                        RepoAllowStatus::Allowed => {
                            any_allowed = true;
                        }
                        RepoAllowStatus::ApprovalRequired => {
                            any_required = true;
                            if let Some(s) = slug {
                                if !blocked.contains(&s) {
                                    blocked.push(s);
                                }
                            }
                        }
                        RepoAllowStatus::ApprovalPending => {
                            any_pending = true;
                            if let Some(s) = slug {
                                if !blocked.contains(&s) {
                                    blocked.push(s);
                                }
                            }
                        }
                        RepoAllowStatus::NoRemote => {
                            any_no_remote = true;
                        }
                    }
                }
                let status = if any_allowed {
                    RepoAllowStatus::Allowed
                } else if any_required {
                    RepoAllowStatus::ApprovalRequired
                } else if any_pending {
                    RepoAllowStatus::ApprovalPending
                } else if any_no_remote {
                    RepoAllowStatus::NoRemote
                } else {
                    RepoAllowStatus::Allowed
                };
                (status, blocked)
            }
        }
    }

    fn matching_rule(
        &self,
        org_id: &str,
        identity: &str,
    ) -> Option<(String, String, Option<String>)> {
        let rules = self.allowed_repos.get(org_id)?;
        rules
            .iter()
            .filter(|rule| rule.kind == OrgRepoRuleKind::Repo)
            .find_map(|rule| rule_matches_identity(rule, identity))
            .or_else(|| {
                rules
                    .iter()
                    .filter(|rule| rule.kind == OrgRepoRuleKind::GitOrg)
                    .find_map(|rule| rule_matches_identity(rule, identity))
            })
    }

    fn allowlist_conflict(&self, org_id: &str, identity: &str) -> bool {
        self.allowed_repos.iter().any(|(other_org, rules)| {
            other_org != org_id
                && rules
                    .iter()
                    .any(|rule| rule_matches_identity(rule, identity).is_some())
        })
    }

    fn reason_for(
        &self,
        org_id: &str,
        identity: &str,
        project_key: &str,
    ) -> Option<SuggestionReason> {
        if self.org_has_allowlist(org_id) && self.matching_rule(org_id, identity).is_none() {
            return None;
        }
        if let Some(teammates) = self
            .teammates
            .get(&(org_id.to_owned(), project_key.to_owned()))
        {
            return Some(SuggestionReason::TeammateShared {
                teammates: teammates.clone(),
            });
        }
        if let Some((git_host, git_owner, git_repo)) = self.matching_rule(org_id, identity) {
            return Some(SuggestionReason::AdminApproved {
                git_host,
                git_owner,
                git_repo,
            });
        }
        if let Some((git_host, git_owner)) = identity_git_org(identity) {
            return self
                .shared_git_orgs
                .get(&(org_id.to_owned(), git_host.clone(), git_owner.clone()))
                .map(|sibling_name| SuggestionReason::SameGitOrg {
                    git_host,
                    git_owner,
                    sibling_name: sibling_name.clone(),
                });
        }
        None
    }

    fn suggestions_for_project(
        &self,
        core: &Core,
        orgs: &[AccountOrg],
        folder: &str,
        display_name: &str,
        identities: Option<&ProjectIdentities>,
        shared_org: Option<&str>,
    ) -> Vec<ShareSuggestion> {
        let Some(identities) = identities else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for org in orgs.iter().filter(|org| org.active && !org.hidden) {
            match identities {
                ProjectIdentities::Single(identity) => {
                    if shared_org.is_some() {
                        continue;
                    }
                    let project_key = key(identity);
                    if self
                        .dismissed
                        .contains(&(org.id.clone(), project_key.clone()))
                    {
                        continue;
                    }
                    if local_conflict(core, folder, &org.id, std::slice::from_ref(&project_key))
                        .is_some()
                    {
                        continue;
                    }
                    if let Some(reason) = self.reason_for(&org.id, identity, &project_key) {
                        out.push(ShareSuggestion {
                            org: org.id.clone(),
                            org_name: org.name.clone(),
                            project: folder.to_owned(),
                            name: display_name.to_owned(),
                            child_rel: None,
                            project_key,
                            reason,
                            parent_shared: false,
                        });
                    }
                }
                ProjectIdentities::Children(all_children) => {
                    if shared_org.is_some_and(|current| current != org.id) {
                        continue;
                    }
                    let parent_shared = shared_org == Some(org.id.as_str());
                    let selected = board::shared_children(core, folder);
                    for child in all_children {
                        let is_checked = parent_shared
                            && selected
                                .as_ref()
                                .is_none_or(|list| list.iter().any(|rel| rel == &child.rel_path));
                        if is_checked {
                            continue;
                        }
                        let project_key = key(&child.identity);
                        if self
                            .dismissed
                            .contains(&(org.id.clone(), project_key.clone()))
                        {
                            continue;
                        }
                        if local_conflict(core, folder, &org.id, std::slice::from_ref(&project_key))
                            .is_some()
                        {
                            continue;
                        }
                        if let Some(reason) =
                            self.reason_for(&org.id, &child.identity, &project_key)
                        {
                            out.push(ShareSuggestion {
                                org: org.id.clone(),
                                org_name: org.name.clone(),
                                project: folder.to_owned(),
                                name: child.name.clone(),
                                child_rel: Some(child.rel_path.clone()),
                                project_key,
                                reason,
                                parent_shared,
                            });
                        }
                    }
                }
            }
        }
        out
    }
}

fn build_children(
    core: &Core,
    folder: &str,
    identities: Option<&ProjectIdentities>,
    current_org: Option<&str>,
    detection: &DetectionContext,
) -> Vec<SharedChildRepo> {
    let Some(ProjectIdentities::Children(all_children)) = identities else {
        return Vec::new();
    };
    let selected = board::shared_children(core, folder);
    let org_for_conflict = current_org.unwrap_or("");
    all_children
        .iter()
        .map(|child| {
            let child_key = key(&child.identity);
            let checked = selected
                .as_ref()
                .is_none_or(|list| list.iter().any(|rel| rel == &child.rel_path));
            let conflict_org = local_conflict(
                core,
                folder,
                org_for_conflict,
                std::slice::from_ref(&child_key),
            )
            .map(|(org_label, _)| org_label);
            let shared_by = current_org
                .and_then(|org| {
                    detection
                        .teammates
                        .get(&(org.to_owned(), child_key.clone()))
                })
                .cloned()
                .unwrap_or_default();
            let repo_slug = identity_repo_slug(&child.identity);
            let allow_status = match current_org {
                Some(org) if !checked => detection.identity_allow_status(org, &child.identity).0,
                _ => RepoAllowStatus::Allowed,
            };
            SharedChildRepo {
                name: child.name.clone(),
                rel_path: child.rel_path.clone(),
                checked,
                conflict_org,
                shared_by,
                project_key: child_key,
                repo_slug,
                allow_status,
            }
        })
        .collect()
}

fn build_shared_with(
    core: &Core,
    registry: Option<&ShareRegistry>,
    folder: &str,
    shared: SharedOrg,
) -> SharedWith {
    let list = registry.and_then(|r| r.orgs.iter().find(|list| list.org == shared.org));
    let is_paused = paused(core, folder);
    SharedWith {
        name: shared.name,
        on: active(core, &shared.org) && !is_paused,
        paused: is_paused,
        people: (list.into_iter())
            .flat_map(|list| &list.members)
            .map(|member| Teammate {
                member: member.id.clone(),
                name: member.name.clone(),
                picture: member.image_url.clone(),
                you: member.you,
            })
            .collect(),
        org: shared.org,
    }
}

/// Cross-project Team sharing state across every known local project on this host, plus pending
/// org rule approvals and Suggest-only local repo detections.
pub(crate) async fn team_sharing(core: &Arc<Core>) -> TeamSharing {
    let registry = shares::read(core).await;
    if let Some(registry) = &registry {
        super::peer::note_registry(core, registry.clone());
    }
    let list = |org: &str| -> Option<&OrgShareList> {
        (registry.as_ref()?.orgs.iter()).find(|list| list.org == org)
    };
    let all_orgs = orgs(core);
    let shown: Vec<AccountOrg> = all_orgs.iter().filter(|org| !org.hidden).cloned().collect();
    let detection = DetectionContext::build(core, registry.as_ref(), &shown);

    let team_orgs: Vec<TeamOrg> = shown
        .iter()
        .map(|org| TeamOrg {
            org: org.id.clone(),
            name: org.name.clone(),
            role: org.role,
            active: org.active,
            preview: org.preview,
            people: list(&org.id).map_or(0, |list| list.members.len() as u32),
        })
        .collect();

    let mut local_projects: Vec<_> = core
        .workspaces()
        .projects()
        .into_iter()
        .filter(|known| core.hosts().copies.home_of(core, known).is_none())
        .collect();
    local_projects.sort_by(|a, b| {
        folder_display_name(&a.path)
            .to_lowercase()
            .cmp(&folder_display_name(&b.path).to_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });

    let mut projects = Vec::with_capacity(local_projects.len());
    let mut suggestions = Vec::new();
    for known in local_projects {
        let folder = known.path.to_string_lossy().into_owned();
        let name = folder_display_name(&known.path);
        let identities = project_identities(core, &known.path);
        let shareable = identities.is_some();
        let is_polyrepo = matches!(identities, Some(ProjectIdentities::Children(_)));
        let shared = resolved_shared_org(core, registry.as_ref(), &folder, identities.as_ref())
            .filter(|org| !hidden(core, org))
            .map(|org| shown_org(core, org));
        let current_org = shared.as_ref().map(|s| s.org.as_str());
        let children = build_children(core, &folder, identities.as_ref(), current_org, &detection);
        suggestions.extend(detection.suggestions_for_project(
            core,
            &shown,
            &folder,
            &name,
            identities.as_ref(),
            current_org,
        ));
        let asks = shared
            .as_ref()
            .and_then(|_| super::teammate_asks::project_ask_summary(core, &folder));
        let org_access = shown
            .iter()
            .filter(|org| org.active)
            .map(|org| {
                let (status, blocked_repos) =
                    detection.project_allow_status(&org.id, identities.as_ref());
                ProjectOrgAccess {
                    org: org.id.clone(),
                    org_name: org.name.clone(),
                    status,
                    blocked_repos,
                }
            })
            .collect();
        projects.push(TeamProject {
            project: folder.clone(),
            name,
            shareable,
            is_polyrepo,
            shared: shared.map(|s| build_shared_with(core, registry.as_ref(), &folder, s)),
            children,
            asks,
            org_access,
        });
    }

    let approvals = super::memory::pending_org_approvals(core);
    let teammates = super::teammate_asks::all_teammates(core);
    let onboarding = build_onboarding_offers(core, registry.as_ref(), &shown, &detection);
    let shown_ids: HashSet<&str> = shown.iter().map(|org| org.id.as_str()).collect();
    let auto_connect_prefixes: Vec<AutoConnectPrefix> = core
        .peer()
        .shares
        .auto_connect_snapshot()
        .prefixes
        .into_iter()
        .filter(|prefix| shown_ids.contains(prefix.org.as_str()))
        .collect();

    TeamSharing {
        orgs: team_orgs,
        approvals,
        onboarding,
        auto_connect_prefixes,
        suggestions,
        projects,
        teammates,
    }
}

/// Who the project's board is shared with, as the account holds it whichever host registered it,
/// and the orgs it could be shared with. The board's setting stands in while the account is unread
/// or leaves the setting's org out, as it does one whose Team plan is unpaid.
pub(crate) async fn sharing(core: &Arc<Core>, project_named: &str) -> ProjectSharing {
    let registry = shares::read(core).await;
    if let Some(registry) = &registry {
        super::peer::note_registry(core, registry.clone());
    }
    let list = |org: &str| -> Option<&OrgShareList> {
        (registry.as_ref()?.orgs.iter()).find(|list| list.org == org)
    };
    let all_orgs = orgs(core);
    let shown: Vec<AccountOrg> = all_orgs.iter().filter(|org| !org.hidden).cloned().collect();
    let folder = project_folder(core, project_named);
    let identities = folder
        .as_deref()
        .and_then(|folder| project_identities(core, Path::new(folder)));
    let shareable = identities.is_some();
    let shared = folder
        .as_deref()
        .and_then(|folder| {
            resolved_shared_org(core, registry.as_ref(), folder, identities.as_ref())
        })
        .filter(|org| !hidden(core, org))
        .map(|org| shown_org(core, org));
    let detection = DetectionContext::build(core, registry.as_ref(), &shown);
    let current_org = shared.as_ref().map(|s| s.org.as_str());
    let children = match folder.as_deref() {
        Some(folder) => build_children(core, folder, identities.as_ref(), current_org, &detection),
        None => Vec::new(),
    };
    let suggestions = match folder.as_deref() {
        Some(folder) => {
            let name = folder_display_name(Path::new(folder));
            detection.suggestions_for_project(
                core,
                &shown,
                folder,
                &name,
                identities.as_ref(),
                current_org,
            )
        }
        None => Vec::new(),
    };
    ProjectSharing {
        project: project_named.to_owned(),
        shareable,
        shared: shared.and_then(|s| {
            let folder = folder.as_deref()?;
            Some(build_shared_with(core, registry.as_ref(), folder, s))
        }),
        orgs: (all_orgs.iter())
            .filter(|org| org.active)
            .map(|org| {
                let (allow_status, blocked_repos) =
                    detection.project_allow_status(&org.id, identities.as_ref());
                OrgChoice {
                    org: org.id.clone(),
                    name: org.name.clone(),
                    people: list(&org.id).map_or(0, |list| list.members.len() as u32),
                    allow_status,
                    blocked_repos,
                }
            })
            .collect(),
        children,
        suggestions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::protocol::SharedProject;

    fn registry(orgs: &[(&str, &[(&str, &str)])]) -> ShareRegistry {
        ShareRegistry {
            orgs: (orgs.iter())
                .map(|(org, mine)| OrgShareList {
                    org: (*org).into(),
                    members: Vec::new(),
                    shares: Vec::new(),
                    mine: (mine.iter())
                        .map(|(project, host)| SharedProject {
                            project: (*project).into(),
                            member: "member".into(),
                            host: (*host).into(),
                        })
                        .collect(),
                    allowed_repos: None,
                    pending_repo_requests: None,
                })
                .collect(),
        }
    }

    fn held(project: &str, org: Option<&str>, chief_here: bool) -> Held {
        Held {
            project: project.into(),
            org: org.map(Into::into),
            chief_here,
        }
    }

    #[test]
    fn a_rename_seen_first_off_the_home_leaves_the_home_its_share() {
        let registry = registry(&[("org", &[("old", "home")])]);
        let copy = Takeover {
            home: false,
            chief_here: true,
            linked: vec!["home".to_owned()],
        };
        assert_eq!(takes_before_rename("old", &copy, &registry, "copy"), []);
    }

    #[test]
    fn unshare_reaches_the_old_name_of_a_rename_yet_to_move() {
        let registry = registry(&[("org", &[("old", "other")])]);
        let keys = ["new".to_owned(), "old".to_owned()];
        assert_eq!(
            removals(&registry, &keys, ["org".to_owned()]),
            [ShareRemoval {
                org: "org".into(),
                project: "old".into()
            }]
        );
    }

    #[test]
    fn a_project_renamed_twice_moves_from_its_first_name() {
        let mut pending = vec![("a".to_owned(), "b".to_owned())];
        chain(&mut pending, &[("b".to_owned(), "c".to_owned())]);
        assert_eq!(
            pending,
            [
                ("a".to_owned(), "c".to_owned()),
                ("b".to_owned(), "c".to_owned())
            ]
        );
    }

    #[test]
    fn a_share_whose_project_is_still_moving_does_not_end() {
        let registry = registry(&[("org", &[("old", "host")])]);
        let held = [held("new", Some("org"), true)];
        let renaming = [("old".to_owned(), "new".to_owned())];
        assert_eq!(plan(&held, &registry, "host", &[], &renaming), []);
    }

    #[test]
    fn a_late_board_from_a_departed_home_does_not_undo_a_newer_share() {
        let registry = registry(&[("x", &[]), ("y", &[("project", "here")])]);
        let held = [held("project", Some("x"), true)];
        assert_eq!(
            plan(&held, &registry, "here", &["away".to_owned()], &[]),
            [Step::Setting {
                project: "project".into(),
                was: Some("x".into()),
                now: Some("y".into()),
            }]
        );
    }

    #[test]
    fn a_new_home_takes_the_share_a_departing_home_never_sent() {
        let registry = registry(&[("x", &[("project", "away")])]);
        let held = [held("project", None, true)];
        assert_eq!(
            plan(&held, &registry, "here", &["away".to_owned()], &[]),
            [
                Step::Move(ShareMove {
                    org: "x".into(),
                    project: "project".into(),
                    host: "here".into(),
                }),
                Step::Setting {
                    project: "project".into(),
                    was: None,
                    now: Some("x".into()),
                },
            ]
        );
    }

    #[test]
    fn a_share_with_an_org_the_registry_leaves_out_never_ends() {
        let registry = registry(&[("paid", &[])]);
        let held = [held("project", Some("unpaid"), true)];
        assert_eq!(plan(&held, &registry, "here", &[], &[]), []);
    }

    #[test]
    fn unshare_reaches_an_unpaid_org_another_host_registered_in() {
        let registry = registry(&[("paid", &[])]);
        let keys = ["project".to_owned()];
        let orgs = ["paid".to_owned(), "unpaid".to_owned()];
        assert_eq!(
            removals(&registry, &keys, orgs),
            [ShareRemoval {
                org: "unpaid".into(),
                project: "project".into()
            }]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mixed_polyrepo_with_allowed_and_remoteless_children_remains_connectable() {
        use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
        use crate::server::ServerCore;
        use sikemux_view::device::{AccountInfo, OrgRole};

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let parent = dir.path().join("marketingiq");
        let single = dir.path().join("terraform");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(parent.join("marketingiq-web")).unwrap();
        std::fs::create_dir_all(parent.join("pharma-video-lab")).unwrap();
        std::fs::create_dir_all(&single).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        let swishx = AccountOrg {
            id: "org-swishx".into(),
            name: "SwishX".into(),
            role: OrgRole::User,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        };
        core.account().stand_in(AccountInfo {
            name: Some("Sujal".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            orgs: vec![swishx.clone()],
        });

        let poly = crate::server::workspace::add_project(&core, AddProjectParams::at(parent))
            .await
            .unwrap();
        let single_proj =
            crate::server::workspace::add_project(&core, AddProjectParams::at(single))
                .await
                .unwrap();

        let (_, single_changed) = set_identities(
            &core,
            &[(
                single_proj.path.clone(),
                Some(ProjectIdentities::Single(
                    "bitbucket.org/benplat/terraform".into(),
                )),
            )],
        );
        assert!(single_changed);

        let poly_identities = ProjectIdentities::Children(vec![
            ChildRepo {
                name: "marketingiq-web".into(),
                rel_path: "marketingiq-web".into(),
                identity: "bitbucket.org/benplat/marketingiq-web".into(),
            },
            ChildRepo {
                name: "pharma-video-lab".into(),
                rel_path: "pharma-video-lab".into(),
                identity: "deadbeef0123456789abcdef0123456789abcdef".into(),
            },
        ]);
        let (_, poly_changed) =
            set_identities(&core, &[(poly.path.clone(), Some(poly_identities.clone()))]);
        assert!(poly_changed);

        let registry = ShareRegistry {
            orgs: vec![OrgShareList {
                org: "org-swishx".into(),
                members: Vec::new(),
                shares: Vec::new(),
                mine: Vec::new(),
                allowed_repos: Some(vec![OrgRepoRule {
                    id: "rule-1".into(),
                    kind: OrgRepoRuleKind::GitOrg,
                    host: "bitbucket.org".into(),
                    owner: "benplat".into(),
                    repo: None,
                    created_at: "2026-12-07T00:00:00Z".into(),
                }]),
                pending_repo_requests: None,
            }],
        };

        let shown = vec![swishx];
        let detection = DetectionContext::build(&core, Some(&registry), &shown);
        let (status, blocked) =
            detection.project_allow_status("org-swishx", Some(&poly_identities));
        assert_eq!(status, RepoAllowStatus::Allowed);
        assert!(blocked.is_empty());

        let folder = poly.path.to_string_lossy().into_owned();
        let suggestions = detection.suggestions_for_project(
            &core,
            &shown,
            &folder,
            "marketingiq",
            Some(&poly_identities),
            None,
        );
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].name, "marketingiq-web");
        assert_eq!(suggestions[0].child_rel.as_deref(), Some("marketingiq-web"));

        let offers = build_onboarding_offers(&core, Some(&registry), &shown, &detection);
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0].repo_count, 2);
        assert!(offers[0].repo_names.contains(&"marketingiq-web".to_owned()));
        assert!(offers[0].repo_names.contains(&"terraform".to_owned()));
    }
}
