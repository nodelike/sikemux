//! Work an agent leaves behind: commits that never landed, and changes it never committed.
//! Whoever hears of an idle agent ([`roster::hears_of`]) is woken for them a few minutes after
//! its turn ends, once per idle stretch; with only the person to hear, the agent's row says it
//! already. A lead closing a worker hears in `agent_close`'s answer what the close left, and a
//! project's chief hears of the tasks the person asked for that nobody has.

use crate::server::agent_now::AgentNowCore;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use sikemux_view::turn::{TurnPhase, TurnState, WorkAt};
use sikemux_view::workspace::WorkspaceAgent;

use super::roster::{self, Hears};
use super::Core;
use crate::git::Git;

const GRACE_MS: u64 = 5 * 60 * 1000;
const MOST_LISTED: usize = 10;
const FILES_LISTED: usize = 5;

/// Tracks when an agent stopped waiting and actually became idle with unlanded work, so the
/// grace runs from the end of a wait rather than from before the wait began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IdleSeen {
    Waiting,
    IdleSince(u64),
}

pub(crate) struct Left {
    agent: String,
    to: String,
    text: String,
}

/// The idle agents whose left work is due to be told of now, and when the next one falls due.
pub(crate) fn read(
    core: &Core,
    turns: &HashMap<String, TurnState>,
    seen: &mut HashMap<String, IdleSeen>,
    now: u64,
) -> (Vec<Left>, Option<u64>) {
    let mut left = Vec::new();
    let mut next: Option<u64> = None;
    let agents = core.workspaces().agents();
    let open: HashSet<&str> = agents.iter().map(|agent| agent.id.as_str()).collect();
    seen.retain(|id, _| open.contains(id.as_str()));
    for agent in agents {
        let Some(turn) = turns.get(&agent.id) else {
            seen.remove(&agent.id);
            continue;
        };
        if turn.state == TurnPhase::Waiting {
            seen.insert(agent.id, IdleSeen::Waiting);
            continue;
        }
        let Some(changes) = done_with_work(turn) else {
            seen.remove(&agent.id);
            continue;
        };
        // Re-read the live turn state in case the agent began working or waiting while `finished`
        // ran before us, or already has mail on the way to wake it.
        let fresh = super::turn_state::now(core, &agent.id);
        let mail_waiting = core.agent_now(&agent.id).waits_on_something();
        if mail_waiting
            || fresh
                .as_ref()
                .is_some_and(|fresh| fresh.state == TurnPhase::Waiting)
        {
            seen.insert(agent.id, IdleSeen::Waiting);
            continue;
        }
        let Some(changes) = fresh.as_ref().map_or(Some(changes), done_with_work) else {
            seen.remove(&agent.id);
            continue;
        };
        let idle_since = match seen.get(&agent.id).copied() {
            Some(IdleSeen::IdleSince(since)) => since,
            Some(IdleSeen::Waiting) => {
                seen.insert(agent.id.clone(), IdleSeen::IdleSince(now));
                now
            }
            None => {
                seen.insert(agent.id.clone(), IdleSeen::IdleSince(turn.since));
                turn.since
            }
        };
        if core.inbox().told_left(&agent.id) {
            continue;
        }
        let due = idle_since + GRACE_MS;
        if now < due {
            next = Some(next.map_or(due, |next| next.min(due)));
            continue;
        }
        let hears = roster::hears_of(core, &agent.id);
        let Some(to) = hears.agent().map(str::to_owned) else {
            continue;
        };
        let text = match changes {
            WorkAt::Committed => unlanded_text(core, &agent, &hears),
            _ => uncommitted_text(core, &agent, &hears),
        };
        if let Some(text) = text {
            core.inbox().tell_left(&agent.id);
            left.push(Left {
                agent: agent.id,
                to,
                text,
            });
        }
    }
    (left, next)
}

pub(crate) fn tell(core: &Arc<Core>, left: Vec<Left>) {
    for left in left {
        super::messages::report_left(core, left.agent, left.to, left.text);
    }
}

