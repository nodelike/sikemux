//! Swarm safety core: RAM & concurrency spawn governor, global emergency freeze/resume across
//! all open projects and linked hosts, and live rolling $/hr burn-rate + spend circuit breaker.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_calls::swarm_safety::{
    FreezeAllParams, FreezeAllResult, QueuedSpawnParams, RemoteFreezeResult,
    SwarmSafetyConfigParams, UnfreezeAllParams,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::machine;
use sikemux_process::memory_pressure::Pressure;
use sikemux_process::sync::Locked;
use sikemux_view::changed::Topic;
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::swarm_safety::{
    FreezeReason, FrozenProjectCount, MemoryPressureLevel, ProjectBurnView, QueuedSpawnView,
    SpawnGovernorView, SwarmFreezeView, SwarmSafetySummary, SwarmSafetyView, SwarmSpendView,
};
use sikemux_wire::protocol::{AgentState, ChatState};
use tokio::sync::oneshot;
use tokio::task::JoinSet;

use crate::server::changed::{ChangedCore, What};
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeCore;
use crate::server::workspace_state::WorkspaceParts;

use super::agent;
use super::agent_now::AgentNowCore;
use super::chat;
use super::hosts;
use super::part::Part;
use super::preferences;
use super::session;
use super::Core;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;
const ROLLING_WINDOW_MS: u64 = 15 * 60 * 1000;
const ROLLING_WINDOW_SECS: u64 = ROLLING_WINDOW_MS / 1000;
/// Damping floor so a tiny burst over 1-2 seconds doesn't spike $/hr to absurd values.
const MIN_BURN_ELAPSED_MS: u64 = 60 * 1000;
const MAX_SPEND_EVENTS: usize = 4096;
const MAX_QUEUED_SPAWNS: usize = 64;
const REMOTE_FREEZE_WAIT: Duration = Duration::from_secs(6);
const ESCAPE: &[u8] = b"\x1b";

#[derive(Default)]
pub(crate) struct SwarmSafety {
    state: Mutex<State>,
    next_ticket: AtomicU64,
}

impl Part for SwarmSafety {}

#[derive(Default)]
struct State {
    admitted_opening: u32,
    queued: VecDeque<QueuedSpawnEntry>,
    frozen: bool,
    frozen_at: Option<u64>,
    freeze_reason: Option<FreezeReason>,
    freeze_detail: Option<String>,
    frozen_agents: u32,
    halted_queued: u32,
    frozen_projects: Vec<FrozenProjectCount>,
    spend_events: VecDeque<SpendEvent>,
    last_reported_cost: HashMap<String, f64>,
    uses_reported_cost: HashSet<String>,
    session_spend_usd: f64,
    breaker_baseline_usd: f64,
    project_session_spend: HashMap<String, f64>,
    soft_warn_tripped: bool,
    hard_limit_tripped: bool,
    last_summary_sig: Option<SummarySig>,
}

#[derive(Clone, PartialEq, Eq)]
struct SummarySig {
    frozen: bool,
    freeze_reason: Option<FreezeReason>,
    active_workers: u32,
    effective_cap: u32,
    queued_spawns: u32,
    throttled: bool,
    memory_pressure: MemoryPressureLevel,
    burn_cents_per_hour: u64,
    session_cents: u64,
    soft_warn_tripped: bool,
    hard_limit_tripped: bool,
}

impl SummarySig {
    fn of(summary: &SwarmSafetySummary) -> Self {
        Self {
            frozen: summary.frozen,
            freeze_reason: summary.freeze_reason,
            active_workers: summary.active_workers,
            effective_cap: summary.effective_cap,
            queued_spawns: summary.queued_spawns,
            throttled: summary.throttled,
            memory_pressure: summary.memory_pressure,
            burn_cents_per_hour: (summary.burn_rate_usd_per_hour.max(0.0) * 100.0).round() as u64,
            session_cents: (summary.session_spend_usd.max(0.0) * 100.0).round() as u64,
            soft_warn_tripped: summary.soft_warn_tripped,
            hard_limit_tripped: summary.hard_limit_tripped,
        }
    }
}

struct QueuedSpawnEntry {
    id: String,
    lead_id: Option<String>,
    lead_name: Option<String>,
    project: String,
    title: String,
    cli: Option<String>,
    enqueued_at: u64,
    reason: String,
    release: oneshot::Sender<QueueOutcome>,
}

enum QueueOutcome {
    Admitted,
    Cancelled(String),
}

struct SpendEvent {
    at_ms: u64,
    project: String,
    agent_id: String,
    usd: f64,
}

pub(crate) struct SpawnTicketRequest {
    pub(crate) lead_id: Option<String>,
    pub(crate) lead_name: Option<String>,
    pub(crate) project: String,
    pub(crate) title: String,
    pub(crate) cli: Option<String>,
}

/// Held while an admitted spawn sets up its worktree and starts its chat, so concurrent
/// spawns cannot bypass the worker cap during startup.
pub(crate) struct SpawnPermitGuard {
    core: Arc<Core>,
}

impl SpawnPermitGuard {
    fn new(core: &Arc<Core>) -> Self {
        Self { core: core.clone() }
    }
}

