//! Multi-party `WorkWait` barriers (`AllOf`, `AnyOf`, `Quorum(n)`), atomic delegation, and
//! bounded auto-chaser tracking on board cards.

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::work::{
    BatonHop, BatonHopKind, WaitBarrierKind, WaitChaserPolicy, WaitDelegationRecord,
    WaitParticipantKind, WaitParticipantStatus, WorkWaitBarrier, WorkWaitParticipant,
};

use super::*;

const MAX_BARRIERS_PER_CARD: usize = 16;
const MAX_PARTICIPANTS_PER_BARRIER: usize = 32;
const DEFAULT_CHASER_MAX_REMINDERS: u32 = 3;

#[derive(Clone, Debug)]
pub struct WaitParticipantInput {
    pub participant_ref: String,
    pub display_label: Option<String>,
    pub external: Option<bool>,
    pub source_hint: Option<String>,
    pub remind_after_secs: Option<u64>,
    pub max_reminders: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct AddWaitBarrierInput {
    pub id: Option<String>,
    pub label: String,
    pub kind: WaitBarrierKind,
    pub participants: Vec<WaitParticipantInput>,
    pub remind_after_secs: Option<u64>,
    pub max_reminders: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct BarrierSettlement {
    pub card_id: u64,
    pub barrier: WorkWaitBarrier,
    pub newly_settled: bool,
    pub impossible: bool,
    pub cancelled_trigger_ids: Vec<u64>,
}

#[derive(Clone, Debug)]
pub struct DelegationResult {
    pub card_id: u64,
    pub barrier: WorkWaitBarrier,
    pub record: WaitDelegationRecord,
    pub cancelled_trigger_ids: Vec<u64>,
}

#[derive(Clone, Debug)]
pub struct ChaserTickResult {
    pub card_id: u64,
    pub barrier_id: String,
    pub fired: bool,
    pub exhausted: bool,
    pub reminders_sent: u32,
    pub max_reminders: u32,
    pub next_remind_at: Option<u64>,
    pub pending_refs: Vec<String>,
    pub pending_labels: Vec<String>,
    pub cancelled_trigger_ids: Vec<u64>,
}

fn build_optional_chaser(
    remind_after_secs: Option<u64>,
    max_reminders: Option<u32>,
    now_ms: u64,
) -> Result<Option<WaitChaserPolicy>, String> {
    match (remind_after_secs, max_reminders) {
        (None, None) => Ok(None),
        (None, Some(_)) => {
            Err("`remindAfterSecs` is required when `maxReminders` is specified".to_owned())
        }
        (Some(secs), max) => Ok(Some(WaitChaserPolicy::new(
            secs,
            max.unwrap_or(DEFAULT_CHASER_MAX_REMINDERS),
            now_ms,
        )?)),
    }
}

fn contains_raw_email(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        let cleaned = word.trim_matches(|c: char| {
            matches!(
                c,
                '<' | '>' | '(' | ')' | '[' | ']' | ',' | ';' | '"' | '\''
            )
        });
        if let Some((local, domain)) = cleaned.split_once('@') {
            !local.is_empty() && domain.contains('.') && !domain.ends_with('.')
        } else {
            false
        }
    })
}

fn canonical_participant_ref(raw: &str) -> Result<(WaitParticipantKind, String, String), String> {
    let (kind, bare) = WaitParticipantKind::parse_ref(raw)?;
    let canonical = format!("{}{bare}", kind.prefix());
    Ok((kind, bare.to_owned(), canonical))
}

fn clean_display_label(label: Option<String>, fallback_ref: &str) -> Result<String, String> {
    let resolved = label
        .as_deref()
        .map(one_line)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_ref.to_owned());
    if contains_raw_email(&resolved) {
        return Err(
            "display_label must not contain a raw email address (use a name or masked label)"
                .to_owned(),
        );
    }
    Ok(clipped(&resolved, 120))
}

