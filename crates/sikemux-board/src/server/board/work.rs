//! Folded Workstream v2 projection (Decision #1010, ADR 0010).
//!
//! Combines board cards, open/forwarded person calls, baton signals, teammate work, and
//! external-wait triggers into a single `WorkStreamView` with five universal states.

use std::collections::{HashMap, HashSet};

use sikemux_corekit::wall_clock::{calendar, Zone};
use sikemux_view::calls::{CallResult, CallState, PersonCall};
use sikemux_view::proof::{ProofBadge, ProofState};
use sikemux_view::task_list::{TaskFact, TaskHolder, TaskOf, TaskRow, TaskSection, TeammateTask};
use sikemux_view::work::{
    is_done_today, BatonHop, BatonHopKind, ExternalBlocker, InternalWait, InternalWaitKind,
    RunOutcome, WaitParticipantStatus, WorkQuickAction, WorkRule, WorkState, WorkStreamItem,
    WorkStreamView, WorkTrustTier, WorkWaitBarrier,
};
use sikemux_view::workspace::PullChecks;

use super::*;

/// External-wait trigger signal supplied by core (CI watch, scheduled check, mail, webhook, etc.).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkExternalTrigger {
    pub id: u64,
    pub title: String,
    pub label: String,
    pub since: u64,
    pub next_check_at: Option<u64>,
    pub can_check_now: bool,
    pub source_hint: Option<String>,
    pub external_party: Option<String>,
    pub domain: Option<String>,
    pub icon_key: Option<String>,
    pub agent_id: Option<String>,
    pub card_id: Option<u64>,
}

/// All non-board signals folded alongside a project's board cards.
#[derive(Clone, Debug, Default)]
pub struct WorkFoldContext {
    pub now_ms: u64,
    pub calls: Vec<PersonCall>,
    pub teammate_tasks: Vec<TeammateTask>,
    pub external_triggers: Vec<WorkExternalTrigger>,
}

/// Computes the folded Workstream v2 view for `folder`.
pub fn work_stream(core: &Core, folder: &str, context: WorkFoldContext) -> WorkStreamView {
    let state = core.boards().state.locked();
    let board = state.of(folder);
    fold_board_and_context(core, folder, board, context)
}

/// Computes both the board's listed task rows and the folded Workstream v2 view under one
/// `boards().state` lock.
pub fn task_rows_and_work_stream(
    core: &Core,
    folder: &str,
    context: WorkFoldContext,
) -> (Vec<TaskRow>, WorkStreamView) {
    let state = core.boards().state.locked();
    let board = state.of(folder);
    let rows = board
        .map(|board| task_rows::rows_of_board(core, board))
        .unwrap_or_default();
    let work = fold_board_and_context(core, folder, board, context);
    (rows, work)
}

/// Stamps `last_checked_at` on a card's external blocker so "Check now" refreshes state cleanly.
pub fn mark_external_checked(
    core: &Core,
    folder: &str,
    card_id: u64,
    now_ms: u64,
) -> Result<Option<ExternalBlocker>, String> {
    let boards = core.boards();
    let mut state = boards.state.locked();
    let Some(board) = state.of_mut(folder) else {
        return Ok(None);
    };
    let card = board.card_mut(card_id)?;
    let mut changed = false;
    let updated = match card.external_blocker.as_mut() {
        Some(blocker) => {
            blocker.last_checked_at = Some(now_ms);
            changed = true;
            Some(blocker.clone())
        }
        None => None,
    };
    for blocker in &mut card.external_blockers {
        blocker.last_checked_at = Some(now_ms);
        changed = true;
    }
    let updated = updated.or_else(|| card.external_blockers.first().cloned());
    if changed {
        card.updated_at = card.updated_at.max(now_ms);
        boards.save(&mut state, folder);
    }
    drop(state);
    if changed {
        core.changed(What::ReadIn(Topic::Boards, Some(folder), None));
    }
    Ok(updated)
}

/// Returns true when `card_id` exists (and is not dropped) on `folder`'s board.
pub fn card_exists(core: &Core, folder: &str, card_id: u64) -> bool {
    let state = core.boards().state.locked();
    state
        .of(folder)
        .and_then(|board| board.card(card_id).ok())
        .is_some_and(|card| card.dropped.is_none())
}

/// Sets or updates the external blocker on a board card (e.g. an external magic approval wait).
pub fn set_external_blocker(
    core: &Core,
    folder: &str,
    card_id: u64,
    blocker: ExternalBlocker,
    now_ms: u64,
) -> Result<(), String> {
    let boards = core.boards();
    let mut state = boards.state.locked();
    let board = state
        .of_mut(folder)
        .ok_or_else(|| format!("There is no board for {folder}"))?;
    let card = board.card_mut(card_id)?;
    card.external_blocker = Some(blocker);
    card.updated_at = card.updated_at.max(now_ms);
    boards.save(&mut state, folder);
    drop(state);
    core.changed(What::ReadIn(Topic::Boards, Some(folder), None));
    Ok(())
}

/// Returns the active external blocker on `card_id`, if any.
pub fn external_blocker(core: &Core, folder: &str, card_id: u64) -> Option<ExternalBlocker> {
    let state = core.boards().state.locked();
    state
        .of(folder)
        .and_then(|board| board.card(card_id).ok())
        .and_then(|card| card.external_blocker.clone())
}

/// Clears a board card's external blocker when it matches `trigger_id`.
pub fn clear_external_blocker_for_trigger(
    core: &Core,
    folder: &str,
    card_id: u64,
    trigger_id: u64,
    now_ms: u64,
) -> bool {
    let boards = core.boards();
    let mut state = boards.state.locked();
    let Some(board) = state.of_mut(folder) else {
        return false;
    };
    let Ok(card) = board.card_mut(card_id) else {
        return false;
    };
    let matches = card
        .external_blocker
        .as_ref()
        .is_some_and(|blocker| blocker.trigger_id == Some(trigger_id));
    if !matches {
        return false;
    }
    card.external_blocker = None;
    card.updated_at = card.updated_at.max(now_ms);
    boards.save(&mut state, folder);
    drop(state);
    core.changed(What::ReadIn(Topic::Boards, Some(folder), None));
    true
}

/// Formats a `ProofBadge` into a single-line human-readable verification summary.
pub fn format_proof_summary(proof: &ProofBadge) -> String {
    let label = one_line(&proof.label);
    if !label.is_empty() {
        return label;
    }
    match proof.state {
        ProofState::Verified => match proof.passed {
            0 => "Verified".to_owned(),
            1 => "Verified (1 check passed)".to_owned(),
            count => format!("Verified ({count} checks passed)"),
        },
        ProofState::Failed => match proof.failed {
            0 => "Verification failed".to_owned(),
            1 => "1 verification check failed".to_owned(),
            count => format!("{count} verification checks failed"),
        },
        ProofState::Unverified | ProofState::Unknown => "Unverified".to_owned(),
    }
}

fn call_snoozed_until(call: &PersonCall, now_ms: u64) -> Option<u64> {
    if call.state != CallState::Open {
        return None;
    }
    call.snoozed_until
        .filter(|&until| now_ms == 0 || until > now_ms)
}

fn format_snoozed_until(until: u64, now_ms: u64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let Some(target) = calendar(until, Zone::Host) else {
        return "Snoozed".to_owned();
    };
    let time = format!("{:02}:{:02}", target.tm_hour, target.tm_min);
    let same_day = now_ms > 0
        && calendar(now_ms, Zone::Host).is_some_and(|today| {
            today.tm_year == target.tm_year && today.tm_yday == target.tm_yday
        });
    if same_day {
        format!("Snoozed until {time}")
    } else {
        let day = DAYS.get(target.tm_wday as usize).copied().unwrap_or("");
        format!("Snoozed until {day} {time}")
    }
}

