//! Drift audits. On the schedule the person sets for a project, the core starts an agent with
//! fresh eyes, one that never saw the work, at the project's root. It reads what landed since
//! the audit before and files each problem it finds as a card under the audit's own card, so the
//! findings sit on the board where anyone, Auto too, can take them up. That card, its findings
//! and the earlier findings done since make the project's health digest.

use crate::server::board_state::BoardParts;
use crate::server::changed::ChangedCore;
use crate::server::workspace_state::WorkspaceCore;
use crate::server::workspace_state::WorkspaceParts;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::audit::{AuditDigest, AuditFinding, AuditView};
use sikemux_view::chat::TriggerWhen;

use super::{add_card, Adding, Board, By, CardStatus};
use crate::git::Git;
use crate::server::changed::What;
use crate::server::connection::blocking;
use crate::server::names::Starting;
use crate::server::wake::sooner;
use crate::server::{chat, workspace, Core};
use sikemux_wire::protocol::Event;

const TITLE: &str = "Drift audit";
/// The most audits a project keeps a record of.
const KEEP: usize = 12;

/// A project's audit schedule and the audits that ran.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Audits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    every: Option<TriggerWhen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_at: Option<u64>,
    /// Oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    runs: Vec<Run>,
}

impl Audits {
    pub fn is_none(&self) -> bool {
        self.every.is_none() && self.runs.is_empty()
    }

    pub(super) fn has_card(&self, id: u64) -> bool {
        self.runs.iter().any(|run| run.card == id)
    }