fn next_barrier_id(card: &Card, requested: Option<&str>) -> Result<String, String> {
    if let Some(id) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        if card.wait_barriers.iter().any(|b| b.id == id) {
            return Err(format!(
                "wait barrier `{id}` already exists on #{}",
                card.id
            ));
        }
        return Ok(clipped(id, 64));
    }
    let mut seq = card.wait_barriers.len() as u64 + 1;
    loop {
        let candidate = format!("wb-{seq}");
        if !card.wait_barriers.iter().any(|b| b.id == candidate) {
            return Ok(candidate);
        }
        seq += 1;
    }
}

fn collect_all_chaser_triggers(barrier: &mut WorkWaitBarrier) -> Vec<u64> {
    let mut ids = Vec::new();
    if let Some(chaser) = barrier.chaser.as_mut() {
        chaser.next_remind_at = None;
        if let Some(tid) = chaser.trigger_id.take() {
            ids.push(tid);
        }
    }
    for participant in &mut barrier.participants {
        if let Some(chaser) = participant.chaser.as_mut() {
            chaser.next_remind_at = None;
            if let Some(tid) = chaser.trigger_id.take() {
                if !ids.contains(&tid) {
                    ids.push(tid);
                }
            }
        }
    }
    ids
}

/// Clears and returns every chaser trigger ID attached to any barrier on `card`.
pub(super) fn collect_card_chaser_triggers(card: &mut Card) -> Vec<u64> {
    let mut ids = Vec::new();
    for barrier in &mut card.wait_barriers {
        for tid in collect_all_chaser_triggers(barrier) {
            if !ids.contains(&tid) {
                ids.push(tid);
            }
        }
    }
    ids
}

/// Adds a multi-party [`WorkWaitBarrier`] (`AllOf`, `AnyOf`, `Quorum(n)`) to a board card.
pub fn add_wait_barrier(
    core: &Core,
    project: &str,
    card_id: u64,
    input: AddWaitBarrierInput,
) -> Result<WorkWaitBarrier, String> {
    let label = clipped(&one_line(&input.label), 140);
    if label.is_empty() {
        return Err("wait barrier `label` must not be empty".to_owned());
    }
    if contains_raw_email(&label) {
        return Err(
            "wait barrier `label` must not contain a raw email address (use a name or masked label)"
                .to_owned(),
        );
    }
    if input.participants.is_empty() {
        return Err("wait barrier must have at least one participant".to_owned());
    }
    if input.participants.len() > MAX_PARTICIPANTS_PER_BARRIER {
        return Err(format!(
            "wait barrier cannot exceed {MAX_PARTICIPANTS_PER_BARRIER} participants"
        ));
    }
    if let WaitBarrierKind::Quorum { required } = input.kind {
        if required == 0 || (required as usize) > input.participants.len() {
            return Err(format!(
                "quorum `required` ({required}) must be between 1 and participant count ({})",
                input.participants.len()
            ));
        }
    }

    let now = epoch_ms();
    let barrier_chaser = build_optional_chaser(input.remind_after_secs, input.max_reminders, now)?;
    let mut seen_refs = HashSet::new();
    let mut participants = Vec::with_capacity(input.participants.len());
    let mut linked_ask_ids = Vec::new();

    for raw in input.participants {
        let (kind, bare, canonical_ref) = canonical_participant_ref(&raw.participant_ref)?;
        if !seen_refs.insert(canonical_ref.clone()) {
            return Err(format!(
                "duplicate participant `{canonical_ref}` in wait barrier"
            ));
        }
        let display_label = clean_display_label(raw.display_label, &canonical_ref)?;
        let chaser = build_optional_chaser(raw.remind_after_secs, raw.max_reminders, now)?;
        let external = raw
            .external
            .unwrap_or_else(|| kind.is_external_by_default());
        if kind == WaitParticipantKind::Ask {
            linked_ask_ids.push(bare);
        }
        participants.push(WorkWaitParticipant {
            participant_ref: canonical_ref,
            kind,
            display_label,
            external,
            status: WaitParticipantStatus::Pending,
            added_at: now,
            settled_at: None,
            resolution_note: None,
            source_hint: raw
                .source_hint
                .map(|s| clipped(&one_line(&s), 40))
                .filter(|s| !s.is_empty()),
            chaser,
            delegation_history: Vec::new(),
        });
    }

    let boards = core.boards();
    let mut state = boards.state.locked();
    let Some(board) = state.of_mut(project) else {
        return Err(format!("No board found for project `{project}`"));
    };
    let card = board.card_mut(card_id)?;
    if card.status == CardStatus::Done || card.dropped.is_some() {
        return Err(format!(
            "Cannot add wait barrier to completed or dropped task #{card_id}"
        ));
    }
    if card.wait_barriers.len() >= MAX_BARRIERS_PER_CARD {
        return Err(format!(
            "Task #{card_id} already has the maximum of {MAX_BARRIERS_PER_CARD} wait barriers"
        ));
    }

    let id = next_barrier_id(card, input.id.as_deref())?;
    let barrier = WorkWaitBarrier {
        id,
        label,
        kind: input.kind,
        participants,
        created_at: now,
        settled_at: None,
        chaser: barrier_chaser,
    };
    let summary = barrier.progress_summary();
    card.wait_barriers.push(barrier.clone());

    for ask_id in linked_ask_ids {
        if !card.active_asks.iter().any(|existing| existing == &ask_id) {
            card.active_asks.push(ask_id);
        }
        if matches!(card.status, CardStatus::Open | CardStatus::Watching) {
            if card.status_before_ask.is_none() {
                card.status_before_ask = Some(card.status);
            }
            card.status = CardStatus::Progress;
        }
    }

    card.baton_history.push(BatonHop {
        actor: "Agents".to_owned(),
        agent: true,
        through: None,
        at: now,
        summary: format!("Waiting: {summary}"),
        kind: Some(BatonHopKind::HandedOff),
        from_group: card.group.clone(),
        to_group: None,
    });
    card.updated_at = now;
    boards.save(&mut state, project);
    drop(state);

    core.changed(What::ReadIn(Topic::Boards, Some(project), None));
    Ok(barrier)
}

