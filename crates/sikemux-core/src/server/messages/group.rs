use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_calls::messages::MessageKind;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use super::delivery::deliver;
use super::format::{letter_from, Sender};
use super::CALM_CEILING_MS;
use crate::server::caller::text_param;
use crate::server::connection::blocking;
use crate::server::parts::Parts;
use crate::server::roster::{self, listed};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

pub(crate) const MAX_GROUP_ID_CHARS: usize = 128;
pub(crate) const MIN_GROUP_TIMEOUT_MS: u64 = 1_000;
pub(crate) const DEFAULT_GROUP_TIMEOUT_MS: u64 = CALM_CEILING_MS;
pub(crate) const MAX_GROUP_TIMEOUT_MS: u64 = 60 * 60 * 1000;
pub(crate) const MAX_GROUP_DIGEST_BYTES: usize = 4 * 1024;
const MAX_SUMMARY_CELL_CHARS: usize = 160;
const MAX_REF_CELL_CHARS: usize = 80;
const MAX_FAILURE_REASON_CHARS: usize = 120;
const MAX_ALERT_DETAIL_CHARS: usize = 500;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GroupPolicy {
    #[default]
    BestEffort,
    FirstFail,
}

impl GroupPolicy {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::BestEffort => "best_effort",
            Self::FirstFail => "first_fail",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GroupSpec {
    pub(crate) id: String,
    pub(crate) policy: GroupPolicy,
    pub(crate) timeout_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "status")]
pub(crate) enum GroupMemberStatus {
    Active,
    Done {
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ref_text: Option<String>,
    },
    Failed {
        reason: String,
    },
    Closed,
    AwaitingPersonAsk {
        summary: String,
    },
}

