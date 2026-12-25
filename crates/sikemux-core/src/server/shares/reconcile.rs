use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use sikemux_git::remote::ProjectIdentities;
use sikemux_process::sync::Locked;
use sikemux_view::changed::Topic;

use crate::accounts::protocol::{ShareMove, ShareRegistry, ShareRename};
use crate::server::account::shares::{self, Renamed};
use crate::server::board;
use crate::server::board_state::BoardParts;
use crate::server::changed::{ChangedCore, What};
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

use super::autoconnect::auto_connect_inner;
use super::{key, opted_in_identities, org_name, project_identities, share_keys, shared_with};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Held {
    pub(super) project: String,
    pub(super) org: Option<String>,
    pub(super) chief_here: bool,
}

fn held(core: &Core) -> Vec<Held> {
    let mut by_key: HashMap<String, Held> = HashMap::new();
    for known in core.workspaces().projects() {
        if core.hosts().copies.home_of(core, &known).is_some() {
            continue;
        }
        if let Some(link) = &known.org_project {
            if !link.is_active() || link.is_viewer() {
                continue;
            }
        }
        let folder = known.path.to_string_lossy().into_owned();
        let org = known
            .org_project
            .as_ref()
            .filter(|link| link.is_active())
            .map(|link| link.org_id.clone())
            .or_else(|| shared_with(core, &folder));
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

/// Checks if another open project already shares any candidate key with a different org.
pub(super) fn local_conflict(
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

pub(super) fn keys_held_by_others(core: &Core, exclude_folder: &str) -> HashSet<String> {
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

fn takes_over(chief_here: bool, other: &str, linked: &[String]) -> bool {
    chief_here || !linked.iter().any(|link| link == other)
}

fn renaming(core: &Core) -> Vec<(String, String)> {
    (core.peer().shares.renames.locked().iter())
        .map(|(old, new)| (key(old), key(new)))
        .collect()
}

fn linked(core: &Core) -> Vec<String> {
    core.servers()
        .list()
        .into_iter()
        .flat_map(|server| server.remote.links().into_iter().map(|link| link.id))
        .collect()
}

fn host_for_org(core: &Core, org: &str) -> Option<String> {
    core.servers()
        .for_org_str(org)
        .and_then(|(server, _)| server.remote.core_id())
}

fn linked_for_org(core: &Core, org: &str) -> Vec<String> {
    core.servers()
        .for_org_str(org)
        .map(|(server, _)| {
            server
                .remote
                .links()
                .into_iter()
                .map(|link| link.id)
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Takeover {
    /// Judged under the old name so a copy seeing a rename first never claims home.
    pub(super) home: bool,
    pub(super) chief_here: bool,
    pub(super) linked: Vec<String>,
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

pub(super) fn keys(core: &Core, identity: &str) -> Vec<String> {
    let mut keys = vec![key(identity)];
    keys.extend(
        (core.peer().shares.renames.locked().iter())
            .filter(|(_, new)| new == identity)
            .map(|(old, _)| key(old)),
    );
    keys
}

pub(crate) fn heard(core: &Arc<Core>, registry: Option<ShareRegistry>) {
    if let Some(registry) = &registry {
        super::super::peer::note_registry(core, registry.clone());
    }
    told(core);
    let Some(registry) = registry else {
        return;
    };
    let core = core.clone();
    tokio::spawn(async move { reconcile(&core, registry).await });
}

pub(super) fn told(core: &Arc<Core>) {
    super::super::peer::heard(core);
    super::super::memory::shares_changed(core);
    super::super::org_routes::sweep(core);
    super::super::org_spaces::link(core);
    core.changed(What::View);
}

pub(crate) fn records_changed(core: &Arc<Core>, keys: &[String]) {
    super::super::org_routes::sweep(core);
    let state = core.boards().state.locked();
    let shared = (keys.iter())
        .any(|key| (state.of(key)).is_some_and(|board| board.settings.shared_with.is_some()));
    drop(state);
    if !shared {
        return;
    }
    super::super::peer::changed(core);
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

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step {
    Move(ShareMove),
    Setting {
        project: String,
        was: Option<String>,
        now: Option<String>,
    },
}

/// Plans registration moves and board share updates against the authoritative account registry.
#[cfg(test)]
pub(super) fn plan(
    held: &[Held],
    registry: &ShareRegistry,
    host: &str,
    linked: &[String],
    renaming: &[(String, String)],
) -> Vec<Step> {
    plan_with(
        held,
        registry,
        |_| Some(host.to_owned()),
        |_| linked.to_vec(),
        renaming,
    )
}

fn plan_with(
    held: &[Held],
    registry: &ShareRegistry,
    host_for: impl Fn(&str) -> Option<String>,
    linked_for: impl Fn(&str) -> Vec<String>,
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
                if let Some(host) = host_for(&org) {
                    let linked = linked_for(&org);
                    if at != host && takes_over(item.chief_here, &at, &linked) {
                        steps.push(Step::Move(ShareMove {
                            org: org.clone(),
                            project: item.project.clone(),
                            host,
                        }));
                    }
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

pub(super) async fn reconcile(core: &Arc<Core>, mut registry: ShareRegistry) {
    if !core
        .servers()
        .list()
        .iter()
        .any(|server| server.remote.core_id().is_some())
    {
        return;
    }
    let _running = core.peer().shares.running.lock().await;
    let linked = linked(core);
    if move_renamed(core, &registry, &linked).await {
        let Some(again) = shares::refresh(core).await else {
            return;
        };
        registry = again;
    }
    let held = held(core);
    *core.peer().shares.held.locked() = held.clone();
    if plan_with(
        &held,
        &registry,
        |org| host_for_org(core, org),
        |org| linked_for_org(core, org),
        &renaming(core),
    )
    .is_empty()
    {
        if auto_connect_inner(core, &registry).await {
            super::super::peer::changed(core);
            told(core);
            core.changed(What::Read(Topic::Boards));
        }
        return;
    }
    let Some(registry) = shares::refresh(core).await else {
        return;
    };
    let mut followed = false;
    for step in plan_with(
        &held,
        &registry,
        |org| host_for_org(core, org),
        |org| linked_for_org(core, org),
        &renaming(core),
    ) {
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
        super::super::peer::changed(core);
        told(core);
        if auto_connected {
            core.changed(What::Read(Topic::Boards));
        }
    }
}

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

#[cfg(test)]
pub(super) fn takes_before_rename(
    old: &str,
    takeover: &Takeover,
    registry: &ShareRegistry,
    host: &str,
) -> Vec<ShareMove> {
    takes_before_rename_with(old, takeover, registry, |_| Some(host.to_owned()))
}

fn takes_before_rename_with(
    old: &str,
    takeover: &Takeover,
    registry: &ShareRegistry,
    host_for: impl Fn(&str) -> Option<String>,
) -> Vec<ShareMove> {
    if !takeover.home {
        return Vec::new();
    }
    (registry.orgs.iter())
        .filter_map(|list| {
            let host = host_for(&list.org)?;
            let mine = (list.mine.iter()).find(|mine| mine.project == old)?;
            let takes = takes_over(takeover.chief_here, &mine.host, &takeover.linked);
            (mine.host != host && takes).then(|| ShareMove {
                org: list.org.clone(),
                project: old.to_owned(),
                host,
            })
        })
        .collect()
}

async fn move_renamed(core: &Arc<Core>, registry: &ShareRegistry, linked: &[String]) -> bool {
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
            for share in takes_before_rename_with(&rename.from, takeover, registry, |org| {
                host_for_org(core, org)
            }) {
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

pub(super) fn chain(pending: &mut Vec<(String, String)>, renamed: &[(String, String)]) {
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