pub(crate) fn fold_board_and_context(
    core: &Core,
    folder: &str,
    board: Option<&Board>,
    context: WorkFoldContext,
) -> WorkStreamView {
    let now_ms = context.now_ms;
    let open_calls: Vec<&PersonCall> = context
        .calls
        .iter()
        .filter(|call| call.state == CallState::Open)
        .collect();
    let mut settled_by_card: HashMap<u64, Vec<&PersonCall>> = HashMap::new();
    let mut settled_unindexed: Vec<&PersonCall> = Vec::new();
    for call in &context.calls {
        if !call_settled_for_artifacts(call) {
            continue;
        }
        if let Some(card_id) = call_task_id(call) {
            settled_by_card.entry(card_id).or_default().push(call);
        } else {
            settled_unindexed.push(call);
        }
    }
    let mut consumed_calls: HashSet<String> = HashSet::new();
    let mut items: Vec<WorkStreamItem> = Vec::new();

    if let Some(board) = board {
        let chiefs = core.workspaces().chiefs();
        let mut open_card_counts: HashMap<&str, usize> = HashMap::new();
        let mut in_progress_card_counts: HashMap<&str, usize> = HashMap::new();
        for card in board.cards.iter().filter(|card| {
            card.listed()
                && card.dropped.is_none()
                && !matches!(
                    card.status,
                    CardStatus::Done | CardStatus::Paused | CardStatus::Watching
                )
        }) {
            for agent in card_active_holders(card) {
                *open_card_counts.entry(agent).or_insert(0) += 1;
                if card.status == CardStatus::Progress {
                    *in_progress_card_counts.entry(agent).or_insert(0) += 1;
                }
            }
        }
        for card in board
            .cards
            .iter()
            .filter(|card| card.listed() && card.dropped.is_none() && !card.is_quiet_noop())
        {
            let matched_calls = match_calls_for_card(
                card,
                &open_calls,
                &consumed_calls,
                &chiefs,
                &in_progress_card_counts,
                now_ms,
            );
            for call in &matched_calls {
                consumed_calls.insert(call.id.clone());
            }
            let settled_calls =
                match_settled_calls_for_card(card, &settled_by_card, &settled_unindexed);
            items.push(fold_card(
                core,
                board,
                card,
                &matched_calls,
                &settled_calls,
                &context.external_triggers,
                &chiefs,
                &open_card_counts,
                now_ms,
            ));
        }
    }

    for call in open_calls {
        // Standalone snoozed calls live under the Needs you snoozed fold, not as duplicate radar rows.
        if consumed_calls.contains(&call.id)
            || (call_snoozed_until(call, now_ms).is_some() && call.forwarded.is_none())
        {
            continue;
        }
        items.push(fold_standalone_call(call));
    }

    for task in &context.teammate_tasks {
        if task.row.section == TaskSection::Dropped {
            continue;
        }
        items.push(fold_teammate_task(task, now_ms));
    }

    WorkStreamView::from_items(folder.to_owned(), items, now_ms)
}

fn card_agent_ids(card: &Card) -> Vec<&str> {
    let mut ids: Vec<&str> = Vec::new();
    if let Some(owner) = card.owner_id() {
        ids.push(owner);
    }
    if let Some(asked) = card.asked.as_ref() {
        for holder in &asked.owners {
            if !ids.contains(&holder.agent.as_str()) {
                ids.push(holder.agent.as_str());
            }
        }
    }
    ids
}

fn call_priority_rank(call: &PersonCall, now_ms: u64) -> u8 {
    if call.forwarded.is_none() && call_snoozed_until(call, now_ms).is_none() && !call.is_updating()
    {
        0
    } else if call.forwarded.is_some() {
        1
    } else {
        2
    }
}

fn match_calls_for_card<'a>(
    card: &Card,
    open_calls: &[&'a PersonCall],
    consumed: &HashSet<String>,
    chiefs: &HashSet<String>,
    in_progress_card_counts: &HashMap<&str, usize>,
    now_ms: u64,
) -> Vec<&'a PersonCall> {
    if card.status == CardStatus::Done || card.dropped.is_some() {
        return Vec::new();
    }
    let is_linked = |call: &&PersonCall| {
        if consumed.contains(&call.id) {
            return false;
        }
        if call.task_id == Some(card.id) || card.active_asks.iter().any(|id| id == &call.id) {
            return true;
        }
        let ask_ref = format!("ask:{}", call.id);
        card.wait_barriers.iter().any(|barrier| {
            !barrier.is_settled()
                && barrier.participants.iter().any(|p| {
                    p.status == WaitParticipantStatus::Pending && p.participant_ref == ask_ref
                })
        })
    };
    let mut linked: Vec<&'a PersonCall> = open_calls
        .iter()
        .copied()
        .filter(|call| is_linked(call))
        .collect();
    if !linked.is_empty() {
        sikemux_base::sort::by_key(&mut linked, |call| call_priority_rank(call, now_ms));
        return linked;
    }
    if card.status != CardStatus::Progress {
        return Vec::new();
    }
    // Only fall back to agent matching for a non-chief worker dedicated to this single active card.
    let holders = card_active_holders(card);
    if holders.is_empty() {
        return Vec::new();
    }
    let by_agent = |call: &&PersonCall| {
        if consumed.contains(&call.id) || call.task_id.is_some() {
            return false;
        }
        let subject = call.about.as_ref().unwrap_or(&call.asker);
        let agent = subject.agent_id.as_str();
        !subject.chief
            && !chiefs.contains(agent)
            && holders.contains(&agent)
            && in_progress_card_counts.get(agent).copied() == Some(1)
    };
    let mut matched: Vec<&'a PersonCall> = open_calls
        .iter()
        .copied()
        .filter(|call| by_agent(call))
        .collect();
    sikemux_base::sort::by_key(&mut matched, |call| call_priority_rank(call, now_ms));
    matched
}

fn card_active_holders(card: &Card) -> Vec<&str> {
    if let Some(owner) = card.owner_id() {
        return vec![owner];
    }
    let mut ids: Vec<&str> = Vec::new();
    if let Some(asked) = card.asked.as_ref() {
        for holder in &asked.owners {
            if !ids.contains(&holder.agent.as_str()) {
                ids.push(holder.agent.as_str());
            }
        }
    }
    ids
}

fn match_triggers_for_card<'a>(
    card: &Card,
    triggers: &'a [WorkExternalTrigger],
    chiefs: &HashSet<String>,
    open_card_counts: &HashMap<&str, usize>,
) -> Vec<&'a WorkExternalTrigger> {
    let explicit_trigger_id = card
        .external_blocker
        .as_ref()
        .and_then(|blocker| blocker.trigger_id);
    let mut matched: Vec<&'a WorkExternalTrigger> = triggers
        .iter()
        .filter(|trigger| {
            let trig_ref = format!("trigger:{}", trigger.id);
            trigger.card_id == Some(card.id)
                || card.trigger == Some(trigger.id)
                || explicit_trigger_id == Some(trigger.id)
                || card
                    .external_blockers
                    .iter()
                    .any(|blocker| blocker.trigger_id == Some(trigger.id))
                || card.wait_barriers.iter().any(|barrier| {
                    !barrier.is_settled()
                        && barrier.participants.iter().any(|p| {
                            p.status == WaitParticipantStatus::Pending
                                && p.participant_ref == trig_ref
                        })
                })
        })
        .collect();
    if !matched.is_empty() {
        return matched;
    }

    if matches!(
        card.status,
        CardStatus::Done | CardStatus::Paused | CardStatus::Watching
    ) {
        return Vec::new();
    }

    // Only fall back to agent matching for a non-chief worker dedicated to this one open card.
    let holders = card_active_holders(card);
    matched.extend(triggers.iter().filter(|trigger| {
        trigger.card_id.is_none()
            && trigger.agent_id.as_deref().is_some_and(|agent| {
                holders.contains(&agent)
                    && !chiefs.contains(agent)
                    && open_card_counts.get(agent).copied() == Some(1)
            })
    }));
    matched
}

fn primary_active_barrier(barriers: &[WorkWaitBarrier]) -> Option<&WorkWaitBarrier> {
    barriers
        .iter()
        .find(|b| b.is_impossible())
        .or_else(|| {
            barriers
                .iter()
                .find(|b| !b.is_settled() && b.has_external_pending())
        })
        .or_else(|| barriers.iter().find(|b| !b.is_settled()))
}

fn barrier_pending_owner_label(barrier: &WorkWaitBarrier) -> Option<String> {
    let labels: Vec<&str> = barrier
        .pending_participants()
        .map(|p| p.display_label.trim())
        .filter(|s| !s.is_empty())
        .collect();
    match labels.as_slice() {
        [] => None,
        [one] => Some((*one).to_owned()),
        [first, rest @ ..] => Some(format!("{first} +{}", rest.len())),
    }
}