impl GroupMemberStatus {
    fn is_active(&self) -> bool {
        matches!(self, Self::Active)
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Active => "still_running",
            Self::Done { .. } => "done",
            Self::Failed { .. } => "failed",
            Self::Closed => "closed",
            Self::AwaitingPersonAsk { .. } => "awaiting_person_ask",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GroupMember {
    pub(crate) agent_id: String,
    pub(crate) name: String,
    pub(crate) status: GroupMemberStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GroupBarrier {
    pub(crate) group_id: String,
    pub(crate) lead_id: String,
    #[serde(default)]
    pub(crate) policy: GroupPolicy,
    pub(crate) created_at: u64,
    pub(crate) deadline_ms: u64,
    pub(crate) members: Vec<GroupMember>,
    #[serde(skip)]
    pub(crate) pending_spawns: usize,
    #[serde(default)]
    pub(crate) generation: u64,
    #[serde(default)]
    pub(crate) disarmed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GroupCounts {
    pub(crate) total: usize,
    pub(crate) done: usize,
    pub(crate) running: usize,
    pub(crate) failed: usize,
    pub(crate) closed: usize,
    pub(crate) awaiting_person_ask: usize,
}

impl GroupBarrier {
    pub(crate) fn key(lead_id: &str, group_id: &str) -> String {
        format!("{lead_id}::{group_id}")
    }

    pub(crate) fn counts(&self) -> GroupCounts {
        let mut counts = GroupCounts {
            total: self.members.len(),
            ..GroupCounts::default()
        };
        for member in &self.members {
            match member.status {
                GroupMemberStatus::Active => counts.running += 1,
                GroupMemberStatus::Done { .. } => counts.done += 1,
                GroupMemberStatus::Failed { .. } => counts.failed += 1,
                GroupMemberStatus::Closed => counts.closed += 1,
                GroupMemberStatus::AwaitingPersonAsk { .. } => counts.awaiting_person_ask += 1,
            }
        }
        counts
    }

    pub(crate) fn all_settled(&self) -> bool {
        self.pending_spawns == 0
            && !self.members.is_empty()
            && self.members.iter().all(|m| !m.status.is_active())
    }

    pub(crate) fn status_header(&self) -> String {
        let c = self.counts();
        format!(
            "[Group {}: {}/{} done, {} running]",
            self.group_id, c.done, c.total, c.running
        )
    }
}

pub(crate) fn parse_group_spec(params: &Value) -> Result<Option<GroupSpec>, String> {
    let raw_group = text_param(params, "group", MAX_GROUP_ID_CHARS * 4)?.map(str::trim);
    let has_policy = !matches!(params.get("groupPolicy"), None | Some(Value::Null));
    let has_timeout = !matches!(params.get("groupTimeoutMs"), None | Some(Value::Null));
    let Some(group_id) = raw_group.filter(|id| !id.is_empty()) else {
        if has_policy || has_timeout {
            return Err("groupPolicy and groupTimeoutMs require group to be set".into());
        }
        return Ok(None);
    };
    if group_id.chars().count() > MAX_GROUP_ID_CHARS {
        return Err(format!(
            "group must be at most {MAX_GROUP_ID_CHARS} characters"
        ));
    }
    let policy = match params.get("groupPolicy") {
        None | Some(Value::Null) => GroupPolicy::BestEffort,
        Some(Value::String(s)) if s == "best_effort" => GroupPolicy::BestEffort,
        Some(Value::String(s)) if s == "first_fail" => GroupPolicy::FirstFail,
        Some(_) => return Err("groupPolicy must be \"best_effort\" or \"first_fail\"".into()),
    };
    let timeout_ms = match params.get("groupTimeoutMs") {
        None | Some(Value::Null) => DEFAULT_GROUP_TIMEOUT_MS,
        Some(Value::Number(num)) => {
            let Some(ms) = num.as_u64() else {
                return Err(format!(
                    "groupTimeoutMs must be an integer between {MIN_GROUP_TIMEOUT_MS} and {MAX_GROUP_TIMEOUT_MS}"
                ));
            };
            if !(MIN_GROUP_TIMEOUT_MS..=MAX_GROUP_TIMEOUT_MS).contains(&ms) {
                return Err(format!(
                    "groupTimeoutMs must be between {MIN_GROUP_TIMEOUT_MS} and {MAX_GROUP_TIMEOUT_MS}"
                ));
            }
            ms
        }
        Some(_) => {
            return Err(format!(
                "groupTimeoutMs must be an integer between {MIN_GROUP_TIMEOUT_MS} and {MAX_GROUP_TIMEOUT_MS}"
            ))
        }
    };
    Ok(Some(GroupSpec {
        id: group_id.to_owned(),
        policy,
        timeout_ms,
    }))
}

fn alloc_generation(next: &mut u64) -> u64 {
    *next = next.saturating_add(1);
    *next
}

/// RAII guard for one unregistered child slot in a `spawn_batch` barrier.
/// Consuming the slot inside `register_member_with_slot` transfers the child from
/// `pending_spawns` into `members` atomically; `Drop` releases the slot only if launch aborts
/// before registration.
pub(crate) struct PendingBatchSlot {
    core: Arc<Core>,
    lead_id: String,
    group_id: String,
    generation: u64,
    consumed: bool,
}

impl PendingBatchSlot {
    #[cfg(test)]
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
}

impl Drop for PendingBatchSlot {
    fn drop(&mut self) {
        if self.consumed {
            return;
        }
        self.consumed = true;
        release_pending_spawn_and_notify(
            &self.core,
            &self.lead_id,
            &self.group_id,
            self.generation,
        );
    }
}

/// Reserves `count` in-flight batch spawns on the barrier for `(lead_id, spec.id)` before
/// sibling launches run concurrently so an early-settling worker cannot flush or disarm the
/// barrier before its siblings finish registering.
pub(crate) fn reserve_batch(
    core: &Arc<Core>,
    lead_id: &str,
    spec: &GroupSpec,
    count: usize,
) -> Vec<PendingBatchSlot> {
    if count == 0 {
        return Vec::new();
    }
    let now = epoch_ms();
    let deadline_ms = now.saturating_add(spec.timeout_ms);
    let key = GroupBarrier::key(lead_id, &spec.id);
    let (effective_deadline, generation) = core.harness().mailbox.change(|state| {
        let next_gen = &mut state.next_group_generation;
        let barrier = match state.group_barriers.entry(key) {
            std::collections::hash_map::Entry::Occupied(occupied) => {
                let existing = occupied.into_mut();
                if existing.disarmed {
                    let generation = alloc_generation(next_gen);
                    *existing = GroupBarrier {
                        group_id: spec.id.clone(),
                        lead_id: lead_id.to_owned(),
                        policy: spec.policy,
                        created_at: now,
                        deadline_ms,
                        members: Vec::new(),
                        pending_spawns: count,
                        generation,
                        disarmed: false,
                    };
                } else {
                    existing.deadline_ms = existing.deadline_ms.max(deadline_ms);
                    existing.pending_spawns = existing.pending_spawns.saturating_add(count);
                }
                existing
            }
            std::collections::hash_map::Entry::Vacant(vacant) => {
                let generation = alloc_generation(next_gen);
                vacant.insert(GroupBarrier {
                    group_id: spec.id.clone(),
                    lead_id: lead_id.to_owned(),
                    policy: spec.policy,
                    created_at: now,
                    deadline_ms,
                    members: Vec::new(),
                    pending_spawns: count,
                    generation,
                    disarmed: false,
                })
            }
        };
        (barrier.deadline_ms, barrier.generation)
    });
    core.harness().mailbox.wake.at(effective_deadline);
    (0..count)
        .map(|_| PendingBatchSlot {
            core: core.clone(),
            lead_id: lead_id.to_owned(),
            group_id: spec.id.clone(),
            generation,
            consumed: false,
        })
        .collect()
}

/// Decrements `pending_spawns` when an unconsumed batch child aborts before registering.
/// Ignores stale slots from older generations, removes empty or drained tombstones, and flushes
/// the consolidated digest if all registered members have already settled.
fn release_pending_spawn_and_notify(core: &Core, lead_id: &str, group_id: &str, generation: u64) {
    let key = GroupBarrier::key(lead_id, group_id);
    let mut ready = None;
    core.harness().mailbox.change(|state| {
        let mut remove = false;
        if let Some(barrier) = state.group_barriers.get_mut(&key) {
            if barrier.generation != generation {
                return;
            }
            barrier.pending_spawns = barrier.pending_spawns.saturating_sub(1);
            if barrier.disarmed {
                if barrier.pending_spawns == 0 {
                    remove = true;
                }
            } else if barrier.pending_spawns == 0 && barrier.members.is_empty() {
                barrier.disarmed = true;
                remove = true;
            } else if barrier.all_settled() {
                barrier.disarmed = true;
                ready = Some(barrier.clone());
            }
        }
        if remove {
            state.group_barriers.remove(&key);
        }
    });
    let Some(barrier) = ready else {
        return;
    };
    if let (Some(arc), Ok(handle)) = (core.arc(), tokio::runtime::Handle::try_current()) {
        handle.spawn(async move {
            deliver_group_digest(&arc, &barrier, DigestKind::Settled, None).await;
        });
    } else {
        core.harness().mailbox.change(|state| {
            let key = GroupBarrier::key(&barrier.lead_id, &barrier.group_id);
            if let Some(existing) = state.group_barriers.get_mut(&key) {
                if existing.generation == barrier.generation {
                    existing.disarmed = false;
                }
            }
        });
    }
}

#[cfg(test)]
pub(crate) fn register_member(
    core: &Core,
    lead_id: &str,
    agent_id: &str,
    name: &str,
    spec: &GroupSpec,
) {
    register_member_with_slot(core, lead_id, agent_id, name, spec, None);
}

pub(crate) fn register_member_with_slot(
    core: &Core,
    lead_id: &str,
    agent_id: &str,
    name: &str,
    spec: &GroupSpec,
    slot: Option<PendingBatchSlot>,
) {
    let now = epoch_ms();
    let deadline_ms = now.saturating_add(spec.timeout_ms);
    let key = GroupBarrier::key(lead_id, &spec.id);
    let matching_slot = slot.filter(|s| s.lead_id == lead_id && s.group_id == spec.id);
    let effective_deadline = core.harness().mailbox.change(|state| {
        if let Some(mut slot) = matching_slot {
            slot.consumed = true;
            let mut remove = false;
            let deadline = match state.group_barriers.get_mut(&key) {
                Some(existing) if existing.generation == slot.generation => {
                    existing.pending_spawns = existing.pending_spawns.saturating_sub(1);
                    if existing.disarmed {
                        if existing.pending_spawns == 0 {
                            remove = true;
                        }
                        None
                    } else {
                        existing.deadline_ms = existing.deadline_ms.max(deadline_ms);
                        upsert_member(existing, agent_id, name);
                        Some(existing.deadline_ms)
                    }
                }
                _ => None,
            };
            if remove {
                state.group_barriers.remove(&key);
            }
            return deadline;
        }
        let next_gen = &mut state.next_group_generation;
        let barrier = match state.group_barriers.entry(key) {
            std::collections::hash_map::Entry::Occupied(occupied) => {
                let existing = occupied.into_mut();
                if existing.disarmed {
                    let generation = alloc_generation(next_gen);
                    *existing = GroupBarrier {
                        group_id: spec.id.clone(),
                        lead_id: lead_id.to_owned(),
                        policy: spec.policy,
                        created_at: now,
                        deadline_ms,
                        members: Vec::new(),
                        pending_spawns: 0,
                        generation,
                        disarmed: false,
                    };
                } else {
                    existing.deadline_ms = existing.deadline_ms.max(deadline_ms);
                }
                existing
            }
            std::collections::hash_map::Entry::Vacant(vacant) => {
                let generation = alloc_generation(next_gen);
                vacant.insert(GroupBarrier {
                    group_id: spec.id.clone(),
                    lead_id: lead_id.to_owned(),
                    policy: spec.policy,
                    created_at: now,
                    deadline_ms,
                    members: Vec::new(),
                    pending_spawns: 0,
                    generation,
                    disarmed: false,
                })
            }
        };
        upsert_member(barrier, agent_id, name);
        Some(barrier.deadline_ms)
    });
    if let Some(deadline) = effective_deadline {
        core.harness().mailbox.wake.at(deadline);
    }
}

fn upsert_member(barrier: &mut GroupBarrier, agent_id: &str, name: &str) {
    if let Some(member) = barrier.members.iter_mut().find(|m| m.agent_id == agent_id) {
        member.name = name.to_owned();
        member.status = GroupMemberStatus::Active;
    } else {
        barrier.members.push(GroupMember {
            agent_id: agent_id.to_owned(),
            name: name.to_owned(),
            status: GroupMemberStatus::Active,
        });
    }
}

pub(crate) fn active_group_of(core: &Core, worker_id: &str) -> Option<(String, String)> {
    let state = core.harness().mailbox.state.locked();
    state.group_barriers.values().find_map(|barrier| {
        (!barrier.disarmed && barrier.members.iter().any(|m| m.agent_id == worker_id))
            .then(|| (barrier.lead_id.clone(), barrier.group_id.clone()))
    })
}

pub(crate) fn is_in_active_group(core: &Core, worker_id: &str) -> bool {
    active_group_of(core, worker_id).is_some()
}

pub(crate) fn is_in_active_group_for_lead(core: &Core, lead_id: &str, worker_id: &str) -> bool {
    let state = core.harness().mailbox.state.locked();
    state.group_barriers.values().any(|barrier| {
        !barrier.disarmed
            && barrier.lead_id == lead_id
            && barrier.members.iter().any(|m| m.agent_id == worker_id)
    })
}

pub(crate) fn status_headers_for_lead(core: &Core, lead_id: &str) -> Vec<String> {
    let state = core.harness().mailbox.state.locked();
    let mut armed: Vec<&GroupBarrier> = state
        .group_barriers
        .values()
        .filter(|b| !b.disarmed && b.lead_id == lead_id)
        .collect();
    armed.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.group_id.cmp(&b.group_id))
    });
    armed.into_iter().map(GroupBarrier::status_header).collect()
}

pub(crate) async fn complete_member(
    core: &Arc<Core>,
    worker_id: &str,
    summary: String,
    ref_text: Option<String>,
) -> bool {
    complete_member_inner(core, None, worker_id, summary, ref_text).await
}

pub(crate) async fn complete_member_for_lead(
    core: &Arc<Core>,
    lead_id: &str,
    worker_id: &str,
    summary: String,
    ref_text: Option<String>,
) -> bool {
    complete_member_inner(core, Some(lead_id), worker_id, summary, ref_text).await
}

async fn complete_member_inner(
    core: &Arc<Core>,
    expected_lead: Option<&str>,
    worker_id: &str,
    summary: String,
    ref_text: Option<String>,
) -> bool {
    let clean_summary =
        crate::text::clipped(&crate::text::one_line(&summary), MAX_SUMMARY_CELL_CHARS);
    let clean_ref = ref_text
        .map(|r| crate::text::clipped(&crate::text::one_line(&r), MAX_REF_CELL_CHARS))
        .filter(|r| !r.is_empty());
    let outcome = core.harness().mailbox.change(|state| {
        let barrier = state.group_barriers.values_mut().find(|b| {
            !b.disarmed
                && expected_lead.is_none_or(|lead| b.lead_id == lead)
                && b.members.iter().any(|m| m.agent_id == worker_id)
        })?;
        if let Some(member) = barrier.members.iter_mut().find(|m| m.agent_id == worker_id) {
            member.status = GroupMemberStatus::Done {
                summary: clean_summary,
                ref_text: clean_ref,
            };
        }
        if barrier.all_settled() {
            barrier.disarmed = true;
            Some(Ok(barrier.clone()))
        } else {
            Some(Err(barrier.deadline_ms))
        }
    });
    match outcome {
        None => false,
        Some(Err(deadline_ms)) => {
            core.harness().mailbox.wake.at(deadline_ms);
            true
        }
        Some(Ok(barrier)) => {
            deliver_group_digest(core, &barrier, DigestKind::Settled, Some(worker_id)).await;
            true
        }
    }
}

pub(crate) async fn fail_member(
    core: &Arc<Core>,
    worker_id: &str,
    reason: String,
    detail: Option<String>,
) -> bool {
    fail_member_inner(core, None, worker_id, reason, detail).await
}

pub(crate) async fn fail_member_for_lead(
    core: &Arc<Core>,
    lead_id: &str,
    worker_id: &str,
    reason: String,
    detail: Option<String>,
) -> bool {
    fail_member_inner(core, Some(lead_id), worker_id, reason, detail).await
}

async fn fail_member_inner(
    core: &Arc<Core>,
    expected_lead: Option<&str>,
    worker_id: &str,
    reason: String,
    detail: Option<String>,
) -> bool {
    let clean_reason =
        crate::text::clipped(&crate::text::one_line(&reason), MAX_FAILURE_REASON_CHARS);
    let clean_reason = if clean_reason.is_empty() {
        "failed".to_owned()
    } else {
        clean_reason
    };

    enum FailAction {
        Flush(GroupBarrier, String),
        BestEffortAlert {
            lead_id: String,
            group_id: String,
            worker_name: String,
            still_running: usize,
            total: usize,
            deadline_ms: u64,
        },
    }

    let action = core.harness().mailbox.change(|state| {
        let barrier = state.group_barriers.values_mut().find(|b| {
            !b.disarmed
                && expected_lead.is_none_or(|lead| b.lead_id == lead)
                && b.members.iter().any(|m| m.agent_id == worker_id)
        })?;
        let mut worker_name = worker_id.to_owned();
        if let Some(member) = barrier.members.iter_mut().find(|m| m.agent_id == worker_id) {
            worker_name = member.name.clone();
            member.status = GroupMemberStatus::Failed {
                reason: clean_reason.clone(),
            };
        }
        let counts = barrier.counts();
        let in_flight = counts.running.saturating_add(barrier.pending_spawns);
        if barrier.policy == GroupPolicy::FirstFail || in_flight == 0 {
            barrier.disarmed = true;
            Some(FailAction::Flush(barrier.clone(), worker_name))
        } else {
            Some(FailAction::BestEffortAlert {
                lead_id: barrier.lead_id.clone(),
                group_id: barrier.group_id.clone(),
                worker_name,
                still_running: in_flight,
                total: counts.total.saturating_add(barrier.pending_spawns),
                deadline_ms: barrier.deadline_ms,
            })
        }
    });

    match action {
        None => false,
        Some(FailAction::Flush(barrier, worker_name)) => {
            let kind = if barrier.counts().running > 0 || barrier.pending_spawns > 0 {
                DigestKind::FirstFail {
                    trigger_name: worker_name,
                    reason: clean_reason,
                }
            } else {
                DigestKind::Settled
            };
            deliver_group_digest(core, &barrier, kind, Some(worker_id)).await;
            true
        }
        Some(FailAction::BestEffortAlert {
            lead_id,
            group_id,
            worker_name,
            still_running,
            total,
            deadline_ms,
        }) => {
            core.harness().mailbox.wake.at(deadline_ms);
            let mut text = format!(
                "[Group {group_id}: @{} failed ({clean_reason}); {still_running}/{total} still running]",
                worker_name.trim_start_matches('@'),
            );
            if let Some(detail) = detail.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
                let excerpt = crate::text::clipped(detail, MAX_ALERT_DETAIL_CHARS);
                text.push_str("\n\n");
                text.push_str(&excerpt);
            }
            deliver_group_message(
                core,
                &lead_id,
                &group_id,
                Some((worker_id, &worker_name)),
                text,
                format!(
                    "Urgent failure alert from group \"{group_id}\" (policy: best_effort). The barrier remains armed for the remaining {still_running} sibling(s); re-route or intervene now if needed."
                ),
            )
            .await;
            true
        }
    }
}

