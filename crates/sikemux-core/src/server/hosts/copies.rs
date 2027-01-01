//! What the account's other hosts hold of its projects (ADR 0023). Each host tells every linked
//! host its projects when a link comes up and whenever they change, and keeps what the others
//! told it, so it can show one project for each repository, with a copy on each host that
//! holds one.

use crate::server::agent_now::AgentNowCore;
use crate::server::changed::ChangedCore;
use crate::server::chat_state::ChatParts;
use crate::server::device_view::DeviceViewCore;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use sikemux_process::sync::Locked;
use sikemux_view::workspace::{
    ChiefHome, ProjectCopy, ProjectElsewhere, ProjectGit, ProjectInfo, Workspace,
};

use super::super::changed::What;
use super::super::kept::Kept;
use super::super::wake::Wake;
use super::super::Core;
use super::calls::{self as asks, params_of, HostAsk};
use super::link::Answer;
use super::mirror::{self, HeldMirror};
use super::{ask, ASK_WAIT};

const KEPT_FILE: &str = "host-copies.json";

/// Per-repo checkout availability advertised by a host inside a multi-repo project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HeldRepo {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_repo_id: Option<String>,
}

/// One project of a host, as it tells the others.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Held {
    id: String,
    name: String,
    path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root_commit: Option<String>,
    /// Identities of all locally cloned repositories attached to this project, so peer hosts can
    /// route multi-repo and org-linked spawns even when `project.identity` is `orgproj:` or `ws:`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    repo_identities: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    repo_root_commits: Vec<String>,
    /// Structured per-repo availability for multi-repo projects (attached repo IDs/aliases/identities).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    repos: Vec<HeldRepo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git: Option<ProjectGit>,
    /// The project's chief on that host, by agent id, once it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chief: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    chief_count: u32,
    /// When the person last wrote to that chief, in Unix milliseconds, or 0 if never.
    #[serde(default, skip_serializing_if = "never")]
    chief_wrote: u64,
    /// The lowest id that host gave none of the entries it keeps, the same on each of its
    /// projects.
    #[serde(default, skip_serializing_if = "never")]
    ids_from: u64,
    /// That host holds a copy of the record the project's home sent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    copy: bool,
}

fn never(at: &u64) -> bool {
    *at == 0
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

/// A host's chief of a project, as it counts.
struct Rank<'a> {
    count: u32,
    wrote: u64,
    host: &'a str,
}

impl Rank<'_> {
    /// The higher count wins. Between equal counts the one the person wrote to last wins, so the
    /// chief they are using stays, and only then the host with the lower key, so every host
    /// picks the same one.
    fn over(&self, other: &Rank) -> bool {
        fn key<'b>(rank: &Rank<'b>) -> (u32, u64, std::cmp::Reverse<&'b str>) {
            (rank.count, rank.wrote, std::cmp::Reverse(rank.host))
        }
        key(self) > key(other)
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct HeldParams {
    projects: Vec<Held>,
    /// Warm mirrors cached under `<data_dir>/host-projects/` and `<data_dir>/host-workspaces/`.
    /// Advertised separately from `projects` so placement sees `warm_repo: true` without adding
    /// cached mirrors to the sidebar.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    mirrors: Vec<HeldMirror>,
}

type ToldCopies = (Vec<Held>, Vec<HeldMirror>);

pub(crate) struct Copies {
    /// What each linked host last said it holds, by its key.
    heard: Mutex<BTreeMap<String, Vec<Held>>>,
    /// Warm mirrors each linked host advertised, by its key.
    mirrors: Mutex<BTreeMap<String, Vec<HeldMirror>>>,
    kept: Kept,
    /// What this host last told each linked host (projects, mirrors), by its key.
    told: Mutex<BTreeMap<String, ToldCopies>>,
    /// This host's projects or mirrors may have changed since the linked hosts were told.
    pub(crate) wake: Wake,
}

impl Copies {
    pub(super) fn new(data_dir: Option<&Path>) -> Self {
        let kept = Kept::new(data_dir, KEPT_FILE);
        let mut heard: BTreeMap<String, Vec<Held>> = kept.load();
        let mut pruned = false;
        for projects in heard.values_mut() {
            let before = projects.len();
            projects.retain(|held| !crate::server::workspace::is_managed_host_mirror(&held.path));
            if projects.len() != before {
                pruned = true;
            }
        }
        if pruned {
            kept.save(&heard);
        }
        Self {
            heard: Mutex::new(heard),
            mirrors: Mutex::default(),
            kept,
            told: Mutex::default(),
            wake: Wake::default(),
        }
    }