#[allow(clippy::too_many_arguments)]
fn fold_card(
    core: &Core,
    board: &Board,
    card: &Card,
    matched_calls: &[&PersonCall],
    settled_calls: &[&PersonCall],
    external_triggers: &[WorkExternalTrigger],
    chiefs: &HashSet<String>,
    open_card_counts: &HashMap<&str, usize>,
    now_ms: u64,
) -> WorkStreamItem {
    let matched_call = matched_calls.first().copied();
    let title = card
        .asked
        .as_ref()
        .and_then(|asked| asked.name.as_deref())
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| display_title(core, board, card))
        .unwrap_or_else(|| card.title.clone());

    let proof_badge = verifier::badge_for_card(board, card);
    let latest_grade = super::grader::latest_grade_for_card(board, card);
    let grade = latest_grade.map(sikemux_view::proof::GradeReceipt::summary);
    let proof_summary = proof_badge
        .as_ref()
        .map(format_proof_summary)
        .or_else(|| {
            matched_calls
                .iter()
                .find_map(|call| call.proof.as_ref())
                .map(format_proof_summary)
        })
        .or_else(|| grade.as_ref().map(|g| g.format_summary()))
        .or_else(|| {
            card.checked
                .as_ref()
                .map(|sha| format!("Verified on {}", short_sha(sha)))
        });

    let mut artifact_ids = Vec::new();
    if let Some(asked) = card.asked.as_ref() {
        // A desk page's own id names its browser tab, not the artifact in it.
        for page in &asked.pages {
            if let Some(id) = sikemux_pages::page_id_in_url(&page.url) {
                push_unique(&mut artifact_ids, id);
            }
        }
    }
    for call in matched_calls {
        collect_call_artifacts(call, &mut artifact_ids);
    }
    for call in settled_calls {
        collect_call_artifacts(call, &mut artifact_ids);
    }

    let matched_triggers =
        match_triggers_for_card(card, external_triggers, chiefs, open_card_counts);
    let resolved_wait = resolve_wait(core, board, card, &matched_triggers);
    let active_barrier = primary_active_barrier(&card.wait_barriers);

    let requester_agent = card.asked.is_none() && card.created_by.is_some();
    let requester = match (&card.asked, &card.created_by) {
        (Some(_), _) | (None, None) => Some("You".to_owned()),
        (None, Some(maker)) => Some(
            maker
                .name
                .clone()
                .or_else(|| core.names().name(&maker.id))
                .unwrap_or_else(|| "Agents".to_owned()),
        ),
    };

    let has_agent_owner = card.owner_id().is_some()
        || card
            .asked
            .as_ref()
            .is_some_and(|asked| !asked.owners.is_empty());
    let mut owner = card.owner_name(core).or_else(|| {
        card.asked
            .as_ref()
            .and_then(|asked| asked.owners.last())
            .map(|holder| {
                core.names()
                    .name(&holder.agent)
                    .unwrap_or_else(|| "Agents".to_owned())
            })
    });
    let mut owner_agent = has_agent_owner;

    let mut ask_id = None;
    let linked_ask_ids: Vec<String> = if matched_calls.len() > 1 {
        matched_calls.iter().map(|call| call.id.clone()).collect()
    } else {
        Vec::new()
    };
    let mut quick_actions = Vec::new();
    let mut external_blocker = None;
    let mut external_blockers = Vec::new();
    let mut internal_wait = None;

    let actionable_call = matched_call.filter(|call| {
        call.forwarded.is_none()
            && call_snoozed_until(call, now_ms).is_none()
            && !call.is_updating()
    });

    let state = if let Some(call) = actionable_call {
        ask_id = Some(call.id.clone());
        quick_actions = call_quick_actions(call);
        WorkState::NeedsYou
    } else if card.status == CardStatus::Done {
        // Completed work has no active baton holder; completion attribution lives in baton_history.
        owner = None;
        owner_agent = false;
        WorkState::Done
    } else if card.status == CardStatus::Paused {
        WorkState::Paused
    } else if card.status == CardStatus::Watching {
        WorkState::Watching
    } else if let Some(barrier) = active_barrier {
        if let Some(call) = matched_call {
            ask_id = Some(call.id.clone());
        }
        if let Some(
            ResolvedWait::BlockedExternal(mut blockers)
            | ResolvedWait::WaitingExternal(mut blockers),
        ) = resolved_wait
        {
            if blockers.len() > 1 {
                external_blockers = blockers.clone();
            }
            external_blocker = blockers.drain(..1).next();
        }
        if barrier.is_impossible() || barrier.has_external_pending() {
            if external_blocker.is_none() {
                let first_ext = barrier.pending_participants().find(|p| p.external);
                let since = first_ext.map(|p| p.added_at).unwrap_or(barrier.created_at);
                let next_check_at = barrier
                    .chaser
                    .as_ref()
                    .and_then(|c| c.next_remind_at)
                    .or_else(|| {
                        first_ext
                            .and_then(|p| p.chaser.as_ref())
                            .and_then(|c| c.next_remind_at)
                    });
                let source_hint = first_ext.and_then(|p| p.source_hint.clone());
                external_blocker = Some(ExternalBlocker {
                    label: barrier.progress_summary(),
                    since,
                    can_check_now: false,
                    next_check_at,
                    last_checked_at: None,
                    trigger_id: None,
                    source_hint,
                    external_party: None,
                    domain: None,
                    icon_key: None,
                });
            }
            if let Some(pending_owner) = barrier_pending_owner_label(barrier) {
                owner = Some(pending_owner);
                owner_agent = false;
            }
            WorkState::BlockedExternal
        } else {
            if let Some(pending_owner) = barrier_pending_owner_label(barrier) {
                owner = Some(pending_owner);
                owner_agent = false;
            }
            WorkState::WithOthers
        }
    } else if let Some(call) = matched_call {
        ask_id = Some(call.id.clone());
        if let Some(forwarded) = call.forwarded.as_ref() {
            owner = Some(forwarded.to.name.clone());
            owner_agent = false;
            WorkState::WithOthers
        } else if let Some(updating) = call
            .updating
            .as_ref()
            .filter(|updating| updating.state == sikemux_view::calls::CallUpdateState::Updating)
        {
            owner = Some(updating.agent.name.clone());
            owner_agent = true;
            WorkState::Running
        } else {
            owner = Some("You".to_owned());
            owner_agent = false;
            WorkState::WithOthers
        }
    } else if let Some(wait) = resolved_wait {
        match wait {
            ResolvedWait::BlockedExternal(mut blockers) => {
                if blockers.len() > 1 {
                    external_blockers = blockers.clone();
                }
                external_blocker = blockers.drain(..1).next();
                WorkState::BlockedExternal
            }
            ResolvedWait::WaitingExternal(mut blockers) => {
                if blockers.len() > 1 {
                    external_blockers = blockers.clone();
                }
                external_blocker = blockers.drain(..1).next();
                WorkState::WithOthers
            }
            ResolvedWait::InternalUnassigned(wait) => {
                owner = None;
                owner_agent = false;
                internal_wait = Some(wait);
                WorkState::WithOthers
            }
            ResolvedWait::InternalDependency(wait) => {
                internal_wait = Some(wait);
                WorkState::WithOthers
            }
        }
    } else {
        WorkState::Running
    };

    let asked_done_at = card.asked.as_ref().map_or(0, |asked| {
        asked
            .landed_at
            .unwrap_or(0)
            .max(asked.completed_at.unwrap_or(0))
    });
    let calls_updated_at = matched_calls
        .iter()
        .map(|call| call.raised_at)
        .max()
        .unwrap_or(0);
    let updated_at = card.updated_at.max(calls_updated_at).max(asked_done_at);
    let done_today = is_done_today(state, updated_at, now_ms);

    let one_line_summary = card_one_line_summary(
        card,
        state,
        matched_call,
        active_barrier,
        external_blocker.as_ref(),
        internal_wait.as_ref(),
        proof_summary.as_deref(),
        owner.as_deref(),
        now_ms,
    );

    let details = Some(clipped(&one_line(&card.details), LISTED_TEXT_CHARS))
        .filter(|text| !text.is_empty() && *text != one_line_summary);

    let baton_history = build_card_baton_history(
        core,
        card,
        requester.as_deref(),
        matched_call,
        state,
        updated_at,
        now_ms,
    );

    let (standing, trigger_count, rule_count, suggested_rule_count) =
        standing_view(core, board, card);
    let triggers = match trigger_count {
        0 => Vec::new(),
        _ => (core.board_above().work_triggers)(core, &board.folder, card.id),
    };

    let mut item = WorkStreamItem {
        id: format!("task:{}", card.id),
        task_id: Some(card.id),
        title,
        state,
        done_today,
        one_line_summary,
        details,
        external_url: None,
        owner,
        owner_agent,
        owner_through: None,
        requester,
        requester_agent,
        trust_tier: matched_call.map_or(card.trust_tier, |call| call_trust(call, card.trust_tier)),
        group: card.group.clone(),
        stage: card.stage.clone(),
        ask_id,
        linked_ask_ids,
        quick_actions,
        proof_summary,
        grade,
        artifact_ids,
        external_blocker,
        external_blockers,
        wait_barriers: card.wait_barriers.clone(),
        internal_wait,
        with: None,
        baton_history,
        updated_at,
        created_at: card.at,
        lifecycle: card.lifecycle,
        standing,
        trigger_count,
        rule_count,
        suggested_rule_count,
        triggers,
        rules: rules_in_force(board, card),
        execution_host: None,
    };
    item.with = item.derived_with();
    item
}