/// Marks a grouped worker as waiting on a person-targeted ask without waking its lead early.
/// If all remaining siblings are already settled, disarms and returns the barrier so the caller
/// (or `settle`) emits the consolidated digest.
pub(crate) fn note_person_ask(
    core: &Core,
    worker_id: &str,
    summary: String,
) -> Option<GroupBarrier> {
    let clean_summary =
        crate::text::clipped(&crate::text::one_line(&summary), MAX_SUMMARY_CELL_CHARS);
    let mut ready = None;
    let mut keep_deadline = None;
    core.harness().mailbox.change(|state| {
        let Some(barrier) = state
            .group_barriers
            .values_mut()
            .find(|b| !b.disarmed && b.members.iter().any(|m| m.agent_id == worker_id))
        else {
            return;
        };
        if let Some(member) = barrier.members.iter_mut().find(|m| m.agent_id == worker_id) {
            if member.status.is_active() {
                member.status = GroupMemberStatus::AwaitingPersonAsk {
                    summary: clean_summary,
                };
            }
        }
        if barrier.all_settled() {
            barrier.disarmed = true;
            ready = Some(barrier.clone());
        } else {
            keep_deadline = Some(barrier.deadline_ms);
        }
    });
    if let Some(deadline) = keep_deadline {
        core.harness().mailbox.wake.at(deadline);
    }
    ready
}