/// Lists all wait barriers attached to a board card.
pub fn list_wait_barriers(
    core: &Core,
    project: &str,
    card_id: u64,
) -> Result<Vec<WorkWaitBarrier>, String> {
    let state = core.boards().state.locked();
    let Some(board) = state.of(project) else {
        return Err(format!("No board found for project `{project}`"));
    };
    let card = board.card(card_id)?;
    Ok(card.wait_barriers.clone())
}

/// Marks one participant in a wait barrier as `Settled`, `Declined`, or `Cancelled`, evaluating
/// `AllOf` / `AnyOf` / `Quorum(n)` settlement atomically.
#[allow(clippy::too_many_arguments)]
pub fn settle_wait_participant(
    core: &Core,
    project: &str,
    card_id: u64,
    barrier_id: &str,
    participant_ref: &str,
    status: WaitParticipantStatus,
    note: Option<&str>,
    actor: Option<&str>,
) -> Result<BarrierSettlement, String> {
    if !matches!(
        status,
        WaitParticipantStatus::Settled
            | WaitParticipantStatus::Declined
            | WaitParticipantStatus::Cancelled
    ) {
        return Err("status must be settled, declined, or cancelled".to_owned());
    }
    let (_, _, target_ref) = canonical_participant_ref(participant_ref)?;
    let actor_clean = match actor.map(one_line).filter(|s| !s.is_empty()) {
        Some(raw) => {
            if contains_raw_email(&raw) {
                return Err(
                    "`actor` must not contain a raw email address (use a name or masked label)"
                        .to_owned(),
                );
            }
            Some(clipped(&raw, 120))
        }
        None => None,
    };
    let now = epoch_ms();
    let note_clean = note
        .map(one_line)
        .filter(|s| !s.is_empty())
        .map(|s| clipped(&s, 240));

    let boards = core.boards();
    let mut state = boards.state.locked();
    let key = state.key(project);
    let Some(board) = state.of_mut(project) else {
        return Err(format!("No board found for project `{project}`"));
    };
    let card = board.card_mut(card_id)?;
    let barrier = card
        .wait_barriers
        .iter_mut()
        .find(|b| b.id == barrier_id)
        .ok_or_else(|| format!("Wait barrier `{barrier_id}` not found on task #{card_id}"))?;

    let was_settled = barrier.is_settled();
    let was_impossible = barrier.is_impossible();
    if was_settled {
        return Err(format!(
            "Wait barrier `{barrier_id}` on task #{card_id} is already settled"
        ));
    }
    let mut cancelled_trigger_ids = Vec::new();
    let (participant_label, ask_id_to_clear) = {
        let participant = barrier
            .participants
            .iter_mut()
            .find(|p| p.participant_ref == target_ref)
            .ok_or_else(|| {
                format!("Participant `{target_ref}` not found in barrier `{barrier_id}`")
            })?;
        if participant.status != WaitParticipantStatus::Pending {
            return Err(format!(
                "Participant `{target_ref}` in barrier `{barrier_id}` is already {:?}",
                participant.status
            ));
        }
        participant.status = status;
        participant.settled_at = Some(now);
        if note_clean.is_some() {
            participant.resolution_note = note_clean.clone();
        }
        if let Some(chaser) = participant.chaser.as_mut() {
            chaser.next_remind_at = None;
            if let Some(tid) = chaser.trigger_id.take() {
                cancelled_trigger_ids.push(tid);
            }
        }
        let ask_clear = (participant.kind == WaitParticipantKind::Ask)
            .then(|| {
                participant
                    .participant_ref
                    .strip_prefix("ask:")
                    .map(str::to_owned)
            })
            .flatten();
        (participant.display_label.clone(), ask_clear)
    };

    let newly_settled = !was_settled && barrier.is_settled();
    let impossible = barrier.is_impossible();
    let newly_impossible = !was_impossible && impossible;
    if newly_settled {
        barrier.settled_at = Some(now);
        for tid in collect_all_chaser_triggers(barrier) {
            if !cancelled_trigger_ids.contains(&tid) {
                cancelled_trigger_ids.push(tid);
            }
        }
    } else if newly_impossible {
        for tid in collect_all_chaser_triggers(barrier) {
            if !cancelled_trigger_ids.contains(&tid) {
                cancelled_trigger_ids.push(tid);
            }
        }
    }

    let snapshot = barrier.clone();
    let barrier_label = snapshot.label.clone();
    let settled_count = snapshot.settled_count();
    let total_count = snapshot.total_count();

    if let Some(ask_id) = ask_id_to_clear {
        card.active_asks.retain(|existing| existing != &ask_id);
    }

    let hop_actor = actor_clean.unwrap_or(participant_label);
    if newly_settled {
        card.baton_history.push(BatonHop {
            actor: hop_actor,
            agent: false,
            through: None,
            at: now,
            summary: format!("Wait barrier settled: {barrier_label}"),
            kind: Some(BatonHopKind::Approved),
            from_group: card.group.clone(),
            to_group: card.group.clone(),
        });
    } else if newly_impossible {
        card.baton_history.push(BatonHop {
            actor: hop_actor,
            agent: false,
            through: None,
            at: now,
            summary: format!("Wait barrier blocked: {barrier_label}"),
            kind: Some(BatonHopKind::Escalated),
            from_group: card.group.clone(),
            to_group: card.group.clone(),
        });
    }
    card.updated_at = now;
    boards.save(&mut state, project);
    drop(state);

    if newly_settled || newly_impossible {
        let outcome = if newly_settled { "settled" } else { "blocked" };
        let _ = boards.working_state.record_barrier_watermark(
            &key,
            card_id,
            &snapshot.id,
            outcome,
            settled_count,
            total_count,
            note_clean.as_deref(),
            now,
        );
    }

    core.changed(What::ReadIn(Topic::Boards, Some(project), None));
    Ok(BarrierSettlement {
        card_id,
        barrier: snapshot,
        newly_settled,
        impossible,
        cancelled_trigger_ids,
    })
}