/// The card's own standing rules, then those it inherits from cards above it, each text once.
fn rules_in_force(board: &Board, card: &Card) -> Vec<WorkRule> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut rules = Vec::new();
    for (depth, holder) in board.up_from(card).enumerate() {
        for rule in holder
            .goal
            .rules()
            .into_iter()
            .filter(|rule| rule.retired.is_none())
        {
            let norm = (rule.text.split_whitespace())
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            if !norm.is_empty() && seen.insert(norm) {
                rules.push(WorkRule {
                    id: rule.id,
                    text: one_line(&rule.text),
                    inherited: depth > 0,
                });
            }
        }
    }
    rules
}

enum ResolvedWait {
    BlockedExternal(Vec<ExternalBlocker>),
    WaitingExternal(Vec<ExternalBlocker>),
    InternalUnassigned(InternalWait),
    InternalDependency(InternalWait),
}

fn enrich_blocker_from_trigger(blocker: &mut ExternalBlocker, trigger: &WorkExternalTrigger) {
    if blocker.trigger_id.is_none() {
        blocker.trigger_id = Some(trigger.id);
    }
    if blocker.next_check_at.is_none() {
        blocker.next_check_at = trigger.next_check_at;
    }
    if blocker.source_hint.is_none() {
        blocker.source_hint = trigger.source_hint.clone();
    }
    if blocker.external_party.is_none() {
        blocker.external_party = trigger.external_party.clone();
    }
    if blocker.domain.is_none() {
        blocker.domain = trigger.domain.clone();
    }
    if blocker.icon_key.is_none() {
        blocker.icon_key = trigger.icon_key.clone();
    }
    blocker.can_check_now = blocker.can_check_now || trigger.can_check_now;
}

fn resolve_wait(
    core: &Core,
    board: &Board,
    card: &Card,
    triggers: &[&WorkExternalTrigger],
) -> Option<ResolvedWait> {
    let mut consumed_triggers: HashSet<u64> = HashSet::new();
    let mut explicit_blockers: Vec<ExternalBlocker> = Vec::new();

    let trigger_owned_by_barrier = |tid: u64| {
        let trig_ref = format!("trigger:{tid}");
        card.wait_barriers.iter().any(|barrier| {
            barrier
                .participants
                .iter()
                .any(|p| p.participant_ref == trig_ref)
        })
    };

    if let Some(mut blocker) = card.external_blocker.clone() {
        let matched = blocker
            .trigger_id
            .and_then(|tid| triggers.iter().copied().find(|t| t.id == tid))
            .or_else(|| match triggers {
                [only]
                    if card.external_blockers.is_empty() && !trigger_owned_by_barrier(only.id) =>
                {
                    Some(*only)
                }
                _ => None,
            });
        if let Some(trigger) = matched {
            enrich_blocker_from_trigger(&mut blocker, trigger);
            consumed_triggers.insert(trigger.id);
        }
        explicit_blockers.push(blocker);
    }
    for extra in &card.external_blockers {
        let mut blocker = extra.clone();
        if let Some(tid) = blocker.trigger_id {
            if let Some(trigger) = triggers.iter().copied().find(|t| t.id == tid) {
                enrich_blocker_from_trigger(&mut blocker, trigger);
                consumed_triggers.insert(trigger.id);
            }
        }
        explicit_blockers.push(blocker);
    }

    let mut trigger_blockers: Vec<ExternalBlocker> = Vec::new();
    for trigger in triggers {
        if consumed_triggers.contains(&trigger.id) {
            continue;
        }
        trigger_blockers.push(ExternalBlocker {
            label: trigger.label.clone(),
            since: trigger.since,
            can_check_now: trigger.can_check_now,
            next_check_at: trigger.next_check_at,
            last_checked_at: None,
            trigger_id: Some(trigger.id),
            source_hint: trigger.source_hint.clone(),
            external_party: trigger.external_party.clone(),
            domain: trigger.domain.clone(),
            icon_key: trigger.icon_key.clone(),
        });
    }

    if !explicit_blockers.is_empty() {
        explicit_blockers.extend(trigger_blockers);
        return Some(ResolvedWait::BlockedExternal(explicit_blockers));
    }

    if !trigger_blockers.is_empty() {
        return Some(ResolvedWait::WaitingExternal(trigger_blockers));
    }

    if let Some(pull) = card
        .pulls
        .iter()
        .rev()
        .find(|pull| pull.state == PullState::Open && pull.checks == Some(PullChecks::Pending))
    {
        return Some(ResolvedWait::WaitingExternal(vec![ExternalBlocker {
            label: format!("Waiting on PR #{} checks", pull.number),
            since: card.updated_at,
            can_check_now: true,
            next_check_at: None,
            last_checked_at: None,
            trigger_id: None,
            source_hint: Some("github".to_owned()),
            external_party: Some("GitHub PR".to_owned()),
            domain: Some("github.com".to_owned()),
            icon_key: Some("github".to_owned()),
        }]));
    }

    if let Some(since) = card
        .asked
        .as_ref()
        .filter(|asked| asked.owners.is_empty() && !asked.is_completed())
        .and_then(|asked| asked.nobody_since)
    {
        return Some(ResolvedWait::InternalUnassigned(InternalWait {
            kind: InternalWaitKind::Unassigned,
            label: "No owner — previous worker closed".to_owned(),
            since,
            depends_on: Vec::new(),
        }));
    }

    let waiting_on = board.waits_on(card);
    if !waiting_on.is_empty() {
        let label = match waiting_on.as_slice() {
            [dep_id] => match board.card(*dep_id).ok().map(Card::display_title) {
                Some(dep_title) if !dep_title.trim().is_empty() => {
                    format!("Waiting on #{dep_id}: {}", clipped(dep_title, 80))
                }
                _ => format!("Waiting on #{dep_id}"),
            },
            _ => format!("Waiting on {} tasks", waiting_on.len()),
        };
        return Some(ResolvedWait::InternalDependency(InternalWait {
            kind: InternalWaitKind::Dependency,
            label,
            since: card.updated_at,
            depends_on: waiting_on,
        }));
    }

    unheld(core, board, card).then(|| {
        ResolvedWait::InternalUnassigned(InternalWait {
            kind: InternalWaitKind::Unassigned,
            label: match card_agent_ids(card).is_empty() {
                true => "No owner yet",
                false => "No owner — previous worker closed",
            }
            .to_owned(),
            since: card.updated_at,
            depends_on: Vec::new(),
        })
    })
}

/// Whether no open agent is on the card or on unfinished work under it.
fn unheld(core: &Core, board: &Board, card: &Card) -> bool {
    let moves_by_itself = card.is_standing()
        || (card.status == CardStatus::Progress && card_agent_ids(card).is_empty());
    !moves_by_itself
        && views::live_holder(core, card).is_none()
        && !(board.cards.iter()).any(|under| {
            under.status != CardStatus::Done
                && under.dropped.is_none()
                && board.up_from(under).any(|above| above.id == card.id)
                && views::live_holder(core, under).is_some()
        })
}

