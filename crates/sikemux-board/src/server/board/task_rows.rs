//! The board's tasks as rows of the person's one list of tasks.

use sikemux_view::proof::{ProofBadge, ProofState};
use sikemux_view::task_list::{TaskDropped, TaskFact, TaskHolder, TaskOf, TaskRow, TaskSection};
use sikemux_view::workspace::PullChecks;

use super::*;

/// The listed tasks on the board at `folder`, in board order.
pub fn task_rows(core: &Core, folder: &str) -> Vec<TaskRow> {
    let state = core.boards().state.locked();
    let Some(board) = state.of(folder) else {
        return Vec::new();
    };
    rows_of_board(core, board)
}

pub(super) fn rows_of_board(core: &Core, board: &Board) -> Vec<TaskRow> {
    (board.cards.iter())
        .filter(|card| card.listed() && !card.is_quiet_noop())
        .map(|card| row(core, board, card))
        .collect()
}

fn row(core: &Core, board: &Board, card: &Card) -> TaskRow {
    let proof = verifier::badge_for_card(board, card);
    let section = section(core, card, proof.as_ref());
    let asked = card.asked.as_ref();
    let ask_ids = waiting_asks(core, board, card);
    let needs_you = waits_on_person(core, board, card);
    let (standing, trigger_count, rule_count, suggested_rule_count) =
        standing_view(core, board, card);
    let title = (asked.and_then(|asked| asked.name.clone()))
        .or_else(|| display_title(core, board, card))
        .unwrap_or_else(|| card.title.clone());
    let summary = {
        let text = one_line(&card.details);
        (!text.is_empty()).then(|| clipped(&text, LISTED_TEXT_CHARS))
    };
    let result = card
        .result
        .as_deref()
        .map(one_line)
        .filter(|text| !text.is_empty())
        .map(|text| clipped(&text, LISTED_TEXT_CHARS));
    let group = card
        .group
        .as_deref()
        .map(one_line)
        .filter(|text| !text.is_empty());
    let stage = card
        .stage
        .as_deref()
        .map(one_line)
        .filter(|text| !text.is_empty());
    let external_url = (card.pulls.iter().rev())
        .find(|pull| pull.state == PullState::Open)
        .or_else(|| card.pulls.last())
        .map(|pull| pull.url.as_str())
        .or_else(|| {
            card.ticket
                .as_ref()
                .and_then(|ticket| ticket.url.as_deref())
        })
        .map(str::trim)
        .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
        .map(str::to_owned);
    TaskRow {
        of: TaskOf::Task { id: card.id },
        section,
        title,
        fact: Some(fact(card, section, standing.as_ref())),
        holder: holder_of(core, card),
        since: since(card, section, standing.as_ref()),
        dropped: card.dropped.as_ref().map(|dropped| TaskDropped {
            by: match &dropped.by {
                DroppedBy::Agent { id, name } => {
                    Some(core.names().name(id).unwrap_or(name.clone()))
                }
                DroppedBy::Person | DroppedBy::Board => None,
            },
            by_board: dropped.by == DroppedBy::Board,
            why: one_line(&dropped.why),
            instead: (dropped.instead)
                .and_then(|id| board.card(id).ok())
                .map(|card| card.title.clone()),
        }),
        asked: asked.is_some(),
        proof,
        task_id: Some(card.id),
        work_id: Some(format!("#{}", card.id)),
        ask_ids,
        needs_you,
        lifecycle: card.lifecycle,
        standing,
        trigger_count,
        rule_count,
        suggested_rule_count,
        summary,
        result,
        group,
        stage,
        external_url,
    }
}

fn is_verified_foldable(card: &Card, proof: Option<&ProofBadge>) -> bool {
    if !card.ci.is_empty() {
        return false;
    }
    match proof {
        Some(badge) => badge.state == ProofState::Verified,
        None => card.checked.is_some(),
    }
}