    /// The highest chief count a linked host told for the repository `identity`.
    pub(crate) fn chief_count(&self, identity: &str) -> u32 {
        (self.heard.locked().values().flatten())
            .filter(|held| held.identity.as_deref() == Some(identity))
            .map(|held| held.chief_count)
            .max()
            .unwrap_or_default()
    }

    /// The chiefs `host` said it holds: each one's repository, agent id and count.
    pub(super) fn chiefs_on(&self, host: &str) -> Vec<(String, String, u32)> {
        (self.heard.locked().get(host).into_iter().flatten())
            .filter_map(|held| {
                Some((
                    held.identity.clone()?,
                    held.chief.clone()?,
                    held.chief_count,
                ))
            })
            .collect()
    }

    /// Whether `host` holds a warm copy (either an open project or a cached remote mirror) of the
    /// repository/workspace identified by `identity` or `root_commit`.
    pub(crate) fn has_repo(
        &self,
        host: &str,
        identity: Option<&str>,
        root_commit: Option<&str>,
    ) -> bool {
        self.has_attached_repo(host, None, identity, root_commit, None)
    }

    /// Whether `host` holds a warm copy of a specific repository, matching by git `identity`,
    /// `root_commit`, or attached repo alias/ID within the matching `project_identity`.
    pub(crate) fn has_attached_repo(
        &self,
        host: &str,
        project_identity: Option<&str>,
        identity: Option<&str>,
        root_commit: Option<&str>,
        repo_alias: Option<&str>,
    ) -> bool {
        let alias = repo_alias.map(str::trim).filter(|value| !value.is_empty());
        let in_projects = self
            .heard
            .locked()
            .get(host)
            .into_iter()
            .flatten()
            .any(|held| {
                let by_identity = identity.is_some_and(|id| {
                    held.identity.as_deref() == Some(id)
                        || held.repo_identities.iter().any(|rid| rid == id)
                        || held
                            .repos
                            .iter()
                            .any(|repo| repo.identity.as_deref() == Some(id))
                });
                let by_root = root_commit.is_some_and(|root| {
                    held.root_commit.as_deref() == Some(root)
                        || held.repo_root_commits.iter().any(|rc| rc == root)
                        || held
                            .repos
                            .iter()
                            .any(|repo| repo.root_commit.as_deref() == Some(root))
                });
                let by_project_repo = project_identity
                    .is_some_and(|pid| held.identity.as_deref() == Some(pid))
                    && alias.is_some_and(|wanted| {
                        held.repos.iter().any(|repo| {
                            repo.name.eq_ignore_ascii_case(wanted)
                                || repo.id == wanted
                                || repo.org_repo_id.as_deref() == Some(wanted)
                        })
                    });
                by_identity || by_root || by_project_repo
            });
        if in_projects {
            return true;
        }
        self.mirrors
            .locked()
            .get(host)
            .into_iter()
            .flatten()
            .any(|mirror| {
                identity.is_some_and(|id| mirror.identity.as_deref() == Some(id))
                    || root_commit.is_some_and(|root| mirror.root_commit.as_deref() == Some(root))
            })
    }

    #[cfg(test)]
    pub(crate) fn set_held_for_test(&self, host: &str, held: Vec<Held>) {
        self.heard.locked().insert(host.to_owned(), held);
    }

    #[cfg(test)]
    pub(crate) fn set_mirrors_for_test(&self, host: &str, mirrors: Vec<HeldMirror>) {
        self.mirrors.locked().insert(host.to_owned(), mirrors);
    }

    /// The linked hosts that said they hold the repository `identity`.
    pub(super) fn holders(&self, identity: &str) -> Vec<String> {
        (self.heard.locked().iter())
            .filter(|(_, held)| {
                (held.iter()).any(|held| held.identity.as_deref() == Some(identity))
            })
            .map(|(host, _)| host.clone())
            .collect()
    }

    /// `host`'s project of the repository `identity`, by its id there.
    pub(super) fn project_on(&self, host: &str, identity: &str) -> Option<String> {
        let heard = self.heard.locked();
        let mut fallback = None;
        for held in heard
            .get(host)
            .into_iter()
            .flatten()
            .filter(|held| held.identity.as_deref() == Some(identity))
        {
            if !sikemux_view::workspace::is_worktree_path(&held.path) {
                return Some(held.id.clone());
            }
            fallback.get_or_insert_with(|| held.id.clone());
        }
        fallback
    }

