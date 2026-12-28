//! Plane 1 (Work) <-> Plane 2 (Ask) linkage and automatic card state transitions.
//!
//! Keeps tasks and asks as separate primitives while maintaining clean linkage:
//! raising a linked ask records its ID on the card, answering transitions the card back to
//! active work, withdrawing clears the link and restores prior open state if it moved from
//! `Open`, and snoozing/unsnoozing toggles derived `needs_you` without breaking linkage.

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use super::*;

/// The sole active in-progress card ID for a non-chief `agent_id` on `project`'s board.
pub fn working_card_id(core: &Core, project: &str, agent_id: &str) -> Option<u64> {
    if core.workspaces().is_chief(agent_id) {
        return None;
    }
    let state = core.boards().state.locked();
    state
        .of(project)?
        .unique_active_card(agent_id)
        .map(|card| card.id)
}

/// Whether card `card_id` exists on `project`'s board.
pub fn card_exists(core: &Core, project: &str, card_id: u64) -> bool {
    let state = core.boards().state.locked();
    state
        .of(project)
        .is_some_and(|board| board.card(card_id).is_ok())
}

/// Links open ask `ask_id` to board card `card_id` on `project`.
///
/// If the card was `Open`, it transitions into `Progress` and remembers `status_before_ask =
/// Some(CardStatus::Open)` so withdrawing the ask unanswered restores it cleanly. Done or
/// dropped cards are not reopened.
pub fn link_ask(core: &Core, project: &str, card_id: u64, ask_id: &str) -> bool {
    let mut state = core.boards().state.locked();
    let key = state.key(project);
    let Some(board) = state.of_mut(project) else {
        return false;
    };
    let Ok(card) = board.card_mut(card_id) else {
        return false;
    };
    if card.status == CardStatus::Done || card.dropped.is_some() {
        return false;
    }
    let now = epoch_ms();
    let mut changed = false;
    if !card.active_asks.iter().any(|existing| existing == ask_id) {
        card.active_asks.push(ask_id.to_owned());
        changed = true;
    }
    if matches!(card.status, CardStatus::Open | CardStatus::Watching) {
        if card.status_before_ask.is_none() {
            card.status_before_ask = Some(card.status);
        }
        card.status = CardStatus::Progress;
        changed = true;
    }
    if card.is_standing()
        && core
            .boards()
            .runs
            .mark_escalated(&key, card_id, ask_id, now)
            .is_some()
    {
        card.standing = Some(core.boards().runs.summary(
            &key,
            card_id,
            now,
            card.standing.as_ref(),
        ));
        changed = true;
    }
    if changed {
        card.updated_at = now;
        core.boards().save(&mut state, project);
    }
    changed
}

/// Transitions linked work card(s) when ask `ask_id` is answered.
///
/// Clears `ask_id` from `active_asks`; once no linked asks remain, clears `status_before_ask`
/// and keeps the card moving in `Progress` (preserving `Done` if already finished).
pub fn on_ask_answered(core: &Core, project: &str, card_id: Option<u64>, ask_id: &str) -> bool {
    let mut state = core.boards().state.locked();
    let key = state.key(project);
    let Some(board) = state.of_mut(project) else {
        return false;
    };
    let mut changed = false;
    let mut matched_cards = Vec::new();
    let mut cancelled_trigger_ids = Vec::new();
    let now = epoch_ms();
    for card in &mut board.cards {
        let targeted = card_id == Some(card.id);
        let had_ask = card.active_asks.iter().any(|existing| existing == ask_id);
        let (barrier_changed, cancelled) = barriers::settle_ask_in_card_barriers(
            card,
            ask_id,
            sikemux_view::work::WaitParticipantStatus::Settled,
            now,
        );
        for tid in cancelled {
            if !cancelled_trigger_ids.contains(&tid) {
                cancelled_trigger_ids.push(tid);
            }
        }
        if !targeted && !had_ask && !barrier_changed {
            continue;
        }
        matched_cards.push(card.id);
        if barrier_changed {
            changed = true;
        }
        if had_ask {
            card.active_asks.retain(|existing| existing != ask_id);
            changed = true;
        }
        if card.active_asks.is_empty() {
            if card.status_before_ask.take().is_some() {
                changed = true;
            }
            if card.is_standing() {
                if card.status != CardStatus::Paused
                    && card.status != CardStatus::Done
                    && card.dropped.is_none()
                {
                    let has_active_run = core.boards().runs.has_active_run(&key, card.id);
                    let next = if has_active_run {
                        CardStatus::Progress
                    } else {
                        CardStatus::Watching
                    };
                    if card.status != next {
                        card.status = next;
                        changed = true;
                    }
                }
            } else if card.status == CardStatus::Open && card.dropped.is_none() {
                card.status = CardStatus::Progress;
                changed = true;
            }
        }
        if changed {
            card.updated_at = now;
        }
    }
    if changed {
        core.boards().save(&mut state, project);
    }
    drop(state);
    if !cancelled_trigger_ids.is_empty() {
        (core.board_above().triggers_cancel_ids)(core, &cancelled_trigger_ids);
    }
    for work_id in matched_cards {
        let _ = core
            .boards()
            .working_state
            .record_ask_watermark(&key, work_id, ask_id, "answered", None, now);
    }
    changed
}

