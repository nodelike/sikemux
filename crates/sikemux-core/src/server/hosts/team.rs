//! The agents on linked hosts this host works with: workers its agents
//! started there, and leads there whose workers run here. Each is known by
//! the host it runs on and its agent id, and shown under its own name with
//! the host's. Kept in `host-team.json`, so a team outlives a restart.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sikemux_drivers::policy::OrgAutonomyPolicy;
use sikemux_process::sync::Locked;

use sikemux_view::inbox::{AgentShown, InboxItem};
use sikemux_wire::protocol::{AgentStatus, Attention, PermissionMode};

use super::super::kept::Kept;
use super::super::project_move::{Items, ProjectMove};

const FILE: &str = "host-team.json";
/// How many closed workers on linked hosts are kept, so their leads can reopen them there.
const MAX_CLOSED: usize = 50;
/// Lightweight `(worker_id, parent_id)` lineage kept beyond `MAX_CLOSED` so session artifact
/// queries never lose closed remote workers once their full handoff record rolls off.
const MAX_CLOSED_LEADS: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Role {
    /// An agent here started it on its host.
    Worker,
    /// It started a worker that runs here.
    Lead,
}

/// An agent on a linked host.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Foreign {
    pub agent_id: String,
    /// The key of the host it runs on.
    pub host: String,
    pub name: String,
    pub cli: String,
    /// The project here its team works in.
    pub project: String,
    /// The agent that started it.
    pub parent: Option<String>,
    pub role: Role,
    pub status: AgentStatus,
    /// What its host last said of it; none until it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said: Option<Said>,
    pub active_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_heard: Option<u64>,
    /// The checkout of its lead's project here that its commits come back to.
    pub repo: Option<PathBuf>,
    /// The branch its latest commits came back on and how many there are,
    /// until its next report says so.
    pub landed: Option<(String, usize)>,
    /// The commit its commits last came back to this host at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed_head: Option<String>,
    /// The branch here its commits come back on, kept across its reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// True when the lead's host has no local checkout of the worker's repo; commits stay on the
    /// remote branch (push/PR) instead of bundle-landing into a local checkout.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote_only: bool,
    /// The call that starts it there, while whether it started is not known yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<String>,
    /// The permission mode this worker was last launched or reopened with, so remote reopen
    /// can cap against it just like local reopen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
}

/// What a host says of one of its agents to the hosts that agent's teammates run on: all its
/// own clients show of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Said {
    /// Its row among the agents there.
    pub shown: AgentShown,
    /// What that host's inbox holds about it: what it waits on the person for, and how its
    /// turn went.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<InboxItem>,
    /// Its permission requests, with what each offers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attentions: Vec<Attention>,
}

/// A worker's own checkout here, cut for its lead on another host.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Tree {
    pub agent_id: String,
    /// The repository the checkout is a worktree of.
    pub repo: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    /// The lead's commit it started from.
    pub base: String,
    /// The commit holding the lead's uncommitted changes, when it was sent some: the worker's
    /// own commits come after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_changes: Option<String>,
    /// The commit its work last went back to the lead at.
    pub sent: Option<String>,
    /// True when this checkout is a non-git or 0-commit workspace snapshot rather than a git worktree.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workspace_sync: bool,
    /// True when this workspace snapshot came from a 0-commit git repository.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub zero_commit_git: bool,
    /// Path to the JSON base manifest captured when this workspace snapshot was unpacked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_manifest: Option<PathBuf>,
    /// True when the lead's host has no local checkout of this repository, so commits must not
    /// bundle-land back to the lead and instead complete remotely (keep branch / push + PR).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote_only: bool,
    /// Attached repository alias on the lead's project for remote completion summaries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_alias: Option<String>,
    /// True when the remote worker runs read-only against a shared/local checkout with no
    /// worktree cut, git bundle transfer, or commit return.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
}

/// Org autonomy policy propagated over the remote spawn/reopen wire so dynamically materialized
/// `host-projects/` checkouts enforce org policy even without a local workspace project entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteOrgPolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<OrgAutonomyPolicy>,
    pub cwd: PathBuf,
}

/// Launch options remembered per remote worker on the lead host so remote reopen preserves
/// model, effort, and read-only posture alongside permission mode.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkerSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    agents: Vec<Foreign>,
    trees: Vec<Tree>,
    /// Workers on linked hosts that closed there, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    closed: Vec<Foreign>,
    /// Lightweight `(worker_id, parent_id)` lineage for closed remote workers, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    closed_leads: Vec<(String, String)>,
    /// Wire-propagated org autonomy policies for remote workers running here, keyed by agent id.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    org_policies: HashMap<String, RemoteOrgPolicy>,
    /// Remembered launch specs for remote workers spawned from here, keyed by agent id.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    worker_specs: HashMap<String, WorkerSpec>,
}