/// A note for a project's chief on the tasks the person asked for that nobody has.
pub(crate) struct Unowned {
    chief: String,
    text: String,
}

/// The tasks the person asked for that have had nobody on them for the grace, grouped by the
/// chief of their project, told once per stretch with nobody; and when the next one falls due.
pub(crate) fn asks(core: &Core, now: u64) -> (Vec<Unowned>, Option<u64>) {
    let nobody = super::now::asks::with_nobody_untold(core);
    let mut folder_counts: HashMap<&str, usize> = HashMap::new();
    for item in &nobody {
        *folder_counts.entry(item.folder.as_str()).or_default() += 1;
    }
    let open_calls: Vec<sikemux_view::calls::PersonCall> = super::person_calls::shown(core)
        .into_iter()
        .filter(|call| call.waits_on_person())
        .collect();
    let mut told = Vec::new();
    let mut lines: HashMap<String, Vec<String>> = HashMap::new();
    let mut next: Option<u64> = None;
    for super::now::asks::Untold {
        id,
        folder,
        title,
        since,
        last_owners,
    } in &nobody
    {
        let seated = super::chief::chief_at(core, folder)
            .filter(|chief| core.workspaces().agent(chief).is_some());
        let Some(chief) = seated else {
            continue;
        };
        let lone_in_folder = folder_counts.get(folder.as_str()).copied().unwrap_or(0) == 1;
        if waiting_on_person_ask(
            core,
            &open_calls,
            &chief,
            folder,
            last_owners,
            lone_in_folder,
        ) {
            continue;
        }
        let due = *since + GRACE_MS;
        if now < due {
            next = Some(next.map_or(due, |next| next.min(due)));
            continue;
        }
        told.push((folder.clone(), *id));
        (lines.entry(chief).or_default()).push(format!(
            "- #{id} {title} ({} min)",
            now.saturating_sub(*since) / 60_000
        ));
    }
    let notes = (lines.into_iter())
        .map(|(chief, lines)| Unowned {
            chief,
            text: format!(
                "{} of the items the person asked for {} had nobody on them for over {} minutes:\n{}\n\nRoute each to a worker with `work_id` on `{}` or `{}`, close one already handled with `{}`, or if blocked on the person call `{}` (never prose). You hear of each once until someone takes it.",
                lines.len(),
                if lines.len() == 1 { "has" } else { "have" },
                GRACE_MS / 60_000,
                lines.join("\n"),
                sikemux_base::cli::tool_hints::WORKER_SPAWN,
                sikemux_base::cli::tool_hints::MESSAGE,
                sikemux_base::cli::tool_hints::WORK_UPDATE_ASKED,
                sikemux_base::cli::tool_hints::ASK,
            ),
        })
        .collect();
    super::now::asks::told(core, &told);
    (notes, next)
}

fn waiting_on_person_ask(
    core: &Core,
    open_calls: &[sikemux_view::calls::PersonCall],
    chief: &str,
    folder: &str,
    last_owners: &[String],
    lone_in_folder: bool,
) -> bool {
    let call_matches = open_calls.iter().any(|call| {
        if call.project != folder {
            return false;
        }
        let touches_owner = last_owners.iter().any(|owner| {
            call.asker.agent_id == *owner
                || call
                    .about
                    .as_ref()
                    .is_some_and(|about| about.agent_id == *owner)
        });
        touches_owner || (lone_in_folder && call.asker.agent_id == chief)
    });
    if call_matches {
        return true;
    }
    let vault_matches = last_owners
        .iter()
        .any(|owner| core.agent_vault().has_open_for(owner))
        || (lone_in_folder
            && (core.agent_vault().has_open_for(chief)
                || core.agent_vault().has_open_in_project(folder)));
    if vault_matches {
        return true;
    }
    let bug_matches = last_owners
        .iter()
        .any(|owner| core.bug_reports().has_open_for(owner))
        || (lone_in_folder
            && (core.bug_reports().has_open_for(chief)
                || core.bug_reports().has_open_in_project(folder)));
    if bug_matches {
        return true;
    }
    lone_in_folder && super::sign_in_asks::waiting(core, chief).is_some()
}