/// Atomically swaps/forwards one pending participant slot in a wait barrier to another stakeholder
/// while preserving all settled progress and appending full delegation audit history.
#[allow(clippy::too_many_arguments)]
pub fn delegate_wait(
    core: &Core,
    project: &str,
    card_id: u64,
    barrier_id: &str,
    from_ref: &str,
    to_ref: &str,
    to_label: Option<String>,
    to_external: Option<bool>,
    delegated_by: &str,
    reason: Option<&str>,
) -> Result<DelegationResult, String> {
    let (_, _, from_norm) = canonical_participant_ref(from_ref)?;
    let (to_kind, to_bare, to_norm) = canonical_participant_ref(to_ref)?;
    if from_norm == to_norm {
        return Err("Cannot delegate a wait participant to itself".to_owned());
    }
    let resolved_to_label = clean_display_label(to_label, &to_norm)?;
    let delegated_by_clean = clean_display_label(Some(delegated_by.to_owned()), "You")?;
    let reason_clean = reason
        .map(one_line)
        .filter(|s| !s.is_empty())
        .map(|s| clipped(&s, 240));
    let now = epoch_ms();

    let boards = core.boards();
    let mut state = boards.state.locked();
    let Some(board) = state.of_mut(project) else {
        return Err(format!("No board found for project `{project}`"));
    };
    let card = board.card_mut(card_id)?;
    let barrier = card
        .wait_barriers
        .iter_mut()
        .find(|b| b.id == barrier_id)
        .ok_or_else(|| format!("Wait barrier `{barrier_id}` not found on task #{card_id}"))?;

    if barrier.is_settled() {
        return Err(format!(
            "Wait barrier `{barrier_id}` is already settled and cannot be delegated"
        ));
    }
    if barrier
        .participants
        .iter()
        .any(|p| p.participant_ref == to_norm && p.status != WaitParticipantStatus::Delegated)
    {
        return Err(format!(
            "Participant `{to_norm}` is already active in wait barrier `{barrier_id}`"
        ));
    }

    let participant = barrier
        .participants
        .iter_mut()
        .find(|p| p.participant_ref == from_norm)
        .ok_or_else(|| {
            format!("Participant `{from_norm}` not found in wait barrier `{barrier_id}`")
        })?;
    if participant.status != WaitParticipantStatus::Pending {
        return Err(format!(
            "Participant `{from_norm}` is {:?} and cannot be delegated",
            participant.status
        ));
    }

    let old_ask_id = (participant.kind == WaitParticipantKind::Ask)
        .then(|| {
            participant
                .participant_ref
                .strip_prefix("ask:")
                .map(str::to_owned)
        })
        .flatten();
    let record = WaitDelegationRecord {
        from_ref: participant.participant_ref.clone(),
        from_label: participant.display_label.clone(),
        to_ref: to_norm.to_owned(),
        to_label: resolved_to_label.clone(),
        delegated_by: delegated_by_clean,
        at: now,
        reason: reason_clean,
    };

    let mut cancelled_trigger_ids = Vec::new();
    if let Some(chaser) = participant.chaser.as_mut() {
        if let Some(tid) = chaser.reset_for_delegation(now) {
            cancelled_trigger_ids.push(tid);
        }
    }

    participant.participant_ref = to_norm.to_owned();
    participant.kind = to_kind;
    participant.display_label = resolved_to_label.clone();
    participant.external = to_external.unwrap_or_else(|| to_kind.is_external_by_default());
    participant.added_at = now;
    participant.delegation_history.push(record.clone());

    let snapshot = barrier.clone();

    if let Some(old_ask) = old_ask_id {
        card.active_asks.retain(|existing| existing != &old_ask);
    }
    if to_kind == WaitParticipantKind::Ask
        && !card.active_asks.iter().any(|existing| existing == &to_bare)
    {
        card.active_asks.push(to_bare);
    }

    card.baton_history.push(BatonHop {
        actor: resolved_to_label,
        agent: false,
        through: None,
        at: now,
        summary: format!(
            "Delegated wait from {} to {}",
            record.from_label, record.to_label
        ),
        kind: Some(BatonHopKind::HandedOff),
        from_group: card.group.clone(),
        to_group: card.group.clone(),
    });
    card.updated_at = now;
    boards.save(&mut state, project);
    drop(state);

    core.changed(What::ReadIn(Topic::Boards, Some(project), None));
    Ok(DelegationResult {
        card_id,
        barrier: snapshot,
        record,
        cancelled_trigger_ids,
    })
}