pub(crate) async fn note_person_ask_and_flush(core: &Arc<Core>, worker_id: &str, summary: String) {
    if let Some(barrier) = note_person_ask(core, worker_id, summary) {
        deliver_group_digest(core, &barrier, DigestKind::Settled, Some(worker_id)).await;
    }
}

pub(crate) fn note_person_ask_and_notify(core: &Core, worker_id: &str, summary: String) {
    let Some(barrier) = note_person_ask(core, worker_id, summary) else {
        return;
    };
    if let (Some(arc), Ok(handle)) = (core.arc(), tokio::runtime::Handle::try_current()) {
        let worker = worker_id.to_owned();
        handle.spawn(async move {
            deliver_group_digest(&arc, &barrier, DigestKind::Settled, Some(&worker)).await;
        });
    } else {
        core.harness().mailbox.change(|state| {
            let key = GroupBarrier::key(&barrier.lead_id, &barrier.group_id);
            if let Some(existing) = state.group_barriers.get_mut(&key) {
                if existing.generation == barrier.generation {
                    existing.disarmed = false;
                }
            }
        });
    }
}

/// Marks a closed or stopped-by-lead worker as `Closed` so it never stalls the group until timeout.
/// When all siblings are settled, disarms and schedules delivery via `core.arc()` or `settle()`.
pub(crate) fn close_member(core: &Core, worker_id: &str) -> Option<GroupBarrier> {
    let mut ready = None;
    core.harness().mailbox.change(|state| {
        let Some(barrier) = state
            .group_barriers
            .values_mut()
            .find(|b| !b.disarmed && b.members.iter().any(|m| m.agent_id == worker_id))
        else {
            return;
        };
        if let Some(member) = barrier.members.iter_mut().find(|m| m.agent_id == worker_id) {
            if member.status.is_active() {
                member.status = GroupMemberStatus::Closed;
            }
        }
        if barrier.all_settled() {
            barrier.disarmed = true;
            ready = Some(barrier.clone());
        }
    });
    ready
}