#[allow(clippy::too_many_arguments)]
fn card_one_line_summary(
    card: &Card,
    state: WorkState,
    matched_call: Option<&PersonCall>,
    active_barrier: Option<&WorkWaitBarrier>,
    external_blocker: Option<&ExternalBlocker>,
    internal_wait: Option<&InternalWait>,
    proof_summary: Option<&str>,
    owner: Option<&str>,
    now_ms: u64,
) -> String {
    match state {
        WorkState::NeedsYou => matched_call
            .map(call_summary)
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| "Needs your decision".to_owned()),
        WorkState::BlockedExternal => active_barrier
            .map(WorkWaitBarrier::progress_summary)
            .filter(|text| !text.is_empty())
            .or_else(|| {
                external_blocker
                    .map(|blocker| one_line(&blocker.label))
                    .filter(|text| !text.is_empty())
            })
            .or_else(|| {
                internal_wait
                    .map(|wait| one_line(&wait.label))
                    .filter(|text| !text.is_empty())
            })
            .unwrap_or_else(|| "Waiting on external dependency".to_owned()),
        WorkState::WithOthers => {
            if let Some(summary) = active_barrier
                .map(WorkWaitBarrier::progress_summary)
                .filter(|text| !text.is_empty())
            {
                return summary;
            }
            if let Some(forwarded) = matched_call.and_then(|call| call.forwarded.as_ref()) {
                return format!("Waiting on {}", forwarded.to.name);
            }
            if let Some(until) = matched_call.and_then(|call| call_snoozed_until(call, now_ms)) {
                return format_snoozed_until(until, now_ms);
            }
            if let Some(label) = external_blocker
                .map(|blocker| one_line(&blocker.label))
                .filter(|text| !text.is_empty())
            {
                return label;
            }
            if let Some(label) = internal_wait
                .map(|wait| one_line(&wait.label))
                .filter(|text| !text.is_empty())
            {
                return label;
            }
            owner
                .map(|who| format!("With {who}"))
                .unwrap_or_else(|| "With another owner".to_owned())
        }
        WorkState::Done => card
            .result
            .as_deref()
            .map(one_line)
            .filter(|text| !text.is_empty())
            .or_else(|| proof_summary.map(str::to_owned))
            .unwrap_or_else(|| "Completed".to_owned()),
        WorkState::Paused => "Paused".to_owned(),
        WorkState::Watching => card
            .standing
            .as_ref()
            .and_then(|standing| standing.last_run_summary.as_deref())
            .map(one_line)
            .filter(|s| !s.is_empty())
            .map(|summary| clipped(&summary, 140))
            .unwrap_or_else(|| "Watching".to_owned()),
        WorkState::Running => {
            if card.is_standing() {
                if let Some(summary) = card
                    .standing
                    .as_ref()
                    .and_then(|standing| standing.last_run_summary.as_deref())
                    .map(one_line)
                    .filter(|s| !s.is_empty())
                {
                    return clipped(&summary, 140);
                }
            }
            let detail = one_line(&card.details);
            if !detail.is_empty() {
                clipped(&detail, 140)
            } else if let Some(stage) = card
                .stage
                .as_deref()
                .map(one_line)
                .filter(|s| !s.is_empty())
            {
                stage
            } else if card.is_standing() {
                "Watching".to_owned()
            } else {
                "In progress".to_owned()
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_card_baton_history(
    core: &Core,
    card: &Card,
    requester: Option<&str>,
    matched_call: Option<&PersonCall>,
    state: WorkState,
    updated_at: u64,
    now_ms: u64,
) -> Vec<BatonHop> {
    let mut hops = card.baton_history.clone();

    let starter = requester.unwrap_or("You").to_owned();
    let requester_agent = card.asked.is_none() && card.created_by.is_some();
    let has_start = hops.iter().any(|hop| hop.at <= card.at);
    if !has_start {
        // Work starts where its first move took it from, not where it sits now.
        let first_group = (card.baton_history.iter())
            .filter(|hop| hop.from_group.is_some())
            .min_by_key(|hop| hop.at)
            .and_then(|hop| hop.from_group.clone());
        hops.push(BatonHop {
            actor: starter,
            agent: requester_agent,
            through: None,
            at: card.at,
            summary: "Started work".to_owned(),
            kind: Some(BatonHopKind::Started),
            from_group: None,
            to_group: first_group.or_else(|| card.group.clone()),
        });
    }

    if let Some(asked) = card.asked.as_ref() {
        let hop_at = card.acted_at.max(card.at);
        for holder in &asked.owners {
            let actor = core
                .names()
                .name(&holder.agent)
                .unwrap_or_else(|| "Agents".to_owned());
            hops.push(BatonHop {
                actor,
                agent: true,
                through: None,
                at: hop_at,
                summary: "Picked up work".to_owned(),
                kind: Some(BatonHopKind::HandedOff),
                from_group: None,
                to_group: card.group.clone(),
            });
        }
    } else if let Some(owner_name) = card.owner_name(core) {
        let claim_at = card.acted_at.max(card.at);
        let already_recorded = hops
            .iter()
            .any(|hop| hop.actor == owner_name && hop.at == claim_at);
        if !already_recorded && claim_at > card.at {
            hops.push(BatonHop {
                actor: owner_name,
                agent: true,
                through: None,
                at: claim_at,
                summary: "Picked up work".to_owned(),
                kind: Some(BatonHopKind::HandedOff),
                from_group: None,
                to_group: card.group.clone(),
            });
        }
    }

    if let Some(call) = matched_call {
        if let Some(forwarded) = call.forwarded.as_ref() {
            hops.push(BatonHop {
                actor: forwarded.to.name.clone(),
                agent: false,
                through: None,
                at: forwarded.at,
                summary: "Forwarded for review".to_owned(),
                kind: Some(BatonHopKind::HandedOff),
                from_group: card.group.clone(),
                to_group: None,
            });
        } else if let Some(until) = call_snoozed_until(call, now_ms) {
            hops.push(BatonHop {
                actor: "You".to_owned(),
                agent: false,
                through: None,
                at: call.raised_at.max(card.updated_at),
                summary: format_snoozed_until(until, now_ms),
                kind: Some(BatonHopKind::Escalated),
                from_group: card.group.clone(),
                to_group: None,
            });
        }
    }

    if state == WorkState::Done
        && !hops
            .iter()
            .any(|hop| hop.at == updated_at && hop.summary == "Completed")
    {
        let (actor, agent) = resolve_completed_actor(core, card, requester, requester_agent);
        let summary = card
            .result
            .as_deref()
            .map(one_line)
            .filter(|text| !text.is_empty())
            .map(|text| clipped(&text, 100))
            .unwrap_or_else(|| "Completed".to_owned());
        hops.push(BatonHop {
            actor,
            agent,
            through: None,
            at: updated_at,
            summary,
            kind: Some(BatonHopKind::Approved),
            from_group: card.group.clone(),
            to_group: card.group.clone(),
        });
    }

    normalize_hops(hops)
}

fn resolve_completed_actor(
    core: &Core,
    card: &Card,
    requester: Option<&str>,
    requester_agent: bool,
) -> (String, bool) {
    if let Some(owner) = card.owner_name(core) {
        return (owner, true);
    }

    if let Some(asked) = card.asked.as_ref() {
        if let Some(by) = asked
            .completed_by
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            if let Some(agent_name) = core.names().name(by) {
                return (agent_name, true);
            }
            let person_name = (core.board_above().person_name)(core);
            if by == "You" || person_name.as_deref() == Some(by) {
                return ("You".to_owned(), false);
            }
            return (by.to_owned(), true);
        }
        if let Some(landed_by) = asked.landed_by.as_deref() {
            let actor = core
                .names()
                .name(landed_by)
                .unwrap_or_else(|| "Agents".to_owned());
            return (actor, true);
        }
        if let Some(holder) = asked.owners.last() {
            let actor = core
                .names()
                .name(&holder.agent)
                .unwrap_or_else(|| "Agents".to_owned());
            return (actor, true);
        }
        if let Some(last_owner) = asked.last_owners.last() {
            let actor = core
                .names()
                .name(last_owner)
                .unwrap_or_else(|| "Agents".to_owned());
            return (actor, true);
        }
        if asked.commit.is_some() {
            let actor = core
                .names()
                .name(&asked.to)
                .unwrap_or_else(|| "Agents".to_owned());
            return (actor, true);
        }
    }

    let actor = requester
        .map(str::to_owned)
        .unwrap_or_else(|| "You".to_owned());
    (actor, requester_agent)
}

fn fold_standalone_call(call: &PersonCall) -> WorkStreamItem {
    let mut artifact_ids = Vec::new();
    collect_call_artifacts(call, &mut artifact_ids);

    let requester = call
        .from_person
        .as_ref()
        .map(|person| person.name.clone())
        .or_else(|| Some("You".to_owned()));

    let mut hops = vec![BatonHop {
        actor: requester.clone().unwrap_or_else(|| "You".to_owned()),
        agent: false,
        through: None,
        at: call.raised_at,
        summary: "Raised for decision".to_owned(),
        kind: Some(BatonHopKind::Started),
        from_group: None,
        to_group: None,
    }];

    let (state, owner, owner_agent, quick_actions, one_line_summary, updated_at) =
        if let Some(forwarded) = call.forwarded.as_ref() {
            hops.push(BatonHop {
                actor: forwarded.to.name.clone(),
                agent: false,
                through: None,
                at: forwarded.at,
                summary: "Forwarded for review".to_owned(),
                kind: Some(BatonHopKind::HandedOff),
                from_group: None,
                to_group: None,
            });
            (
                WorkState::WithOthers,
                Some(forwarded.to.name.clone()),
                false,
                Vec::new(),
                format!("Waiting on {}", forwarded.to.name),
                forwarded.at.max(call.raised_at),
            )
        } else if let Some(updating) = call
            .updating
            .as_ref()
            .filter(|updating| updating.state == sikemux_view::calls::CallUpdateState::Updating)
        {
            (
                WorkState::Running,
                Some(updating.agent.name.clone()),
                true,
                Vec::new(),
                format!("@{} is updating", updating.agent.name),
                updating.at.max(call.raised_at),
            )
        } else {
            if let Some(returned) = call.returned_by.as_ref() {
                hops.push(BatonHop {
                    actor: returned.name.clone(),
                    agent: false,
                    through: None,
                    at: call.raised_at,
                    summary: "Returned for your review".to_owned(),
                    kind: Some(BatonHopKind::ReturnedForRework),
                    from_group: None,
                    to_group: None,
                });
            }
            (
                WorkState::NeedsYou,
                None,
                false,
                call_quick_actions(call),
                call_summary(call),
                call.updated_at
                    .unwrap_or(call.raised_at)
                    .max(call.raised_at),
            )
        };

    let mut item = WorkStreamItem {
        id: format!("call:{}", call.id),
        task_id: None,
        title: call.name().to_owned(),
        state,
        done_today: false,
        one_line_summary,
        details: None,
        external_url: None,
        owner,
        owner_agent,
        owner_through: None,
        requester,
        requester_agent: false,
        trust_tier: call_trust(call, WorkTrustTier::Internal),
        group: None,
        stage: None,
        ask_id: Some(call.id.clone()),
        linked_ask_ids: Vec::new(),
        quick_actions,
        proof_summary: call.proof.as_ref().map(format_proof_summary),
        grade: None,
        artifact_ids,
        external_blocker: None,
        external_blockers: Vec::new(),
        wait_barriers: Vec::new(),
        internal_wait: None,
        with: None,
        baton_history: normalize_hops(hops),
        updated_at,
        created_at: call.raised_at,
        lifecycle: sikemux_view::work::WorkLifecycle::Finite,
        standing: None,
        trigger_count: 0,
        rule_count: 0,
        suggested_rule_count: 0,
        triggers: Vec::new(),
        rules: Vec::new(),
        execution_host: None,
    };
    item.with = item.derived_with();
    item
}

fn fold_teammate_task(task: &TeammateTask, now_ms: u64) -> WorkStreamItem {
    let row = &task.row;
    let suffix = match &row.of {
        TaskOf::Task { id } => format!("task:{id}"),
        TaskOf::Call { id } => format!("call:{id}"),
    };
    let state = match row.section {
        TaskSection::Finished
        | TaskSection::Verified
        | TaskSection::Opened
        | TaskSection::Dropped => WorkState::Done,
        TaskSection::Standing if row.lifecycle.is_standing() => match row.standing {
            Some(ref standing) if standing.paused_at.is_some() => WorkState::Paused,
            _ => WorkState::Watching,
        },
        TaskSection::ForYou | TaskSection::Standing | TaskSection::Moving | TaskSection::Queued => {
            WorkState::WithOthers
        }
    };
    let done_today = is_done_today(state, row.since, now_ms);
    let proof_summary = row.proof.as_ref().map(format_proof_summary);
    let holder_label = row.holder.as_ref().and_then(format_holder_label);
    let fact_text = row.fact.as_ref().and_then(format_task_fact);
    let summary_text = row
        .summary
        .as_deref()
        .map(one_line)
        .filter(|text| !text.is_empty());
    let result_text = row
        .result
        .as_deref()
        .map(one_line)
        .filter(|text| !text.is_empty());
    let stage_text = row
        .stage
        .as_deref()
        .map(one_line)
        .filter(|text| !text.is_empty());
    let standing_summary = row
        .standing
        .as_ref()
        .and_then(|standing| standing.last_run_summary.as_deref())
        .map(one_line)
        .filter(|text| !text.is_empty());
    let group = row
        .group
        .as_deref()
        .map(one_line)
        .filter(|text| !text.is_empty());

    let one_line_summary = teammate_one_line_summary(
        task,
        state,
        holder_label.as_deref(),
        fact_text.as_deref(),
        proof_summary.as_deref(),
        summary_text.as_deref(),
        result_text.as_deref(),
        stage_text.as_deref(),
        standing_summary.as_deref(),
    );

    let details = summary_text
        .as_deref()
        .filter(|text| *text != one_line_summary)
        .map(str::to_owned);

    let baton_history = build_teammate_baton_history(
        task,
        state,
        group.as_deref(),
        holder_label.as_deref(),
        fact_text.as_deref(),
        proof_summary.as_deref(),
        summary_text.as_deref(),
        result_text.as_deref(),
        stage_text.as_deref(),
        standing_summary.as_deref(),
    );

    let mut item = WorkStreamItem {
        id: format!("teammate:{}:{suffix}", task.person.member),
        // Remote teammate task/call IDs are foreign and must never collide with local IDs.
        task_id: None,
        title: row.title.clone(),
        state,
        done_today,
        one_line_summary,
        details,
        external_url: row.external_url.clone(),
        owner: (!state.is_done()).then(|| task.person.name.clone()),
        owner_agent: false,
        owner_through: (row.section == TaskSection::Moving && !row.needs_you)
            .then(|| row.holder.as_ref().and_then(holder_name))
            .flatten(),
        requester: Some(task.person.name.clone()),
        requester_agent: false,
        trust_tier: WorkTrustTier::Internal,
        group,
        stage: stage_text,
        ask_id: None,
        linked_ask_ids: Vec::new(),
        quick_actions: Vec::new(),
        proof_summary,
        grade: None,
        artifact_ids: Vec::new(),
        external_blocker: None,
        external_blockers: Vec::new(),
        wait_barriers: Vec::new(),
        internal_wait: None,
        with: None,
        baton_history,
        updated_at: row.since,
        created_at: row.since,
        lifecycle: row.lifecycle,
        standing: row.standing.clone(),
        trigger_count: row.trigger_count,
        rule_count: row.rule_count,
        suggested_rule_count: row.suggested_rule_count,
        triggers: Vec::new(),
        rules: Vec::new(),
        execution_host: None,
    };
    item.with = item.derived_with();
    item
}

fn push_distinct_part(parts: &mut Vec<String>, candidate: Option<&str>) {
    let Some(text) = candidate.map(str::trim).filter(|text| !text.is_empty()) else {
        return;
    };
    if parts
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(text) || existing.contains(text))
    {
        return;
    }
    parts.push(text.to_owned());
}

fn holder_name(holder: &TaskHolder) -> Option<String> {
    let bare = holder.name.trim().trim_start_matches('@');
    (!bare.is_empty()).then(|| bare.to_owned())
}

fn format_holder_label(holder: &TaskHolder) -> Option<String> {
    let bare = holder_name(holder)?;
    match holder
        .cli
        .as_deref()
        .map(str::trim)
        .filter(|cli| !cli.is_empty())
    {
        Some(cli) => Some(format!("@{bare} ({cli})")),
        None => Some(format!("@{bare}")),
    }
}

fn format_checks(checks: PullChecks) -> &'static str {
    match checks {
        PullChecks::Passing => "checks passing",
        PullChecks::Failing => "checks failing",
        PullChecks::Pending => "checks pending",
    }
}