    pub(super) fn fold(&mut self, mut other: Self, card: impl Fn(u64) -> u64) {
        if self.every.is_none() {
            self.every = other.every.take();
            self.next_at = other.next_at.take();
        }
        for mut run in other.runs {
            run.card = card(run.card);
            self.runs.push(run);
        }
        sikemux_base::sort::by_key(&mut self.runs, |run| run.at);
        if self.runs.len() > KEEP {
            let over = self.runs.len() - KEEP;
            self.runs.drain(..over);
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Run {
    card: u64,
    at: u64,
    /// The project's commit it audited (empty for non-git workspaces).
    #[serde(default)]
    head: String,
    #[serde(default)]
    commits: u32,
}

/// Starts the audits whose time came, and answers when the next is due.
pub fn due(core: &Arc<Core>) -> Option<u64> {
    let now = epoch_ms();
    let mut next = None;
    let mut starting = Vec::new();
    let elsewhere = (core.board_above().records_elsewhere)(core);
    {
        let mut state = core.boards().state.locked();
        let projects: Vec<String> = state
            .boards
            .values()
            .map(|board| board.folder.clone())
            .filter(|folder| !elsewhere.contains(folder))
            .collect();
        for project in projects {
            let Some(board) = state.of_mut(&project) else {
                continue;
            };
            let (Some(every), Some(at)) = (board.audits.every.clone(), board.audits.next_at) else {
                continue;
            };
            if at > now {
                next = sooner(next, Some(at));
                continue;
            }
            board.audits.next_at = (core.board_above().triggers_next_after)(&every, at, now);
            next = sooner(next, board.audits.next_at);
            if !latest_running(board) {
                starting.push(project.clone());
            }
            core.boards().save(&mut state, &project);
        }
    }
    for project in starting {
        let core = core.clone();
        sikemux_base::runtime::spawn_task(async move {
            if let Err(error) = start(&core, &project).await {
                eprintln!("sikemux core: the drift audit of {project} did not start: {error}");
            }
        });
    }
    next
}

fn latest_running(board: &Board) -> bool {
    (board.audits.runs.last())
        .and_then(|run| board.card(run.card).ok())
        .is_some_and(|card| card.status != CardStatus::Done)
}

/// Starts an agent that never saw the work at the project's root, on a card of its own, and
/// hands it what to read.
async fn start(core: &Arc<Core>, project: &str) -> Result<(), String> {
    workspace::launchers_known(core).await;
    let agent = crate::server::names::new_agent_id();
    let started = {
        let (core, agent, project) = (core.clone(), agent.clone(), project.to_owned());
        blocking(move || {
            let since = {
                let state = core.boards().state.locked();
                (state.of(&project))
                    .and_then(|board| board.audits.runs.last())
                    .map(|run| (run.head.clone(), run.at))
            };
            let folder = Path::new(&project);
            let head = if folder.join(".git").exists() {
                Git::at(folder)
                    .text(&["rev-parse", "HEAD"])
                    .ok()
                    .map(|head| head.trim().to_owned())
                    .filter(|head| !head.is_empty())
            } else {
                None
            };
            let commits = match (&head, &since) {
                (Some(head), Some((from, _))) if !from.is_empty() => Git::at(folder)
                    .text(&["rev-list", "--count", &format!("{from}..{head}")])
                    .ok()
                    .and_then(|count| count.trim().parse().ok())
                    .unwrap_or(0),
                _ => 0,
            };
            let recent_done: Vec<(u64, String)> = if head.is_none() {
                let since_at = since.as_ref().map(|(_, at)| *at).unwrap_or(0);
                let state = core.boards().state.locked();
                state
                    .of(&project)
                    .map(|board| {
                        let mut done: Vec<(u64, u64, String)> = board
                            .cards
                            .iter()
                            .filter(|card| {
                                card.status == CardStatus::Done
                                    && card.updated_at > since_at
                                    && !board.audits.has_card(card.id)
                            })
                            .map(|card| (card.updated_at, card.id, card.title.clone()))
                            .collect();
                        sikemux_base::sort::by_key(&mut done, |a| std::cmp::Reverse(a.0));
                        done.into_iter()
                            .take(20)
                            .map(|(_, id, title)| (id, title))
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let settings = core
                .boards()
                .state
                .locked()
                .of(&project)
                .map(|board| board.settings.clone());
            let settings = settings.unwrap_or_default();
            let (mut launch, launcher, notice) = super::launch_own(
                &core,
                settings.launcher.as_deref(),
                folder,
                settings.provider.as_deref(),
                settings.model.clone(),
                None,
                "in the board's Auto settings",
            )?;
            core.names().give(
                Starting {
                    agent_id: &agent,
                    project: project.clone(),
                    provider: Some(&launch.provider),
                    resume_id: None,
                },
                core.open_agents(),
            );
            launch.agent_id = agent.clone();
            let starting = chat::Starting {
                waits_for_person: false,
                briefed: false,
                notice,
            };
            let chat = chat::begin_as(&core, launch, None, Some(launcher), starting)
                .inspect_err(|_| core.names().forget(&agent))?;
            let adding = Adding {
                title: TITLE.to_owned(),
                ..Adding::default()
            };
            let card = match add_card(&core, &project, &By::Auto("audit"), adding, Some(&agent)) {
                Ok((card, _)) => card,
                Err(error) => {
                    let _ = workspace::close_agent(&core, agent);
                    return Err(error.into());
                }
            };
            {
                let mut state = core.boards().state.locked();
                if let Some(board) = state.of_mut(&project) {
                    board.audits.runs.push(Run {
                        card,
                        at: epoch_ms(),
                        head: head.clone().unwrap_or_default(),
                        commits,
                    });
                    let over = board.audits.runs.len().saturating_sub(KEEP);
                    board.audits.runs.drain(..over);
                    core.boards().save(&mut state, &project);
                }
            }
            core.changed(What::Event(&Event::ChatBegun {
                chat: Box::new(chat.info()),
            }));
            core.changed(What::View);
            Ok((card, head, since, commits, recent_done))
        })
        .await
        .map_err(|error| error.to_string())?
    };
    let (card, head, since, commits, recent_done) = started;
    let task = match head {
        Some(head) => {
            let reading = match since.as_ref().filter(|(from, _)| !from.is_empty()) {
                Some((from, _)) => format!(
                    "Read what landed since the audit before: {commits} commits, `git log --oneline {from}..{head}`, and the files around them."
                ),
                None => "This is the workspace's first audit: read it as a whole, starting where it changes most.".to_owned(),
            };
            format!(
                "You are a fresh pair of eyes on this workspace, auditing its health; you have no history of the work, on purpose. {reading}\n\nLook for drift: dead or duplicate work, docs and notes that no longer match reality, rules in your brief that are broken, weakened checks or missing verifications, and whatever would confuse someone new here. Change nothing.\n\nFile each problem worth fixing with {} (parent {card}): a one-line title naming the place, and details saying what is wrong and why it matters. When you are through, close work_{card} with {} and a result of two or three sentences on the workspace's health. If you find nothing worth fixing, say so there.",
                sikemux_base::cli::tool_hints::WORK_CREATE,
                sikemux_base::cli::tool_hints::WORK_CLOSE,
            )
        }
        None => {
            let reading = if !recent_done.is_empty() {
                let items = recent_done
                    .iter()
                    .map(|(id, title)| format!("#{id}: {title}"))
                    .collect::<Vec<_>>()
                    .join("; ");
                format!(
                    "Review the work completed since the audit before ({items}) along with the workspace's files, playbooks, and active tasks."
                )
            } else if since.is_some() {
                "Review what changed in the workspace's files, playbooks, and board tasks since the audit before.".to_owned()
            } else {
                "This is the workspace's first audit: read its files, playbooks, rules, and recent board tasks as a whole.".to_owned()
            };
            format!(
                "You are a fresh pair of eyes on this workspace, auditing its health; you have no history of the work, on purpose. {reading}\n\nLook for drift: outdated documents or playbooks, duplicated work, rules in your brief that are broken, stale or contradictory notes, missing verifications, and whatever would confuse someone new here. Change nothing.\n\nFile each problem worth fixing with {} (parent {card}): a one-line title naming the place, and details saying what is wrong and why it matters. When you are through, close work_{card} with {} and a result of two or three sentences on the workspace's health. If you find nothing worth fixing, say so there.",
                sikemux_base::cli::tool_hints::WORK_CREATE,
                sikemux_base::cli::tool_hints::WORK_CLOSE,
            )
        }
    };
    chat::prompt(
        core,
        &agent,
        None,
        task,
        Vec::new(),
        Vec::new(),
        chat::Whose::NOT_PERSON,
    )
    .map_err(|error| error.to_string())
}

/// The project's audits as clients show them; none when it never had any.
pub fn view(core: &Core, board: &Board) -> Option<AuditView> {
    if board.audits.is_none() {
        return None;
    }
    let runs = &board.audits.runs;
    let latest = runs.last().and_then(|run| {
        let card = board.card(run.card).ok()?;
        let before = runs.len().checked_sub(2).and_then(|at| runs.get(at));
        let findings = (board.under(run.card).into_iter())
            .map(|found| AuditFinding {
                card: found.id,
                title: found.title.clone(),
                done: found.status == CardStatus::Done,
            })
            .collect();
        let since = before.map(|before| before.at);
        let fixed = (runs.iter().rev().skip(1))
            .flat_map(|earlier| board.under(earlier.card))
            .filter(|found| found.status == CardStatus::Done)
            .filter(|found| since.is_none_or(|since| found.updated_at > since))
            .count();
        Some(AuditDigest {
            card: run.card,
            at: run.at,
            agent_name: card.owner_name(core),
            running: card.status != CardStatus::Done,
            commits: run.commits,
            since,
            findings,
            fixed: fixed as u32,
            summary: card.result.clone(),
        })
    });
    Some(AuditView {
        every: board.audits.every.clone(),
        next_at: board.audits.next_at,
        latest,
    })
}