pub(crate) fn tell_chiefs(core: &Arc<Core>, notes: Vec<Unowned>) {
    for note in notes {
        let core = core.clone();
        sikemux_base::runtime::spawn_task(async move {
            let why = "because asks of the person's have nobody on them";
            if let Err(error) =
                super::messages::work_from_sikemux(&core, note.chief, note.text, why).await
            {
                eprintln!("sikemux core: the chief did not hear of asks with nobody: {error}");
            }
        });
    }
}

fn done_with_work(turn: &TurnState) -> Option<WorkAt> {
    (turn.state == TurnPhase::Done && turn.call.is_none())
        .then(|| turn.done.as_ref().map(|done| done.changes))
        .flatten()
        .filter(|changes| matches!(changes, WorkAt::Committed | WorkAt::Uncommitted))
}

fn opening(hears: &Hears) -> &'static str {
    match hears {
        Hears::Chief(_) => {
            "No lead of its is open, so this comes to you as the project's chief. It"
        }
        _ => "It",
    }
}

fn unlanded_text(core: &Core, agent: &WorkspaceAgent, hears: &Hears) -> Option<String> {
    let (commits, branch) = commits_off(core, agent)?;
    let mut list: Vec<String> = (commits.iter().take(MOST_LISTED))
        .map(|commit| format!("- {commit}"))
        .collect();
    if commits.len() > MOST_LISTED {
        list.push(format!("- and {} more", commits.len() - MOST_LISTED));
    }
    Some(format!(
        "{} has been idle for {} minutes with {} off {branch}:\n{}\n\nLand what is listed (ask it to run git_commit with land: true, or land it yourself), or close it if that work is not wanted. You hear this once until it works again.",
        opening(hears),
        GRACE_MS / 60_000,
        counted(commits.len(), "a commit", "commits"),
        list.join("\n"),
    ))
}

fn is_git_workspace(core: &Core, agent: &WorkspaceAgent) -> bool {
    if agent.cwd.join(".git").exists() {
        return true;
    }
    if let Some(tree) = agent.worktree.as_ref() {
        if !crate::server::worktree::snapshot::is_snapshot(&tree.path)
            && tree.repo.join(".git").exists()
        {
            return true;
        }
    }
    core.workspaces()
        .project_path(&agent.project)
        .ok()
        .is_some_and(|project| project.join(".git").exists())
}

fn uncommitted_text(core: &Core, agent: &WorkspaceAgent, hears: &Hears) -> Option<String> {
    let files = uncommitted(core, agent);
    if files.is_empty() {
        return None;
    }
    let mut list: Vec<String> = (files.iter().take(FILES_LISTED))
        .map(|file| format!("- {file}"))
        .collect();
    if files.len() > FILES_LISTED {
        list.push(format!("- and {} more", files.len() - FILES_LISTED));
    }
    if is_git_workspace(core, agent) {
        Some(format!(
            "{} has been idle for {} minutes with {} it never committed:\n{}\n\nAsk it to commit and land them (git_commit with land: true), or to drop them and close if that work is not wanted. You hear this once until it works again.",
            opening(hears),
            GRACE_MS / 60_000,
            counted(files.len(), "a changed file", "changed files"),
            list.join("\n"),
        ))
    } else {
        Some(format!(
            "{} has been idle for {} minutes with {}:\n{}\n\nAsk it to finalize or save its deliverable, or close it if that work is not wanted. You hear this once until it works again.",
            opening(hears),
            GRACE_MS / 60_000,
            counted(files.len(), "a changed file", "changed files"),
            list.join("\n"),
        ))
    }
}