fn format_run_outcome(outcome: RunOutcome) -> &'static str {
    match outcome {
        RunOutcome::Running => "running",
        RunOutcome::AutoHandled => "auto-handled",
        RunOutcome::Escalated => "escalated",
        RunOutcome::Steered => "steered",
        RunOutcome::Promoted => "promoted",
        RunOutcome::Failed => "failed",
    }
}

fn format_task_fact(fact: &TaskFact) -> Option<String> {
    match fact {
        TaskFact::Landed { sha, checks } => {
            let short = short_sha(sha);
            Some(match checks {
                Some(checks) => format!("Landed {short} ({})", format_checks(*checks)),
                None => format!("Landed {short}"),
            })
        }
        TaskFact::Pull { number, checks } => Some(match checks {
            Some(checks) => format!("PR #{number} ({})", format_checks(*checks)),
            None => format!("PR #{number}"),
        }),
        TaskFact::Commits { count, checks } => {
            let commits = if *count == 1 {
                "1 commit".to_owned()
            } else {
                format!("{count} commits")
            };
            Some(match checks {
                Some(checks) => format!("{commits} ({})", format_checks(*checks)),
                None => commits,
            })
        }
        TaskFact::NoCommits | TaskFact::NobodySince { .. } => None,
        TaskFact::Call { choices, .. } => Some(if *choices > 0 {
            format!(
                "Needs decision ({choices} {})",
                if *choices == 1 { "option" } else { "options" }
            )
        } else {
            "Needs review".to_owned()
        }),
        TaskFact::LastRun {
            outcome, summary, ..
        } => {
            let text = summary
                .as_deref()
                .map(one_line)
                .filter(|text| !text.is_empty());
            Some(match text {
                Some(summary) => clipped(&summary, 120),
                None => format!("Last run: {}", format_run_outcome(*outcome)),
            })
        }
        TaskFact::NextRun { .. } => Some("Scheduled".to_owned()),
        TaskFact::Paused { .. } => Some("Paused".to_owned()),
        TaskFact::StandingStats {
            runs_30d,
            auto_handled_30d,
        } => (*runs_30d > 0).then(|| {
            format!(
                "{runs_30d} {} in 30d ({auto_handled_30d} auto-handled)",
                if *runs_30d == 1 { "run" } else { "runs" }
            )
        }),
    }
}