pub(crate) fn close_member_and_notify(core: &Core, worker_id: &str) {
    let Some(barrier) = close_member(core, worker_id) else {
        return;
    };
    if let (Some(arc), Ok(handle)) = (core.arc(), tokio::runtime::Handle::try_current()) {
        let worker = worker_id.to_owned();
        handle.spawn(async move {
            deliver_group_digest(&arc, &barrier, DigestKind::Settled, Some(&worker)).await;
        });
    } else {
        // Re-arm for `settle` if called outside a tokio runtime (e.g. synchronous teardown).
        core.harness().mailbox.change(|state| {
            let key = GroupBarrier::key(&barrier.lead_id, &barrier.group_id);
            if let Some(existing) = state.group_barriers.get_mut(&key) {
                if existing.generation == barrier.generation {
                    existing.disarmed = false;
                }
            }
        });
    }
}

/// Removes a member that never actually started (e.g. synchronous spawn handoff error) so it
/// does not leave a phantom active slot in the barrier. Disarms empty barriers and flushes if
/// every remaining sibling has already settled.
pub(crate) fn unregister_member_and_notify(core: &Core, worker_id: &str) {
    let mut ready = None;
    core.harness().mailbox.change(|state| {
        let mut remove_key = None;
        if let Some((key, barrier)) = state
            .group_barriers
            .iter_mut()
            .find(|(_, b)| !b.disarmed && b.members.iter().any(|m| m.agent_id == worker_id))
        {
            barrier.members.retain(|m| m.agent_id != worker_id);
            if barrier.members.is_empty() && barrier.pending_spawns == 0 {
                barrier.disarmed = true;
                remove_key = Some(key.clone());
            } else if barrier.all_settled() {
                barrier.disarmed = true;
                ready = Some(barrier.clone());
            }
        }
        if let Some(key) = remove_key {
            state.group_barriers.remove(&key);
        }
    });
    let Some(barrier) = ready else {
        return;
    };
    if let (Some(arc), Ok(handle)) = (core.arc(), tokio::runtime::Handle::try_current()) {
        let worker = worker_id.to_owned();
        handle.spawn(async move {
            deliver_group_digest(&arc, &barrier, DigestKind::Settled, Some(&worker)).await;
        });
    } else {
        core.harness().mailbox.change(|state| {
            let key = GroupBarrier::key(&barrier.lead_id, &barrier.group_id);
            if let Some(existing) = state.group_barriers.get_mut(&key) {
                if existing.generation == barrier.generation {
                    existing.disarmed = false;
                }
            }
        });
    }
}