impl Drop for SpawnPermitGuard {
    fn drop(&mut self) {
        {
            let mut state = self.core.swarm_safety().state.locked();
            state.admitted_opening = state.admitted_opening.saturating_sub(1);
        }
        recheck(&self.core);
    }
}

struct QueueTicketGuard {
    core: Arc<Core>,
    id: String,
    armed: bool,
}

impl QueueTicketGuard {
    fn new(core: &Arc<Core>, id: String) -> Self {
        Self {
            core: core.clone(),
            id,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for QueueTicketGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let removed = {
            let mut state = self.core.swarm_safety().state.locked();
            let before = state.queued.len();
            state.queued.retain(|entry| entry.id != self.id);
            state.queued.len() != before
        };
        if removed {
            publish(&self.core, true);
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostFreezeParams {
    pub(crate) reason: FreezeReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) detail: Option<String>,
    #[serde(default = "default_true")]
    pub(crate) cancel_queued: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostUnfreezeParams {
    #[serde(default)]
    pub(crate) reset_spend_breaker: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) raise_spend_limit_usd: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostFreezeReply {
    stopped_agents: u32,
    halted_queued_spawns: u32,
}

fn default_true() -> bool {
    true
}

/// Safe default concurrent local worker cap sized to the host's physical RAM so spawning 20-50
/// workers cannot OOM or swap-thrash 8 GB - 32 GB machines.
pub(crate) fn auto_cap_for_ram(total_bytes: u64) -> u32 {
    if total_bytes == 0 {
        return 4;
    }
    if total_bytes <= 8 * GIB {
        3
    } else if total_bytes <= 12 * GIB {
        4
    } else if total_bytes <= 16 * GIB {
        6
    } else if total_bytes <= 24 * GIB {
        10
    } else if total_bytes <= 32 * GIB {
        14
    } else if total_bytes <= 48 * GIB {
        18
    } else if total_bytes <= 64 * GIB {
        24
    } else {
        32
    }
}

fn min_free_headroom_bytes(total_bytes: u64) -> u64 {
    if total_bytes == 0 {
        return 0;
    }
    if total_bytes <= 12 * GIB {
        1024 * MIB
    } else {
        1536 * MIB
    }
}

fn pressure_level(pressure: Option<Pressure>) -> MemoryPressureLevel {
    match pressure {
        Some(Pressure::Critical) => MemoryPressureLevel::Critical,
        Some(Pressure::Warn) => MemoryPressureLevel::Warn,
        Some(Pressure::Normal) | None => MemoryPressureLevel::Normal,
    }
}

struct GovernorEval {
    active_workers: u32,
    active_agents: u32,
    configured_cap: u32,
    auto_cap: u32,
    effective_cap: u32,
    throttled: bool,
    throttle_reason: Option<String>,
    memory_pressure: MemoryPressureLevel,
    memory_used_bytes: u64,
    memory_total_bytes: u64,
    memory_free_bytes: u64,
}

fn memory_snapshot(core: &Core) -> (u64, u64, u64) {
    let live = machine::memory().unwrap_or_default();
    if live.total > 0 {
        return (live.used, live.total, live.total.saturating_sub(live.used));
    }
    let (sample, total, _) = core.host_watch().latest_sample();
    let free = total.saturating_sub(sample.memory_used);
    (sample.memory_used, total, free)
}

fn active_chat_counts(core: &Core) -> (u32, u32) {
    let mut active_workers = 0u32;
    let mut active_agents = 0u32;
    for chat in core.chats().all() {
        let info = chat.info();
        let active = info.running
            || matches!(info.state, ChatState::Starting)
            || matches!(chat.state_now(), AgentState::Working | AgentState::Blocked);
        if !active {
            continue;
        }
        active_agents += 1;
        if !super::chief::is_chief(core, chat.agent_id()) {
            active_workers += 1;
        }
    }
    (active_workers, active_agents)
}

fn evaluate(core: &Core, state: &State) -> GovernorEval {
    let prefs = core.preferences().get();
    let configured_cap = prefs.swarm_max_workers;
    let (memory_used_bytes, memory_total_bytes, memory_free_bytes) = memory_snapshot(core);
    let auto_cap = auto_cap_for_ram(memory_total_bytes);
    let base_cap = if configured_cap > 0 {
        configured_cap
    } else {
        auto_cap
    };
    let os_pressure = core.host_watch().memory_pressure();
    let short_of_memory = core.host_watch().short_of_memory();
    let memory_pressure = match pressure_level(os_pressure) {
        MemoryPressureLevel::Normal if short_of_memory => MemoryPressureLevel::Warn,
        other => other,
    };
    let (running_workers, active_agents) = active_chat_counts(core);
    let active_workers = running_workers.saturating_add(state.admitted_opening);
    let headroom = min_free_headroom_bytes(memory_total_bytes);
    let low_headroom = memory_total_bytes > 0 && memory_free_bytes < headroom;

    let (effective_cap, mut throttle_reason) = if state.frozen {
        (0, Some(frozen_short_reason(state)))
    } else if memory_pressure == MemoryPressureLevel::Critical {
        (0, Some("Memory pressure is critical".to_owned()))
    } else if low_headroom {
        let cap = running_workers.min(1);
        (
            cap,
            Some(format!(
                "Low free RAM ({:.1} GiB free)",
                memory_free_bytes as f64 / GIB as f64
            )),
        )
    } else if memory_pressure == MemoryPressureLevel::Warn {
        let cap = (base_cap / 2).max(1);
        let reason = (active_workers >= cap)
            .then(|| format!("Memory pressure elevated (cap throttled to {cap} workers)"));
        (cap, reason)
    } else {
        let reason = (active_workers >= base_cap)
            .then(|| format!("Worker cap reached ({active_workers}/{base_cap})"));
        (base_cap, reason)
    };

    let throttled = state.frozen
        || effective_cap == 0
        || active_workers >= effective_cap
        || !state.queued.is_empty();
    if throttled && throttle_reason.is_none() && !state.queued.is_empty() {
        throttle_reason = Some(format!(
            "{} spawn(s) waiting for capacity",
            state.queued.len()
        ));
    }

    GovernorEval {
        active_workers,
        active_agents,
        configured_cap,
        auto_cap,
        effective_cap,
        throttled,
        throttle_reason,
        memory_pressure,
        memory_used_bytes,
        memory_total_bytes,
        memory_free_bytes,
    }
}

fn frozen_short_reason(state: &State) -> String {
    match state.freeze_reason {
        Some(FreezeReason::SpendLimit) => state
            .freeze_detail
            .clone()
            .unwrap_or_else(|| "Swarm frozen by spend ceiling".to_owned()),
        Some(FreezeReason::MemoryCritical) => state
            .freeze_detail
            .clone()
            .unwrap_or_else(|| "Swarm frozen due to critical memory pressure".to_owned()),
        Some(FreezeReason::Manual) | None => state
            .freeze_detail
            .clone()
            .unwrap_or_else(|| "Swarm is frozen".to_owned()),
    }
}

fn frozen_error_message(state: &State) -> String {
    format!(
        "{}. Unfreeze the swarm to start new agents.",
        frozen_short_reason(state)
    )
}

impl SwarmSafety {
    pub(crate) fn is_frozen(&self) -> bool {
        self.state.locked().frozen
    }
}

pub(crate) fn is_frozen(core: &Core) -> bool {
    core.swarm_safety().is_frozen()
}

pub(crate) fn check_not_frozen(core: &Core) -> Result<(), String> {
    let state = core.swarm_safety().state.locked();
    if state.frozen {
        Err(frozen_error_message(&state))
    } else {
        Ok(())
    }
}

/// Checks swarm freeze latch, host RAM pressure, and active worker cap before spawning a worker.
/// Excess spawns wait cleanly in a FIFO queue until capacity frees or the user forces/cancels.
pub(crate) async fn admit_spawn(
    core: &Arc<Core>,
    request: SpawnTicketRequest,
) -> Result<SpawnPermitGuard, String> {
    let (id, rx) = {
        let mut state = core.swarm_safety().state.locked();
        if state.frozen {
            return Err(frozen_error_message(&state));
        }
        let eval = evaluate(core, &state);
        if eval.effective_cap > 0 && eval.active_workers < eval.effective_cap {
            state.admitted_opening = state.admitted_opening.saturating_add(1);
            drop(state);
            publish(core, false);
            return Ok(SpawnPermitGuard::new(core));
        }
        if state.queued.len() >= MAX_QUEUED_SPAWNS {
            return Err(format!(
                "Spawn governor queue is full ({MAX_QUEUED_SPAWNS} pending). Wait for active workers to finish or raise the worker cap."
            ));
        }
        let seq = core
            .swarm_safety()
            .next_ticket
            .fetch_add(1, Ordering::Relaxed)
            + 1;
        let id = format!("spawn-{seq}");
        let reason = eval.throttle_reason.unwrap_or_else(|| {
            format!(
                "Waiting for worker capacity ({}/{})",
                eval.active_workers, eval.effective_cap
            )
        });
        let (tx, rx) = oneshot::channel();
        state.queued.push_back(QueuedSpawnEntry {
            id: id.clone(),
            lead_id: request.lead_id,
            lead_name: request.lead_name,
            project: request.project,
            title: request.title,
            cli: request.cli,
            enqueued_at: epoch_ms(),
            reason,
            release: tx,
        });
        (id, rx)
    };
    publish(core, true);

    let mut guard = QueueTicketGuard::new(core, id);
    match rx.await {
        Ok(QueueOutcome::Admitted) => {
            guard.disarm();
            publish(core, true);
            Ok(SpawnPermitGuard::new(core))
        }
        Ok(QueueOutcome::Cancelled(reason)) => {
            guard.disarm();
            Err(reason)
        }
        Err(_) => {
            guard.disarm();
            Err("Queued spawn was cancelled".to_owned())
        }
    }
}

/// Releases queued spawns when active workers finish, pressure clears, or cap is raised.
pub(crate) fn recheck(core: &Core) {
    let mut released = Vec::new();
    {
        let mut state = core.swarm_safety().state.locked();
        if !state.frozen && !state.queued.is_empty() {
            let eval = evaluate(core, &state);
            let mut active = eval.active_workers;
            while active < eval.effective_cap {
                let Some(entry) = state.queued.pop_front() else {
                    break;
                };
                state.admitted_opening = state.admitted_opening.saturating_add(1);
                active = active.saturating_add(1);
                released.push(entry.release);
            }
        }
    }
    let released_any = !released.is_empty();
    for tx in released {
        let _ = tx.send(QueueOutcome::Admitted);
    }
    publish(core, released_any);
}

pub(crate) fn force_queued_spawn(
    core: &Core,
    params: QueuedSpawnParams,
) -> Result<SwarmSafetyView, String> {
    let tx = {
        let mut state = core.swarm_safety().state.locked();
        if state.frozen {
            return Err("Swarm is frozen. Unfreeze before forcing a queued spawn.".to_owned());
        }
        let pos = state
            .queued
            .iter()
            .position(|entry| entry.id == params.id)
            .ok_or_else(|| "That queued spawn is no longer waiting".to_owned())?;
        let entry = state
            .queued
            .remove(pos)
            .ok_or_else(|| "That queued spawn is no longer waiting".to_owned())?;
        state.admitted_opening = state.admitted_opening.saturating_add(1);
        entry.release
    };
    let _ = tx.send(QueueOutcome::Admitted);
    publish(core, true);
    Ok(view(core))
}

pub(crate) fn cancel_queued_spawn(
    core: &Core,
    params: QueuedSpawnParams,
) -> Result<SwarmSafetyView, String> {
    let tx = {
        let mut state = core.swarm_safety().state.locked();
        let pos = state
            .queued
            .iter()
            .position(|entry| entry.id == params.id)
            .ok_or_else(|| "That queued spawn is no longer waiting".to_owned())?;
        let entry = state
            .queued
            .remove(pos)
            .ok_or_else(|| "That queued spawn is no longer waiting".to_owned())?;
        entry.release
    };
    let _ = tx.send(QueueOutcome::Cancelled(
        "Queued spawn cancelled by user".to_owned(),
    ));
    publish(core, true);
    Ok(view(core))
}

/// Immediately halts all running chats, terminal agents, queued spawns, and automated wakes on
/// this host.
pub(crate) fn freeze_local(
    core: &Core,
    reason: FreezeReason,
    detail: Option<String>,
    cancel_queued: bool,
) -> FreezeAllResult {
    let now = epoch_ms();
    let cancel_msg = match reason {
        FreezeReason::SpendLimit => detail
            .clone()
            .unwrap_or_else(|| "Swarm frozen by spend circuit breaker".to_owned()),
        FreezeReason::MemoryCritical => detail
            .clone()
            .unwrap_or_else(|| "Swarm frozen due to critical memory pressure".to_owned()),
        FreezeReason::Manual => detail
            .clone()
            .unwrap_or_else(|| "Swarm frozen by user".to_owned()),
    };

    let cancelled_tickets: Vec<oneshot::Sender<QueueOutcome>> = {
        let mut state = core.swarm_safety().state.locked();
        state.frozen = true;
        state.frozen_at = Some(now);
        state.freeze_reason = Some(reason);
        state.freeze_detail = detail.clone();
        if cancel_queued {
            state.queued.drain(..).map(|entry| entry.release).collect()
        } else {
            Vec::new()
        }
    };
    let halted_queued_spawns = cancelled_tickets.len() as u32;
    for tx in cancelled_tickets {
        let _ = tx.send(QueueOutcome::Cancelled(cancel_msg.clone()));
    }

    let mut per_project: BTreeMap<String, u32> = BTreeMap::new();
    let mut stopped_agents = 0u32;
    let mut already_idle = 0u32;

    for chat in core.chats().all() {
        let agent_id = chat.agent_id().to_owned();
        let waited = chat::reset::stop(core, &agent_id);
        chat.feed.clear_queue();
        let info = chat.info();
        let active = waited
            || info.running
            || matches!(info.state, ChatState::Starting)
            || matches!(chat.state_now(), AgentState::Working | AgentState::Blocked);
        if active {
            chat.stop_asked();
            let _ = chat::stop_turn(&chat);
            stopped_agents += 1;
            let project = agent_project(core, &agent_id);
            *per_project.entry(project).or_default() += 1;
        } else {
            already_idle += 1;
        }
    }

    for session in core.all_sessions() {
        if session.is_task() {
            continue;
        }
        let Some(owner) = session.agent.as_ref() else {
            continue;
        };
        let agent_id = owner.agent_id().to_owned();
        if owner.state().is_some() && core.agent_now(&agent_id).mid_turn() {
            agent::note_input(core, &session, ESCAPE);
            session::queue_input(
                &session,
                ESCAPE.to_vec(),
                session::Typist::Other,
                Box::new(drop),
            );
            stopped_agents += 1;
            let project = agent_project(core, &agent_id);
            *per_project.entry(project).or_default() += 1;
        } else {
            already_idle += 1;
        }
    }

    let projects: Vec<FrozenProjectCount> = per_project
        .into_iter()
        .map(|(project, stopped_agents)| FrozenProjectCount {
            project,
            stopped_agents,
        })
        .collect();

    {
        let mut state = core.swarm_safety().state.locked();
        state.frozen_agents = stopped_agents;
        state.halted_queued = halted_queued_spawns;
        state.frozen_projects = projects.clone();
    }

    publish_now(core);

    FreezeAllResult {
        frozen: true,
        frozen_at: now,
        reason,
        stopped_agents,
        already_idle,
        halted_queued_spawns,
        projects,
        remote_hosts: Vec::new(),
    }
}

pub(crate) async fn freeze_all(core: &Arc<Core>, params: FreezeAllParams) -> FreezeAllResult {
    let reason = params.reason.unwrap_or(FreezeReason::Manual);
    let mut result = freeze_local(core, reason, params.detail.clone(), params.cancel_queued);
    if params.include_hosts {
        result.remote_hosts = freeze_linked_hosts(
            core,
            HostFreezeParams {
                reason,
                detail: params.detail,
                cancel_queued: params.cancel_queued,
            },
        )
        .await;
    }
    result
}

pub(crate) async fn unfreeze_all(
    core: &Arc<Core>,
    params: UnfreezeAllParams,
) -> Result<SwarmSafetyView, String> {
    if let Some(limit) = params.raise_spend_limit_usd {
        let next = (limit.is_finite() && limit > 0.0).then_some(limit);
        preferences::set(core, PreferenceChange::SwarmSpendLimitUsd(next))
            .map_err(|error| error.to_string())?;
    }
    let prefs = core.preferences().get();
    {
        let mut state = core.swarm_safety().state.locked();
        state.frozen = false;
        state.frozen_at = None;
        state.freeze_reason = None;
        state.freeze_detail = None;
        if params.reset_spend_breaker {
            state.breaker_baseline_usd = state.session_spend_usd;
            state.soft_warn_tripped = false;
            state.hard_limit_tripped = false;
        } else {
            let breaker_spend = (state.session_spend_usd - state.breaker_baseline_usd).max(0.0);
            state.soft_warn_tripped = prefs
                .swarm_spend_warn_usd
                .is_some_and(|warn| breaker_spend >= warn);
            state.hard_limit_tripped = prefs
                .swarm_spend_limit_usd
                .is_some_and(|limit| breaker_spend >= limit);
        }
    }
    recheck(core);
    core.triggers().wake.now();
    core.harness().mailbox.wake.now();
    publish_now(core);

    if params.include_hosts {
        unfreeze_linked_hosts(
            core,
            HostUnfreezeParams {
                reset_spend_breaker: params.reset_spend_breaker,
                raise_spend_limit_usd: params.raise_spend_limit_usd,
            },
        )
        .await;
    }

    Ok(view(core))
}

pub(crate) fn set_config(
    core: &Arc<Core>,
    params: SwarmSafetyConfigParams,
) -> Result<SwarmSafetyView, String> {
    if let Some(max_workers) = params.max_workers {
        preferences::set(core, PreferenceChange::SwarmMaxWorkers(max_workers))
            .map_err(|error| error.to_string())?;
    }
    if let Some(warn) = params.spend_warn_usd {
        let next = (warn.is_finite() && warn > 0.0).then_some(warn);
        preferences::set(core, PreferenceChange::SwarmSpendWarnUsd(next))
            .map_err(|error| error.to_string())?;
    }
    if let Some(limit) = params.spend_limit_usd {
        let next = (limit.is_finite() && limit > 0.0).then_some(limit);
        preferences::set(core, PreferenceChange::SwarmSpendLimitUsd(next))
            .map_err(|error| error.to_string())?;
    }
    evaluate_spend_after_config(core);
    recheck(core);
    Ok(view(core))
}

pub(crate) fn preference_changed(core: &Core, change: &PreferenceChange) {
    match change {
        PreferenceChange::SwarmMaxWorkers(_) => recheck(core),
        PreferenceChange::SwarmSpendWarnUsd(_) | PreferenceChange::SwarmSpendLimitUsd(_) => {
            if let Some(core) = core.arc() {
                evaluate_spend_after_config(&core);
            } else {
                publish(core, true);
            }
        }
        _ => {}
    }
}

pub(crate) fn host_freeze_here(core: &Core, params: HostFreezeParams) -> Result<Value, String> {
    let result = freeze_local(core, params.reason, params.detail, params.cancel_queued);
    serde_json::to_value(HostFreezeReply {
        stopped_agents: result.stopped_agents,
        halted_queued_spawns: result.halted_queued_spawns,
    })
    .map_err(|error| error.to_string())
}

pub(crate) async fn host_unfreeze_here(
    core: &Arc<Core>,
    params: HostUnfreezeParams,
) -> Result<Value, String> {
    unfreeze_all(
        core,
        UnfreezeAllParams {
            include_hosts: false,
            reset_spend_breaker: params.reset_spend_breaker,
            raise_spend_limit_usd: params.raise_spend_limit_usd,
        },
    )
    .await?;
    Ok(json!({ "frozen": false }))
}

async fn freeze_linked_hosts(
    core: &Arc<Core>,
    params: HostFreezeParams,
) -> Vec<RemoteFreezeResult> {
    let mut asking = JoinSet::new();
    let mut results = Vec::new();
    for link in core.remote().links() {
        if !core.hosts().reachable(&link.id) {
            results.push(RemoteFreezeResult {
                host_id: link.id,
                host_name: link.name,
                stopped_agents: 0,
                halted_queued_spawns: 0,
                error: Some("Host is currently unreachable".to_owned()),
            });
            continue;
        }
        let (core, host_id, host_name, params) = (
            core.clone(),
            link.id.clone(),
            link.name.clone(),
            params.clone(),
        );
        asking.spawn(async move {
            let reply = hosts::freeze_peer(&core, &host_id, params, REMOTE_FREEZE_WAIT).await;
            match reply {
                Ok(value) => match serde_json::from_value::<HostFreezeReply>(value) {
                    Ok(done) => RemoteFreezeResult {
                        host_id,
                        host_name,
                        stopped_agents: done.stopped_agents,
                        halted_queued_spawns: done.halted_queued_spawns,
                        error: None,
                    },
                    Err(error) => RemoteFreezeResult {
                        host_id,
                        host_name,
                        stopped_agents: 0,
                        halted_queued_spawns: 0,
                        error: Some(error.to_string()),
                    },
                },
                Err(error) => RemoteFreezeResult {
                    host_id,
                    host_name,
                    stopped_agents: 0,
                    halted_queued_spawns: 0,
                    error: Some(error),
                },
            }
        });
    }
    while let Some(joined) = asking.join_next().await {
        if let Ok(entry) = joined {
            results.push(entry);
        }
    }
    results.sort_by(|a, b| a.host_name.cmp(&b.host_name));
    results
}

async fn unfreeze_linked_hosts(core: &Arc<Core>, params: HostUnfreezeParams) {
    let mut asking = JoinSet::new();
    for link in core.remote().links() {
        if !core.hosts().reachable(&link.id) {
            continue;
        }
        let (core, host_id, params) = (core.clone(), link.id.clone(), params.clone());
        asking.spawn(async move {
            let _ = hosts::unfreeze_peer(&core, &host_id, params, REMOTE_FREEZE_WAIT).await;
        });
    }
    while asking.join_next().await.is_some() {}
}

/// Records live cumulative USD cost emitted directly by a chat driver (`update.cost`).
pub(crate) fn record_reported_cost(core: &Arc<Core>, agent_id: &str, total_cost_usd: f64) {
    if !total_cost_usd.is_finite() || total_cost_usd <= 0.0 {
        return;
    }
    let project = agent_project(core, agent_id);
    let delta = {
        let mut state = core.swarm_safety().state.locked();
        state.uses_reported_cost.insert(agent_id.to_owned());
        let prev = state
            .last_reported_cost
            .insert(agent_id.to_owned(), total_cost_usd);
        match prev {
            Some(prev) if total_cost_usd >= prev => total_cost_usd - prev,
            Some(_) => total_cost_usd,
            None => total_cost_usd,
        }
    };
    if delta > 0.0 {
        record_spend_delta(core, agent_id, &project, delta);
    }
}

/// Records token-priced USD spend estimated by `activity_log` for drivers that do not emit live
/// `update.cost` events.
pub(crate) fn record_estimated_cost(
    core: &Arc<Core>,
    agent_id: &str,
    project: &str,
    delta_usd: f64,
) {
    if !delta_usd.is_finite() || delta_usd <= 0.0 {
        return;
    }
    {
        let state = core.swarm_safety().state.locked();
        if state.uses_reported_cost.contains(agent_id) {
            return;
        }
    }
    let project = if project.is_empty() {
        agent_project(core, agent_id)
    } else {
        project.to_owned()
    };
    record_spend_delta(core, agent_id, &project, delta_usd);
}

fn record_spend_delta(core: &Arc<Core>, agent_id: &str, project: &str, delta_usd: f64) {
    let now = epoch_ms();
    let prefs = core.preferences().get();
    let mut trigger_freeze: Option<(f64, f64)> = None;
    let mut topic_changed = false;

    {
        let mut state = core.swarm_safety().state.locked();
        prune_spend_locked(&mut state, now);
        if state.spend_events.len() >= MAX_SPEND_EVENTS {
            state.spend_events.pop_front();
        }
        state.spend_events.push_back(SpendEvent {
            at_ms: now,
            project: project.to_owned(),
            agent_id: agent_id.to_owned(),
            usd: delta_usd,
        });
        state.session_spend_usd += delta_usd;
        *state
            .project_session_spend
            .entry(project.to_owned())
            .or_default() += delta_usd;

        let breaker_spend = (state.session_spend_usd - state.breaker_baseline_usd).max(0.0);
        if let Some(warn) = prefs.swarm_spend_warn_usd {
            if breaker_spend >= warn && !state.soft_warn_tripped {
                state.soft_warn_tripped = true;
                topic_changed = true;
            }
        }
        if let Some(limit) = prefs.swarm_spend_limit_usd {
            if breaker_spend >= limit && !state.hard_limit_tripped {
                state.hard_limit_tripped = true;
                topic_changed = true;
                trigger_freeze = Some((breaker_spend, limit));
            }
        }
        if delta_usd >= 0.005 {
            topic_changed = true;
        }
    }

    if let Some((spent, limit)) = trigger_freeze {
        let detail = format!("Session spend ${spent:.2} reached hard ceiling ${limit:.2}");
        freeze_local(core, FreezeReason::SpendLimit, Some(detail.clone()), true);
        let core = core.clone();
        tokio::spawn(async move {
            let _ = freeze_linked_hosts(
                &core,
                HostFreezeParams {
                    reason: FreezeReason::SpendLimit,
                    detail: Some(detail),
                    cancel_queued: true,
                },
            )
            .await;
        });
        return;
    }

    if topic_changed {
        publish(core, true);
    }
}

fn evaluate_spend_after_config(core: &Arc<Core>) {
    let prefs = core.preferences().get();
    let trigger_freeze = {
        let mut state = core.swarm_safety().state.locked();
        let breaker_spend = (state.session_spend_usd - state.breaker_baseline_usd).max(0.0);
        state.soft_warn_tripped = prefs
            .swarm_spend_warn_usd
            .is_some_and(|warn| breaker_spend >= warn);
        let over_limit = prefs
            .swarm_spend_limit_usd
            .filter(|limit| breaker_spend >= *limit);
        match over_limit {
            Some(limit) if !state.hard_limit_tripped => {
                state.hard_limit_tripped = true;
                Some((breaker_spend, limit))
            }
            Some(_) => None,
            None => {
                state.hard_limit_tripped = false;
                None
            }
        }
    };
    if let Some((spent, limit)) = trigger_freeze {
        let detail = format!("Session spend ${spent:.2} reached hard ceiling ${limit:.2}");
        freeze_local(core, FreezeReason::SpendLimit, Some(detail.clone()), true);
        let core = core.clone();
        tokio::spawn(async move {
            let _ = freeze_linked_hosts(
                &core,
                HostFreezeParams {
                    reason: FreezeReason::SpendLimit,
                    detail: Some(detail),
                    cancel_queued: true,
                },
            )
            .await;
        });
    } else {
        publish(core, true);
    }
}

fn prune_spend_locked(state: &mut State, now: u64) {
    let cutoff = now.saturating_sub(ROLLING_WINDOW_MS);
    while state
        .spend_events
        .front()
        .is_some_and(|event| event.at_ms < cutoff)
    {
        state.spend_events.pop_front();
    }
}

fn spend_view_locked(core: &Core, state: &mut State, now: u64) -> SwarmSpendView {
    prune_spend_locked(state, now);
    let prefs = core.preferences().get();

    let mut window_spend_usd = 0.0;
    let mut earliest_ms: Option<u64> = None;
    let mut spend_agents: HashSet<&str> = HashSet::new();
    let mut project_window: HashMap<&str, f64> = HashMap::new();

    for event in &state.spend_events {
        window_spend_usd += event.usd;
        earliest_ms = Some(earliest_ms.map_or(event.at_ms, |first| first.min(event.at_ms)));
        spend_agents.insert(event.agent_id.as_str());
        *project_window.entry(event.project.as_str()).or_default() += event.usd;
    }

    let elapsed_ms = earliest_ms
        .map(|first| {
            now.saturating_sub(first)
                .clamp(MIN_BURN_ELAPSED_MS, ROLLING_WINDOW_MS)
        })
        .unwrap_or(ROLLING_WINDOW_MS);
    let hours = elapsed_ms as f64 / 3_600_000.0;
    let burn_rate_usd_per_hour = if window_spend_usd > 0.0 && hours > 0.0 {
        round2(window_spend_usd / hours)
    } else {
        0.0
    };

    let mut project_active: HashMap<String, u32> = HashMap::new();
    for chat in core.chats().all() {
        let info = chat.info();
        let active = info.running
            || matches!(info.state, ChatState::Starting)
            || matches!(chat.state_now(), AgentState::Working | AgentState::Blocked);
        if active && !super::chief::is_chief(core, chat.agent_id()) {
            *project_active
                .entry(agent_project(core, chat.agent_id()))
                .or_default() += 1;
        }
    }

    let mut all_projects: HashSet<String> = state.project_session_spend.keys().cloned().collect();
    all_projects.extend(project_active.keys().cloned());
    let mut projects: Vec<ProjectBurnView> = all_projects
        .into_iter()
        .map(|project| {
            let session_spend = state
                .project_session_spend
                .get(&project)
                .copied()
                .unwrap_or(0.0);
            let win = project_window.get(project.as_str()).copied().unwrap_or(0.0);
            let rate = if win > 0.0 && hours > 0.0 {
                round2(win / hours)
            } else {
                0.0
            };
            let active_workers = project_active.get(&project).copied().unwrap_or(0);
            ProjectBurnView {
                project,
                session_spend_usd: round4(session_spend),
                burn_rate_usd_per_hour: rate,
                active_workers,
            }
        })
        .collect();
    projects.sort_by(|a, b| {
        b.burn_rate_usd_per_hour
            .total_cmp(&a.burn_rate_usd_per_hour)
            .then_with(|| b.session_spend_usd.total_cmp(&a.session_spend_usd))
            .then_with(|| a.project.cmp(&b.project))
    });

    let breaker_spend = (state.session_spend_usd - state.breaker_baseline_usd).max(0.0);

    SwarmSpendView {
        burn_rate_usd_per_hour,
        rolling_window_secs: ROLLING_WINDOW_SECS,
        window_spend_usd: round4(window_spend_usd),
        session_spend_usd: round4(state.session_spend_usd),
        breaker_spend_usd: round4(breaker_spend),
        active_spend_workers: spend_agents.len() as u32,
        soft_warn_usd: prefs.swarm_spend_warn_usd,
        hard_limit_usd: prefs.swarm_spend_limit_usd,
        soft_warn_tripped: state.soft_warn_tripped,
        hard_limit_tripped: state.hard_limit_tripped,
        projects,
    }
}

pub(crate) fn view(core: &Core) -> SwarmSafetyView {
    let now = epoch_ms();
    let mut state = core.swarm_safety().state.locked();
    let eval = evaluate(core, &state);
    let queued_spawns = state
        .queued
        .iter()
        .map(|entry| QueuedSpawnView {
            id: entry.id.clone(),
            lead_id: entry.lead_id.clone(),
            lead_name: entry.lead_name.clone(),
            project: entry.project.clone(),
            title: entry.title.clone(),
            cli: entry.cli.clone(),
            enqueued_at: entry.enqueued_at,
            reason: entry.reason.clone(),
        })
        .collect();
    let spend = spend_view_locked(core, &mut state, now);
    SwarmSafetyView {
        governor: SpawnGovernorView {
            active_workers: eval.active_workers,
            active_agents: eval.active_agents,
            configured_cap: eval.configured_cap,
            auto_cap: eval.auto_cap,
            effective_cap: eval.effective_cap,
            throttled: eval.throttled,
            throttle_reason: eval.throttle_reason,
            memory_pressure: eval.memory_pressure,
            memory_used_bytes: eval.memory_used_bytes,
            memory_total_bytes: eval.memory_total_bytes,
            memory_free_bytes: eval.memory_free_bytes,
            queued_spawns,
        },
        freeze: SwarmFreezeView {
            frozen: state.frozen,
            frozen_at: state.frozen_at,
            reason: state.freeze_reason,
            detail: state.freeze_detail.clone(),
            frozen_agents: state.frozen_agents,
            halted_queued: state.halted_queued,
            projects: state.frozen_projects.clone(),
        },
        spend,
    }
}

pub(crate) fn summary(core: &Core) -> SwarmSafetySummary {
    let full = view(core);
    let summary = SwarmSafetySummary {
        frozen: full.freeze.frozen,
        freeze_reason: full.freeze.reason,
        active_workers: full.governor.active_workers,
        effective_cap: full.governor.effective_cap,
        queued_spawns: full.governor.queued_spawns.len() as u32,
        throttled: full.governor.throttled,
        memory_pressure: full.governor.memory_pressure,
        burn_rate_usd_per_hour: full.spend.burn_rate_usd_per_hour,
        session_spend_usd: full.spend.session_spend_usd,
        soft_warn_tripped: full.spend.soft_warn_tripped,
        hard_limit_tripped: full.spend.hard_limit_tripped,
    };
    core.swarm_safety().state.locked().last_summary_sig = Some(SummarySig::of(&summary));
    summary
}

pub(crate) fn forget_agent(core: &Core, agent_id: &str) {
    {
        let mut state = core.swarm_safety().state.locked();
        state.last_reported_cost.remove(agent_id);
        state.uses_reported_cost.remove(agent_id);
    }
    recheck(core);
}

fn publish(core: &Core, emit_topic: bool) {
    let current = {
        let now = epoch_ms();
        let mut state = core.swarm_safety().state.locked();
        let eval = evaluate(core, &state);
        let spend = spend_view_locked(core, &mut state, now);
        let summary = SwarmSafetySummary {
            frozen: state.frozen,
            freeze_reason: state.freeze_reason,
            active_workers: eval.active_workers,
            effective_cap: eval.effective_cap,
            queued_spawns: state.queued.len() as u32,
            throttled: eval.throttled,
            memory_pressure: eval.memory_pressure,
            burn_rate_usd_per_hour: spend.burn_rate_usd_per_hour,
            session_spend_usd: spend.session_spend_usd,
            soft_warn_tripped: spend.soft_warn_tripped,
            hard_limit_tripped: spend.hard_limit_tripped,
        };
        let sig = SummarySig::of(&summary);
        let changed = state.last_summary_sig.as_ref() != Some(&sig);
        if changed {
            state.last_summary_sig = Some(sig);
        }
        changed
    };
    if emit_topic || current {
        core.changed(What::Read(Topic::SwarmSafety));
    }
    if current {
        core.changed(What::View);
    }
}

fn publish_now(core: &Core) {
    let _ = summary(core);
    core.changed(What::Read(Topic::SwarmSafety));
    core.changed(What::ViewNow);
}

fn agent_project(core: &Core, agent_id: &str) -> String {
    if let Some(named) = core.names().get(agent_id) {
        if !named.project.is_empty() {
            return named.project;
        }
    }
    if let Some(agent) = core.workspaces().agent(agent_id) {
        if !agent.project.is_empty() {
            return agent.project;
        }
    }
    "unknown".to_owned()
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}