/// Transitions linked work card(s) when ask `ask_id` is withdrawn or its asker closes.
///
/// Clears `ask_id` from `active_asks`; once no linked asks remain, restores `status_before_ask`
/// (for example returning an `Open` card back to `Open`, or a Standing card back to `Watching`)
/// if the card is still neither done nor dropped.
pub fn on_ask_withdrawn(core: &Core, project: &str, card_id: Option<u64>, ask_id: &str) -> bool {
    let mut state = core.boards().state.locked();
    let key = state.key(project);
    let Some(board) = state.of_mut(project) else {
        return false;
    };
    let mut changed = false;
    let mut matched_cards = Vec::new();
    let mut cancelled_trigger_ids = Vec::new();
    let now = epoch_ms();
    for card in &mut board.cards {
        let targeted = card_id == Some(card.id);
        let had_ask = card.active_asks.iter().any(|existing| existing == ask_id);
        let (barrier_changed, cancelled) = barriers::settle_ask_in_card_barriers(
            card,
            ask_id,
            sikemux_view::work::WaitParticipantStatus::Cancelled,
            now,
        );
        for tid in cancelled {
            if !cancelled_trigger_ids.contains(&tid) {
                cancelled_trigger_ids.push(tid);
            }
        }
        if !targeted && !had_ask && !barrier_changed {
            continue;
        }
        matched_cards.push(card.id);
        if barrier_changed {
            changed = true;
        }
        if had_ask {
            card.active_asks.retain(|existing| existing != ask_id);
            changed = true;
        }
        if card.active_asks.is_empty() {
            if let Some(previous) = card.status_before_ask.take() {
                if card.status != CardStatus::Done
                    && card.status != CardStatus::Paused
                    && card.dropped.is_none()
                {
                    card.status = previous;
                }
                changed = true;
            } else if card.is_standing()
                && card.status == CardStatus::Progress
                && card.dropped.is_none()
                && !core.boards().runs.has_active_run(&key, card.id)
            {
                card.status = CardStatus::Watching;
                changed = true;
            }
        }
        if changed {
            card.updated_at = now;
        }
    }
    if changed {
        core.boards().save(&mut state, project);
    }
    drop(state);
    if !cancelled_trigger_ids.is_empty() {
        (core.board_above().triggers_cancel_ids)(core, &cancelled_trigger_ids);
    }
    for work_id in matched_cards {
        let _ = core.boards().working_state.record_ask_watermark(
            &key,
            work_id,
            ask_id,
            "withdrawn",
            None,
            now,
        );
    }
    changed
}

/// Refreshes board projections when a linked ask is snoozed, unsnoozed, or resurfaces.
///
/// Linkage in `active_asks` is preserved while snoozed; `needs_you` and `BoardColumn::Needs`
/// dynamically reflect the ask's live snooze state.
pub fn on_ask_snooze_changed(
    core: &Core,
    project: &str,
    card_id: Option<u64>,
    ask_id: &str,
) -> bool {
    let mut state = core.boards().state.locked();
    let Some(board) = state.of_mut(project) else {
        return false;
    };
    let mut matched = false;
    let now = epoch_ms();
    for card in &mut board.cards {
        if card_id == Some(card.id) || card.active_asks.iter().any(|existing| existing == ask_id) {
            card.updated_at = now;
            matched = true;
        }
    }
    if matched {
        core.boards().save(&mut state, project);
    }
    matched
}