/// Classifies failure reports forwarded from a remote peer worker via `from_host`.
pub(crate) fn remote_report_failure_reason(text: &str) -> Option<String> {
    let first_line = text.lines().next().unwrap_or("").trim();
    if let Some(rest) = first_line.strip_prefix("Its turn failed:") {
        let trimmed = rest.trim();
        return Some(if trimmed.is_empty() {
            "turn failed".to_owned()
        } else {
            trimmed.to_owned()
        });
    }
    if first_line.starts_with("Its turn failed")
        || first_line.starts_with("Its turn was cut off")
        || first_line.starts_with("Stopped running")
    {
        return Some(first_line.to_owned());
    }
    None
}

/// Strips the boilerplate report header added by a remote worker so group digests show the answer.
pub(crate) fn clean_remote_report_summary(text: &str) -> String {
    let trimmed = text.trim();
    let stripped = trimmed
        .strip_prefix("Finished its turn and wrote:\n\n")
        .or_else(|| trimmed.strip_prefix("Finished its turn and wrote:\n"))
        .unwrap_or(trimmed);
    if stripped.is_empty() {
        "finished with no output".to_owned()
    } else {
        stripped.to_owned()
    }
}

/// Sweeps armed group barriers during `settle()`: marks any gone/closed active members `Closed`,
/// flushes settled or timed-out barriers, and returns the soonest remaining deadline.
pub(super) fn sweep_barriers(
    core: &Arc<Core>,
    is_closed: impl Fn(&Core, &str) -> bool,
) -> (Vec<(GroupBarrier, DigestKind)>, Option<u64>) {
    let now = epoch_ms();
    let has_armed = {
        let state = core.harness().mailbox.state.locked();
        state.group_barriers.values().any(|b| !b.disarmed)
    };
    if !has_armed {
        return (Vec::new(), None);
    }

    // Snapshot candidate lead/member IDs outside the mailbox lock so `is_closed` never nests locks.
    let candidates: Vec<(String, Vec<String>)> = {
        let state = core.harness().mailbox.state.locked();
        state
            .group_barriers
            .values()
            .filter(|b| !b.disarmed)
            .map(|b| {
                let active_members = b
                    .members
                    .iter()
                    .filter(|m| m.status.is_active())
                    .map(|m| m.agent_id.clone())
                    .collect();
                (b.lead_id.clone(), active_members)
            })
            .collect()
    };

    let mut closed_leads = std::collections::HashSet::new();
    let mut closed_members = std::collections::HashSet::new();
    for (lead_id, members) in candidates {
        if is_closed(core, &lead_id) {
            closed_leads.insert(lead_id);
            continue;
        }
        for member_id in members {
            let reporting = core.harness().mailbox.reporting_until(&member_id).is_some();
            if !reporting && is_closed(core, &member_id) {
                closed_members.insert(member_id);
            }
        }
    }

    let mut to_flush = Vec::new();
    let mut next_deadline: Option<u64> = None;

    core.harness().mailbox.change(|state| {
        state.group_barriers.retain(|_, b| {
            !b.disarmed || b.pending_spawns > 0 || !closed_leads.contains(&b.lead_id)
        });
        for barrier in state.group_barriers.values_mut() {
            if barrier.disarmed {
                continue;
            }
            if closed_leads.contains(&barrier.lead_id) {
                barrier.disarmed = true;
                continue;
            }
            for member in &mut barrier.members {
                if member.status.is_active() && closed_members.contains(&member.agent_id) {
                    member.status = GroupMemberStatus::Closed;
                }
            }
            if barrier.all_settled() {
                barrier.disarmed = true;
                to_flush.push((barrier.clone(), DigestKind::Settled));
            } else if now >= barrier.deadline_ms {
                barrier.disarmed = true;
                to_flush.push((barrier.clone(), DigestKind::TimedOut));
            } else {
                next_deadline = Some(match next_deadline {
                    Some(best) => best.min(barrier.deadline_ms),
                    None => barrier.deadline_ms,
                });
            }
        }
    });

    (to_flush, next_deadline)
}