pub(crate) struct Team {
    record: Mutex<Record>,
    kept: Kept,
}

impl Team {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let kept = Kept::new(data_dir, FILE);
        Self {
            record: Mutex::new(kept.load()),
            kept,
        }
    }

    fn change<R>(&self, change: impl FnOnce(&mut Record) -> R) -> R {
        let (changed, save) = {
            let mut record = self.record.locked();
            let changed = change(&mut record);
            (changed, self.kept.prepare(&*record))
        };
        if let Some(save) = save {
            save.write_blocking();
        }
        changed
    }

    /// Moves the agents a merging project's team has on other hosts. A project is said by its
    /// id or its folder.
    pub(crate) fn move_project(&self, moving: &ProjectMove, items: &mut Items) {
        let moves = |foreign: &Foreign, items: &mut Items| {
            let folder = match foreign.project == moving.from.id {
                true => &moving.from.folder,
                false => &foreign.project,
            };
            moving.takes(items, folder, &foreign.agent_id)
        };
        if items.looking() {
            let record = self.record.locked();
            for foreign in record.agents.iter().chain(&record.closed) {
                moves(foreign, items);
            }
            return;
        }
        self.change(|record| {
            for foreign in record.agents.iter_mut().chain(&mut record.closed) {
                if moves(foreign, items) {
                    let into = match foreign.project == moving.from.id {
                        true => &moving.into.id,
                        false => &moving.into.folder,
                    };
                    foreign.project.clone_from(into);
                }
            }
        });
    }

    pub(crate) fn rename_project(
        &self,
        old_root: &Path,
        new_root: &Path,
        old_worktrees: &Path,
        new_worktrees: &Path,
    ) {
        let rebase_str = |text: &str| {
            sikemux_process::files::rebase_project_path(
                Path::new(text),
                old_root,
                new_root,
                old_worktrees,
                new_worktrees,
            )
            .map(|rebased| rebased.to_string_lossy().into_owned())
        };
        let rebase_path = |path: &Path| {
            sikemux_process::files::rebase_project_path(
                path,
                old_root,
                new_root,
                old_worktrees,
                new_worktrees,
            )
        };
        self.change(|record| {
            for agent in record.agents.iter_mut().chain(&mut record.closed) {
                if let Some(next) = rebase_str(&agent.project) {
                    agent.project = next;
                }
                if let Some(repo) = agent.repo.as_mut() {
                    if let Some(next) = rebase_path(repo) {
                        *repo = next;
                    }
                }
            }
            for tree in &mut record.trees {
                if let Some(next) = rebase_path(&tree.repo) {
                    tree.repo = next;
                }
                if let Some(next) = rebase_path(&tree.path) {
                    tree.path = next;
                }
            }
            for entry in record.org_policies.values_mut() {
                if let Some(next) = rebase_path(&entry.cwd) {
                    entry.cwd = next;
                }
            }
        });
    }

    pub(crate) fn get(&self, agent_id: &str) -> Option<Foreign> {
        self.record
            .locked()
            .agents
            .iter()
            .find(|agent| agent.agent_id == agent_id)
            .cloned()
    }

    pub(crate) fn get_any(&self, agent_id: &str) -> Option<Foreign> {
        let record = self.record.locked();
        record
            .agents
            .iter()
            .chain(&record.closed)
            .find(|agent| agent.agent_id == agent_id)
            .cloned()
    }

    pub(crate) fn all(&self) -> Vec<Foreign> {
        self.record.locked().agents.clone()
    }

    pub(crate) fn all_including_closed(&self) -> Vec<Foreign> {
        let record = self.record.locked();
        record
            .agents
            .iter()
            .chain(&record.closed)
            .cloned()
            .collect()
    }

    pub(crate) fn ids(&self) -> HashSet<String> {
        self.record
            .locked()
            .agents
            .iter()
            .map(|agent| agent.agent_id.clone())
            .collect()
    }

    pub(crate) fn on(&self, host: &str) -> Vec<Foreign> {
        self.record
            .locked()
            .agents
            .iter()
            .filter(|agent| agent.host == host)
            .cloned()
            .collect()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.record.locked().agents.is_empty()
    }

    pub(crate) fn has_host(&self, host: &str) -> bool {
        self.record
            .locked()
            .agents
            .iter()
            .any(|agent| agent.host == host)
    }

    pub(crate) fn add(&self, foreign: Foreign) {
        self.change(|record| {
            record
                .agents
                .retain(|agent| agent.agent_id != foreign.agent_id);
            if let Some(parent) = &foreign.parent {
                record
                    .closed_leads
                    .retain(|(worker, _)| worker != &foreign.agent_id);
                record
                    .closed_leads
                    .insert(0, (foreign.agent_id.clone(), parent.clone()));
                record.closed_leads.truncate(MAX_CLOSED_LEADS);
            }
            record.agents.push(foreign);
        });
    }

    /// All known `(worker_id, parent_id)` lineage edges across open, closed, and evicted remote
    /// workers.
    pub(crate) fn lead_edges(&self) -> Vec<(String, String)> {
        let record = self.record.locked();
        let mut seen = HashSet::new();
        let mut edges = Vec::new();
        for foreign in record.agents.iter().chain(record.closed.iter()) {
            if let Some(parent) = &foreign.parent {
                if seen.insert(foreign.agent_id.clone()) {
                    edges.push((foreign.agent_id.clone(), parent.clone()));
                }
            }
        }
        for (worker, parent) in &record.closed_leads {
            if seen.insert(worker.clone()) {
                edges.push((worker.clone(), parent.clone()));
            }
        }
        edges
    }

    /// Direct parent/lead of `agent_id`, across active, closed, and evicted remote workers.
    pub(crate) fn lead_of(&self, agent_id: &str) -> Option<String> {
        let record = self.record.locked();
        record
            .agents
            .iter()
            .chain(&record.closed)
            .find(|foreign| foreign.agent_id == agent_id)
            .and_then(|foreign| foreign.parent.clone())
            .or_else(|| {
                record
                    .closed_leads
                    .iter()
                    .find(|(worker, _)| worker == agent_id)
                    .map(|(_, parent)| parent.clone())
            })
    }

    /// Whether `agent_id` is known as an active, closed, or historically recorded remote agent.
    pub(crate) fn knows(&self, agent_id: &str) -> bool {
        let record = self.record.locked();
        record.agents.iter().any(|f| f.agent_id == agent_id)
            || record.closed.iter().any(|f| f.agent_id == agent_id)
            || record.closed_leads.iter().any(|(w, _)| w == agent_id)
    }

    /// Lineage entries for remote workers descending from `lead`, with `active_elsewhere` set
    /// only when the worker is still in `agents` on a currently connected host.
    pub(crate) fn lineage_entries(
        &self,
        lead: &str,
        connected: impl Fn(&str) -> bool,
        limit: usize,
    ) -> Vec<crate::server::names::LineageEntry> {
        if limit == 0 {
            return Vec::new();
        }
        let record = self.record.locked();
        let parent_of = |id: &str| -> Option<&str> {
            record
                .agents
                .iter()
                .chain(&record.closed)
                .find(|f| f.agent_id == id)
                .and_then(|f| f.parent.as_deref())
                .or_else(|| {
                    record
                        .closed_leads
                        .iter()
                        .find(|(w, _)| w == id)
                        .map(|(_, p)| p.as_str())
                })
        };
        let descends = |id: &str| -> bool {
            let mut seen = HashSet::from([id]);
            let mut cursor = id;
            while let Some(parent) = parent_of(cursor) {
                if parent == lead {
                    return true;
                }
                if !seen.insert(parent) {
                    break;
                }
                cursor = parent;
            }
            false
        };
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut push = |entry: crate::server::names::LineageEntry| {
            if out.len() < limit && seen.insert(entry.agent_id.clone()) {
                out.push(entry);
            }
        };
        for foreign in &record.agents {
            if foreign.agent_id != lead && descends(&foreign.agent_id) {
                push(crate::server::names::LineageEntry {
                    agent_id: foreign.agent_id.clone(),
                    name: Some(foreign.name.clone()),
                    lead: foreign.parent.clone(),
                    project: Some(foreign.project.clone()),
                    active_elsewhere: connected(&foreign.host),
                });
            }
        }
        for foreign in &record.closed {
            if foreign.agent_id != lead && descends(&foreign.agent_id) {
                push(crate::server::names::LineageEntry {
                    agent_id: foreign.agent_id.clone(),
                    name: Some(foreign.name.clone()),
                    lead: foreign.parent.clone(),
                    project: Some(foreign.project.clone()),
                    active_elsewhere: false,
                });
            }
        }
        for (worker, parent) in &record.closed_leads {
            if worker != lead && descends(worker) {
                push(crate::server::names::LineageEntry {
                    agent_id: worker.clone(),
                    name: None,
                    lead: Some(parent.clone()),
                    project: None,
                    active_elsewhere: false,
                });
            }
        }
        out
    }

    pub(crate) fn remove(&self, agent_id: &str) -> Option<Foreign> {
        self.change(|record| {
            record.worker_specs.remove(agent_id);
            record.org_policies.remove(agent_id);
            let index = record
                .agents
                .iter()
                .position(|agent| agent.agent_id == agent_id)?;
            Some(record.agents.remove(index))
        })
    }

    /// A worker closed on its host: it is kept among the closed, which its lead may reopen.
    pub(crate) fn close(&self, agent_id: &str) -> Option<Foreign> {
        self.change(|record| {
            let index = (record.agents.iter()).position(|agent| agent.agent_id == agent_id)?;
            let gone = record.agents.remove(index);
            if gone.role == Role::Worker {
                if let Some(parent) = &gone.parent {
                    record
                        .closed_leads
                        .retain(|(worker, _)| worker != &gone.agent_id);
                    record
                        .closed_leads
                        .insert(0, (gone.agent_id.clone(), parent.clone()));
                    record.closed_leads.truncate(MAX_CLOSED_LEADS);
                }
                record
                    .closed
                    .retain(|closed| closed.agent_id != gone.agent_id);
                record.closed.insert(0, gone.clone());
                record.closed.truncate(MAX_CLOSED);
            }
            // Keep worker_specs only for active or reopenable closed workers.
            let active_or_closed: HashSet<&str> = record
                .agents
                .iter()
                .chain(&record.closed)
                .map(|foreign| foreign.agent_id.as_str())
                .collect();
            record
                .worker_specs
                .retain(|id, _| active_or_closed.contains(id.as_str()));
            record.org_policies.remove(agent_id);
            Some(gone)
        })
    }

    /// The newest closed worker of `lead` with the id or name `wanted`, on `host` when given,
    /// that is not running again.
    pub(crate) fn closed_worker(
        &self,
        lead: &str,
        wanted: &str,
        host: Option<&str>,
    ) -> Option<Foreign> {
        let record = self.record.locked();
        (record.closed.iter())
            .filter(|closed| {
                !record
                    .agents
                    .iter()
                    .any(|agent| agent.agent_id == closed.agent_id)
            })
            .find(|closed| {
                closed.parent.as_deref() == Some(lead)
                    && host.is_none_or(|host| closed.host == host)
                    && (closed.agent_id == wanted || closed.name.eq_ignore_ascii_case(wanted))
            })
            .cloned()
    }

    pub(crate) fn remove_host(&self, host: &str) -> Vec<Foreign> {
        self.change(|record| {
            let (gone, kept): (Vec<Foreign>, Vec<Foreign>) = std::mem::take(&mut record.agents)
                .into_iter()
                .partition(|agent| agent.host == host);
            record.agents = kept;
            let (gone_closed, kept_closed): (Vec<Foreign>, Vec<Foreign>) =
                std::mem::take(&mut record.closed)
                    .into_iter()
                    .partition(|closed| closed.host == host);
            record.closed = kept_closed;
            for foreign in gone.iter().chain(&gone_closed) {
                record.worker_specs.remove(&foreign.agent_id);
                record.org_policies.remove(&foreign.agent_id);
                if let Some(parent) = &foreign.parent {
                    record
                        .closed_leads
                        .retain(|(worker, _)| worker != &foreign.agent_id);
                    record
                        .closed_leads
                        .insert(0, (foreign.agent_id.clone(), parent.clone()));
                    record.closed_leads.truncate(MAX_CLOSED_LEADS);
                }
            }
            gone
        })
    }

    /// Changes what is known of an agent, if it is one.
    pub(crate) fn update(&self, agent_id: &str, edit: impl FnOnce(&mut Foreign)) -> bool {
        self.change(|record| {
            match record
                .agents
                .iter_mut()
                .find(|agent| agent.agent_id == agent_id)
            {
                Some(agent) => {
                    edit(agent);
                    true
                }
                None => false,
            }
        })
    }

    pub(crate) fn tree(&self, agent_id: &str) -> Option<Tree> {
        self.record
            .locked()
            .trees
            .iter()
            .find(|tree| tree.agent_id == agent_id)
            .cloned()
    }

    pub(crate) fn trees(&self) -> Vec<Tree> {
        self.record.locked().trees.clone()
    }

    pub(crate) fn add_tree(&self, tree: Tree) {
        self.change(|record| {
            record.trees.retain(|known| known.agent_id != tree.agent_id);
            record.trees.push(tree);
        });
    }

    pub(crate) fn tree_sent(&self, agent_id: &str, head: &str) {
        self.change(|record| {
            if let Some(tree) = record
                .trees
                .iter_mut()
                .find(|tree| tree.agent_id == agent_id)
            {
                tree.sent = Some(head.to_owned());
            }
        });
    }

    /// The worker's commits did not reach its lead, so the next go sends all of them again.
    pub(crate) fn tree_unsent(&self, agent_id: &str) {
        self.change(|record| {
            if let Some(tree) = record
                .trees
                .iter_mut()
                .find(|tree| tree.agent_id == agent_id)
            {
                tree.sent = None;
            }
        });
    }

    pub(crate) fn remove_tree(&self, agent_id: &str) -> Option<Tree> {
        self.change(|record| {
            record.org_policies.remove(agent_id);
            let index = record
                .trees
                .iter()
                .position(|tree| tree.agent_id == agent_id)?;
            Some(record.trees.remove(index))
        })
    }

    pub(crate) fn set_remote_org_policy(&self, agent_id: &str, entry: RemoteOrgPolicy) {
        self.change(|record| {
            record.org_policies.insert(agent_id.to_owned(), entry);
        });
    }

    pub(crate) fn remote_org_policy(&self, agent_id: &str) -> Option<RemoteOrgPolicy> {
        self.record.locked().org_policies.get(agent_id).cloned()
    }

    pub(crate) fn remote_org_policy_for_cwd(&self, cwd: &Path) -> Option<RemoteOrgPolicy> {
        if cwd.as_os_str().is_empty() {
            return None;
        }
        let resolved_cwd = sikemux_process::files::real_path(cwd).ok();
        let record = self.record.locked();
        let mut matches: Vec<(&str, &RemoteOrgPolicy)> = record
            .org_policies
            .iter()
            .filter_map(|(agent_id, entry)| {
                let matched = cwd.starts_with(&entry.cwd)
                    || resolved_cwd.as_deref().is_some_and(|real| {
                        real.starts_with(&entry.cwd)
                            || sikemux_process::files::real_path(&entry.cwd)
                                .ok()
                                .is_some_and(|entry_real| real.starts_with(&entry_real))
                    });
                matched.then_some((agent_id.as_str(), entry))
            })
            .collect();
        // Sort deterministically (most-specific path first, tie-broken by agent_id) and fold
        // every matching entry via `OrgAutonomyPolicy::strictest()` so shared checkouts never
        // depend on HashMap iteration order.
        matches.sort_by(|(id_a, a), (id_b, b)| {
            b.cwd
                .as_os_str()
                .len()
                .cmp(&a.cwd.as_os_str().len())
                .then_with(|| id_a.cmp(id_b))
        });
        let primary_cwd = matches.first()?.1.cwd.clone();
        let org_id = matches.iter().find_map(|(_, entry)| entry.org_id.clone());
        let policy = matches
            .iter()
            .filter_map(|(_, entry)| entry.policy.as_ref())
            .fold(None, |acc: Option<OrgAutonomyPolicy>, next| match acc {
                Some(current) => Some(current.strictest(next)),
                None => Some(next.clone()),
            });
        Some(RemoteOrgPolicy {
            org_id,
            policy,
            cwd: primary_cwd,
        })
    }

    pub(crate) fn remove_remote_org_policy(&self, agent_id: &str) {
        self.change(|record| {
            record.org_policies.remove(agent_id);
        });
    }

    pub(crate) fn set_worker_spec(&self, agent_id: &str, spec: WorkerSpec) {
        self.change(|record| {
            record.worker_specs.insert(agent_id.to_owned(), spec);
        });
    }

    pub(crate) fn worker_spec(&self, agent_id: &str) -> Option<WorkerSpec> {
        self.record.locked().worker_specs.get(agent_id).cloned()
    }
}

/// Matches a `Foreign.project` value (project id or path, including symlinked paths) against
/// projects whose paths have been canonicalized.
pub(crate) fn find_project<'a>(
    projects: &'a [sikemux_view::workspace::ProjectInfo],
    raw: &str,
) -> Option<&'a sikemux_view::workspace::ProjectInfo> {
    let raw_path = Path::new(raw);
    if let Some(project) = projects
        .iter()
        .find(|project| project.id == raw || project.path == raw_path)
    {
        return Some(project);
    }
    let resolved = sikemux_process::files::real_path(raw_path).ok()?;
    projects.iter().find(|project| project.path == resolved)
}