/// Associates a scheduled Core trigger ID with a barrier's or participant's chaser policy.
pub fn link_chaser_trigger(
    core: &Core,
    project: &str,
    card_id: u64,
    barrier_id: &str,
    participant_ref: Option<&str>,
    trigger_id: u64,
) -> Result<(), String> {
    let boards = core.boards();
    let mut state = boards.state.locked();
    let Some(board) = state.of_mut(project) else {
        return Err(format!("No board found for project `{project}`"));
    };
    let card = board.card_mut(card_id)?;
    let barrier = card
        .wait_barriers
        .iter_mut()
        .find(|b| b.id == barrier_id)
        .ok_or_else(|| format!("Wait barrier `{barrier_id}` not found on task #{card_id}"))?;

    if let Some(target_ref) = participant_ref {
        let (_, _, target_norm) = canonical_participant_ref(target_ref)?;
        let participant = barrier
            .participants
            .iter_mut()
            .find(|p| p.participant_ref == target_norm)
            .ok_or_else(|| {
                format!("Participant `{target_norm}` not found in barrier `{barrier_id}`")
            })?;
        if let Some(chaser) = participant.chaser.as_mut() {
            chaser.trigger_id = Some(trigger_id);
        }
    } else if let Some(chaser) = barrier.chaser.as_mut() {
        chaser.trigger_id = Some(trigger_id);
    }
    boards.save(&mut state, project);
    Ok(())
}