    /// The linked hosts that said they hold a copy of the record of the repository `identity`.
    pub(super) fn with_copy(&self, identity: &str) -> Vec<String> {
        (self.heard.locked().iter())
            .filter(|(_, held)| {
                (held.iter()).any(|held| held.identity.as_deref() == Some(identity) && held.copy)
            })
            .map(|(host, _)| host.clone())
            .collect()
    }

    /// Whether `host` said it holds any project.
    pub(super) fn holds(&self, host: &str) -> bool {
        self.heard
            .locked()
            .get(host)
            .is_some_and(|held| !held.is_empty())
    }

    /// Whether `host` has said what it holds since it was linked.
    pub(super) fn heard_from(&self, host: &str) -> bool {
        self.heard.locked().contains_key(host)
    }

    /// `host` is reached again, so it is told this host's projects afresh.
    pub(super) fn reached(&self, host: &str) {
        self.told.locked().remove(host);
        self.wake.now();
    }

    pub(super) fn forget(&self, host: &str) {
        self.told.locked().remove(host);
        self.mirrors.locked().remove(host);
        let save = {
            let mut heard = self.heard.locked();
            heard.remove(host).and_then(|_| self.kept.prepare(&*heard))
        };
        if let Some(save) = save {
            save.write_blocking();
        }
    }

    /// Adds the copies the linked hosts hold to `workspace`: each under this host's project of
    /// the same repository, else in a project of its own among those only elsewhere.
    pub(crate) fn fold(&self, core: &Core, workspace: &mut Workspace) {
        let heard = self.heard.locked().clone();
        for link in core.servers().all_links() {
            let Some(held) = heard.get(&link.id) else {
                continue;
            };
            let away = core.hosts().connected(&link.id).is_none();
            fold_held(workspace, &link.id, &link.name, away, held);
        }
        for here in &mut workspace.projects {
            here.chief_home = self.home_of(core, here);
        }
    }

    /// The linked host whose chief of `project`'s repository outranks this host's own, if any:
    /// the project's home, which keeps its record.
    pub(crate) fn home_of(&self, core: &Core, project: &ProjectInfo) -> Option<ChiefHome> {
        let identity = project.identity.as_deref()?;
        self.home_by(core, project, &[identity])
    }

    /// The project's home as `home_of` finds it, with a linked host's copy known by any of
    /// `identities` counted as the same repository.
    pub(crate) fn home_by(
        &self,
        core: &Core,
        project: &ProjectInfo,
        identities: &[&str],
    ) -> Option<ChiefHome> {
        if self.heard.locked().is_empty() {
            return None;
        }
        let me = core.servers().any_core_id().unwrap_or_default();
        let mut best = project.chief.as_ref().map(|chief| Rank {
            count: project.chief_count,
            wrote: crate::server::chief::person_wrote_at(core, chief).unwrap_or(0),
            host: me.as_str(),
        });
        let links = core.servers().all_links();
        let winner = {
            let heard = self.heard.locked();
            let mut home = None;
            for link in &links {
                for held in heard.get(&link.id).into_iter().flatten().filter(|held| {
                    (held.identity.as_deref()).is_some_and(|known| identities.contains(&known))
                }) {
                    let Some(chief) = held.chief.as_ref() else {
                        continue;
                    };
                    let theirs = Rank {
                        count: held.chief_count,
                        wrote: held.chief_wrote,
                        host: &link.id,
                    };
                    if best.as_ref().is_none_or(|best| theirs.over(best)) {
                        best = Some(theirs);
                        home = Some((link.id.clone(), link.name.clone(), chief.clone()));
                    }
                }
            }
            home
        };
        let (host, host_name, agent_id) = winner?;
        Some(ChiefHome {
            away_since: core.hosts().away_since(&host),
            host,
            host_name,
            agent_id,
        })
    }
}

fn insert_copy(copies: &mut Vec<ProjectCopy>, copy: ProjectCopy) {
    if !sikemux_view::workspace::is_worktree_path(&copy.path) {
        if let Some(at) = copies
            .iter()
            .position(|existing| sikemux_view::workspace::is_worktree_path(&existing.path))
        {
            copies.insert(at, copy);
            return;
        }
    }
    copies.push(copy);
}

