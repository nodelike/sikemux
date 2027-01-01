//! Closes an agent once its own facts say it is finished: its work is on the project's branch on
//! its remote, or it changed nothing; its last turn since it opened asked nothing; no agent waits
//! on it; its lead has read how that turn ended; nobody has it on screen; it holds no live browser
//! tab on its desk; the person has not written to it in the last hour; and, for a chat the person
//! started, they have opened its last answer. It runs when one of those facts may have moved,
//! never as a poll.

use crate::server::agent_now::AgentNowCore;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::now::{ClosedWhy, FixAt, NowClosed};
use sikemux_view::turn::{TurnPhase, TurnState, WorkAt};
use sikemux_view::workspace::{AgentWorktree, WorkspaceAgent};

use super::wake::Wake;
use super::Core;
use crate::git::Git;

/// How long an agent the person wrote to stays open after they last did.
pub(super) const PERSON_KEEPS_MS: u64 = 60 * 60 * 1000;

pub(crate) struct Finishing {
    pub(crate) wake: Wake,
    /// When this core started: the person's writes before it are not known, so none counts as
    /// earlier than this.
    started: u64,
    reading: AtomicBool,
    again: AtomicBool,
    /// Per agent, the start of the long watch it was last told about.
    told_long_watch: Mutex<HashMap<String, u64>>,
    /// Per agent, whether it was last seen waiting or since when it has been idle with work.
    left_seen: Mutex<HashMap<String, super::left_behind::IdleSeen>>,
}

impl Default for Finishing {
    fn default() -> Self {
        Self {
            wake: Wake::default(),
            started: epoch_ms(),
            reading: AtomicBool::new(false),
            again: AtomicBool::new(false),
            told_long_watch: Mutex::default(),
            left_seen: Mutex::default(),
        }
    }
}

impl super::part::Part for Finishing {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        vec![super::part::on_wake(
            core,
            |core| &core.finishing().wake,
            settle,
        )]
    }

    fn client_gone(&self, core: &Arc<Core>, _client: super::connection::ClientId) {
        moved(core);
    }
}

/// Something an agent's being finished rests on may have moved.
pub(crate) fn moved(core: &Core) {
    core.finishing().wake.now();
}

/// How a finished agent's work stood when it closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Left {
    Landed,
    NothingChanged,
}

fn settle(core: &Arc<Core>) {
    let finishing = core.finishing();
    if finishing.reading.swap(true, Ordering::AcqRel) {
        finishing.again.store(true, Ordering::Release);
        return;
    }
    let core = core.clone();
    sikemux_base::runtime::spawn_blocking(move || {
        let turns = super::turn_state::all(&core);
        let (finished, next) = read(&core, &turns);
        if !finished.is_empty() {
            close(&core, finished);
        }
        let (left, due) = {
            let mut seen = core.finishing().left_seen.locked();
            super::left_behind::read(&core, &turns, &mut seen, epoch_ms())
        };
        super::left_behind::tell(&core, left);
        let (asks, asks_due) = super::left_behind::asks(&core, epoch_ms());
        super::left_behind::tell_chiefs(&core, asks);
        let (long, watch_due) = {
            let mut told = core.finishing().told_long_watch.locked();
            super::long_watch::read(&core, &turns, &mut told, epoch_ms())
        };
        super::long_watch::tell(&core, long);
        if let Some(next) = [next, due, asks_due, watch_due].into_iter().flatten().min() {
            core.finishing().wake.at(next);
        }
        let finishing = core.finishing();
        finishing.reading.store(false, Ordering::Release);
        if finishing.again.swap(false, Ordering::AcqRel) {
            finishing.wake.now();
        }
    });
}

/// The agents finished now, and when the soonest of those the person wrote to lately would be.
fn read(
    core: &Core,
    turns: &HashMap<String, TurnState>,
) -> (Vec<(WorkspaceAgent, Left)>, Option<u64>) {
    let waited = waited_on(core, turns);
    let now = epoch_ms();
    let mut finished = Vec::new();
    let mut next: Option<u64> = None;
    for agent in core.workspaces().agents() {
        let Some(turn) =
            (turns.get(&agent.id).cloned()).or_else(|| super::turn_state::now(core, &agent.id))
        else {
            continue;
        };
        if !at_rest(core, &agent, &turn, &waited) {
            if let Some(until) = super::goals::live_page_grace_until(core, &agent.id) {
                next = Some(next.map_or(until, |next| next.min(until)));
            }
            continue;
        }
        if let Some(free_at) = person_keep_until(core, &agent) {
            if now < free_at {
                next = Some(next.map_or(free_at, |next| next.min(free_at)));
                continue;
            }
        }
        if let Some(left) = work_left(core, &agent, &turn) {
            finished.push((agent, left));
        }
    }
    (finished, next)
}