fn section(core: &Core, card: &Card, proof: Option<&ProofBadge>) -> TaskSection {
    if card.dropped.is_some() {
        TaskSection::Dropped
    } else if card.status == CardStatus::Done {
        if card.opened_at.is_some() {
            TaskSection::Opened
        } else if is_verified_foldable(card, proof) {
            TaskSection::Verified
        } else {
            TaskSection::Finished
        }
    } else if card.is_standing() {
        TaskSection::Standing
    } else if live_holder(core, card).is_some()
        || (card.status == CardStatus::Progress
            && card.asked.is_none()
            && card.owner_id().is_none())
    {
        TaskSection::Moving
    } else {
        TaskSection::Queued
    }
}

fn nobody_since(card: &Card) -> u64 {
    (card.asked.as_ref())
        .and_then(|asked| asked.nobody_since)
        .unwrap_or(card.updated_at)
}

fn since(
    card: &Card,
    section: TaskSection,
    standing: Option<&sikemux_view::work::StandingSummary>,
) -> u64 {
    match section {
        TaskSection::Dropped => card.ended_at(),
        TaskSection::Standing => standing
            .and_then(|summary| summary.last_run_at)
            .unwrap_or(card.updated_at),
        TaskSection::Moving => card.acted_at.max(card.at),
        TaskSection::Queued => nobody_since(card),
        TaskSection::ForYou
        | TaskSection::Finished
        | TaskSection::Verified
        | TaskSection::Opened => card.updated_at,
    }
}

fn fact(
    card: &Card,
    section: TaskSection,
    standing: Option<&sikemux_view::work::StandingSummary>,
) -> TaskFact {
    if section == TaskSection::Standing {
        if card.status == CardStatus::Paused {
            return TaskFact::Paused {
                since: standing
                    .and_then(|summary| summary.paused_at)
                    .unwrap_or(card.updated_at),
            };
        }
        if let Some(summary) = standing {
            if let Some(at) = summary.last_run_at {
                return TaskFact::LastRun {
                    at,
                    outcome: summary
                        .last_run_outcome
                        .unwrap_or(sikemux_view::work::RunOutcome::AutoHandled),
                    summary: summary.last_run_summary.clone(),
                };
            }
            if let Some(at) = summary.next_run_at {
                return TaskFact::NextRun { at };
            }
            return TaskFact::StandingStats {
                runs_30d: summary.runs_30d,
                auto_handled_30d: summary.auto_handled_30d,
            };
        }
        return TaskFact::StandingStats {
            runs_30d: 0,
            auto_handled_30d: 0,
        };
    }
    if section == TaskSection::Queued {
        return TaskFact::NobodySince {
            at: nobody_since(card),
        };
    }
    let failing = !card.ci.is_empty();
    let checks_of = |sha: &str| {
        if card.checked.as_deref() == Some(sha) {
            Some(PullChecks::Passing)
        } else {
            failing.then_some(PullChecks::Failing)
        }
    };
    let landed = (card.commits.iter().rev())
        .find(|commit| commit.landed)
        .map(|commit| commit.sha.clone())
        .or_else(|| card.asked.as_ref().and_then(|asked| asked.commit.clone()));
    if let Some(sha) = landed {
        return TaskFact::Landed {
            checks: checks_of(&sha),
            sha,
        };
    }
    if let Some(pull) = (card.pulls.iter().rev()).find(|pull| pull.state == PullState::Open) {
        return TaskFact::Pull {
            number: pull.number,
            checks: pull.checks,
        };
    }
    match card.commits.len() {
        0 => TaskFact::NoCommits,
        count => TaskFact::Commits {
            count: u32::try_from(count).unwrap_or(u32::MAX),
            checks: failing.then_some(PullChecks::Failing),
        },
    }
}

fn holder_of(core: &Core, card: &Card) -> Option<TaskHolder> {
    let is_active = card.status != CardStatus::Done && card.dropped.is_none();
    let agent_id = if is_active {
        live_holder(core, card)?
    } else {
        (card.asked.as_ref())
            .and_then(|asked| asked.owners.last())
            .map(|owner| owner.agent.as_str())
            .or_else(|| card.owner_id())?
    };
    let name = match card.owner_id() == Some(agent_id) {
        true => card.owner_name(core),
        false => core.names().name(agent_id),
    };
    Some(TaskHolder {
        agent_id: agent_id.to_owned(),
        name: name.unwrap_or_else(|| agent_id.to_owned()),
        cli: None,
        face: None,
    })
}