fn fold_held(workspace: &mut Workspace, host_id: &str, host_name: &str, away: bool, held: &[Held]) {
    for project in held {
        if crate::server::workspace::is_managed_host_mirror(&project.path) {
            continue;
        }
        let is_wt = sikemux_view::workspace::is_worktree_path(&project.path);
        let name = sikemux_view::workspace::canonical_project_name(
            &project.name,
            &project.path,
            project.identity.as_deref(),
        );
        let copy = ProjectCopy {
            host: host_id.to_owned(),
            host_name: host_name.to_owned(),
            project: project.id.clone(),
            name: name.clone(),
            path: project.path.clone(),
            git: project.git.clone(),
            away,
        };
        let Some(identity) = &project.identity else {
            workspace.elsewhere.push(ProjectElsewhere {
                name,
                identity: None,
                copies: vec![copy],
            });
            continue;
        };
        let same = |known: &Option<String>| known.as_ref() == Some(identity);
        if let Some(here) = (workspace.projects.iter_mut()).find(|here| same(&here.identity)) {
            insert_copy(&mut here.copies, copy);
        } else if let Some(there) =
            (workspace.elsewhere.iter_mut()).find(|there| same(&there.identity))
        {
            if !is_wt
                && there
                    .copies
                    .first()
                    .is_some_and(|first| sikemux_view::workspace::is_worktree_path(&first.path))
            {
                there.name = name;
            }
            insert_copy(&mut there.copies, copy);
        } else {
            workspace.elsewhere.push(ProjectElsewhere {
                name,
                identity: Some(identity.clone()),
                copies: vec![copy],
            });
        }
    }
}

/// Whether this host holds a copy of the record of the repository `identity` that its home sent.
pub(super) fn holds_copy(core: &Core, identity: &str) -> bool {
    super::super::board::record::is_copy(core, identity)
        || super::super::memory::is_copy(core, identity)
}

/// This host's projects, as it tells the others.
fn held_here(core: &Core) -> Vec<Held> {
    let ids_from = crate::server::memory::free_here(core);
    (core.workspaces().projects().into_iter())
        .filter(|project| !crate::server::workspace::is_managed_host_mirror(&project.path))
        .map(|project| {
            let path_str = project.path.to_string_lossy();
            let git = core.git().shown(&path_str).1;
            let root_commit = crate::git::remote::root_commit(&path_str);
            let mut repo_identities = Vec::new();
            let mut repo_root_commits = Vec::new();
            let mut repos = Vec::new();
            for (repo, repo_path) in project.local_repos() {
                if !repo_path.is_dir() || !crate::git::is_git_repo(repo_path) {
                    continue;
                }
                let repo_str = repo_path.to_string_lossy();
                let resolved_identity = repo
                    .identity
                    .clone()
                    .or_else(|| crate::git::remote::project_identity(&repo_str));
                if let Some(id) = resolved_identity.as_ref() {
                    if !repo_identities.contains(id) {
                        repo_identities.push(id.clone());
                    }
                }
                let resolved_root = if repo_path == project.path.as_path() {
                    root_commit.clone()
                } else {
                    crate::git::remote::root_commit(&repo_str)
                };
                if let Some(rc) = resolved_root.as_ref() {
                    if !repo_root_commits.contains(rc) {
                        repo_root_commits.push(rc.clone());
                    }
                }
                repos.push(HeldRepo {
                    id: repo.id.clone(),
                    name: repo.name.clone(),
                    identity: resolved_identity,
                    root_commit: resolved_root,
                    org_repo_id: repo.org_repo_id.clone(),
                });
            }
            let name = sikemux_view::workspace::canonical_project_name(
                &project.name,
                &project.path,
                project.identity.as_deref(),
            );
            Held {
                git,
                id: project.id,
                name,
                path: project.path,
                copy: (project.identity.as_deref())
                    .is_some_and(|identity| holds_copy(core, identity)),
                root_commit,
                identity: project.identity,
                repo_identities,
                repo_root_commits,
                repos,
                chief_count: project.chief_count,
                chief_wrote: (project.chief.as_deref())
                    .and_then(|chief| crate::server::chief::person_wrote_at(core, chief))
                    .unwrap_or(0),
                chief: project.chief,
                ids_from,
            }
        })
        .collect()
}