#[derive(Clone, Debug)]
pub(super) enum DigestKind {
    Settled,
    FirstFail {
        trigger_name: String,
        reason: String,
    },
    TimedOut,
}

fn escape_cell(raw: &str) -> String {
    crate::text::one_line(raw).replace('|', "\\|")
}

pub(super) fn format_digest(barrier: &GroupBarrier, kind: &DigestKind) -> String {
    let counts = barrier.counts();
    let header = match kind {
        DigestKind::Settled => {
            let mut parts = vec![format!("{}/{} done", counts.done, counts.total)];
            if counts.failed > 0 {
                parts.push(format!("{} failed", counts.failed));
            }
            if counts.awaiting_person_ask > 0 {
                parts.push(format!("{} awaiting person", counts.awaiting_person_ask));
            }
            if counts.closed > 0 {
                parts.push(format!("{} closed", counts.closed));
            }
            format!("Group \"{}\" settled ({}):", barrier.group_id, parts.join(", "))
        }
        DigestKind::FirstFail {
            trigger_name,
            reason,
        } => format!(
            "Group \"{}\" flushed early (policy: first_fail — @{} failed: {}; {} done, {} failed, {} still running):",
            barrier.group_id,
            trigger_name.trim_start_matches('@'),
            escape_cell(reason),
            counts.done,
            counts.failed,
            counts.running.saturating_add(barrier.pending_spawns),
        ),
        DigestKind::TimedOut => {
            let mut summary = format!(
                "done: {}, still_running: {}, failed: {}, awaiting_person_ask: {}",
                counts.done,
                counts.running.saturating_add(barrier.pending_spawns),
                counts.failed,
                counts.awaiting_person_ask
            );
            if counts.closed > 0 {
                summary.push_str(&format!(", closed: {}", counts.closed));
            }
            format!("Group \"{}\" timed out ({summary}):", barrier.group_id)
        }
    };

    let table_head = "\n\n| Agent | Status | Summary | Ref |\n| --- | --- | --- | --- |";
    let overhead_per_row = 48usize;
    let base_bytes = header.len() + table_head.len() + 32;
    let remaining = MAX_GROUP_DIGEST_BYTES.saturating_sub(base_bytes);
    let rows = barrier.members.len().max(1);
    let per_row_summary = (remaining / rows)
        .saturating_sub(overhead_per_row)
        .clamp(24, MAX_SUMMARY_CELL_CHARS);

    let mut out = String::with_capacity(MAX_GROUP_DIGEST_BYTES.min(base_bytes + rows * 120));
    out.push_str(&header);
    out.push_str(table_head);

    for member in &barrier.members {
        let name = format!("@{}", escape_cell(member.name.trim_start_matches('@')));
        let status = member.status.label();
        let (summary_raw, ref_raw) = match &member.status {
            GroupMemberStatus::Done { summary, ref_text } => (
                summary.as_str(),
                ref_text.as_deref().unwrap_or("worker(read)"),
            ),
            GroupMemberStatus::Failed { reason } => (reason.as_str(), "worker(read)"),
            GroupMemberStatus::Closed => ("closed before reporting", "-"),
            GroupMemberStatus::AwaitingPersonAsk { summary } => (summary.as_str(), "person ask"),
            GroupMemberStatus::Active => ("still running at flush", "worker(read)"),
        };
        let summary = crate::text::clipped(&escape_cell(summary_raw), per_row_summary);
        let ref_cell = crate::text::clipped(&escape_cell(ref_raw), MAX_REF_CELL_CHARS);
        let row = format!("\n| {name} | {status} | {summary} | {ref_cell} |");
        if out.len() + row.len() > MAX_GROUP_DIGEST_BYTES - 24 {
            out.push_str("\n… (truncated to 4 KB)");
            break;
        }
        out.push_str(&row);
    }

    if out.len() > MAX_GROUP_DIGEST_BYTES {
        let suffix = "\n… (truncated)";
        let cut = MAX_GROUP_DIGEST_BYTES.saturating_sub(suffix.len());
        let mut idx = cut.min(out.len());
        while idx > 0 && !out.is_char_boundary(idx) {
            idx -= 1;
        }
        out.truncate(idx);
        out.push_str(suffix);
    }
    out
}