/// Advances a wait chaser policy when a reminder fires, enforcing `max_reminders` anti-spam caps
/// and stopping cleanly once the barrier settles or exhausts its budget.
pub fn record_chaser_fired(
    core: &Core,
    project: &str,
    card_id: u64,
    barrier_id: &str,
    participant_ref: Option<&str>,
    now_ms: u64,
) -> Result<ChaserTickResult, String> {
    let boards = core.boards();
    let mut state = boards.state.locked();
    let Some(board) = state.of_mut(project) else {
        return Err(format!("No board found for project `{project}`"));
    };
    let card = board.card_mut(card_id)?;
    let barrier = card
        .wait_barriers
        .iter_mut()
        .find(|b| b.id == barrier_id)
        .ok_or_else(|| format!("Wait barrier `{barrier_id}` not found on task #{card_id}"))?;

    if barrier.is_settled() || barrier.is_impossible() {
        let cancelled = collect_all_chaser_triggers(barrier);
        boards.save(&mut state, project);
        return Ok(ChaserTickResult {
            card_id,
            barrier_id: barrier_id.to_owned(),
            fired: false,
            exhausted: true,
            reminders_sent: 0,
            max_reminders: 0,
            next_remind_at: None,
            pending_refs: Vec::new(),
            pending_labels: Vec::new(),
            cancelled_trigger_ids: cancelled,
        });
    }

    let (
        fired,
        exhausted,
        reminders_sent,
        max_reminders,
        next_remind_at,
        pending_refs,
        pending_labels,
        cancelled_trigger_ids,
    ) = if let Some(target_ref) = participant_ref {
        let (_, _, target_norm) = canonical_participant_ref(target_ref)?;
        let participant = barrier
            .participants
            .iter_mut()
            .find(|p| p.participant_ref == target_norm)
            .ok_or_else(|| {
                format!("Participant `{target_norm}` not found in barrier `{barrier_id}`")
            })?;
        let Some(chaser) = participant.chaser.as_mut() else {
            return Err(format!(
                "Participant `{target_norm}` in barrier `{barrier_id}` has no chaser policy"
            ));
        };
        if participant.status != WaitParticipantStatus::Pending {
            chaser.next_remind_at = None;
            let cancelled = chaser.trigger_id.take().into_iter().collect();
            (
                false,
                true,
                chaser.reminders_sent,
                chaser.max_reminders,
                None,
                Vec::new(),
                Vec::new(),
                cancelled,
            )
        } else {
            let fired = chaser.record_sent(now_ms);
            let exhausted = chaser.is_exhausted();
            let cancelled = if exhausted {
                chaser.trigger_id.take().into_iter().collect()
            } else {
                Vec::new()
            };
            (
                fired,
                exhausted,
                chaser.reminders_sent,
                chaser.max_reminders,
                chaser.next_remind_at,
                vec![participant.participant_ref.clone()],
                vec![participant.display_label.clone()],
                cancelled,
            )
        }
    } else {
        let pending_refs: Vec<String> = barrier
            .pending_participants()
            .map(|p| p.participant_ref.clone())
            .collect();
        let pending_labels: Vec<String> = barrier
            .pending_participants()
            .map(|p| p.display_label.clone())
            .collect();
        let Some(chaser) = barrier.chaser.as_mut() else {
            return Err(format!("Wait barrier `{barrier_id}` has no chaser policy"));
        };
        let fired = chaser.record_sent(now_ms);
        let exhausted = chaser.is_exhausted();
        let cancelled = if exhausted {
            chaser.trigger_id.take().into_iter().collect()
        } else {
            Vec::new()
        };
        (
            fired,
            exhausted,
            chaser.reminders_sent,
            chaser.max_reminders,
            chaser.next_remind_at,
            pending_refs,
            pending_labels,
            cancelled,
        )
    };

    card.updated_at = card.updated_at.max(now_ms);
    boards.save(&mut state, project);
    drop(state);
    core.changed(What::ReadIn(Topic::Boards, Some(project), None));

    Ok(ChaserTickResult {
        card_id,
        barrier_id: barrier_id.to_owned(),
        fired,
        exhausted,
        reminders_sent,
        max_reminders,
        next_remind_at,
        pending_refs,
        pending_labels,
        cancelled_trigger_ids,
    })
}