/// Tells each linked host in reach this host's projects, when they changed since it was last
/// told.
pub(crate) fn share(core: &Arc<Core>) {
    let reached: Vec<String> = core
        .hosts()
        .state
        .locked()
        .connections
        .keys()
        .cloned()
        .collect();
    if reached.is_empty() {
        return;
    }
    let held = held_here(core);
    let mirrors = core
        .config()
        .data_dir
        .as_deref()
        .map(mirror::scan_mirrors)
        .unwrap_or_default();
    let payload = (held, mirrors);
    let told = core.hosts().copies.told.locked().clone();
    for host in reached {
        if told.get(&host) == Some(&payload) {
            continue;
        }
        core.hosts()
            .copies
            .told
            .locked()
            .insert(host.clone(), payload.clone());
        let (core, payload) = (core.clone(), payload.clone());
        tokio::spawn(async move {
            let params = params_of::<asks::Copies>(&HeldParams {
                projects: payload.0.clone(),
                mirrors: payload.1.clone(),
            });
            let sent = ask(&core, &host, asks::Copies::METHOD, params, None, ASK_WAIT).await;
            if sent.is_err_and(|failed| failed.passing()) {
                let mut told = core.hosts().copies.told.locked();
                if told.get(&host) == Some(&payload) {
                    told.remove(&host);
                }
            }
        });
    }
}

/// `host` told this one what it holds.
pub(super) fn heard(core: &Core, host: &str, mut params: HeldParams) -> Answer {
    params
        .projects
        .retain(|held| !crate::server::workspace::is_managed_host_mirror(&held.path));
    let copies = &core.hosts().copies;
    copies
        .mirrors
        .locked()
        .insert(host.to_owned(), params.mirrors);
    let (changed, save) = {
        let mut heard = copies.heard.locked();
        let changed = heard.get(host) != Some(&params.projects);
        let save = if changed {
            heard.insert(host.to_owned(), params.projects);
            copies.kept.prepare(&*heard)
        } else {
            None
        };
        (changed, save)
    };
    if let Some(save) = save {
        save.write_blocking();
    }
    let ids_from = (copies.heard.locked().values().flatten())
        .map(|held| held.ids_from)
        .max();
    crate::server::memory::free_elsewhere(core, ids_from.unwrap_or_default());
    if changed {
        super::rehome::follow(core, host);
        stand_down(core);
        core.changed(What::View);
    }
    if let Some(core) = core.arc() {
        super::record::heard_holds(&core, host);
    }
    Ok(serde_json::Value::Null)
}

/// A chief's turn ended, so it may stand down now if it was waiting to.
pub(crate) fn chief_rested(core: &Core, agent_id: &str) {
    if crate::server::chief::is_chief(core, agent_id) {
        stand_down(core);
        super::chief_copy::send(core, agent_id);
    }
}

