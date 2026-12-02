//! Deterministic goal summary built directly from verified board facts: cards, commits,
//! pull requests, core-executed verifier receipts, stepping-stone attempts, and Kernel Spec
//! decisions. No LLM runs inside the kernel to summarize or name goals.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use sikemux_calls::board::CardStatus;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::slice::{
    GoalSummary, GoalSummaryParams, GoalSummaryView, SourceKind, SourceLink, SummaryLine,
    SummarySource,
};

use super::board;
use super::board::verifier::GoalFacts;
use super::changed::{ChangedCore, Topic, What};
use super::connection::blocking;
use super::memory::spec;
use super::parts::Parts;
use super::workspace_state::WorkspaceParts;
use super::Core;
use crate::text::{clipped, one_line};

const FOLDER: &str = "goal-summaries";
const TITLES: &str = "titles.json";
const MAX_FILES: usize = 128;
const MAX_TITLE_CHARS: usize = 72;

type Goal = (String, u64);

pub(crate) struct Summaries {
    folder: Option<PathBuf>,
    titles: Mutex<Vec<(Goal, String)>>,
}

impl Summaries {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let folder = data_dir.map(|dir| dir.join(FOLDER));
        let titles = (folder.as_ref())
            .and_then(|folder| std::fs::read(folder.join(TITLES)).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            folder,
            titles: Mutex::new(titles),
        }
    }

    pub(crate) fn title(&self, project: &str, card: u64) -> Option<String> {
        (self.titles.locked().iter())
            .find(|((known, id), _)| *id == card && known == project)
            .map(|(_, title)| title.clone())
    }

    fn name(&self, goal: &Goal, title: String) -> bool {
        let mut titles = self.titles.locked();
        if titles.iter().any(|(named, _)| named == goal) {
            return false;
        }
        titles.push((goal.clone(), title));
        if titles.len() > MAX_FILES {
            titles.remove(0);
        }
        if let Some(folder) = &self.folder {
            write_whole(&folder.join(TITLES), &*titles);
        }
        true
    }
}

fn write_whole(path: &Path, value: &impl Serialize) {
    let saved = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .map_err(|error| error.to_string())
        .and_then(|()| serde_json::to_vec(value).map_err(|error| error.to_string()))
        .and_then(|bytes| {
            let writing = path.with_extension("writing");
            std::fs::write(&writing, bytes).map_err(|error| error.to_string())?;
            std::fs::rename(writing, path).map_err(|error| error.to_string())
        });
    if let Err(error) = saved {
        eprintln!("sikemux core: a goal's title was not kept: {error}");
    }
}

fn keep(core: &Core, goal: &Goal, name: String) {
    if core.goal_summaries().name(goal, name) {
        core.changed(What::ReadIn(Topic::Boards, Some(&goal.0), None));
    }
}

/// Deterministic short title from the agent's chat title or first clause of the prompt.
pub(crate) fn name_new(core: &Arc<Core>, project: &str, card: u64, agent: &str) {
    if let Some(title) = core.workspaces().own_title(agent) {
        chat_titled(core, agent, &title);
        return;
    }
    if let Some(asked) = board::asked_for_name(core, project, card) {
        let clause = first_clause(&asked);
        if !clause.is_empty() {
            keep(core, &(project.to_owned(), card), clause);
        }
    }
}

pub(crate) fn name_unnamed(core: &Arc<Core>) {
    for (project, card, agent) in board::unnamed_goals(core) {
        name_new(core, &project, card, &agent);
    }
}

pub(crate) fn chat_titled(core: &Core, agent: &str, title: &str) {
    let title = one_line(title);
    for goal in board::goals_to_name(core, agent, &title) {
        keep(core, &goal, clipped(&title, MAX_TITLE_CHARS));
    }
}

fn first_clause(text: &str) -> String {
    let line = one_line(text);
    let end = line.find(['.', '!', '?', '\n']).unwrap_or(line.len());
    clipped(line.get(..end).unwrap_or(&line).trim(), MAX_TITLE_CHARS)
}