pub(super) async fn deliver_group_digest(
    core: &Arc<Core>,
    barrier: &GroupBarrier,
    kind: DigestKind,
    trigger_worker: Option<&str>,
) {
    record_barrier_watermarks(core, barrier, &kind);
    let text = format_digest(barrier, &kind);
    let note = match kind {
        DigestKind::Settled => format!(
            "Group \"{}\" barrier released once all {} sibling(s) settled. Use {} for full details or {} for workers you no longer need.",
            barrier.group_id,
            barrier.members.len(),
            sikemux_base::cli::tool_hints::WORKER_READ,
            sikemux_base::cli::tool_hints::WORKER_CLOSE,
        ),
        DigestKind::FirstFail { .. } => format!(
            "Group \"{}\" barrier flushed early under first_fail policy. Inspect the failure and decide whether to stop or re-route remaining siblings.",
            barrier.group_id,
        ),
        DigestKind::TimedOut => format!(
            "Group \"{}\" barrier timed out and disarmed with a partial digest. Still-running siblings will now report individually when they finish.",
            barrier.group_id,
        ),
    };
    let sender = trigger_worker.and_then(|id| {
        barrier
            .members
            .iter()
            .find(|m| m.agent_id == id)
            .map(|m| (m.agent_id.as_str(), m.name.as_str()))
    });
    deliver_group_message(
        core,
        &barrier.lead_id,
        &barrier.group_id,
        sender,
        text,
        note,
    )
    .await;
}

fn record_barrier_watermarks(core: &Core, barrier: &GroupBarrier, kind: &DigestKind) {
    let project = core
        .workspaces()
        .agent(&barrier.lead_id)
        .or_else(|| {
            barrier
                .members
                .iter()
                .find_map(|member| core.workspaces().agent(&member.agent_id))
        })
        .map(|agent| agent.project);
    let Some(project) = project.filter(|project| !project.is_empty()) else {
        return;
    };
    let mut work_ids = std::collections::BTreeSet::new();
    for agent_id in std::iter::once(barrier.lead_id.as_str()).chain(
        barrier
            .members
            .iter()
            .map(|member| member.agent_id.as_str()),
    ) {
        if let Some(work_id) = crate::server::board::working_card_id(core, &project, agent_id) {
            work_ids.insert(work_id);
        }
    }
    if work_ids.is_empty() {
        return;
    }
    let counts = barrier.counts();
    let in_flight = counts.running.saturating_add(barrier.pending_spawns);
    let total = counts.total.saturating_add(barrier.pending_spawns);
    let settled = counts.total.saturating_sub(counts.running);
    let (outcome, summary) = match kind {
        DigestKind::Settled => (
            "settled",
            format!(
                "{} done, {} failed, {} awaiting ask",
                counts.done, counts.failed, counts.awaiting_person_ask
            ),
        ),
        DigestKind::FirstFail {
            trigger_name,
            reason,
        } => ("first_fail", format!("@{trigger_name}: {reason}")),
        DigestKind::TimedOut => (
            "timed_out",
            format!("{} done, {} running", counts.done, in_flight),
        ),
    };
    for work_id in work_ids {
        crate::server::board::record_barrier_watermark(
            core,
            &project,
            work_id,
            &barrier.group_id,
            outcome,
            settled,
            total,
            Some(&summary),
        );
    }
}

async fn deliver_group_message(
    core: &Arc<Core>,
    lead_id: &str,
    group_id: &str,
    sender: Option<(&str, &str)>,
    text: String,
    note: String,
) {
    let lead_id = lead_id.to_owned();
    let group_id = group_id.to_owned();
    let from_id = sender
        .map(|(id, _)| id.to_owned())
        .unwrap_or_else(|| Sender::Sikemux.id().to_owned());
    let from_name = sender
        .map(|(_, name)| name.to_owned())
        .unwrap_or_else(|| format!("Group {group_id}"));
    let found = {
        let core = core.clone();
        let lead_id = lead_id.clone();
        blocking(move || {
            let agents = listed(&core);
            let find = |id: &str| agents.iter().find(|agent| agent.agent_id == id).cloned();
            let (target, text) = match find(&lead_id) {
                Some(target) => (Some(target), text),
                None => match roster::hears_of(&core, &from_id) {
                    roster::Hears::Chief(chief) => (
                        find(&chief),
                        format!(
                            "Its lead has closed, so this group digest comes to you as the project's chief.\n\n{text}"
                        ),
                    ),
                    _ => (None, text),
                },
            };
            let Some(target) = target else {
                return Ok(None);
            };
            let mut letter =
                letter_from(&core, &agents, MessageKind::Report, from_id, text, Some(note));
            letter.from_name = from_name;
            letter.calm = None;
            letter.group = Some(group_id);
            Ok(Some((target, letter)))
        })
        .await
    };
    let Ok(Some((target, letter))) = found else {
        return;
    };
    if let Err(error) = deliver(core, &target, letter).await {
        eprintln!("sikemux core: a group barrier report did not reach its lead: {error}");
    }
}