/// Board-trigger agents spawn without a lead (`lead: None`) and get marked unread on turn end,
/// so exclude finished, unwritten ones from person-chat unread/startup holds.
fn is_unwritten_done_trigger_agent(core: &Core, agent: &WorkspaceAgent) -> bool {
    agent.lead.is_none()
        && core.seen().person_at(&agent.id).is_none()
        && !core.workspaces().person_wrote_to(&agent.id)
        && !core
            .chats()
            .heard(&agent.id)
            .is_some_and(|feed| feed.has_person_prompt())
        && !core
            .chats()
            .get(&agent.id)
            .is_some_and(|chat| chat.is_persistent())
        && super::board::agent_card(core, &agent.id)
            .is_some_and(|card| card.trigger.is_some() && (card.done || card.dropped))
}

fn person_keep_until(core: &Core, agent: &WorkspaceAgent) -> Option<u64> {
    if let Some(wrote) = core.seen().person_at(&agent.id) {
        return Some(wrote + PERSON_KEEPS_MS);
    }
    if agent.created_at < core.finishing().started && !is_unwritten_done_trigger_agent(core, agent)
    {
        return Some(core.finishing().started + PERSON_KEEPS_MS);
    }
    None
}

/// The open agents some other agent waits on: one an agent's wait names, the lead of an open
/// worker, whose report comes to it, and a lead an open question is put to.
fn waited_on(core: &Core, turns: &HashMap<String, TurnState>) -> HashSet<String> {
    let mut waited: HashSet<String> = (turns.iter())
        .filter_map(|(waiter, turn)| turn.wait.as_ref()?.agent.clone().filter(|on| on != waiter))
        .collect();
    waited.extend(core.workspaces().agent_leads().into_values());
    waited.extend((core.harness().questions.waiting_on_leads().into_values()).map(|lead| lead.id));
    waited
}

/// Whether the agent's last turn ended done and asked nothing, with nothing left to bring it back
/// and nothing of its still running. A chat the person started waits until they have opened its
/// last answer.
fn at_rest(
    core: &Core,
    agent: &WorkspaceAgent,
    turn: &TurnState,
    waited: &HashSet<String>,
) -> bool {
    if agent.terminal
        || super::chief::is_chief(core, &agent.id)
        || waited.contains(&agent.id)
        || core.seen().viewed(&agent.id)
        || super::goals::has_live_page(core, &agent.id)
        || core.harness().questions.has_open(&agent.id)
        || core.harness().questions.has_open_tab_ask(&agent.id)
        || core.harness().questions.has_open_about(&agent.id)
        || core.agent_vault().has_open_for(&agent.id)
        || core.bug_reports().has_open_for(&agent.id)
    {
        return false;
    }
    // A chat taken up again keeps the turn it closed on, which says nothing of it now.
    if turn.since < agent.created_at {
        return false;
    }
    let waits_for_person_read = agent.lead.is_none()
        && !is_unwritten_done_trigger_agent(core, agent)
        && core.seen().unread(&agent.id);
    if turn.state != TurnPhase::Done || turn.call.is_some() || waits_for_person_read {
        return false;
    }
    if matches!(
        turn.done.as_ref().map(|done| done.changes),
        Some(WorkAt::Uncommitted | WorkAt::Unknown) | None
    ) {
        return false;
    }
    if core.harness().mailbox.report_unread(&agent.id) {
        return false;
    }
    let now = core.agent_now(&agent.id);
    if now.at_work() || now.waits_on_something() {
        return false;
    }
    if core.triggers().count(&agent.id) > 0 || runs(core, &agent.id) {
        return false;
    }
    let answer = (core.chats().heard(&agent.id)).and_then(|feed| feed.last_answer());
    !answer.is_some_and(|answer| super::questions::asks_in(&answer))
}