/// Settles any pending `ask:<ask_id>` barrier participant inside `card` (called while holding the
/// board lock from `ask_links.rs`). Returns `(changed, cancelled_trigger_ids)`.
pub(super) fn settle_ask_in_card_barriers(
    card: &mut Card,
    ask_id: &str,
    status: WaitParticipantStatus,
    now_ms: u64,
) -> (bool, Vec<u64>) {
    let target_ref = format!("ask:{ask_id}");
    let mut changed = false;
    let mut cancelled = Vec::new();
    for barrier in &mut card.wait_barriers {
        let was_settled = barrier.is_settled();
        let mut touched = false;
        for participant in &mut barrier.participants {
            if participant.participant_ref == target_ref
                && participant.status == WaitParticipantStatus::Pending
            {
                participant.status = status;
                participant.settled_at = Some(now_ms);
                if let Some(chaser) = participant.chaser.as_mut() {
                    chaser.next_remind_at = None;
                    if let Some(tid) = chaser.trigger_id.take() {
                        cancelled.push(tid);
                    }
                }
                touched = true;
                changed = true;
            }
        }
        if touched && !was_settled && barrier.is_settled() {
            barrier.settled_at = Some(now_ms);
            for tid in collect_all_chaser_triggers(barrier) {
                if !cancelled.contains(&tid) {
                    cancelled.push(tid);
                }
            }
        } else if touched && barrier.is_impossible() {
            for tid in collect_all_chaser_triggers(barrier) {
                if !cancelled.contains(&tid) {
                    cancelled.push(tid);
                }
            }
        }
    }
    (changed, cancelled)
}