/// `goalSummary`: returns a deterministic summary built directly from verified board facts.
pub(crate) async fn read(
    core: &Arc<Core>,
    params: GoalSummaryParams,
) -> Result<GoalSummaryView, String> {
    let project = board::project_at(core, &params.project)?;
    let card = params.card;
    let core = core.clone();
    blocking(move || {
        let summary = build_summary(&core, &project, card);
        Ok(GoalSummaryView {
            summary,
            writing: false,
            failed: None,
        })
    })
    .await
    .map_err(|error| error.to_string())
}

fn build_summary(core: &Core, project: &str, card: u64) -> Option<GoalSummary> {
    let facts = board::verifier::facts(core, project, card)?;
    let decisions: Vec<_> = spec::standing_decisions(core, project)
        .into_iter()
        .filter(|decision| decision.goal == Some(card))
        .collect();
    let now = epoch_ms();
    let mut happened = Vec::new();
    let mut through = facts.updated_at;

    push_slice_progress(&facts, &mut happened);
    push_commits(&facts, &mut happened, &mut through);
    push_pulls(&facts, &mut happened);
    push_receipts(&facts, &mut happened, &mut through);
    push_stepping_stones(&facts, &mut happened, &mut through);
    push_budget_status(&facts, now, &mut happened);

    let extracted = decisions
        .into_iter()
        .map(|decision| {
            through = through.max(decision.learned.at);
            let text = decision.says();
            SummaryLine {
                text: text.clone(),
                sources: vec![SummarySource {
                    kind: SourceKind::Decision,
                    at: decision.learned.at,
                    who: decision.learned.name.clone(),
                    text,
                    open: Some(SourceLink::Card { card }),
                }],
            }
        })
        .collect();

    let has_verified_check = facts
        .ledger
        .receipts
        .iter()
        .any(|receipt| receipt.passed && receipt.verify_signature())
        || facts.slices.iter().any(|slice| slice.checked.is_some());

    Some(GoalSummary {
        at: now,
        through,
        happened,
        extracted,
        unchecked: !has_verified_check,
        left_out: Vec::new(),
    })
}

fn push_slice_progress(facts: &GoalFacts, out: &mut Vec<SummaryLine>) {
    if facts.slices.is_empty() {
        out.push(SummaryLine {
            text: format!(
                "Goal #{}: {} ({:?})",
                facts.card_id, facts.title, facts.status
            ),
            sources: vec![SummarySource {
                kind: SourceKind::Assertion,
                at: facts.updated_at,
                who: None,
                text: facts.title.clone(),
                open: Some(SourceLink::Card {
                    card: facts.card_id,
                }),
            }],
        });
        return;
    }
    let done = facts
        .slices
        .iter()
        .filter(|slice| slice.status == CardStatus::Done)
        .count();
    let total = facts.slices.len();
    let sources = facts
        .slices
        .iter()
        .take(8)
        .map(|slice| SummarySource {
            kind: SourceKind::Assertion,
            at: slice.updated_at,
            who: slice.owner.clone(),
            text: format!("#{} {} ({:?})", slice.id, slice.title, slice.status),
            open: Some(SourceLink::Card { card: slice.id }),
        })
        .collect();
    out.push(SummaryLine {
        text: format!("{done} of {total} slices done."),
        sources,
    });
    for slice in facts.slices.iter().filter(|s| s.result.is_some()).take(6) {
        if let Some(result) = &slice.result {
            out.push(SummaryLine {
                text: format!("#{}: {}", slice.id, clipped(&one_line(result), 160)),
                sources: vec![SummarySource {
                    kind: SourceKind::Answer,
                    at: slice.updated_at,
                    who: slice.owner.clone(),
                    text: clipped(&one_line(result), 160),
                    open: Some(SourceLink::Card { card: slice.id }),
                }],
            });
        }
    }
}