#[allow(clippy::too_many_arguments)]
fn teammate_one_line_summary(
    task: &TeammateTask,
    state: WorkState,
    holder_label: Option<&str>,
    fact_text: Option<&str>,
    proof_summary: Option<&str>,
    summary_text: Option<&str>,
    result_text: Option<&str>,
    stage_text: Option<&str>,
    standing_summary: Option<&str>,
) -> String {
    let row = &task.row;
    if row.section == TaskSection::Dropped {
        if let Some(dropped) = row.dropped.as_ref() {
            let why = one_line(&dropped.why);
            if !why.is_empty() {
                return clipped(&format!("Dropped: {why}"), 140);
            }
            if let Some(instead) = dropped
                .instead
                .as_deref()
                .map(one_line)
                .filter(|text| !text.is_empty())
            {
                return clipped(&format!("Dropped in favor of {instead}"), 140);
            }
        }
        return format!("Dropped by {}", task.person.name);
    }

    match state {
        WorkState::Done => {
            let mut parts = Vec::new();
            push_distinct_part(&mut parts, result_text);
            push_distinct_part(&mut parts, fact_text);
            push_distinct_part(&mut parts, proof_summary);
            if parts.is_empty() {
                push_distinct_part(&mut parts, summary_text);
            }
            if !parts.is_empty() {
                clipped(&parts.join(" · "), 140)
            } else if let Some(holder) = holder_label {
                format!("Completed by {} ({holder})", task.person.name)
            } else {
                format!("Completed by {}", task.person.name)
            }
        }
        WorkState::Paused => {
            let mut parts = vec!["Paused".to_owned()];
            push_distinct_part(&mut parts, standing_summary.or(summary_text));
            if parts.len() == 1 {
                format!("Paused · with {}", task.person.name)
            } else {
                clipped(&parts.join(" · "), 140)
            }
        }
        WorkState::Watching => {
            let mut parts = Vec::new();
            push_distinct_part(&mut parts, standing_summary);
            push_distinct_part(&mut parts, fact_text);
            if parts.is_empty() {
                push_distinct_part(&mut parts, summary_text);
            }
            if !parts.is_empty() {
                clipped(&parts.join(" · "), 140)
            } else {
                format!("Watching · with {}", task.person.name)
            }
        }
        _ => {
            let mut parts = Vec::new();
            if row.section == TaskSection::ForYou || row.needs_you {
                parts.push(format!("Waiting on {}", task.person.name));
                push_distinct_part(&mut parts, holder_label);
                push_distinct_part(&mut parts, fact_text);
                if fact_text.is_none() {
                    push_distinct_part(&mut parts, summary_text);
                }
            } else if row.section == TaskSection::Queued {
                parts.push("Queued (unassigned)".to_owned());
                push_distinct_part(&mut parts, stage_text);
                push_distinct_part(&mut parts, summary_text);
            } else {
                push_distinct_part(&mut parts, holder_label);
                push_distinct_part(&mut parts, fact_text);
                push_distinct_part(&mut parts, proof_summary);
                if fact_text.is_none() && proof_summary.is_none() {
                    push_distinct_part(&mut parts, stage_text);
                }
                if parts.is_empty() || (fact_text.is_none() && proof_summary.is_none()) {
                    push_distinct_part(&mut parts, summary_text);
                }
            }
            if !parts.is_empty() {
                clipped(&parts.join(" · "), 140)
            } else {
                format!("In progress with {}", task.person.name)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_teammate_baton_history(
    task: &TeammateTask,
    state: WorkState,
    group: Option<&str>,
    holder_label: Option<&str>,
    fact_text: Option<&str>,
    proof_summary: Option<&str>,
    summary_text: Option<&str>,
    result_text: Option<&str>,
    stage_text: Option<&str>,
    standing_summary: Option<&str>,
) -> Vec<BatonHop> {
    let row = &task.row;
    let to_group = group.map(str::to_owned);
    let through = row.holder.as_ref().and_then(holder_name);
    let mut hops = Vec::new();

    if row.section == TaskSection::Dropped {
        let mut parts = Vec::new();
        if let Some(dropped) = row.dropped.as_ref() {
            let why = one_line(&dropped.why);
            if !why.is_empty() {
                parts.push(format!("Dropped: {why}"));
            } else if let Some(instead) = dropped
                .instead
                .as_deref()
                .map(one_line)
                .filter(|text| !text.is_empty())
            {
                parts.push(format!("Dropped in favor of {instead}"));
            }
        }
        if parts.is_empty() {
            parts.push("Dropped task".to_owned());
        }
        hops.push(BatonHop {
            actor: task.person.name.clone(),
            agent: false,
            through: None,
            at: row.since,
            summary: clipped(&parts.join(" · "), 180),
            kind: Some(BatonHopKind::HandedOff),
            from_group: None,
            to_group,
        });
        return normalize_hops(hops);
    }

    if state == WorkState::Done {
        let mut parts = Vec::new();
        push_distinct_part(&mut parts, holder_label);
        push_distinct_part(&mut parts, result_text);
        push_distinct_part(&mut parts, fact_text);
        push_distinct_part(&mut parts, proof_summary);
        if parts.is_empty() {
            push_distinct_part(&mut parts, summary_text);
        }
        let summary = if parts.is_empty() {
            "Completed work".to_owned()
        } else {
            clipped(&parts.join(" · "), 180)
        };
        hops.push(BatonHop {
            actor: task.person.name.clone(),
            agent: false,
            through,
            at: row.since,
            summary,
            kind: Some(BatonHopKind::Approved),
            from_group: None,
            to_group,
        });
        return normalize_hops(hops);
    }

    if state == WorkState::Paused {
        let mut parts = vec!["Paused standing work".to_owned()];
        push_distinct_part(&mut parts, standing_summary.or(summary_text));
        hops.push(BatonHop {
            actor: task.person.name.clone(),
            agent: false,
            through: None,
            at: row.since,
            summary: clipped(&parts.join(" · "), 180),
            kind: Some(BatonHopKind::Escalated),
            from_group: None,
            to_group,
        });
        return normalize_hops(hops);
    }

    if state == WorkState::Watching {
        let mut parts = Vec::new();
        push_distinct_part(&mut parts, standing_summary);
        push_distinct_part(&mut parts, fact_text);
        if parts.is_empty() {
            parts.push("Watching standing work".to_owned());
        }
        hops.push(BatonHop {
            actor: task.person.name.clone(),
            agent: false,
            through: None,
            at: row.since,
            summary: clipped(&parts.join(" · "), 180),
            kind: Some(BatonHopKind::Started),
            from_group: None,
            to_group,
        });
        return normalize_hops(hops);
    }

    if row.section == TaskSection::ForYou || row.needs_you {
        let mut parts = vec![format!("Waiting on {}", task.person.name)];
        push_distinct_part(&mut parts, holder_label);
        push_distinct_part(&mut parts, fact_text);
        push_distinct_part(&mut parts, proof_summary);
        hops.push(BatonHop {
            actor: task.person.name.clone(),
            agent: false,
            through: None,
            at: row.since,
            summary: clipped(&parts.join(" · "), 180),
            kind: Some(BatonHopKind::Escalated),
            from_group: None,
            to_group,
        });
        return normalize_hops(hops);
    }

    if row.section == TaskSection::Queued {
        let mut parts = vec!["Queued (unassigned)".to_owned()];
        push_distinct_part(&mut parts, stage_text);
        push_distinct_part(&mut parts, summary_text);
        hops.push(BatonHop {
            actor: task.person.name.clone(),
            agent: false,
            through: None,
            at: row.since,
            summary: clipped(&parts.join(" · "), 180),
            kind: Some(BatonHopKind::Started),
            from_group: None,
            to_group,
        });
        return normalize_hops(hops);
    }

    // Active teammate work (Moving): keep actor as the teammate (agent = false) so `With`
    // always stays on the teammate rather than folding into the local user's `Agents`, while
    // naming the teammate's active agent and concrete progress in the activity trail.
    let mut progress_parts = Vec::new();
    push_distinct_part(&mut progress_parts, holder_label);
    push_distinct_part(&mut progress_parts, fact_text);
    push_distinct_part(&mut progress_parts, proof_summary);
    push_distinct_part(&mut progress_parts, stage_text);

    if let Some(summary) = summary_text {
        if !progress_parts.is_empty() {
            hops.push(BatonHop {
                actor: task.person.name.clone(),
                agent: false,
                through: None,
                at: row.since,
                summary: clipped(summary, 180),
                kind: Some(BatonHopKind::Started),
                from_group: None,
                to_group: to_group.clone(),
            });
            hops.push(BatonHop {
                actor: task.person.name.clone(),
                agent: false,
                through,
                at: task.heard.max(row.since),
                summary: clipped(&progress_parts.join(" · "), 180),
                kind: Some(BatonHopKind::HandedOff),
                from_group: None,
                to_group,
            });
        } else {
            hops.push(BatonHop {
                actor: task.person.name.clone(),
                agent: false,
                through: None,
                at: row.since,
                summary: clipped(summary, 180),
                kind: Some(BatonHopKind::Started),
                from_group: None,
                to_group,
            });
        }
    } else if !progress_parts.is_empty() {
        hops.push(BatonHop {
            actor: task.person.name.clone(),
            agent: false,
            through,
            at: row.since,
            summary: clipped(&progress_parts.join(" · "), 180),
            kind: Some(BatonHopKind::HandedOff),
            from_group: None,
            to_group,
        });
    } else {
        hops.push(BatonHop {
            actor: task.person.name.clone(),
            agent: false,
            through: None,
            at: row.since,
            summary: "In progress".to_owned(),
            kind: Some(BatonHopKind::Started),
            from_group: None,
            to_group,
        });
    }

    normalize_hops(hops)
}

/// A call holding an action that runs outside on a yes is behind the Production gate.
fn call_trust(call: &PersonCall, otherwise: WorkTrustTier) -> WorkTrustTier {
    match call.action {
        Some(_) => WorkTrustTier::Production,
        None => otherwise,
    }
}

fn call_quick_actions(call: &PersonCall) -> Vec<WorkQuickAction> {
    call.options
        .iter()
        .map(|option| WorkQuickAction {
            id: option.id.clone(),
            label: option.label.clone(),
            recommended: call.pick.as_deref() == Some(option.id.as_str())
                || call.pick.as_deref() == Some(option.label.as_str()),
            detail: option.detail.clone(),
        })
        .collect()
}

fn call_summary(call: &PersonCall) -> String {
    let headline = one_line(&call.headline);
    if !headline.is_empty() {
        return clipped(&headline, 140);
    }
    let question = one_line(&call.question);
    if !question.is_empty() {
        return clipped(&question, 140);
    }
    "Needs your decision".to_owned()
}

fn call_task_id(call: &PersonCall) -> Option<u64> {
    call.task_id.or_else(|| {
        let raw = call.work_id.as_deref()?.trim();
        raw.strip_prefix('#')
            .or_else(|| raw.strip_prefix("work_"))
            .and_then(|digits| digits.parse().ok())
    })
}

fn call_settled_for_artifacts(call: &PersonCall) -> bool {
    if call.page.is_none() && call.more_pages.is_empty() {
        return false;
    }
    match call.state {
        CallState::Answered => true,
        CallState::Closed => call
            .outcome
            .as_ref()
            .is_some_and(|outcome| outcome.result != CallResult::Withdrawn),
        CallState::Open | CallState::Unknown => false,
    }
}

fn match_settled_calls_for_card<'a>(
    card: &Card,
    settled_by_card: &HashMap<u64, Vec<&'a PersonCall>>,
    settled_unindexed: &[&'a PersonCall],
) -> Vec<&'a PersonCall> {
    let mut matched: Vec<&'a PersonCall> =
        settled_by_card.get(&card.id).cloned().unwrap_or_default();
    if !card.wait_barriers.is_empty() && !settled_unindexed.is_empty() {
        for &call in settled_unindexed {
            let ask_ref = format!("ask:{}", call.id);
            let linked = card.wait_barriers.iter().any(|barrier| {
                barrier.participants.iter().any(|p| {
                    p.status == WaitParticipantStatus::Settled && p.participant_ref == ask_ref
                })
            });
            if linked {
                matched.push(call);
            }
        }
    }
    sikemux_base::sort::by(&mut matched, |left, right| {
        let settled_at = |call: &PersonCall| {
            call.answer
                .as_ref()
                .map(|answer| answer.at)
                .or_else(|| call.outcome.as_ref().map(|outcome| outcome.at))
                .unwrap_or(call.raised_at)
        };
        settled_at(right)
            .cmp(&settled_at(left))
            .then_with(|| right.raised_at.cmp(&left.raised_at))
            .then_with(|| left.id.cmp(&right.id))
    });
    matched
}

fn collect_call_artifacts(call: &PersonCall, out: &mut Vec<String>) {
    if let Some(page) = call.page.as_ref() {
        push_unique(out, page.id.clone());
    }
    for page in &call.more_pages {
        push_unique(out, page.id.clone());
    }
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !value.is_empty() && !list.contains(&value) {
        list.push(value);
    }
}

fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn normalize_hops(mut hops: Vec<BatonHop>) -> Vec<BatonHop> {
    // Preserve lifecycle ordering (Started -> Picked up -> Completed) when timestamps tie.
    sikemux_base::sort::by_key(&mut hops, |hop| hop.at);
    let mut unique: Vec<BatonHop> = Vec::with_capacity(hops.len());
    for hop in hops {
        let duplicate = unique.iter().any(|existing| {
            existing.at == hop.at
                && existing.actor == hop.actor
                && existing.summary == hop.summary
                && existing.from_group == hop.from_group
                && existing.to_group == hop.to_group
        });
        if !duplicate {
            unique.push(hop);
        }
    }
    unique
}