/// Settles any pending `trigger:<trigger_id>` barrier participant on `project`'s board when a
/// Core trigger fires.
pub fn settle_trigger_in_barriers(
    core: &Core,
    project: &str,
    trigger_id: u64,
    note: Option<&str>,
) -> Vec<BarrierSettlement> {
    let target_ref = format!("trigger:{trigger_id}");
    let now = epoch_ms();
    let note_clean = note
        .map(one_line)
        .filter(|s| !s.is_empty())
        .map(|s| clipped(&s, 240));

    let boards = core.boards();
    let mut state = boards.state.locked();
    let key = state.key(project);
    let Some(board) = state.of_mut(project) else {
        return Vec::new();
    };

    let mut settlements = Vec::new();
    let mut changed = false;
    for card in &mut board.cards {
        if card.status == CardStatus::Done || card.dropped.is_some() {
            continue;
        }
        let mut card_changed = false;
        for barrier in &mut card.wait_barriers {
            let was_settled = barrier.is_settled();
            let mut touched = false;
            let mut cancelled = Vec::new();
            for participant in &mut barrier.participants {
                if participant.participant_ref == target_ref
                    && participant.status == WaitParticipantStatus::Pending
                {
                    participant.status = WaitParticipantStatus::Settled;
                    participant.settled_at = Some(now);
                    if note_clean.is_some() {
                        participant.resolution_note = note_clean.clone();
                    }
                    if let Some(chaser) = participant.chaser.as_mut() {
                        chaser.next_remind_at = None;
                        if let Some(tid) = chaser.trigger_id.take() {
                            cancelled.push(tid);
                        }
                    }
                    touched = true;
                    card_changed = true;
                }
            }
            if touched {
                let newly_settled = !was_settled && barrier.is_settled();
                let impossible = barrier.is_impossible();
                if newly_settled {
                    barrier.settled_at = Some(now);
                    for tid in collect_all_chaser_triggers(barrier) {
                        if !cancelled.contains(&tid) {
                            cancelled.push(tid);
                        }
                    }
                }
                settlements.push(BarrierSettlement {
                    card_id: card.id,
                    barrier: barrier.clone(),
                    newly_settled,
                    impossible,
                    cancelled_trigger_ids: cancelled,
                });
            }
        }
        if card_changed {
            card.updated_at = now;
            changed = true;
        }
    }

    if changed {
        boards.save(&mut state, project);
    }
    drop(state);

    if changed {
        for settlement in &settlements {
            if settlement.newly_settled {
                let _ = boards.working_state.record_barrier_watermark(
                    &key,
                    settlement.card_id,
                    &settlement.barrier.id,
                    "settled",
                    settlement.barrier.settled_count(),
                    settlement.barrier.total_count(),
                    note_clean.as_deref(),
                    now,
                );
            }
        }
        core.changed(What::ReadIn(Topic::Boards, Some(project), None));
    }
    settlements
}

/// Snapshots `trigger_id -> first open card_id` for all open cards on `project` whose non-settled
/// wait barriers have a pending `trigger:<id>` participant. Calling this *before* locking
/// `core.triggers().state` prevents AB-BA lock inversion with `boards().state`.
pub fn trigger_cards_waiting(core: &Core, project: &str) -> HashMap<u64, u64> {
    let state = core.boards().state.locked();
    let Some(board) = state.of(project) else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for card in &board.cards {
        if card.status == CardStatus::Done || card.dropped.is_some() {
            continue;
        }
        for barrier in &card.wait_barriers {
            if barrier.is_settled() {
                continue;
            }
            for participant in &barrier.participants {
                if participant.status != WaitParticipantStatus::Pending {
                    continue;
                }
                if let Some(id_str) = participant.participant_ref.strip_prefix("trigger:") {
                    if let Ok(tid) = id_str.trim().parse::<u64>() {
                        map.entry(tid).or_insert(card.id);
                    }
                }
            }
        }
    }
    map
}

/// Returns the first open card ID on `project` whose pending wait barriers reference `trigger:<id>`.
pub fn card_waiting_on_trigger(core: &Core, project: &str, trigger_id: u64) -> Option<u64> {
    let target_ref = format!("trigger:{trigger_id}");
    let state = core.boards().state.locked();
    let board = state.of(project)?;
    board
        .cards
        .iter()
        .find(|card| {
            card.status != CardStatus::Done
                && card.dropped.is_none()
                && card.wait_barriers.iter().any(|b| {
                    !b.is_settled()
                        && b.participants.iter().any(|p| {
                            p.status == WaitParticipantStatus::Pending
                                && p.participant_ref == target_ref
                        })
                })
        })
        .map(|card| card.id)
}