/// What closing `agent_id` leaves with nobody to hear of it, in a line for the lead closing it.
pub(crate) fn left_by_close(core: &Core, agent_id: &str, name: &str) -> Option<String> {
    let agent = core.workspaces().agent(agent_id)?;
    let is_git = is_git_workspace(core, &agent);
    let committed = super::turn_state::now(core, agent_id)
        .and_then(|turn| turn.done)
        .is_some_and(|done| done.changes == WorkAt::Committed);
    let mut parts = Vec::new();
    if is_git && (committed || agent.worktree.is_some()) {
        if let Some((commits, branch)) = commits_off(core, &agent) {
            parts.push(format!(
                "{} off {branch}",
                counted(commits.len(), "a commit", "commits")
            ));
        }
    }
    let files = uncommitted(core, &agent);
    if !files.is_empty() {
        parts.push(if is_git {
            counted(files.len(), "an uncommitted file", "uncommitted files")
        } else {
            counted(files.len(), "a changed file", "changed files")
        });
    }
    let triggers = core.triggers().titles(agent_id);
    if !triggers.is_empty() {
        let titles: Vec<String> = triggers
            .iter()
            .map(|title| format!("\"{title}\""))
            .collect();
        parts.push(format!("its triggers {}", titles.join(", ")));
    }
    if parts.is_empty() {
        return None;
    }
    let last = parts.pop()?;
    let listed = match parts.is_empty() {
        true => last,
        false => format!("{} and {last}", parts.join(", ")),
    };
    Some(format!(
        "{name} left {listed}, and nothing tells anyone of them now."
    ))
}

fn counted(count: usize, one: &str, many: &str) -> String {
    match count {
        1 => one.to_owned(),
        count => format!("{count} {many}"),
    }
}

fn uncommitted(core: &Core, agent: &WorkspaceAgent) -> Vec<String> {
    let Some(named) = core.names().get(&agent.id) else {
        return Vec::new();
    };
    super::inbox::uncommitted_files(core, &named.project, &agent.id, &agent.cwd)
}

/// The agent's commits not on the branch it lands on (or its own pushed remote branch),
/// newest first, with that branch.
fn commits_off(core: &Core, agent: &WorkspaceAgent) -> Option<(Vec<String>, String)> {
    let project = core.workspaces().project_path(&agent.project).ok()?;
    let repo: PathBuf = (agent.worktree.as_ref()).map_or(project.clone(), |tree| tree.repo.clone());
    let project_str = project.to_string_lossy();

    let non_default_base = super::turn_state::non_default_base(&repo, agent.worktree.as_ref());
    if let Some(base) = non_default_base {
        if super::turn_state::on_branch_or_remote(&agent.cwd, &repo, base, "HEAD") {
            return None;
        }
    }

    let landing_tip = super::turn_state::landing_tip(core, &project_str, &repo);
    if let Some(tip) = landing_tip.as_deref() {
        if super::turn_state::commit_on_ref(&agent.cwd, "HEAD", tip) {
            return None;
        }
    }

    let default_branch = super::landing::project_branch(&repo);
    let own_remote = Git::quick(&agent.cwd)
        .trimmed(&["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .filter(|branch| !branch.is_empty() && default_branch.as_deref() != Some(branch.as_str()))
        .and_then(|branch| super::turn_state::own_remote_ref(&agent.cwd, &branch));
    if let Some(remote) = own_remote.as_deref() {
        if super::turn_state::commit_on_ref(&agent.cwd, "HEAD", remote) {
            return None;
        }
    }

    let tip = own_remote
        .or_else(|| {
            non_default_base.and_then(|base| super::turn_state::existing_branch_ref(&repo, base))
        })
        .or(landing_tip)?;
    let listed = Git::quick(&agent.cwd)
        .text(&[
            "log",
            "--cherry-pick",
            "--right-only",
            "--no-merges",
            "--format=%h %s",
            &format!("{tip}...HEAD"),
        ])
        .ok()?;
    let commits: Vec<String> = (listed.lines())
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    if commits.is_empty() {
        return None;
    }
    let branch = (tip.strip_prefix("refs/heads/"))
        .or_else(|| tip.strip_prefix("refs/remotes/"))
        .unwrap_or(&tip)
        .to_owned();
    Some((commits, branch))
}

#[cfg(test)]
#[path = "left_behind_tests.rs"]
mod tests;