/// Whether a process the agent started still runs.
pub(super) fn runs(core: &Core, agent_id: &str) -> bool {
    (core.harness().all_runs().iter())
        .any(|run| run.status.is_active() && run.agent_id.as_deref() == Some(agent_id))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorktreeIssue {
    Uncommitted,
    Unlanded,
}

/// Verifies an isolated worktree or snapshot on disk so shell-made edits or commits that never
/// passed through tracked edit hooks still block auto-close and `@Chief` close.
pub(super) fn worktree_issue(tree: &AgentWorktree) -> Option<WorktreeIssue> {
    if !tree.path.exists() {
        return None;
    }
    if super::worktree::snapshot::is_snapshot(&tree.path) || tree.branch.starts_with("snapshot/") {
        return (super::worktree::snapshot::changed_count(&tree.path) > 0)
            .then_some(WorktreeIssue::Uncommitted);
    }
    if !tree.path.join(".git").exists() {
        return None;
    }
    let clean = Git::quick(&tree.path)
        .trimmed(&["status", "--porcelain"])
        .is_ok_and(|status| status.is_empty());
    if !clean {
        return Some(WorktreeIssue::Uncommitted);
    }
    let current = Git::quick(&tree.path)
        .trimmed(&["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .filter(|branch| !branch.is_empty());
    if let Some(remote) = current
        .as_deref()
        .and_then(|branch| super::turn_state::own_remote_ref(&tree.path, branch))
    {
        if super::turn_state::commit_on_ref(&tree.path, "HEAD", &remote) {
            return None;
        }
    }
    if let Some(base) = tree.base.as_deref().filter(|base| !base.is_empty()) {
        if super::turn_state::on_branch_or_remote(&tree.path, &tree.repo, base, "HEAD") {
            return None;
        }
        if super::turn_state::existing_branch_ref(&tree.repo, base).is_some() {
            return Some(WorktreeIssue::Unlanded);
        }
    }
    if !tree.start_sha.is_empty() && commits_ahead(&tree.path, &tree.start_sha) {
        return Some(WorktreeIssue::Unlanded);
    }
    None
}

fn commits_ahead(cwd: &Path, base: &str) -> bool {
    Git::quick(cwd)
        .trimmed(&["rev-list", "--count", &format!("{base}..HEAD")])
        .ok()
        .and_then(|count| count.parse::<usize>().ok())
        .is_none_or(|count| count > 0)
}

/// How the agent left its work, when nothing of it is off the project's branch on its remote.
pub(super) fn work_left(core: &Core, agent: &WorkspaceAgent, turn: &TurnState) -> Option<Left> {
    if super::spawn::held_work(core, &agent.id).is_some() {
        return None;
    }
    let changed = turn.done.as_ref()?.changes != WorkAt::None;
    if !changed {
        if agent.worktree.as_ref().and_then(worktree_issue).is_some() {
            return None;
        }
        return Some(Left::NothingChanged);
    }
    if agent.worktree.as_ref().and_then(worktree_issue) == Some(WorktreeIssue::Uncommitted) {
        return None;
    }
    let repo = match &agent.worktree {
        Some(tree) => tree.repo.clone(),
        None => core.workspaces().project_path(&agent.project).ok()?,
    };
    let repo = repo.as_path();
    if let Some(base) = super::turn_state::non_default_base(repo, agent.worktree.as_ref()) {
        if super::turn_state::on_branch_or_remote(&agent.cwd, repo, base, "HEAD") {
            return Some(Left::Landed);
        }
    }
    let branch = super::landing::project_branch(repo)?;
    let local = format!("refs/heads/{branch}");
    let Some(remote) = super::landing::remote_of(repo, &branch) else {
        return on(&agent.cwd, &local).then_some(Left::Landed);
    };
    let unpushed = Git::quick(repo)
        .text(&[
            "log",
            "-n",
            "1",
            "--fixed-strings",
            &format!("--grep={}", agent.id),
            "--format=%H",
            &format!("{remote}..{local}"),
        ])
        .is_ok_and(|found| !found.trim().is_empty());
    (on(&agent.cwd, &remote) && !unpushed).then_some(Left::Landed)
}

/// Whether the commit checked out in `cwd` is on `tip`.
fn on(cwd: &Path, tip: &str) -> bool {
    Git::quick(cwd)
        .output(&["merge-base", "--is-ancestor", "HEAD", tip])
        .is_ok_and(|output| output.status.success())
}

fn close(core: &Arc<Core>, finished: Vec<(WorkspaceAgent, Left)>) {
    let ids: Vec<String> = finished.iter().map(|(agent, _)| agent.id.clone()).collect();
    let names: Vec<String> = (ids.iter())
        .map(|id| core.names().name(id).unwrap_or_else(|| id.clone()))
        .collect();
    if let Err(error) = super::workspace::close(core, &ids) {
        eprintln!("sikemux core: finished agents stayed open: {error}");
        return;
    }
    for ((agent, left), name) in finished.into_iter().zip(names) {
        let (why, work) = match left {
            Left::Landed => (ClosedWhy::Landed, Some(FixAt::Landed)),
            Left::NothingChanged => (ClosedWhy::NothingChanged, None),
        };
        let entry = NowClosed {
            agent: agent.id,
            name,
            at: epoch_ms(),
            why,
            work,
            lead: agent.lead,
        };
        super::now::closed(core, &agent.project, entry);
    }
}

#[cfg(test)]
#[path = "finished_tests.rs"]
mod tests;