fn push_commits(facts: &GoalFacts, out: &mut Vec<SummaryLine>, through: &mut u64) {
    if facts.commits.is_empty() {
        return;
    }
    let count = facts.commits.len();
    let landed = facts.commits.iter().filter(|c| c.landed).count();
    let sources: Vec<SummarySource> = facts
        .commits
        .iter()
        .rev()
        .take(8)
        .map(|commit| {
            *through = (*through).max(commit.at);
            let short = commit.sha.get(..8).unwrap_or(&commit.sha);
            SummarySource {
                kind: SourceKind::Commit,
                at: commit.at,
                who: None,
                text: format!("{short} {}", one_line(&commit.subject)),
                open: Some(SourceLink::Commit {
                    sha: commit.sha.clone(),
                }),
            }
        })
        .collect();
    out.push(SummaryLine {
        text: format!("{count} commits recorded ({landed} landed)."),
        sources,
    });
}

fn push_pulls(facts: &GoalFacts, out: &mut Vec<SummaryLine>) {
    for pull in facts.pulls.iter().take(6) {
        out.push(SummaryLine {
            text: format!("PR #{} ({:?}): {}", pull.number, pull.state, pull.title),
            sources: vec![SummarySource {
                kind: SourceKind::PullRequest,
                at: facts.updated_at,
                who: None,
                text: format!("PR #{} {}", pull.number, pull.title),
                open: Some(SourceLink::Url {
                    url: pull.url.clone(),
                }),
            }],
        });
    }
}

fn push_receipts(facts: &GoalFacts, out: &mut Vec<SummaryLine>, through: &mut u64) {
    for receipt in facts.ledger.receipts.iter().rev().take(6) {
        *through = (*through).max(receipt.ran_at);
        let status = if receipt.passed { "passed" } else { "failed" };
        let short_tree = receipt.tree_hash.get(..8).unwrap_or(&receipt.tree_hash);
        let text = format!(
            "Verifier `{}` {status} (exit {}, tree {short_tree}).",
            one_line(&receipt.command),
            receipt.exit_code
        );
        out.push(SummaryLine {
            text: text.clone(),
            sources: vec![SummarySource {
                kind: SourceKind::Evidence,
                at: receipt.ran_at,
                who: receipt.host_key.clone(),
                text,
                open: Some(SourceLink::Commit {
                    sha: receipt.tree_hash.clone(),
                }),
            }],
        });
    }
}

fn push_stepping_stones(facts: &GoalFacts, out: &mut Vec<SummaryLine>, through: &mut u64) {
    for stone in facts.ledger.stepping_stones.iter().rev().take(6) {
        *through = (*through).max(stone.at);
        let delta = stone
            .metric_delta
            .as_deref()
            .map(|d| format!(" [{d}]"))
            .unwrap_or_default();
        let text = format!(
            "Attempt #{}: {} -> {}{delta}",
            stone.id,
            clipped(&one_line(&stone.hypothesis), 80),
            clipped(&one_line(&stone.outcome), 80),
        );
        out.push(SummaryLine {
            text: text.clone(),
            sources: vec![SummarySource {
                kind: SourceKind::Ran,
                at: stone.at,
                who: stone.agent.clone(),
                text,
                open: stone
                    .commit
                    .as_ref()
                    .map(|sha| SourceLink::Commit { sha: sha.clone() })
                    .or(Some(SourceLink::Card {
                        card: facts.card_id,
                    })),
            }],
        });
    }
}

fn push_budget_status(facts: &GoalFacts, now: u64, out: &mut Vec<SummaryLine>) {
    let Some(budget) = &facts.ledger.budget else {
        return;
    };
    if let Some(reason) = budget.is_exceeded(now, facts.created_at) {
        out.push(SummaryLine {
            text: reason.clone(),
            sources: vec![SummarySource {
                kind: SourceKind::Gate,
                at: now,
                who: None,
                text: reason,
                open: Some(SourceLink::Card {
                    card: facts.card_id,
                }),
            }],
        });
    }
}