/// Stands this host's chiefs down where another host's outranks them, as when two hosts each
/// made one. Each closes once it is out of its turn, and its chat stays in Recent.
fn stand_down(core: &Core) {
    for project in core.workspace_view().projects {
        let (Some(chief), Some(home)) = (project.chief, project.chief_home) else {
            continue;
        };
        if core.chats().at_work(&chief) || core.agent_now(&chief).mid_turn() {
            continue;
        }
        if let Err(error) = core.workspaces().stand_down(&project.id) {
            eprintln!(
                "sikemux core: @Chief of {} did not stand down: {error}",
                project.name
            );
            continue;
        }
        let folder = project.path.to_string_lossy();
        super::super::triggers::stood_down(core, project.identity.as_deref(), &folder, &chief);
        if core.workspaces().agent(&chief).is_some() {
            if let Err(error) = super::super::workspace::close(core, &[chief]) {
                eprintln!("sikemux core: the stood-down @Chief did not close: {error}");
            }
        }
        eprintln!(
            "sikemux core: @Chief of {} stood down for {}'s",
            project.name, home.host_name
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::remote::StoredLink;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;
    use sikemux_calls::remote::AdmittedBy;

    fn held(id: &str, name: &str, path: &str, identity: Option<&str>, copy: bool) -> Held {
        Held {
            id: id.into(),
            name: name.into(),
            path: PathBuf::from(path),
            identity: identity.map(str::to_owned),
            root_commit: None,
            repo_identities: Vec::new(),
            repo_root_commits: Vec::new(),
            repos: Vec::new(),
            git: None,
            chief: None,
            chief_count: 0,
            chief_wrote: 0,
            ids_from: 0,
            copy,
        }
    }

    #[tokio::test]
    async fn managed_host_mirrors_never_leak_into_elsewhere_or_copies_while_remote_projects_stay() {
        let data_dir = tempfile::tempdir().expect("tempdir");
        let peer_id = "e541fbff2eccd2bc8776ecb571f812085bdef2b5e5017851645c99eac13de4c3";

        // Seed a stale host-copies.json containing a leaked host-projects mirror with a fresh
        // ws: identity and copy: false, alongside a legitimate remote-only project.
        let stale: BTreeMap<String, Vec<Held>> = BTreeMap::from([(
            peer_id.to_owned(),
            vec![
                held(
                    "leaked-id",
                    "personal-records-2943e4a3f0a9",
                    "/home/nodelike/.local/share/com.nodelike.sikemux/host-projects/personal-records-2943e4a3f0a9",
                    Some("ws:11111111-2222-3333-4444-555555555555"),
                    false,
                ),
                held(
                    "solo-id",
                    "solo-remote",
                    "/home/nodelike/proj/pers/solo-remote",
                    Some("ws:99999999-aaaa-bbbb-cccc-dddddddddddd"),
                    false,
                ),
            ],
        )]);
        std::fs::write(
            data_dir.path().join(KEPT_FILE),
            serde_json::to_vec(&stale).expect("encode stale host-copies"),
        )
        .expect("write stale host-copies");

        let core = Core::new(Default::default(), Some(data_dir.path())).expect("core");
        {
            let primary = core.servers().primary();
            let mut inner = primary.remote.inner.locked();
            inner.stored.owner = Some("user_2test".into());
            inner.stored.enabled = true;
        }
        core.servers()
            .primary()
            .remote
            .add_link(
                StoredLink {
                    id: peer_id.to_owned(),
                    name: "nexus".into(),
                    platform: "linux".into(),
                    kind: None,
                    addresses: Vec::new(),
                    linked_at: 0,
                    last_seen: None,
                },
                AdmittedBy::Ticket,
            )
            .expect("add link");

        let local_repo = data_dir.path().join("personal-records");
        std::fs::create_dir_all(&local_repo).expect("local repo dir");
        let added =
            crate::server::workspace::add_project(&core, AddProjectParams::at(local_repo.clone()))
                .await
                .expect("add local project");
        core.workspaces().set_identities(vec![(
            added.path.clone(),
            Some("github.com/nodelike/personal-records".into()),
        )]);

        // Startup load must self-heal the persisted host-copies.json immediately.
        let mut on_boot = core.workspaces().view();
        core.hosts().copies.fold(&core, &mut on_boot);
        assert_eq!(on_boot.elsewhere.len(), 1);
        assert_eq!(on_boot.elsewhere[0].name, "solo-remote");
        let persisted: BTreeMap<String, Vec<Held>> = serde_json::from_slice(
            &std::fs::read(data_dir.path().join(KEPT_FILE)).expect("read cleaned host-copies"),
        )
        .expect("decode cleaned host-copies");
        assert_eq!(persisted[peer_id].len(), 1);
        assert_eq!(persisted[peer_id][0].name, "solo-remote");

        // An un-upgraded peer re-sending managed mirrors (Unix, Windows, host-workspaces) must
        // never re-introduce duplicates into elsewhere or project.copies, while legitimate
        // remote projects (both matching-identity copies and remote-only ws: projects) remain.
        heard(
            &core,
            peer_id,
            HeldParams {
                projects: vec![
                    held(
                        "leaked-unix",
                        "personal-records-2943e4a3f0a9",
                        "/home/nodelike/.local/share/com.nodelike.sikemux/host-projects/personal-records-2943e4a3f0a9",
                        Some("ws:22222222-3333-4444-5555-666666666666"),
                        false,
                    ),
                    held(
                        "leaked-win",
                        "personal-records-2943e4a3f0a9",
                        r"C:\Users\dev\AppData\Roaming\com.nodelike.sikemux\host-projects\personal-records-2943e4a3f0a9",
                        Some("github.com/nodelike/personal-records"),
                        true,
                    ),
                    held(
                        "leaked-ws",
                        "agent-1",
                        "/home/nodelike/.local/share/com.nodelike.sikemux/host-workspaces/scratch-0123456789ab/agent-1",
                        Some("ws:33333333-4444-5555-6666-777777777777"),
                        false,
                    ),
                    held(
                        "real-copy",
                        "personal-records",
                        "/home/nodelike/proj/pers/personal-records",
                        Some("github.com/nodelike/personal-records"),
                        false,
                    ),
                    held(
                        "solo-id",
                        "solo-remote",
                        "/home/nodelike/proj/pers/solo-remote",
                        Some("ws:99999999-aaaa-bbbb-cccc-dddddddddddd"),
                        false,
                    ),
                ],
                mirrors: Vec::new(),
            },
        )
        .expect("heard");

        let mut folded = core.workspaces().view();
        core.hosts().copies.fold(&core, &mut folded);

        assert_eq!(folded.elsewhere.len(), 1);
        assert_eq!(folded.elsewhere[0].name, "solo-remote");
        assert_eq!(folded.projects.len(), 1);
        assert_eq!(folded.projects[0].copies.len(), 1);
        assert_eq!(
            folded.projects[0].copies[0].path,
            PathBuf::from("/home/nodelike/proj/pers/personal-records")
        );

        // Producer-side held_here must also exclude any managed mirror even if added directly.
        let mirror_dir = data_dir
            .path()
            .join("host-projects")
            .join("personal-records-2943e4a3f0a9");
        std::fs::create_dir_all(&mirror_dir).expect("mirror dir");
        let _ = crate::server::workspace::add_project(&core, AddProjectParams::at(mirror_dir))
            .await
            .expect("add mirror directly");
        let advertised = held_here(&core);
        assert_eq!(advertised.len(), 1);
        let expected_local_repo =
            sikemux_process::files::real_path(&local_repo).expect("canonical local repo");
        assert_eq!(advertised[0].path, expected_local_repo);
        assert_eq!(advertised[0].path, added.path);
    }

    #[test]
    fn fold_held_prefers_main_checkout_name_and_order_over_worktree_entry() {
        let mut workspace = Workspace::default();
        let projects = vec![
            held(
                "wt-id",
                "feat-2-pm-executive-workflow-pptx",
                "/home/nodelike/proj/pers/sikemux.worktrees/feat-2-pm-executive-workflow-pptx",
                Some("github.com/nodelike/sikemux"),
                false,
            ),
            held(
                "main-id",
                "sikemux",
                "/home/nodelike/proj/pers/sikemux",
                Some("github.com/nodelike/sikemux"),
                false,
            ),
        ];

        fold_held(&mut workspace, "temple", "temple", false, &projects);

        assert_eq!(workspace.elsewhere.len(), 1);
        let row = &workspace.elsewhere[0];
        assert_eq!(row.name, "sikemux");
        assert_eq!(row.copies.len(), 2);
        assert_eq!(row.copies[0].project, "main-id");
        assert_eq!(row.copies[0].name, "sikemux");
        assert_eq!(row.copies[1].project, "wt-id");
        assert_eq!(row.copies[1].name, "sikemux");
    }

    #[test]
    fn fold_held_normalizes_solo_worktree_elsewhere_entry() {
        let mut workspace = Workspace::default();
        let projects = vec![held(
            "wt-id",
            "feat-2-pm-executive-workflow-pptx",
            "/home/nodelike/proj/pers/sikemux.worktrees/feat-2-pm-executive-workflow-pptx",
            Some("github.com/nodelike/sikemux"),
            false,
        )];

        fold_held(&mut workspace, "temple", "temple", false, &projects);

        assert_eq!(workspace.elsewhere.len(), 1);
        assert_eq!(workspace.elsewhere[0].name, "sikemux");
        assert_eq!(workspace.elsewhere[0].copies[0].name, "sikemux");
    }

    #[test]
    fn copies_tracks_per_repo_availability_in_multi_repo_project() {
        let copies = Copies::new(None);
        let mut peer_project = held(
            "proj-ops",
            "Ops",
            "/work/ops",
            Some("org:org-1/proj-ops"),
            false,
        );
        peer_project.repo_identities = vec!["github.com/acme/runbooks".into()];
        peer_project.repos = vec![HeldRepo {
            id: "r-runbooks".into(),
            name: "runbooks".into(),
            identity: Some("github.com/acme/runbooks".into()),
            root_commit: None,
            org_repo_id: Some("org-repo-runbooks".into()),
        }];

        let mut shed_project = held(
            "proj-ops",
            "Ops",
            "/shed/ops",
            Some("org:org-1/proj-ops"),
            false,
        );
        shed_project.repo_identities = vec!["github.com/acme/terraform".into()];
        shed_project.repos = vec![HeldRepo {
            id: "r-tf".into(),
            name: "terraform".into(),
            identity: Some("github.com/acme/terraform".into()),
            root_commit: None,
            org_repo_id: Some("org-repo-tf".into()),
        }];

        copies.set_held_for_test("peer-mac", vec![peer_project]);
        copies.set_held_for_test("shed-eu", vec![shed_project]);

        assert!(copies.has_attached_repo(
            "peer-mac",
            Some("org:org-1/proj-ops"),
            Some("github.com/acme/runbooks"),
            None,
            Some("runbooks"),
        ));
        assert!(!copies.has_attached_repo(
            "peer-mac",
            Some("org:org-1/proj-ops"),
            Some("github.com/acme/terraform"),
            None,
            Some("terraform"),
        ));
        assert!(copies.has_attached_repo(
            "shed-eu",
            Some("org:org-1/proj-ops"),
            Some("github.com/acme/terraform"),
            None,
            Some("terraform"),
        ));
        // Alias match inside the same org project also works even before identity is resolved.
        assert!(copies.has_attached_repo(
            "shed-eu",
            Some("org:org-1/proj-ops"),
            None,
            None,
            Some("terraform"),
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn settle_and_home_by_do_not_deadlock() {
        use crate::server::serving::ServeParts as _;

        let dir = tempfile::tempdir().expect("tempdir");
        let core = Core::new(
            sikemux_wire::protocol::BuildIdentity::default(),
            Some(dir.path()),
        )
        .expect("core");
        core.servers().primary().remote.stand_in(
            iroh::SecretKey::generate(),
            Some("user_2deadlockTest"),
            Vec::new(),
        );
        core.servers().primary().remote.listen_on_loopback();
        crate::server::remote::set_enabled(&core, true)
            .await
            .expect("enable remote");
        let (window, _frames) =
            crate::server::connection::ClientConn::inside(&core, crate::server::access::Peer::App);
        core.window().register(window);

        let peer_id = iroh::SecretKey::generate().public().to_string();
        core.servers()
            .primary()
            .remote
            .add_link(
                StoredLink {
                    id: peer_id.clone(),
                    name: "temple".into(),
                    platform: "linux".into(),
                    kind: None,
                    linked_at: 1,
                    last_seen: Some(1),
                    addresses: Vec::new(),
                },
                AdmittedBy::ThisHost,
            )
            .expect("add link");
        let mut peer_project = held(
            "proj-1",
            "sikemux",
            "/tmp/sikemux",
            Some("github.com/nodelike/sikemux"),
            false,
        );
        peer_project.chief = Some("agent-chief-1".into());
        peer_project.chief_count = 5;
        peer_project.chief_wrote = 100;
        core.hosts()
            .copies
            .set_held_for_test(&peer_id, vec![peer_project]);
        // Prevent settle from spawning real dials while still exercising the full
        // `hosts.state` + `copies.holds` / `copies.heard_from` path.
        core.hosts().state.locked().dialing.insert(peer_id.clone());

        let local_repo = dir.path().join("sikemux");
        std::fs::create_dir_all(&local_repo).expect("local repo dir");
        let added = crate::server::workspace::add_project(&core, AddProjectParams::at(local_repo))
            .await
            .expect("add local project");
        core.workspaces().set_identities(vec![(
            added.path.clone(),
            Some("github.com/nodelike/sikemux".into()),
        )]);
        let project = core
            .workspaces()
            .view()
            .projects
            .into_iter()
            .next()
            .expect("local project");

        let barrier = Arc::new(std::sync::Barrier::new(2));
        let core_a = core.clone();
        let barrier_a = barrier.clone();
        let settler = tokio::task::spawn_blocking(move || {
            barrier_a.wait();
            for _ in 0..2_000 {
                crate::server::hosts::settle(&core_a);
            }
        });

        let core_b = core.clone();
        let barrier_b = barrier.clone();
        let reader = tokio::task::spawn_blocking(move || {
            barrier_b.wait();
            for _ in 0..2_000 {
                let home = core_b.hosts().copies.home_by(
                    &core_b,
                    &project,
                    &["github.com/nodelike/sikemux"],
                );
                assert_eq!(
                    home.as_ref().map(|h| h.host.as_str()),
                    Some(peer_id.as_str())
                );
            }
        });

        let joined = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let (a, b) = tokio::join!(settler, reader);
            a.expect("settler panicked");
            b.expect("reader panicked");
        })
        .await;
        crate::server::remote::set_enabled(&core, false).await.ok();
        assert!(joined.is_ok(), "settle and home_by deadlocked");
    }
}
