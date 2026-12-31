//! Swarm safety core: RAM & concurrency spawn governor, global emergency freeze/resume across
//! all open projects and linked hosts, and live rolling $/hr burn-rate + spend circuit breaker.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_calls::messages::MessageKind;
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
    AgentBurnView, FreezeReason, FrozenProjectCount, MemoryPressureLevel, ProjectBurnView,
    QueuedSpawnView, SpawnGovernorView, SwarmAgentState, SwarmAgentView, SwarmClashEdge,
    SwarmClashKind, SwarmFreezeView, SwarmHostView, SwarmMessageEdge, SwarmMessageKind,
    SwarmProjectSyncView, SwarmSafetySummary, SwarmSafetyView, SwarmSpendView, SwarmWorktreeView,
};
use sikemux_view::worktree::{SyncAllWorktreesResult, WorkerSyncOutcome, WorkerSyncStatus};
use sikemux_wire::protocol::{AgentState, AgentStatus, ChatState};
use tokio::sync::oneshot;
use tokio::task::JoinSet;

use crate::server::changed::{ChangedCore, What};
use crate::server::chat_state::ChatParts;
use crate::server::device_view::DeviceViewCore;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::serving::ServeCore;
use crate::server::workspace_state::WorkspaceParts;

use super::agent;
use super::agent_now::AgentNowCore;
use super::chat;
use super::host;
use super::hosts;
use super::part::Part;
use super::preferences;
use super::roster;
use super::session;
use super::Core;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;
const ROLLING_WINDOW_MS: u64 = 15 * 60 * 1000;
const ROLLING_WINDOW_SECS: u64 = ROLLING_WINDOW_MS / 1000;
/// Damping floor so a tiny burst over 1-2 seconds doesn't spike $/hr to absurd values.
const MIN_BURN_ELAPSED_MS: u64 = 60 * 1000;
/// Quantize summary burn-rate evaluation so DeviceView byte deduplication isn't busted every tick.
const SUMMARY_BURN_BUCKET_MS: u64 = 15 * 1000;
const MAX_SPEND_EVENTS: usize = 4096;
const MAX_QUEUED_SPAWNS: usize = 64;
const MAX_RECENT_MESSAGES: usize = 32;
const MAX_MESSAGE_SUMMARY_CHARS: usize = 96;
const MAX_CLASH_PATHS: usize = 8;
const CLASH_WINDOW_MS: u64 = 30 * 60 * 1000;
const REMOTE_FREEZE_WAIT: Duration = Duration::from_secs(6);
/// Shorter than the 70s tools reply timeout so a throttled spawn answers cleanly before the
/// caller times out and retries into a duplicate.
const SPAWN_QUEUE_WAIT: Duration = Duration::from_secs(30);
const ESCAPE: &[u8] = b"\x1b";
pub(crate) const DEFAULT_A2A_THREAD_SPEND_CAP_USD: f64 = 1.00;
pub(crate) const DEFAULT_A2A_HOURLY_SPEND_CAP_USD: f64 = 5.00;
const A2A_HOURLY_WINDOW_MS: u64 = 60 * 60 * 1000;
const A2A_BUCKET_MS: u64 = 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct A2ASpendCapError {
    pub(crate) reason: String,
    pub(crate) transient_hourly: bool,
}

#[derive(Default)]
pub(crate) struct SwarmSafety {
    state: Mutex<State>,
    next_ticket: AtomicU64,
}

impl Part for SwarmSafety {}

#[derive(Default)]
struct State {
    admitted_opening: u32,
    read_only_opening: u32,
    read_only_agents: HashSet<String>,
    starting_agents: HashSet<String>,
    starting_tickets: HashMap<String, Option<String>>,
    queued: VecDeque<QueuedSpawnEntry>,
    #[cfg(test)]
    spawn_wait_override: Option<Duration>,
    frozen: bool,
    frozen_at: Option<u64>,
    freeze_reason: Option<FreezeReason>,
    freeze_detail: Option<String>,
    freeze_origin: Option<FreezeOrigin>,
    frozen_agents: u32,
    halted_queued: u32,
    frozen_projects: Vec<FrozenProjectCount>,
    spend_events: VecDeque<SpendEvent>,
    last_reported_cost: HashMap<String, f64>,
    uses_reported_cost: HashSet<String>,
    session_spend_usd: f64,
    breaker_baseline_usd: f64,
    project_session_spend: HashMap<String, f64>,
    agent_session_spend: HashMap<String, f64>,
    agent_work: HashMap<String, (String, u64)>,
    work_spend_usd: HashMap<(String, u64), f64>,
    work_budget_max_usd: HashMap<(String, u64), f64>,
    work_budget_tripped: HashSet<(String, u64)>,
    a2a_agent_thread: HashMap<String, String>,
    a2a_thread_spend_usd: HashMap<String, f64>,
    /// Minute-bucketed rolling hourly A2A USD spend (`(epoch_minute, usd)`) — at most 61 buckets.
    a2a_hourly_buckets: VecDeque<(u64, f64)>,
    a2a_thread_cap_usd: Option<f64>,
    a2a_hourly_cap_usd: Option<f64>,
    soft_warn_tripped: bool,
    hard_limit_tripped: bool,
    last_summary_sig: Option<SummarySig>,
    recent_messages: VecDeque<SwarmMessageEdge>,
    last_sync_by_project: HashMap<String, SwarmProjectSyncView>,
}

#[derive(Clone, Debug, PartialEq)]
struct FreezeOrigin {
    host_id: String,
    host_name: String,
    spend_usd: Option<f64>,
    spend_limit_usd: Option<f64>,
}

#[derive(Clone, PartialEq, Eq)]
struct SummarySig {
    frozen: bool,
    freeze_reason: Option<FreezeReason>,
    freeze_origin_host_id: Option<String>,
    freeze_spend_cents: Option<u64>,
    freeze_spend_limit_cents: Option<u64>,
    active_workers: u32,
    effective_cap: u32,
    queued_spawns: u32,
    throttled: bool,
    memory_pressure: MemoryPressureLevel,
    burn_cents_per_hour: u64,
    session_cents: u64,
    breaker_cents: u64,
    soft_warn_tripped: bool,
    hard_limit_tripped: bool,
}

impl SummarySig {
    fn of(summary: &SwarmSafetySummary) -> Self {
        let cents = |usd: f64| (usd.max(0.0) * 100.0).round() as u64;
        Self {
            frozen: summary.frozen,
            freeze_reason: summary.freeze_reason,
            freeze_origin_host_id: summary.freeze_origin_host_id.clone(),
            freeze_spend_cents: summary.freeze_spend_usd.map(cents),
            freeze_spend_limit_cents: summary.freeze_spend_limit_usd.map(cents),
            active_workers: summary.active_workers,
            effective_cap: summary.effective_cap,
            queued_spawns: summary.queued_spawns,
            throttled: summary.throttled,
            memory_pressure: summary.memory_pressure,
            burn_cents_per_hour: cents(summary.burn_rate_usd_per_hour),
            session_cents: cents(summary.session_spend_usd),
            breaker_cents: cents(summary.breaker_spend()),
            soft_warn_tripped: summary.soft_warn_tripped,
            hard_limit_tripped: summary.hard_limit_tripped,
        }
    }
}

struct QueuedSpawnEntry {
    id: String,
    core: Arc<Core>,
    agent_id: Option<String>,
    lead_id: Option<String>,
    lead_name: Option<String>,
    project: String,
    title: String,
    cli: Option<String>,
    read_only: bool,
    enqueued_at: u64,
    reason: String,
    release: oneshot::Sender<QueueOutcome>,
}

pub(crate) struct QueuedSpawnTicket {
    pub(crate) id: String,
    pub(crate) position: usize,
    pub(crate) reason: String,
    rx: oneshot::Receiver<QueueOutcome>,
    guard: QueueTicketGuard,
}

impl QueuedSpawnTicket {
    /// Waits in the spawn queue with no hard 30s timeout until a slot opens or the ticket is
    /// cancelled/frozen.
    pub(crate) async fn wait(mut self) -> Result<SpawnPermitGuard, String> {
        let outcome = self.rx.await;
        self.guard.disarm();
        match outcome {
            Ok(QueueOutcome::Admitted(permit)) => {
                publish(&self.guard.core, true);
                Ok(permit)
            }
            Ok(QueueOutcome::Cancelled(reason)) => Err(reason),
            Err(_) => Err("Queued spawn was cancelled".to_owned()),
        }
    }
}

pub(crate) enum AdmitOrQueue {
    Admitted(SpawnPermitGuard),
    Queued(QueuedSpawnTicket),
}

enum QueueOutcome {
    Admitted(SpawnPermitGuard),
    Cancelled(String),
}

struct SpendEvent {
    at_ms: u64,
    project: String,
    agent_id: String,
    usd: f64,
}

pub(crate) struct SpawnTicketRequest {
    pub(crate) agent_id: Option<String>,
    pub(crate) lead_id: Option<String>,
    pub(crate) lead_name: Option<String>,
    pub(crate) project: String,
    pub(crate) title: String,
    pub(crate) cli: Option<String>,
    pub(crate) read_only: bool,
}

/// Held while an admitted spawn sets up its worktree and starts its chat, so concurrent
/// spawns cannot bypass the worker cap during startup and `sweep_barriers` does not mark a
/// newly admitted worker closed before `chat::begin_worker` registers it.
pub(crate) struct SpawnPermitGuard {
    core: Arc<Core>,
    read_only: bool,
    ticket_id: Option<String>,
    agent_id: Option<String>,
}

impl SpawnPermitGuard {
    fn new(
        core: &Arc<Core>,
        read_only: bool,
        ticket_id: Option<String>,
        agent_id: Option<String>,
    ) -> Self {
        Self {
            core: core.clone(),
            read_only,
            ticket_id,
            agent_id,
        }
    }
}

impl Drop for SpawnPermitGuard {
    fn drop(&mut self) {
        {
            let mut state = self.core.swarm_safety().state.locked();
            state.admitted_opening = state.admitted_opening.saturating_sub(1);
            if self.read_only {
                state.read_only_opening = state.read_only_opening.saturating_sub(1);
            }
            if let Some(ticket_id) = self.ticket_id.as_deref() {
                if let Some(Some(bound_agent)) = state.starting_tickets.remove(ticket_id) {
                    state.starting_agents.remove(&bound_agent);
                }
            }
            if let Some(agent_id) = self.agent_id.as_deref() {
                state.starting_agents.remove(agent_id);
            }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) spend_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) spend_limit_usd: Option<f64>,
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
    active_build_workers: u32,
    active_read_only_workers: u32,
    active_agents: u32,
    configured_cap: u32,
    auto_cap: u32,
    effective_cap: u32,
    read_only_cap: u32,
    combined_cap: u32,
    throttled: bool,
    throttle_reason: Option<String>,
    memory_pressure: MemoryPressureLevel,
    memory_used_bytes: u64,
    memory_total_bytes: u64,
    memory_free_bytes: u64,
}

impl GovernorEval {
    fn lane_has_room(&self, read_only: bool, active_build: u32, active_read_only: u32) -> bool {
        let combined = active_build.saturating_add(active_read_only);
        if self.effective_cap == 0 || self.combined_cap == 0 {
            return false;
        }
        if self.configured_cap > 0 {
            return combined < self.effective_cap;
        }
        if combined >= self.combined_cap {
            return false;
        }
        if read_only {
            self.read_only_cap > 0 && active_read_only < self.read_only_cap
        } else {
            active_build < self.effective_cap
        }
    }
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

/// Whether `chat` is actively executing a turn or starting up to run one, rather than sitting
/// warm/idle, unstarted, waiting on sign-in, or parked waiting on a human permission or ask.
pub(crate) fn is_chat_actively_working(core: &Core, chat: &chat::Chat) -> bool {
    if chat.unstarted() || chat.needs_sign_in.locked().is_some() {
        return false;
    }
    if core.needs_person(chat.agent_id()) {
        return false;
    }
    match chat.state_now() {
        AgentState::Working => true,
        AgentState::Blocked | AgentState::Stopped => false,
        AgentState::Idle | AgentState::Unknown => chat.is_starting(),
    }
}

fn active_chat_counts(core: &Core, read_only_agents: &HashSet<String>) -> (u32, u32, u32) {
    let mut active_build_workers = 0u32;
    let mut active_read_only_workers = 0u32;
    let mut active_agents = 0u32;
    for chat in core.chats().all() {
        if !is_chat_actively_working(core, &chat) {
            continue;
        }
        active_agents += 1;
        if !super::chief::is_chief(core, chat.agent_id()) {
            if read_only_agents.contains(chat.agent_id()) {
                active_read_only_workers += 1;
            } else {
                active_build_workers += 1;
            }
        }
    }
    (
        active_build_workers,
        active_read_only_workers,
        active_agents,
    )
}

#[derive(Clone, Copy, Debug)]
struct CapInputs {
    frozen: bool,
    active_workers: u32,
    running_workers: u32,
    base_cap: u32,
    memory_pressure: MemoryPressureLevel,
    memory_total_bytes: u64,
    memory_free_bytes: u64,
}

fn effective_cap_for(
    inputs: CapInputs,
    frozen_reason: impl FnOnce() -> String,
) -> (u32, Option<String>) {
    let headroom = min_free_headroom_bytes(inputs.memory_total_bytes);
    let low_headroom = inputs.memory_total_bytes > 0 && inputs.memory_free_bytes < headroom;

    if inputs.frozen {
        (0, Some(frozen_reason()))
    } else if inputs.memory_pressure == MemoryPressureLevel::Critical {
        (0, Some("Memory pressure is critical".to_owned()))
    } else if low_headroom {
        let cap = inputs.running_workers.min(1);
        (
            cap,
            Some(format!(
                "Low free RAM ({:.1} GiB free)",
                inputs.memory_free_bytes as f64 / GIB as f64
            )),
        )
    } else {
        // Elevated macOS cache pressure (Warn) does not halve base_cap or hard-block spawns;
        // genuine OOM danger is guarded by Critical pressure and low_headroom above.
        let reason = (inputs.active_workers >= inputs.base_cap).then(|| {
            format!(
                "Worker cap reached ({}/{})",
                inputs.active_workers, inputs.base_cap
            )
        });
        (inputs.base_cap, reason)
    }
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
    let (running_build_workers, running_read_only_workers, active_agents) =
        active_chat_counts(core, &state.read_only_agents);
    let running_workers = running_build_workers.saturating_add(running_read_only_workers);
    let build_opening = state
        .admitted_opening
        .saturating_sub(state.read_only_opening);
    let active_build_workers = running_build_workers.saturating_add(build_opening);
    let active_read_only_workers =
        running_read_only_workers.saturating_add(state.read_only_opening);
    let active_workers = running_workers.saturating_add(state.admitted_opening);

    let lane_active = if configured_cap > 0 {
        active_workers
    } else {
        active_build_workers
    };
    let (effective_cap, mut throttle_reason) = effective_cap_for(
        CapInputs {
            frozen: state.frozen,
            active_workers: lane_active,
            running_workers,
            base_cap,
            memory_pressure,
            memory_total_bytes,
            memory_free_bytes,
        },
        || frozen_short_reason(state),
    );
    let headroom = min_free_headroom_bytes(memory_total_bytes);
    let low_headroom = memory_total_bytes > 0 && memory_free_bytes < headroom;
    let (read_only_cap, combined_cap) =
        if state.frozen || memory_pressure == MemoryPressureLevel::Critical || low_headroom {
            (0, 0)
        } else if configured_cap > 0 {
            (effective_cap, effective_cap)
        } else if memory_pressure == MemoryPressureLevel::Warn {
            (effective_cap.min((auto_cap / 2).max(1)), effective_cap)
        } else {
            // Keep read-only research unstarved alongside full builds while preventing 2*auto_cap
            // combined runaway in auto-RAM mode.
            (auto_cap, auto_cap.saturating_add((auto_cap / 2).max(1)))
        };

    let read_only_full = read_only_cap > 0 && active_read_only_workers >= read_only_cap;
    let combined_full = configured_cap == 0 && combined_cap > 0 && active_workers >= combined_cap;
    let throttled = state.frozen
        || effective_cap == 0
        || lane_active >= effective_cap
        || read_only_full
        || combined_full
        || !state.queued.is_empty();
    if throttled && throttle_reason.is_none() {
        if !state.queued.is_empty() {
            throttle_reason = Some(format!(
                "{} spawn(s) waiting for capacity",
                state.queued.len()
            ));
        } else if read_only_full {
            throttle_reason = Some(format!(
                "Read-only worker lane is at capacity ({active_read_only_workers}/{read_only_cap})"
            ));
        } else if combined_full {
            throttle_reason = Some(format!(
                "Combined worker capacity reached ({active_workers}/{combined_cap})"
            ));
        }
    }

    GovernorEval {
        active_workers,
        active_build_workers,
        active_read_only_workers,
        active_agents,
        configured_cap,
        auto_cap,
        effective_cap,
        read_only_cap,
        combined_cap,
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

    #[cfg(test)]
    pub(crate) fn set_spawn_queue_wait_for_test(&self, wait: Duration) {
        self.state.locked().spawn_wait_override = Some(wait);
    }

    pub(crate) fn is_a2a_blocked(&self) -> bool {
        let state = self.state.locked();
        state.frozen || state.hard_limit_tripped
    }
}

pub(crate) fn is_frozen(core: &Core) -> bool {
    core.swarm_safety().is_frozen()
}

pub(crate) fn is_a2a_blocked(core: &Core) -> bool {
    core.swarm_safety().is_a2a_blocked()
}

fn prune_a2a_hourly_locked(state: &mut State, now: u64) {
    let cutoff_min = now.saturating_sub(A2A_HOURLY_WINDOW_MS) / A2A_BUCKET_MS;
    while state
        .a2a_hourly_buckets
        .front()
        .is_some_and(|&(minute, _)| minute < cutoff_min)
    {
        state.a2a_hourly_buckets.pop_front();
    }
}

fn record_a2a_hourly_bucket_locked(state: &mut State, now: u64, delta_usd: f64) -> f64 {
    prune_a2a_hourly_locked(state, now);
    let minute = now / A2A_BUCKET_MS;
    if let Some(last) = state.a2a_hourly_buckets.back_mut() {
        if last.0 == minute {
            last.1 += delta_usd;
        } else if let Some(existing) = state
            .a2a_hourly_buckets
            .iter_mut()
            .find(|(m, _)| *m == minute)
        {
            existing.1 += delta_usd;
        } else {
            state.a2a_hourly_buckets.push_back((minute, delta_usd));
        }
    } else {
        state.a2a_hourly_buckets.push_back((minute, delta_usd));
    }
    state.a2a_hourly_buckets.iter().map(|(_, usd)| *usd).sum()
}

fn effective_a2a_caps(state: &State) -> (f64, f64) {
    (
        state
            .a2a_thread_cap_usd
            .unwrap_or(DEFAULT_A2A_THREAD_SPEND_CAP_USD),
        state
            .a2a_hourly_cap_usd
            .unwrap_or(DEFAULT_A2A_HOURLY_SPEND_CAP_USD),
    )
}

/// Binds an isolated A2A coordination session agent id to its `thread_id` so every USD spend
/// delta is metered against both per-thread and rolling hourly A2A caps.
pub(crate) fn bind_a2a_thread(core: &Core, agent_id: &str, thread_id: &str) {
    if agent_id.is_empty() || thread_id.is_empty() {
        return;
    }
    core.swarm_safety()
        .state
        .locked()
        .a2a_agent_thread
        .insert(agent_id.to_owned(), thread_id.to_owned());
}

pub(crate) fn a2a_thread_of_agent(core: &Core, agent_id: &str) -> Option<String> {
    core.swarm_safety()
        .state
        .locked()
        .a2a_agent_thread
        .get(agent_id)
        .cloned()
}

/// Checks whether admitting another external A2A turn on `thread_id` would exceed either the
/// per-thread spend cap or the rolling hourly A2A spend cap.
pub(crate) fn check_a2a_spend_cap(core: &Core, thread_id: &str) -> Result<(), A2ASpendCapError> {
    let now = epoch_ms();
    let mut state = core.swarm_safety().state.locked();
    prune_a2a_hourly_locked(&mut state, now);
    let (thread_cap, hourly_cap) = effective_a2a_caps(&state);
    let thread_spend = state
        .a2a_thread_spend_usd
        .get(thread_id)
        .copied()
        .unwrap_or(0.0);
    if thread_cap > 0.0 && thread_spend + 1e-9 >= thread_cap {
        return Err(A2ASpendCapError {
            reason: format!("A2A thread spend cap reached (${thread_spend:.2} / ${thread_cap:.2})"),
            transient_hourly: false,
        });
    }
    let hourly_spend: f64 = state.a2a_hourly_buckets.iter().map(|(_, usd)| *usd).sum();
    if hourly_cap > 0.0 && hourly_spend + 1e-9 >= hourly_cap {
        return Err(A2ASpendCapError {
            reason: format!("A2A hourly spend cap reached (${hourly_spend:.2} / ${hourly_cap:.2})"),
            transient_hourly: true,
        });
    }
    Ok(())
}

/// Returns `(thread_spend_usd, rolling_hourly_a2a_spend_usd)` for `thread_id`.
pub(crate) fn a2a_spend_snapshot(core: &Core, thread_id: &str) -> (f64, f64) {
    let now = epoch_ms();
    let mut state = core.swarm_safety().state.locked();
    prune_a2a_hourly_locked(&mut state, now);
    let thread_spend = state
        .a2a_thread_spend_usd
        .get(thread_id)
        .copied()
        .unwrap_or(0.0);
    let hourly_spend: f64 = state.a2a_hourly_buckets.iter().map(|(_, usd)| *usd).sum();
    (thread_spend, hourly_spend)
}

#[cfg(test)]
pub(crate) fn set_a2a_spend_caps_for_test(
    core: &Core,
    thread_cap_usd: Option<f64>,
    hourly_cap_usd: Option<f64>,
) {
    let mut state = core.swarm_safety().state.locked();
    state.a2a_thread_cap_usd = thread_cap_usd;
    state.a2a_hourly_cap_usd = hourly_cap_usd;
}

#[cfg(test)]
pub(crate) fn set_a2a_block_for_test(core: &Core, frozen: bool, hard_limit_tripped: bool) {
    let mut state = core.swarm_safety().state.locked();
    state.frozen = frozen;
    state.hard_limit_tripped = hard_limit_tripped;
}

pub(crate) fn mark_read_only(core: &Core, agent_id: &str) {
    if agent_id.is_empty() {
        return;
    }
    let snapshot: Option<Vec<String>> = {
        let mut state = core.swarm_safety().state.locked();
        state.read_only_agents.insert(agent_id.to_owned());
        // Snapshot outside `swarm_safety.state` before checking chats/workspaces so we never
        // nest `swarm_safety` -> `workspaces` locks.
        (state.read_only_agents.len() > 128)
            .then(|| state.read_only_agents.iter().cloned().collect())
    };
    if let Some(ids) = snapshot {
        let stale: Vec<String> = ids
            .into_iter()
            .filter(|id| {
                id != agent_id && core.chats().get(id).is_none() && core.workspaces().closed(id)
            })
            .collect();
        if !stale.is_empty() {
            let mut state = core.swarm_safety().state.locked();
            for id in stale {
                state.read_only_agents.remove(&id);
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn is_read_only(core: &Core, agent_id: &str) -> bool {
    core.swarm_safety()
        .state
        .locked()
        .read_only_agents
        .contains(agent_id)
}

pub(crate) fn is_queued_agent(core: &Core, agent_id: &str) -> bool {
    core.swarm_safety()
        .state
        .locked()
        .queued
        .iter()
        .any(|entry| entry.agent_id.as_deref() == Some(agent_id) && !entry.release.is_closed())
}

pub(crate) fn is_starting_agent(core: &Core, agent_id: &str) -> bool {
    core.swarm_safety()
        .state
        .locked()
        .starting_agents
        .contains(agent_id)
}

pub(crate) fn pending_local_spawns_count(core: &Core) -> u32 {
    let (queued, starting): (u32, Vec<String>) = {
        let state = core.swarm_safety().state.locked();
        let queued = state
            .queued
            .iter()
            .filter(|entry| !entry.release.is_closed())
            .count() as u32;
        let starting = state.starting_agents.iter().cloned().collect();
        (queued, starting)
    };
    let starting_untracked = starting
        .into_iter()
        .filter(|id| {
            core.chats()
                .get(id)
                .is_none_or(|chat| !is_chat_actively_working(core, &chat))
        })
        .count() as u32;
    queued.saturating_add(starting_untracked)
}

pub(crate) fn bind_queued_agent(core: &Core, ticket_id: &str, agent_id: &str) {
    let mut state = core.swarm_safety().state.locked();
    if let Some(entry) = state.queued.iter_mut().find(|entry| entry.id == ticket_id) {
        entry.agent_id = Some(agent_id.to_owned());
    } else if let Some(slot) = state.starting_tickets.get_mut(ticket_id) {
        *slot = Some(agent_id.to_owned());
        state.starting_agents.insert(agent_id.to_owned());
    }
}

pub(crate) fn check_not_frozen(core: &Core) -> Result<(), String> {
    let state = core.swarm_safety().state.locked();
    if state.frozen {
        Err(frozen_error_message(&state))
    } else {
        Ok(())
    }
}

/// Immediately admits `request` when its lane (`read_only` research vs build/write) has capacity,
/// or places it into the FIFO waiting queue and returns a non-blocking ticket so callers never
/// hit a 30s timeout cliff while waiting for a slot to open.
pub(crate) fn admit_or_queue(
    core: &Arc<Core>,
    request: SpawnTicketRequest,
) -> Result<AdmitOrQueue, String> {
    let queued = {
        let mut state = core.swarm_safety().state.locked();
        if state.frozen {
            return Err(frozen_error_message(&state));
        }
        let eval = evaluate(core, &state);
        if eval.lane_has_room(
            request.read_only,
            eval.active_build_workers,
            eval.active_read_only_workers,
        ) {
            let trim_idle = eval.memory_pressure == MemoryPressureLevel::Warn;
            state.admitted_opening = state.admitted_opening.saturating_add(1);
            if request.read_only {
                state.read_only_opening = state.read_only_opening.saturating_add(1);
            }
            if let Some(agent_id) = request.agent_id.as_ref() {
                state.starting_agents.insert(agent_id.clone());
            }
            drop(state);
            if trim_idle {
                super::lifecycle::sleep_oldest_idle(core, 1);
            }
            publish(core, false);
            return Ok(AdmitOrQueue::Admitted(SpawnPermitGuard::new(
                core,
                request.read_only,
                None,
                request.agent_id,
            )));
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
            if request.read_only && eval.configured_cap == 0 {
                format!(
                    "Waiting for read-only worker capacity ({}/{})",
                    eval.active_read_only_workers, eval.read_only_cap
                )
            } else {
                format!(
                    "Waiting for worker capacity ({}/{})",
                    eval.active_workers, eval.effective_cap
                )
            }
        });
        let (tx, rx) = oneshot::channel();
        state.queued.push_back(QueuedSpawnEntry {
            id: id.clone(),
            core: core.clone(),
            agent_id: request.agent_id,
            lead_id: request.lead_id,
            lead_name: request.lead_name,
            project: request.project,
            title: request.title,
            cli: request.cli,
            read_only: request.read_only,
            enqueued_at: epoch_ms(),
            reason: reason.clone(),
            release: tx,
        });
        let position = state.queued.len();
        QueuedSpawnTicket {
            id: id.clone(),
            position,
            reason,
            rx,
            guard: QueueTicketGuard::new(core, id),
        }
    };
    publish(core, true);
    Ok(AdmitOrQueue::Queued(queued))
}

/// Checks swarm freeze latch, host RAM pressure, and active worker cap before spawning a worker.
/// Synchronous callers (terminal spawns, wakes, incoming remote starts) wait up to
/// `SPAWN_QUEUE_WAIT`; `agent_spawn` chat spawns use `admit_or_queue` to avoid the 30s cliff.
pub(crate) async fn admit_spawn(
    core: &Arc<Core>,
    request: SpawnTicketRequest,
) -> Result<SpawnPermitGuard, String> {
    #[cfg(test)]
    let wait = core
        .swarm_safety()
        .state
        .locked()
        .spawn_wait_override
        .unwrap_or(SPAWN_QUEUE_WAIT);
    #[cfg(not(test))]
    let wait = SPAWN_QUEUE_WAIT;
    admit_spawn_within(core, request, wait).await
}

async fn admit_spawn_within(
    core: &Arc<Core>,
    request: SpawnTicketRequest,
    wait: Duration,
) -> Result<SpawnPermitGuard, String> {
    let mut ticket = match admit_or_queue(core, request)? {
        AdmitOrQueue::Admitted(permit) => return Ok(permit),
        AdmitOrQueue::Queued(ticket) => ticket,
    };
    let reason = ticket.reason.clone();
    match tokio::time::timeout(wait, &mut ticket.rx).await {
        Ok(Ok(QueueOutcome::Admitted(permit))) => {
            ticket.guard.disarm();
            publish(core, true);
            Ok(permit)
        }
        Ok(Ok(QueueOutcome::Cancelled(reason))) => {
            ticket.guard.disarm();
            Err(reason)
        }
        Ok(Err(_)) => {
            ticket.guard.disarm();
            Err("Queued spawn was cancelled".to_owned())
        }
        Err(_) => {
            drop(ticket);
            let secs = wait.as_secs().max(1);
            Err(format!(
                "Spawn throttled for {secs}s and cancelled (no agent was started): {reason}. Wait for an active worker to finish, offload to another host, or raise the worker cap."
            ))
        }
    }
}

/// Releases queued spawns when active workers finish, pressure clears, or cap is raised.
pub(crate) fn recheck(core: &Core) {
    let mut released = Vec::new();
    let mut dropped_closed = false;
    let retry_throttled_wakes = core.harness().mailbox.has_throttled_wake_failed();
    let has_capacity = {
        let mut state = core.swarm_safety().state.locked();
        if !state.queued.is_empty() {
            let before = state.queued.len();
            state.queued.retain(|entry| !entry.release.is_closed());
            dropped_closed = state.queued.len() != before;
        }
        if !state.frozen && (!state.queued.is_empty() || retry_throttled_wakes) {
            let eval = evaluate(core, &state);
            let mut active_build = eval.active_build_workers;
            let mut active_ro = eval.active_read_only_workers;
            let mut remaining = VecDeque::with_capacity(state.queued.len());
            while let Some(entry) = state.queued.pop_front() {
                if entry.release.is_closed() {
                    dropped_closed = true;
                    continue;
                }
                if eval.lane_has_room(entry.read_only, active_build, active_ro) {
                    state.admitted_opening = state.admitted_opening.saturating_add(1);
                    if entry.read_only {
                        state.read_only_opening = state.read_only_opening.saturating_add(1);
                        active_ro = active_ro.saturating_add(1);
                    } else {
                        active_build = active_build.saturating_add(1);
                    }
                    if let Some(agent_id) = entry.agent_id.as_ref() {
                        state.starting_agents.insert(agent_id.clone());
                    }
                    state
                        .starting_tickets
                        .insert(entry.id.clone(), entry.agent_id.clone());
                    let permit = SpawnPermitGuard::new(
                        &entry.core,
                        entry.read_only,
                        Some(entry.id),
                        entry.agent_id,
                    );
                    released.push((entry.release, permit));
                } else {
                    remaining.push_back(entry);
                }
            }
            state.queued = remaining;
            retry_throttled_wakes
                && eval.effective_cap > 0
                && (eval.lane_has_room(false, active_build, active_ro)
                    || eval.lane_has_room(true, active_build, active_ro))
        } else {
            false
        }
    };
    let released_any = !released.is_empty();
    for (tx, permit) in released {
        let _ = tx.send(QueueOutcome::Admitted(permit));
    }
    if has_capacity {
        super::messages::capacity_available(core);
    }
    publish(core, released_any || dropped_closed);
}

pub(crate) fn force_queued_spawn(
    core: &Core,
    params: QueuedSpawnParams,
) -> Result<SwarmSafetyView, String> {
    let (tx, permit) = {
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
        if entry.release.is_closed() {
            drop(state);
            publish(core, true);
            return Err("That queued spawn is no longer waiting".to_owned());
        }
        state.admitted_opening = state.admitted_opening.saturating_add(1);
        if entry.read_only {
            state.read_only_opening = state.read_only_opening.saturating_add(1);
        }
        if let Some(agent_id) = entry.agent_id.as_ref() {
            state.starting_agents.insert(agent_id.clone());
        }
        state
            .starting_tickets
            .insert(entry.id.clone(), entry.agent_id.clone());
        let permit =
            SpawnPermitGuard::new(&entry.core, entry.read_only, Some(entry.id), entry.agent_id);
        (entry.release, permit)
    };
    if tx.send(QueueOutcome::Admitted(permit)).is_err() {
        publish(core, true);
        return Err("That queued spawn is no longer waiting".to_owned());
    }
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
    freeze_local_with_origin(core, reason, detail, cancel_queued, None)
}

fn freeze_local_with_origin(
    core: &Core,
    reason: FreezeReason,
    detail: Option<String>,
    cancel_queued: bool,
    origin: Option<FreezeOrigin>,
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
        state.freeze_origin = origin;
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
                spend_usd: None,
                spend_limit_usd: None,
            },
        )
        .await;
    }
    result
}

fn spend_limit_refusal(breaker_spend: f64, limit: f64) -> String {
    format!(
        "Cannot unfreeze while spend (${breaker_spend:.2}) is at or above the hard limit (${limit:.2}). Raise the limit above ${breaker_spend:.2} (--raise-limit) or reset the spend counter (--reset-spend)."
    )
}

pub(crate) async fn unfreeze_all(
    core: &Arc<Core>,
    params: UnfreezeAllParams,
) -> Result<SwarmSafetyView, String> {
    if let Some(limit) = params.raise_spend_limit_usd {
        if !limit.is_finite() {
            return Err("Spend limit must be a finite USD amount".to_owned());
        }
    }

    let current_prefs = core.preferences().get();
    let (remote_spend_origin, local_breaker_spend) = {
        let state = core.swarm_safety().state.locked();
        let breaker_spend = (state.session_spend_usd - state.breaker_baseline_usd).max(0.0);
        let local_hard_tripped = current_prefs
            .swarm_spend_limit_usd
            .is_some_and(|limit| breaker_spend >= limit)
            || state.hard_limit_tripped;
        let remote_origin = (params.include_hosts
            && state.frozen
            && state.freeze_reason == Some(FreezeReason::SpendLimit)
            && !local_hard_tripped)
            .then(|| state.freeze_origin.clone())
            .flatten();
        (remote_origin, breaker_spend)
    };

    // When frozen solely by a remote linked host's spend ceiling, route any limit raise to that
    // origin host instead of overwriting this host's own limit preference, and verify the origin
    // accepts the unfreeze before clearing this host's freeze latch.
    let mut handled_peer: Option<String> = None;
    if let Some(origin) = remote_spend_origin {
        let origin_linked = core
            .servers()
            .all_links()
            .iter()
            .any(|link| link.id == origin.host_id);
        if origin_linked && core.hosts().reachable(&origin.host_id) {
            let origin_params = HostUnfreezeParams {
                reset_spend_breaker: params.reset_spend_breaker,
                raise_spend_limit_usd: params.raise_spend_limit_usd,
            };
            hosts::unfreeze_peer(core, &origin.host_id, origin_params, REMOTE_FREEZE_WAIT)
                .await
                .map_err(|error| format!("{}: {error}", origin.host_name))?;
            handled_peer = Some(origin.host_id);
        } else if params.raise_spend_limit_usd.is_some() {
            let why = if origin_linked {
                "is unreachable"
            } else {
                "is no longer linked"
            };
            return Err(format!(
                "{} {why}; could not raise its spend limit (use --local-only to resume only this host)",
                origin.host_name
            ));
        }
    } else {
        let target_limit = match params.raise_spend_limit_usd {
            Some(limit) => (limit > 0.0).then_some(limit),
            None => current_prefs.swarm_spend_limit_usd,
        };
        if !params.reset_spend_breaker {
            if let Some(limit) = target_limit {
                if local_breaker_spend >= limit {
                    return Err(spend_limit_refusal(local_breaker_spend, limit));
                }
            }
        }
        if let Some(limit) = params.raise_spend_limit_usd {
            let next = (limit > 0.0).then_some(limit);
            let prev_baseline = params.reset_spend_breaker.then(|| {
                let mut state = core.swarm_safety().state.locked();
                let prev = state.breaker_baseline_usd;
                state.breaker_baseline_usd = state.session_spend_usd;
                prev
            });
            if let Err(error) = preferences::set(core, PreferenceChange::SwarmSpendLimitUsd(next)) {
                if let Some(prev) = prev_baseline {
                    core.swarm_safety().state.locked().breaker_baseline_usd = prev;
                }
                return Err(error.to_string());
            }
        }
    }

    let prefs = core.preferences().get();
    {
        let mut state = core.swarm_safety().state.locked();
        if params.reset_spend_breaker {
            state.breaker_baseline_usd = state.session_spend_usd;
            state.soft_warn_tripped = false;
            state.hard_limit_tripped = false;
        } else {
            let breaker_spend = (state.session_spend_usd - state.breaker_baseline_usd).max(0.0);
            if let Some(limit) = prefs.swarm_spend_limit_usd {
                if breaker_spend >= limit {
                    state.hard_limit_tripped = true;
                    return Err(spend_limit_refusal(breaker_spend, limit));
                }
            }
            state.soft_warn_tripped = prefs
                .swarm_spend_warn_usd
                .is_some_and(|warn| breaker_spend >= warn);
            state.hard_limit_tripped = false;
        }
        state.frozen = false;
        state.frozen_at = None;
        state.freeze_reason = None;
        state.freeze_detail = None;
        state.freeze_origin = None;
    }
    recheck(core);
    core.triggers().wake.now();
    core.harness().mailbox.wake.now();
    publish_now(core);

    if params.include_hosts {
        let failures = unfreeze_linked_hosts(
            core,
            HostUnfreezeParams {
                reset_spend_breaker: params.reset_spend_breaker,
                raise_spend_limit_usd: None,
            },
            handled_peer.as_deref(),
        )
        .await;
        if !failures.is_empty() {
            let detail = failures
                .into_iter()
                .map(|(host, error)| format!("{host}: {error}"))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(format!(
                "Unfroze this host, but linked host(s) stayed frozen: {detail}"
            ));
        }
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

pub(crate) fn host_freeze_here(
    core: &Core,
    host_id: &str,
    params: HostFreezeParams,
) -> Result<Value, String> {
    let host_name = hosts::name_of(core, host_id);
    let origin = FreezeOrigin {
        host_id: host_id.to_owned(),
        host_name,
        spend_usd: params.spend_usd.filter(|v| v.is_finite() && *v >= 0.0),
        spend_limit_usd: params.spend_limit_usd.filter(|v| v.is_finite() && *v > 0.0),
    };
    let result = freeze_local_with_origin(
        core,
        params.reason,
        params.detail,
        params.cancel_queued,
        Some(origin),
    );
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
    for link in core.servers().all_links() {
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

async fn unfreeze_linked_hosts(
    core: &Arc<Core>,
    params: HostUnfreezeParams,
    skip_host_id: Option<&str>,
) -> Vec<(String, String)> {
    let mut asking = JoinSet::new();
    for link in core.servers().all_links() {
        if skip_host_id == Some(link.id.as_str()) {
            continue;
        }
        if !core.hosts().reachable(&link.id) {
            continue;
        }
        let (core, host_id, host_name, params) = (
            core.clone(),
            link.id.clone(),
            link.name.clone(),
            params.clone(),
        );
        asking.spawn(async move {
            hosts::unfreeze_peer(&core, &host_id, params, REMOTE_FREEZE_WAIT)
                .await
                .err()
                .map(|error| (host_name, error))
        });
    }
    let mut failures = Vec::new();
    while let Some(joined) = asking.join_next().await {
        if let Ok(Some(failure)) = joined {
            failures.push(failure);
        }
    }
    failures.sort_by(|a, b| a.0.cmp(&b.0));
    failures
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
    let mut stop_a2a_agents: Vec<String> = Vec::new();
    let mut is_a2a_session = false;
    let mut topic_changed = false;

    {
        let mut state = core.swarm_safety().state.locked();
        if let Some(thread_id) = state
            .a2a_agent_thread
            .get(agent_id)
            .cloned()
            .or_else(|| agent_id.starts_with("a2a-").then(|| agent_id.to_owned()))
        {
            // Keep isolated A2A spend completely separate from the owner's local swarm session
            // spend and global freeze breaker so external A2A chatter can never freeze local work.
            is_a2a_session = true;
            let thread_spend = {
                let entry = state
                    .a2a_thread_spend_usd
                    .entry(thread_id.clone())
                    .or_default();
                *entry += delta_usd;
                *entry
            };
            let hourly_spend = record_a2a_hourly_bucket_locked(&mut state, now, delta_usd);
            let (thread_cap, hourly_cap) = effective_a2a_caps(&state);
            if hourly_cap > 0.0 && hourly_spend + 1e-9 >= hourly_cap {
                stop_a2a_agents.extend(state.a2a_agent_thread.keys().cloned());
                if !stop_a2a_agents.iter().any(|id| id == agent_id) {
                    stop_a2a_agents.push(agent_id.to_owned());
                }
            } else if thread_cap > 0.0 && thread_spend + 1e-9 >= thread_cap {
                stop_a2a_agents.extend(
                    state
                        .a2a_agent_thread
                        .iter()
                        .filter(|(_, tid)| *tid == &thread_id)
                        .map(|(aid, _)| aid.clone()),
                );
                if !stop_a2a_agents.iter().any(|id| id == agent_id) {
                    stop_a2a_agents.push(agent_id.to_owned());
                }
            }
        } else {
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
            *state
                .agent_session_spend
                .entry(agent_id.to_owned())
                .or_default() += delta_usd;
            if let Some(work_key) = state.agent_work.get(agent_id).cloned() {
                let spent = {
                    let entry = state.work_spend_usd.entry(work_key.clone()).or_default();
                    *entry += delta_usd;
                    *entry
                };
                if state
                    .work_budget_max_usd
                    .get(&work_key)
                    .is_some_and(|cap| *cap > 0.0 && spent >= *cap)
                {
                    state.work_budget_tripped.insert(work_key);
                }
            }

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
    }

    if is_a2a_session {
        for aid in stop_a2a_agents {
            if let Some(chat) = core.chats().get(&aid) {
                let _ = super::chat::stop_turn(&chat);
            }
        }
        return;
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
                    spend_usd: Some(round4(spent)),
                    spend_limit_usd: Some(round4(limit)),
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
                    spend_usd: Some(round4(spent)),
                    spend_limit_usd: Some(round4(limit)),
                },
            )
            .await;
        });
    } else {
        publish(core, true);
    }
}

/// Records a live inter-agent message edge into the bounded in-memory ring buffer (O(1), zero I/O).
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_message_edge(
    core: &Core,
    from_agent_id: String,
    from_name: Option<String>,
    to_agent_id: String,
    to_name: Option<String>,
    kind: MessageKind,
    body: &str,
    at_ms: u64,
    cross_host: bool,
) {
    if from_agent_id.is_empty() || to_agent_id.is_empty() || from_agent_id == to_agent_id {
        return;
    }
    let from_name = from_name
        .filter(|name| !name.is_empty())
        .or_else(|| core.names().get(&from_agent_id).map(|named| named.name));
    let to_name = to_name
        .filter(|name| !name.is_empty())
        .or_else(|| core.names().get(&to_agent_id).map(|named| named.name));
    let edge = SwarmMessageEdge {
        from_agent_id,
        from_name,
        to_agent_id,
        to_name,
        at_ms: if at_ms > 0 { at_ms } else { epoch_ms() },
        kind: map_message_kind(kind),
        summary: clip_message_summary(body),
        cross_host,
    };
    {
        let mut state = core.swarm_safety().state.locked();
        if state.recent_messages.len() >= MAX_RECENT_MESSAGES {
            state.recent_messages.pop_front();
        }
        state.recent_messages.push_back(edge);
    }
    core.changed(What::Read(Topic::SwarmSafety));
}

/// Caches the latest `syncAllWorktrees` outcome per project for Wall/Canvas telemetry.
pub(crate) fn record_sync_result(core: &Core, result: &SyncAllWorktreesResult) {
    let entry = SwarmProjectSyncView {
        project: result.project.clone(),
        synced_at_ms: epoch_ms(),
        result: result.clone(),
    };
    {
        let mut state = core.swarm_safety().state.locked();
        state
            .last_sync_by_project
            .insert(result.project.clone(), entry);
    }
    core.changed(What::Read(Topic::SwarmSafety));
}

fn map_message_kind(kind: MessageKind) -> SwarmMessageKind {
    match kind {
        MessageKind::Message => SwarmMessageKind::Message,
        MessageKind::Report => SwarmMessageKind::Report,
        MessageKind::Question => SwarmMessageKind::Question,
        MessageKind::Answer => SwarmMessageKind::Answer,
        MessageKind::Notice => SwarmMessageKind::Notice,
    }
}

fn clip_message_summary(body: &str) -> String {
    let mut out = String::new();
    let mut chars = 0usize;
    let mut pending_space = false;
    for ch in body.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            if chars + 1 >= MAX_MESSAGE_SUMMARY_CHARS {
                out.push('…');
                break;
            }
            out.push(' ');
            chars += 1;
            pending_space = false;
        }
        if chars + 1 >= MAX_MESSAGE_SUMMARY_CHARS {
            out.push('…');
            break;
        }
        out.push(ch);
        chars += 1;
    }
    out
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

fn spend_window_rate_locked(state: &mut State, now: u64) -> (f64, f64, f64) {
    prune_spend_locked(state, now);
    let mut window_spend_usd = 0.0;
    let mut earliest_ms: Option<u64> = None;
    for event in &state.spend_events {
        window_spend_usd += event.usd;
        earliest_ms = Some(earliest_ms.map_or(event.at_ms, |first| first.min(event.at_ms)));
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
    (window_spend_usd, hours, burn_rate_usd_per_hour)
}

fn spend_view_locked(core: &Core, state: &mut State, now: u64) -> SwarmSpendView {
    prune_spend_locked(state, now);
    let prefs = core.preferences().get();

    let mut window_spend_usd = 0.0;
    let mut earliest_ms: Option<u64> = None;
    let mut spend_agents: HashSet<&str> = HashSet::new();
    let mut project_window: HashMap<&str, f64> = HashMap::new();
    let mut agent_window: HashMap<&str, f64> = HashMap::new();
    let mut agent_projects: HashMap<&str, &str> = HashMap::new();

    for event in &state.spend_events {
        window_spend_usd += event.usd;
        earliest_ms = Some(earliest_ms.map_or(event.at_ms, |first| first.min(event.at_ms)));
        spend_agents.insert(event.agent_id.as_str());
        *project_window.entry(event.project.as_str()).or_default() += event.usd;
        *agent_window.entry(event.agent_id.as_str()).or_default() += event.usd;
        agent_projects.insert(event.agent_id.as_str(), event.project.as_str());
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
        if is_chat_actively_working(core, &chat) && !super::chief::is_chief(core, chat.agent_id()) {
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

    let mut all_agents: HashSet<String> = state.agent_session_spend.keys().cloned().collect();
    all_agents.extend(spend_agents.iter().map(|id| (*id).to_owned()));
    let mut agents: Vec<AgentBurnView> = all_agents
        .into_iter()
        .map(|agent_id| {
            let session_spend = state
                .agent_session_spend
                .get(&agent_id)
                .copied()
                .unwrap_or(0.0);
            let win = agent_window.get(agent_id.as_str()).copied().unwrap_or(0.0);
            let rate = if win > 0.0 && hours > 0.0 {
                round2(win / hours)
            } else {
                0.0
            };
            let project = agent_projects
                .get(agent_id.as_str())
                .map(|p| (*p).to_owned())
                .unwrap_or_else(|| agent_project(core, &agent_id));
            let name = core.names().get(&agent_id).map(|named| named.name);
            AgentBurnView {
                agent_id,
                name,
                project,
                session_spend_usd: round4(session_spend),
                window_spend_usd: round4(win),
                burn_rate_usd_per_hour: rate,
            }
        })
        .collect();
    agents.sort_by(|a, b| {
        b.burn_rate_usd_per_hour
            .total_cmp(&a.burn_rate_usd_per_hour)
            .then_with(|| b.session_spend_usd.total_cmp(&a.session_spend_usd))
            .then_with(|| a.agent_id.cmp(&b.agent_id))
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
        agents,
    }
}

pub(crate) fn view(core: &Core) -> SwarmSafetyView {
    let now = epoch_ms();
    // Wake the lightweight 3s per-agent RSS/CPU sampler while Wall/Canvas actively reads telemetry.
    core.host_watch().watch_agents();

    let (governor, freeze, spend, recent_messages, sync_by_project) = {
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
        let governor = SpawnGovernorView {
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
        };
        let freeze = SwarmFreezeView {
            frozen: state.frozen,
            frozen_at: state.frozen_at,
            reason: state.freeze_reason,
            detail: state.freeze_detail.clone(),
            origin_host_id: state.freeze_origin.as_ref().map(|o| o.host_id.clone()),
            origin_host_name: state.freeze_origin.as_ref().map(|o| o.host_name.clone()),
            frozen_agents: state.frozen_agents,
            halted_queued: state.halted_queued,
            projects: state.frozen_projects.clone(),
        };
        let recent_messages: Vec<SwarmMessageEdge> =
            state.recent_messages.iter().rev().cloned().collect();
        let sync_by_project = state.last_sync_by_project.clone();
        (governor, freeze, spend, recent_messages, sync_by_project)
    };

    let (agents, hosts, clashes) = assemble_graph_telemetry(
        core,
        now,
        &governor,
        freeze.frozen,
        &spend,
        &sync_by_project,
    );
    let mut sync_runs: Vec<SwarmProjectSyncView> = sync_by_project.into_values().collect();
    sync_runs.sort_by(|a, b| {
        b.synced_at_ms
            .cmp(&a.synced_at_ms)
            .then_with(|| a.project.cmp(&b.project))
    });

    SwarmSafetyView {
        governor,
        freeze,
        spend,
        agents,
        hosts,
        recent_messages,
        clashes,
        sync_runs,
    }
}

fn assemble_graph_telemetry(
    core: &Core,
    now: u64,
    governor: &SpawnGovernorView,
    frozen: bool,
    spend: &SwarmSpendView,
    sync_by_project: &HashMap<String, SwarmProjectSyncView>,
) -> (Vec<SwarmAgentView>, Vec<SwarmHostView>, Vec<SwarmClashEdge>) {
    let local_host_id = hosts::machine::LOCAL_KEY.to_owned();
    let local_host_name = host::shown_name(core);
    let local_info = host::info();
    let links = core.servers().all_links();
    let link_names: HashMap<String, String> = links
        .iter()
        .map(|link| (link.id.clone(), link.name.clone()))
        .collect();

    let project_names: HashMap<String, String> = core
        .workspaces()
        .projects()
        .into_iter()
        .map(|p| (p.path.to_string_lossy().into_owned(), p.name))
        .collect();
    let chiefs = core.workspaces().chiefs();
    let usage_by_agent = core.host_watch().cached_agent_usage();

    let burn_by_agent: HashMap<&str, (f64, f64)> = spend
        .agents
        .iter()
        .map(|entry| {
            (
                entry.agent_id.as_str(),
                (entry.burn_rate_usd_per_hour, entry.session_spend_usd),
            )
        })
        .collect();

    let mut sync_by_agent: HashMap<String, (u64, WorkerSyncStatus)> = HashMap::new();
    for run in sync_by_project.values() {
        for worker in &run.result.workers {
            let replace = sync_by_agent
                .get(&worker.agent_id)
                .is_none_or(|(prev_at, _)| run.synced_at_ms >= *prev_at);
            if replace {
                sync_by_agent.insert(worker.agent_id.clone(), (run.synced_at_ms, worker.clone()));
            }
        }
    }

    let listed = roster::listed(core);
    let mut name_by_id: HashMap<String, String> = HashMap::new();
    for item in &listed {
        if let Some(name) = &item.name {
            if !name.is_empty() {
                name_by_id.insert(item.agent_id.clone(), name.clone());
            }
        }
    }

    let open_ids: HashSet<String> = listed.iter().map(|item| item.agent_id.clone()).collect();
    let mut checkout_root_by_agent: HashMap<String, String> = HashMap::new();
    let mut project_by_agent: HashMap<String, String> = HashMap::new();

    for item in &listed {
        project_by_agent.insert(item.agent_id.clone(), item.project.clone());
        if let Some(ws) = core.workspaces().agent(&item.agent_id) {
            let root = ws
                .worktree
                .as_ref()
                .map(|wt| wt.path.to_string_lossy().into_owned())
                .unwrap_or_else(|| {
                    if !item.project.is_empty() {
                        item.project.clone()
                    } else {
                        ws.cwd.to_string_lossy().into_owned()
                    }
                });
            checkout_root_by_agent.insert(item.agent_id.clone(), root);
        } else if !item.project.is_empty() {
            checkout_root_by_agent.insert(item.agent_id.clone(), item.project.clone());
        }
    }

    // Collect in-memory touched relative paths per open agent (zero disk I/O).
    let touched_raw = core.edits().in_memory_touched();
    let mut touched_by_agent: HashMap<String, HashSet<String>> = HashMap::new();
    // (project, rel_path) -> Vec<(agent_id, at_ms)>
    let mut file_owners: HashMap<(String, String), Vec<(String, u64)>> = HashMap::new();
    let clash_cutoff = now.saturating_sub(CLASH_WINDOW_MS);

    for (project, agent_id, raw_path, at_ms) in touched_raw {
        if !open_ids.contains(&agent_id) {
            continue;
        }
        let checkout_root = checkout_root_by_agent.get(&agent_id).map(String::as_str);
        let rel = normalize_relative_path(&raw_path, checkout_root, &project);
        touched_by_agent
            .entry(agent_id.clone())
            .or_default()
            .insert(rel.clone());
        if at_ms >= clash_cutoff {
            let proj_key = if project.is_empty() {
                project_by_agent.get(&agent_id).cloned().unwrap_or_default()
            } else {
                project
            };
            file_owners
                .entry((proj_key, rel))
                .or_default()
                .push((agent_id, at_ms));
        }
    }

    let clashes = build_clash_edges(
        core,
        clash_cutoff,
        &open_ids,
        &name_by_id,
        &project_by_agent,
        &checkout_root_by_agent,
        &file_owners,
        sync_by_project,
    );

    let mut host_counts: HashMap<String, (u32, u32)> = HashMap::new();
    let mut agents: Vec<SwarmAgentView> = Vec::with_capacity(listed.len());

    for item in listed {
        let is_remote = item.reach == roster::Reach::Remote;
        let ws = (!is_remote)
            .then(|| core.workspaces().agent(&item.agent_id))
            .flatten();
        let foreign = is_remote
            .then(|| core.hosts().team.get(&item.agent_id))
            .flatten();

        let host_id = if is_remote {
            foreign
                .as_ref()
                .map(|f| f.host.clone())
                .or_else(|| core.hosts().peers.host(&item.agent_id))
                .unwrap_or_else(|| "remote".to_owned())
        } else {
            local_host_id.clone()
        };
        let host_name = if is_remote {
            link_names
                .get(&host_id)
                .cloned()
                .unwrap_or_else(|| hosts::name_of(core, &host_id))
        } else {
            local_host_name.clone()
        };

        let is_chief =
            chiefs.contains(&item.agent_id) || super::chief::is_chief(core, &item.agent_id);
        let parent_agent_id = ws
            .as_ref()
            .and_then(|agent| agent.lead.clone())
            .or_else(|| item.parent.clone());
        let parent_name = parent_agent_id.as_ref().and_then(|pid| {
            name_by_id
                .get(pid)
                .cloned()
                .or_else(|| core.names().get(pid).map(|named| named.name))
        });

        let standing = roster::standing(&item, core);
        let needs_person = !is_remote && core.needs_person(&item.agent_id);
        let state = if !is_remote && frozen && !is_chief {
            SwarmAgentState::Frozen
        } else if needs_person || standing == AgentStatus::Blocked {
            SwarmAgentState::NeedsYou
        } else {
            match standing {
                AgentStatus::Working => SwarmAgentState::Working,
                AgentStatus::Starting => SwarmAgentState::Starting,
                AgentStatus::Done => SwarmAgentState::Done,
                AgentStatus::Idle => SwarmAgentState::Idle,
                AgentStatus::Asleep => SwarmAgentState::Asleep,
                AgentStatus::Stopped => SwarmAgentState::Stopped,
                AgentStatus::Blocked => SwarmAgentState::NeedsYou,
            }
        };

        let counts = host_counts.entry(host_id.clone()).or_default();
        if matches!(state, SwarmAgentState::Working | SwarmAgentState::Starting) {
            counts.1 += 1;
            if !is_chief {
                counts.0 += 1;
            }
        }

        let model = ws
            .as_ref()
            .and_then(|agent| agent.model.clone())
            .or_else(|| {
                (!is_remote)
                    .then(|| core.chats().get(&item.agent_id))
                    .flatten()
                    .and_then(|chat| chat.current_launch().model)
            });

        let (burn_rate_usd_per_hour, session_spend_usd) = burn_by_agent
            .get(item.agent_id.as_str())
            .copied()
            .unwrap_or((0.0, 0.0));

        let (memory_rss_bytes, cpu_tenths) = if !is_remote {
            usage_by_agent
                .get(&item.agent_id)
                .map(|&(mem, cpu)| (Some(mem), Some(cpu)))
                .unwrap_or((None, None))
        } else {
            core.hosts()
                .machines
                .get(&host_id)
                .and_then(|status| status.heaviest_agent)
                .filter(|culprit| culprit.agent_id == item.agent_id)
                .map(|culprit| {
                    (
                        (culprit.memory_bytes > 0).then_some(culprit.memory_bytes),
                        (culprit.cpu_pct > 0).then_some(culprit.cpu_pct.saturating_mul(10)),
                    )
                })
                .unwrap_or((None, None))
        };

        let sync_entry = sync_by_agent.get(&item.agent_id);
        let worktree = ws
            .as_ref()
            .and_then(|agent| agent.worktree.as_ref())
            .map(|wt| SwarmWorktreeView {
                is_snapshot: wt.branch.starts_with("snapshot/"),
                branch: wt.branch.clone(),
                base: wt.base.clone(),
                path: wt.path.to_string_lossy().into_owned(),
                last_sync_outcome: sync_entry.map(|(_, s)| s.outcome),
                last_sync_conflicts: sync_entry
                    .map(|(_, s)| s.conflicts.clone())
                    .unwrap_or_default(),
                last_sync_at_ms: sync_entry.map(|(at, _)| *at),
            })
            .or_else(|| {
                foreign.as_ref().and_then(|f| {
                    let branch = f
                        .branch
                        .clone()
                        .or_else(|| f.landed.as_ref().map(|(b, _)| b.clone()))?;
                    Some(SwarmWorktreeView {
                        is_snapshot: branch.starts_with("snapshot/"),
                        branch,
                        base: None,
                        path: f
                            .repo
                            .as_ref()
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        last_sync_outcome: sync_entry.map(|(_, s)| s.outcome),
                        last_sync_conflicts: sync_entry
                            .map(|(_, s)| s.conflicts.clone())
                            .unwrap_or_default(),
                        last_sync_at_ms: sync_entry.map(|(at, _)| *at),
                    })
                })
            });

        let project_name = project_names.get(&item.project).cloned().or_else(|| {
            Path::new(&item.project)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        });
        let created_at = ws
            .as_ref()
            .map(|agent| agent.created_at)
            .filter(|&at| at > 0);
        let touched_files = touched_by_agent
            .get(&item.agent_id)
            .map_or(0, |paths| paths.len() as u32);

        agents.push(SwarmAgentView {
            agent_id: item.agent_id,
            name: item.name,
            title: item.title,
            project: item.project,
            project_name,
            cli: item.cli,
            model,
            state,
            is_chief,
            parent_agent_id,
            parent_name,
            host_id,
            host_name,
            is_remote,
            created_at,
            active_at: item.active_at,
            burn_rate_usd_per_hour,
            session_spend_usd,
            memory_rss_bytes,
            cpu_tenths,
            touched_files,
            worktree,
        });
    }

    let (local_sample, _, _) = core.host_watch().latest_sample();
    let local_cpu =
        (local_sample.at > 0).then(|| u32::from(local_sample.cpu.div_ceil(10).min(100)));
    let local_cores = std::thread::available_parallelism()
        .ok()
        .map(|n| n.get() as u32);

    let mut hosts_out = Vec::with_capacity(1 + links.len());
    hosts_out.push(SwarmHostView {
        host_id: local_host_id,
        name: local_host_name,
        is_local: true,
        kind: local_info.kind,
        reachable: true,
        active_workers: governor.active_workers,
        active_agents: governor.active_agents,
        queued_spawns: governor.queued_spawns.len() as u32,
        memory_pressure: governor.memory_pressure,
        memory_used_bytes: governor.memory_used_bytes,
        memory_total_bytes: governor.memory_total_bytes,
        cpu_percent: local_cpu,
        cores: local_cores,
        pressure_hint: governor.throttle_reason.clone(),
    });

    for link in links {
        let reachable =
            core.servers().any_endpoint_listening() && core.hosts().is_connected(&link.id);
        let status = core.hosts().machines.get(&link.id);
        let (counted_workers, counted_agents) =
            host_counts.get(&link.id).copied().unwrap_or((0, 0));
        let (
            memory_pressure,
            memory_used_bytes,
            memory_total_bytes,
            cores,
            pressure_hint,
            reported_agents,
        ) = match status {
            Some(ref st) => (
                match st.pressure.memory {
                    hosts::machine::PressureLevel::Severe => MemoryPressureLevel::Critical,
                    hosts::machine::PressureLevel::Elevated => MemoryPressureLevel::Warn,
                    hosts::machine::PressureLevel::None => MemoryPressureLevel::Normal,
                },
                st.memory_used,
                st.memory_total,
                Some(st.cores),
                st.pressure_hint(),
                st.active_agents,
            ),
            None => (MemoryPressureLevel::Normal, 0, 0, None, None, 0),
        };
        hosts_out.push(SwarmHostView {
            host_id: link.id,
            name: link.name,
            is_local: false,
            kind: link.kind.unwrap_or_default(),
            reachable,
            active_workers: counted_workers,
            active_agents: counted_agents.max(reported_agents),
            queued_spawns: 0,
            memory_pressure,
            memory_used_bytes,
            memory_total_bytes,
            cpu_percent: None,
            cores,
            pressure_hint,
        });
    }

    (agents, hosts_out, clashes)
}

#[allow(clippy::too_many_arguments)]
fn build_clash_edges(
    core: &Core,
    clash_cutoff: u64,
    open_ids: &HashSet<String>,
    name_by_id: &HashMap<String, String>,
    project_by_agent: &HashMap<String, String>,
    checkout_root_by_agent: &HashMap<String, String>,
    file_owners: &HashMap<(String, String), Vec<(String, u64)>>,
    sync_by_project: &HashMap<String, SwarmProjectSyncView>,
) -> Vec<SwarmClashEdge> {
    struct Acc {
        project: String,
        paths: BTreeSet<String>,
        kind: SwarmClashKind,
        last_at_ms: u64,
    }

    let mut pairs: HashMap<(String, String), Acc> = HashMap::new();
    let mut record_pair =
        |project: String, a: &str, b: &str, rel_path: String, kind: SwarmClashKind, at_ms: u64| {
            if a == b || !open_ids.contains(a) || !open_ids.contains(b) || rel_path.is_empty() {
                return;
            }
            let key = if a < b {
                (a.to_owned(), b.to_owned())
            } else {
                (b.to_owned(), a.to_owned())
            };
            let entry = pairs.entry(key).or_insert_with(|| Acc {
                project: project.clone(),
                paths: BTreeSet::new(),
                kind,
                last_at_ms: at_ms,
            });
            if entry.project.is_empty() && !project.is_empty() {
                entry.project = project;
            }
            entry.paths.insert(rel_path);
            if clash_priority(kind) > clash_priority(entry.kind) {
                entry.kind = kind;
            }
            if at_ms > entry.last_at_ms {
                entry.last_at_ms = at_ms;
            }
        };

    // 1. Direct shared-checkout collisions already tracked in memory by `core.collisions()`.
    for overlap in core.collisions().active_overlaps(clash_cutoff) {
        let project = overlap
            .project
            .or_else(|| project_by_agent.get(&overlap.agents.0).cloned())
            .or_else(|| project_by_agent.get(&overlap.agents.1).cloned())
            .unwrap_or_default();
        let root_a = checkout_root_by_agent
            .get(&overlap.agents.0)
            .map(String::as_str);
        let rel = normalize_relative_path(&overlap.path, root_a, &project);
        record_pair(
            project,
            &overlap.agents.0,
            &overlap.agents.1,
            rel,
            SwarmClashKind::SharedFileEdit,
            overlap.at,
        );
    }

    // 2. Active repo-relative edit overlaps across shared checkouts and separate worktrees.
    for ((project, rel_path), owners) in file_owners {
        if owners.len() < 2 {
            continue;
        }
        let mut rest = owners.as_slice();
        while let Some(((a, at_a), tail)) = rest.split_first() {
            for (b, at_b) in tail {
                if a == b {
                    continue;
                }
                let same_checkout = checkout_root_by_agent.get(a) == checkout_root_by_agent.get(b);
                let kind = if same_checkout {
                    SwarmClashKind::SharedFileEdit
                } else {
                    SwarmClashKind::WorktreeOverlap
                };
                record_pair(
                    project.clone(),
                    a,
                    b,
                    rel_path.clone(),
                    kind,
                    (*at_a).max(*at_b),
                );
            }
            rest = tail;
        }
    }

    // 3. Unresolved `syncAllWorktrees` conflict paths paired against other open agents touching them.
    for run in sync_by_project.values() {
        let conflicting: Vec<&WorkerSyncStatus> = run
            .result
            .workers
            .iter()
            .filter(|w| w.outcome == WorkerSyncOutcome::Conflict && !w.conflicts.is_empty())
            .collect();
        for worker in &conflicting {
            for conflict_path in &worker.conflicts {
                let rel = normalize_relative_path(conflict_path, None, &run.project);
                if let Some(owners) = file_owners.get(&(run.project.clone(), rel.clone())) {
                    for (other_id, _) in owners {
                        if other_id != &worker.agent_id {
                            record_pair(
                                run.project.clone(),
                                &worker.agent_id,
                                other_id,
                                rel.clone(),
                                SwarmClashKind::SyncConflict,
                                run.synced_at_ms,
                            );
                        }
                    }
                }
                for other in &conflicting {
                    if other.agent_id != worker.agent_id
                        && other
                            .conflicts
                            .iter()
                            .any(|p| normalize_relative_path(p, None, &run.project) == rel)
                    {
                        record_pair(
                            run.project.clone(),
                            &worker.agent_id,
                            &other.agent_id,
                            rel.clone(),
                            SwarmClashKind::SyncConflict,
                            run.synced_at_ms,
                        );
                    }
                }
            }
        }
    }

    let mut edges: Vec<SwarmClashEdge> = pairs
        .into_iter()
        .map(|((agent_a, agent_b), acc)| {
            let path_count = acc.paths.len() as u32;
            let paths: Vec<String> = acc.paths.into_iter().take(MAX_CLASH_PATHS).collect();
            let agent_a_name = name_by_id
                .get(&agent_a)
                .cloned()
                .or_else(|| core.names().get(&agent_a).map(|n| n.name));
            let agent_b_name = name_by_id
                .get(&agent_b)
                .cloned()
                .or_else(|| core.names().get(&agent_b).map(|n| n.name));
            SwarmClashEdge {
                project: acc.project,
                agent_a,
                agent_a_name,
                agent_b,
                agent_b_name,
                paths,
                path_count,
                kind: acc.kind,
                last_at_ms: acc.last_at_ms,
            }
        })
        .collect();
    edges.sort_by(|a, b| {
        clash_priority(b.kind)
            .cmp(&clash_priority(a.kind))
            .then_with(|| b.last_at_ms.cmp(&a.last_at_ms))
            .then_with(|| a.agent_a.cmp(&b.agent_a))
            .then_with(|| a.agent_b.cmp(&b.agent_b))
    });
    edges
}

fn clash_priority(kind: SwarmClashKind) -> u8 {
    match kind {
        SwarmClashKind::WorktreeOverlap => 1,
        SwarmClashKind::SharedFileEdit => 2,
        SwarmClashKind::SyncConflict => 3,
    }
}

fn normalize_relative_path(raw: &str, checkout_root: Option<&str>, project: &str) -> String {
    let strip_base = |path: &str, base: &str| -> Option<String> {
        if base.is_empty() {
            return None;
        }
        let p = path.strip_prefix("/private").unwrap_or(path);
        let b = base
            .strip_prefix("/private")
            .unwrap_or(base)
            .trim_end_matches(['/', '\\']);
        let rest = p.strip_prefix(b)?;
        let rest = rest.strip_prefix('/').or_else(|| rest.strip_prefix('\\'))?;
        (!rest.is_empty()).then(|| rest.replace('\\', "/"))
    };
    if let Some(root) = checkout_root {
        if let Some(rel) = strip_base(raw, root) {
            return rel;
        }
    }
    if let Some(rel) = strip_base(raw, project) {
        return rel;
    }
    raw.trim_start_matches("./").replace('\\', "/")
}

fn build_summary_locked(core: &Core, state: &mut State, now: u64) -> SwarmSafetySummary {
    let eval = evaluate(core, state);
    let bucket_now = (now / SUMMARY_BURN_BUCKET_MS) * SUMMARY_BURN_BUCKET_MS;
    let (_, _, burn_rate_usd_per_hour) = spend_window_rate_locked(state, bucket_now);
    let breaker_spend = (state.session_spend_usd - state.breaker_baseline_usd).max(0.0);
    let origin = state
        .frozen
        .then_some(state.freeze_origin.as_ref())
        .flatten();
    let remote_spend_limit = (state.freeze_reason == Some(FreezeReason::SpendLimit))
        .then_some(origin)
        .flatten();
    SwarmSafetySummary {
        frozen: state.frozen,
        freeze_reason: state.freeze_reason,
        freeze_origin_host_id: origin.map(|origin| origin.host_id.clone()),
        freeze_origin_host_name: origin.map(|origin| origin.host_name.clone()),
        freeze_spend_usd: remote_spend_limit.and_then(|origin| origin.spend_usd),
        freeze_spend_limit_usd: remote_spend_limit.and_then(|origin| origin.spend_limit_usd),
        active_workers: eval.active_workers,
        effective_cap: eval.effective_cap,
        queued_spawns: state.queued.len() as u32,
        throttled: eval.throttled,
        memory_pressure: eval.memory_pressure,
        burn_rate_usd_per_hour,
        session_spend_usd: round4(state.session_spend_usd),
        breaker_spend_usd: Some(round4(breaker_spend)),
        soft_warn_tripped: state.soft_warn_tripped,
        hard_limit_tripped: state.hard_limit_tripped,
    }
}

pub(crate) fn summary(core: &Core) -> SwarmSafetySummary {
    let now = epoch_ms();
    let mut state = core.swarm_safety().state.locked();
    let summary = build_summary_locked(core, &mut state, now);
    state.last_summary_sig = Some(SummarySig::of(&summary));
    summary
}

pub(crate) fn bind_agent_work(
    core: &Core,
    agent_id: &str,
    project: &str,
    work_id: u64,
    max_usd: Option<f64>,
) {
    if agent_id.is_empty() || project.is_empty() || work_id == 0 {
        return;
    }
    let key = (project.to_owned(), work_id);
    let mut state = core.swarm_safety().state.locked();
    state.agent_work.insert(agent_id.to_owned(), key.clone());
    if let Some(cap) = max_usd.filter(|cap| cap.is_finite() && *cap > 0.0) {
        state.work_budget_max_usd.insert(key.clone(), cap);
        let spent = state.work_spend_usd.get(&key).copied().unwrap_or(0.0);
        if spent >= cap {
            state.work_budget_tripped.insert(key);
        } else {
            state.work_budget_tripped.remove(&key);
        }
    }
}

pub(crate) fn set_work_budget_max_usd(
    core: &Core,
    project: &str,
    work_id: u64,
    max_usd: Option<f64>,
) {
    if project.is_empty() || work_id == 0 {
        return;
    }
    let key = (project.to_owned(), work_id);
    let mut state = core.swarm_safety().state.locked();
    match max_usd.filter(|cap| cap.is_finite() && *cap > 0.0) {
        Some(cap) => {
            state.work_budget_max_usd.insert(key.clone(), cap);
            let spent = state.work_spend_usd.get(&key).copied().unwrap_or(0.0);
            if spent >= cap {
                state.work_budget_tripped.insert(key);
            } else {
                state.work_budget_tripped.remove(&key);
            }
        }
        None => {
            state.work_budget_max_usd.remove(&key);
            state.work_budget_tripped.remove(&key);
        }
    }
}

pub(crate) fn work_of_agent(core: &Core, agent_id: &str) -> Option<(String, u64)> {
    core.swarm_safety()
        .state
        .locked()
        .agent_work
        .get(agent_id)
        .cloned()
}

#[cfg(test)]
pub(crate) fn work_spend_usd(core: &Core, project: &str, work_id: u64) -> f64 {
    core.swarm_safety()
        .state
        .locked()
        .work_spend_usd
        .get(&(project.to_owned(), work_id))
        .copied()
        .unwrap_or(0.0)
}

fn check_work_budget_locked(state: &State, project: &str, work_id: u64) -> Result<(), String> {
    let key = (project.to_owned(), work_id);
    let Some(&max_usd) = state
        .work_budget_max_usd
        .get(&key)
        .filter(|cap| cap.is_finite() && **cap > 0.0)
    else {
        return Ok(());
    };
    let spent = state.work_spend_usd.get(&key).copied().unwrap_or(0.0);
    if spent >= max_usd {
        return Err(format!(
            "Work #{work_id} spend budget exhausted (${spent:.2} / ${max_usd:.2})"
        ));
    }
    Ok(())
}

pub(crate) fn check_work_budget(core: &Core, project: &str, work_id: u64) -> Result<(), String> {
    let state = core.swarm_safety().state.locked();
    check_work_budget_locked(&state, project, work_id)
}

pub(crate) fn check_agent_work_budget(core: &Core, agent_id: &str) -> Result<(), String> {
    let state = core.swarm_safety().state.locked();
    let Some((project, work_id)) = state.agent_work.get(agent_id) else {
        return Ok(());
    };
    check_work_budget_locked(&state, project, *work_id)
}

pub(crate) fn forget_agent(core: &Core, agent_id: &str) {
    {
        let mut state = core.swarm_safety().state.locked();
        state.last_reported_cost.remove(agent_id);
        state.uses_reported_cost.remove(agent_id);
        state.agent_work.remove(agent_id);
    }
    recheck(core);
}

fn publish(core: &Core, emit_topic: bool) {
    let current = {
        let now = epoch_ms();
        let mut state = core.swarm_safety().state.locked();
        let summary = build_summary_locked(core, &mut state, now);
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::*;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};

    fn ticket(title: &str) -> SpawnTicketRequest {
        SpawnTicketRequest {
            agent_id: None,
            lead_id: Some("lead-1".to_owned()),
            lead_name: Some("@Chief".to_owned()),
            project: "/tmp/project".to_owned(),
            title: title.to_owned(),
            cli: Some("antigravity".to_owned()),
            read_only: false,
        }
    }

    fn test_launch(agent_id: &str, cwd: &Path) -> ChatLaunch {
        ChatLaunch {
            agent_id: agent_id.to_owned(),
            provider: "claude".to_owned(),
            cwd: cwd.to_path_buf(),
            program: PathBuf::from("claude"),
            args: Vec::new(),
            env: BTreeMap::new(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: PermissionMode::WorkspaceWrite,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        }
    }

    fn test_start(session_id: &str) -> ChatStart {
        ChatStart {
            session_id: session_id.to_owned(),
            capabilities: json!({}),
            setup: json!({}),
        }
    }

    fn insert_ready_chat(core: &Arc<Core>, agent_id: &str, cwd: &Path) -> Arc<chat::Chat> {
        let inserted = core
            .chats()
            .insert(
                core,
                test_launch(agent_id, cwd),
                chat::Origin::default(),
                None,
            )
            .expect("insert chat");
        inserted
            .chat
            .mark_ready(test_start(&format!("sess-{agent_id}")));
        inserted.chat
    }

    #[tokio::test]
    async fn idle_unstarted_and_blocked_agents_do_not_consume_worker_cap() {
        let core = Arc::new(Core::new(Default::default(), None).expect("core"));
        let root = tempfile::tempdir().expect("tempdir");
        let proj_a = root.path().join("proj-a");
        let proj_b = root.path().join("proj-b");
        std::fs::create_dir_all(&proj_a).expect("proj-a");
        std::fs::create_dir_all(&proj_b).expect("proj-b");
        let project = add_project(&core, AddProjectParams::at(proj_a.clone()))
            .await
            .expect("add project");
        core.workspaces()
            .set_chief(&project.id, "chief-a", 1)
            .expect("set chief");

        set_config(
            &core,
            SwarmSafetyConfigParams {
                max_workers: Some(2),
                spend_warn_usd: None,
                spend_limit_usd: None,
            },
        )
        .expect("cap 2");

        // 3 warm idle chats across two projects (finished turns, sitting parked).
        for (id, dir) in [
            ("idle-a1", &proj_a),
            ("idle-a2", &proj_a),
            ("idle-b1", &proj_b),
        ] {
            let chat = insert_ready_chat(&core, id, dir);
            assert_eq!(chat.state_now(), AgentState::Idle);
        }

        // 3 unstarted chats (restored tabs waiting for the person; ChatInfo::state is Starting).
        for (id, dir) in [
            ("unstarted-a1", &proj_a),
            ("unstarted-b1", &proj_b),
            ("unstarted-b2", &proj_b),
        ] {
            let chat = chat::begin(&core, test_launch(id, dir), None, None, true, false)
                .expect("unstarted chat");
            assert!(chat.unstarted());
            assert_eq!(chat.info().state, ChatState::Starting);
        }

        // 2 permission-blocked chats (turn_running is still true while state_now is Blocked).
        for (id, dir) in [("perm-a1", &proj_a), ("perm-b1", &proj_b)] {
            let chat = insert_ready_chat(&core, id, dir);
            chat.start_prompted();
            chat.hold_permission(
                format!("req-{id}"),
                vec!["allow".to_owned()],
                Box::new(|_| {}),
                json!({}),
                json!({}),
            );
            assert!(chat.info().running);
            assert_eq!(chat.state_now(), AgentState::Blocked);
        }

        // 2 ask-blocked chats (waiting on a blocking human dialog while still mid-turn).
        for (id, dir) in [("ask-a1", &proj_a), ("ask-b1", &proj_b)] {
            let chat = insert_ready_chat(&core, id, dir);
            chat.start_prompted();
            super::super::questions::ask_for_dialog(
                &core,
                id,
                format!("dlg-{id}"),
                "Need approval",
                "Should I continue?",
                Vec::new(),
            )
            .expect("open blocking ask");
            assert!(chat.info().running);
            assert!(core.needs_person(id));
        }

        // 1 actively working @Chief (counts toward active_agents, not active_workers).
        let chief_chat = insert_ready_chat(&core, "chief-a", &proj_a);
        chief_chat.start_prompted();

        // 1 genuinely active worker executing a turn.
        let working = insert_ready_chat(&core, "worker-active", &proj_b);
        working.start_prompted();

        assert_eq!(active_chat_counts(&core, &HashSet::new()), (1, 0, 2));
        assert_eq!(hosts::machine::active_workers_here(&core, None), 1);
        assert_eq!(hosts::machine::active_agents_here(&core), 2);

        // Spawning a 2nd worker succeeds immediately instead of false-throttling on parked chats.
        let permit = admit_spawn_within(&core, ticket("worker-2"), Duration::from_millis(50))
            .await
            .expect("warm idle, unstarted, and blocked chats must not block spawn");

        // Now active_workers == 2 == cap, so a 3rd spawn queues until a working turn blocks on a
        // human ask and frees its active slot via recheck.
        let queued = tokio::spawn({
            let core = core.clone();
            async move { admit_spawn_within(&core, ticket("worker-3"), Duration::from_secs(2)).await }
        });
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert_eq!(core.swarm_safety().state.locked().queued.len(), 1);

        super::super::questions::ask_for_dialog(
            &core,
            "worker-active",
            "dlg-active".to_owned(),
            "Need choice",
            "Pick an option",
            Vec::new(),
        )
        .expect("ask frees active slot");
        let released = queued
            .await
            .expect("join")
            .expect("queued spawn should wake when active worker blocks on human ask");
        drop(released);
        drop(permit);
    }

    #[tokio::test]
    async fn memory_pressure_warn_does_not_halve_cap_while_critical_still_blocks() {
        // Reproduce the 32 GiB Mac scenario (auto_cap = 14, 9 active workers across projects):
        // Warn must keep effective_cap at 14 (not 7), while Critical and low free RAM still guard.
        let total = 32 * GIB;
        let base_cap = auto_cap_for_ram(total);
        assert_eq!(base_cap, 14);

        let (warn_cap, warn_reason) = effective_cap_for(
            CapInputs {
                frozen: false,
                active_workers: 9,
                running_workers: 9,
                base_cap,
                memory_pressure: MemoryPressureLevel::Warn,
                memory_total_bytes: total,
                memory_free_bytes: 8 * GIB,
            },
            || "frozen".to_owned(),
        );
        assert_eq!(warn_cap, 14);
        assert_eq!(warn_reason, None);

        let (at_cap, at_cap_reason) = effective_cap_for(
            CapInputs {
                frozen: false,
                active_workers: 14,
                running_workers: 14,
                base_cap,
                memory_pressure: MemoryPressureLevel::Warn,
                memory_total_bytes: total,
                memory_free_bytes: 8 * GIB,
            },
            || "frozen".to_owned(),
        );
        assert_eq!(at_cap, 14);
        assert_eq!(at_cap_reason.as_deref(), Some("Worker cap reached (14/14)"));

        let (crit_cap, crit_reason) = effective_cap_for(
            CapInputs {
                frozen: false,
                active_workers: 0,
                running_workers: 0,
                base_cap,
                memory_pressure: MemoryPressureLevel::Critical,
                memory_total_bytes: total,
                memory_free_bytes: 8 * GIB,
            },
            || "frozen".to_owned(),
        );
        assert_eq!(crit_cap, 0);
        assert_eq!(crit_reason.as_deref(), Some("Memory pressure is critical"));

        let (low_cap, low_reason) = effective_cap_for(
            CapInputs {
                frozen: false,
                active_workers: 2,
                running_workers: 2,
                base_cap,
                memory_pressure: MemoryPressureLevel::Warn,
                memory_total_bytes: total,
                memory_free_bytes: 512 * MIB,
            },
            || "frozen".to_owned(),
        );
        assert_eq!(low_cap, 1);
        assert!(
            low_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("Low free RAM")),
            "expected low free RAM guard, got {low_reason:?}"
        );

        // End-to-end admit_spawn under live Core with 9 active workers and cap 14:
        let core = Arc::new(Core::new(Default::default(), None).expect("core"));
        let root = tempfile::tempdir().expect("tempdir");
        set_config(
            &core,
            SwarmSafetyConfigParams {
                max_workers: Some(14),
                spend_warn_usd: None,
                spend_limit_usd: None,
            },
        )
        .expect("cap 14");
        for idx in 0..9 {
            let chat = insert_ready_chat(&core, &format!("worker-{idx}"), root.path());
            chat.start_prompted();
        }

        core.host_watch()
            .set_memory_pressure_for_test(Some(Pressure::Warn));
        let eval_warn = {
            let state = core.swarm_safety().state.locked();
            evaluate(&core, &state)
        };
        assert_eq!(eval_warn.memory_pressure, MemoryPressureLevel::Warn);
        assert_eq!(eval_warn.active_workers, 9);
        assert_eq!(eval_warn.effective_cap, 14);
        let permit = admit_spawn_within(&core, ticket("worker-10"), Duration::from_millis(50))
            .await
            .expect("Warn pressure must not halve cap or block spawn within base_cap");
        drop(permit);

        core.host_watch()
            .set_memory_pressure_for_test(Some(Pressure::Critical));
        let blocked = admit_spawn_within(&core, ticket("worker-crit"), Duration::from_millis(40))
            .await
            .err()
            .expect("Critical pressure must still throttle spawns");
        assert!(
            blocked.contains("Memory pressure is critical"),
            "unexpected critical throttle error: {blocked}"
        );
    }

    #[tokio::test]
    async fn queued_spawn_times_out_cleanly_without_ghost_ticket_or_permit_leak() {
        let core = Arc::new(Core::new(Default::default(), None).expect("core"));
        set_config(
            &core,
            SwarmSafetyConfigParams {
                max_workers: Some(1),
                spend_warn_usd: None,
                spend_limit_usd: None,
            },
        )
        .expect("cap 1");

        let first = admit_spawn_within(&core, ticket("first"), Duration::from_millis(50))
            .await
            .expect("first permit");

        let timed_out = admit_spawn_within(&core, ticket("second"), Duration::from_millis(40))
            .await
            .err()
            .expect("second spawn should time out while cap is full");
        assert!(
            timed_out.contains("no agent was started"),
            "unexpected timeout message: {timed_out}"
        );
        assert!(core.swarm_safety().state.locked().queued.is_empty());

        drop(first);
        assert_eq!(core.swarm_safety().state.locked().admitted_opening, 0);
        assert!(core.swarm_safety().state.locked().queued.is_empty());

        let third = admit_spawn_within(&core, ticket("third"), Duration::from_millis(50))
            .await
            .expect("capacity should be free after first permit drops");
        drop(third);
        assert_eq!(core.swarm_safety().state.locked().admitted_opening, 0);
    }

    #[tokio::test]
    async fn cancelled_queued_spawn_releases_ticket_and_never_leaks_permit() {
        let core = Arc::new(Core::new(Default::default(), None).expect("core"));
        set_config(
            &core,
            SwarmSafetyConfigParams {
                max_workers: Some(1),
                spend_warn_usd: None,
                spend_limit_usd: None,
            },
        )
        .expect("cap 1");

        let first = admit_spawn_within(&core, ticket("first"), Duration::from_millis(50))
            .await
            .expect("first permit");

        let waiting = tokio::spawn({
            let core = core.clone();
            async move { admit_spawn_within(&core, ticket("ghost"), Duration::from_secs(5)).await }
        });
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert_eq!(core.swarm_safety().state.locked().queued.len(), 1);

        waiting.abort();
        let _ = waiting.await;
        assert!(core.swarm_safety().state.locked().queued.is_empty());

        drop(first);
        assert_eq!(core.swarm_safety().state.locked().admitted_opening, 0);

        let next = admit_spawn_within(&core, ticket("next"), Duration::from_millis(50))
            .await
            .expect("next spawn should not be blocked by a leaked permit");
        drop(next);
        assert_eq!(core.swarm_safety().state.locked().admitted_opening, 0);
    }

    #[tokio::test]
    async fn admit_or_queue_returns_immediately_and_starts_when_slot_opens() {
        let core = Arc::new(Core::new(Default::default(), None).expect("core"));
        set_config(
            &core,
            SwarmSafetyConfigParams {
                max_workers: Some(1),
                spend_warn_usd: None,
                spend_limit_usd: None,
            },
        )
        .expect("cap 1");

        let first = match admit_or_queue(&core, ticket("first")).expect("first admit") {
            AdmitOrQueue::Admitted(permit) => permit,
            AdmitOrQueue::Queued(_) => panic!("first spawn should admit immediately"),
        };

        let mut req = ticket("second");
        req.agent_id = Some("agent-queued-2".to_owned());
        let queued = match admit_or_queue(&core, req).expect("second queues immediately") {
            AdmitOrQueue::Queued(ticket) => ticket,
            AdmitOrQueue::Admitted(_) => panic!("second spawn should queue when cap is full"),
        };
        assert_eq!(queued.position, 1);
        assert!(is_queued_agent(&core, "agent-queued-2"));

        let waiter = tokio::spawn(async move { queued.wait().await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            !waiter.is_finished(),
            "queued ticket must keep waiting without 30s cliff"
        );

        drop(first);
        let second = waiter
            .await
            .expect("join")
            .expect("queued ticket should admit as soon as a slot opens");
        assert!(!is_queued_agent(&core, "agent-queued-2"));
        drop(second);
        assert_eq!(core.swarm_safety().state.locked().admitted_opening, 0);
    }

    #[tokio::test]
    async fn read_only_lane_runs_alongside_builds_while_critical_ram_still_blocks_both() {
        let core = Arc::new(Core::new(Default::default(), None).expect("core"));
        let root = tempfile::tempdir().expect("tempdir");

        // Auto RAM mode (configured_cap == 0): fill the build lane up to auto_cap.
        let auto_cap = {
            let state = core.swarm_safety().state.locked();
            evaluate(&core, &state).auto_cap
        };
        assert!(auto_cap >= 1);
        for idx in 0..auto_cap {
            let chat = insert_ready_chat(&core, &format!("build-{idx}"), root.path());
            chat.start_prompted();
        }

        // Another build worker queues because the build lane is full.
        let build_outcome = admit_or_queue(&core, ticket("extra-build")).expect("build queue");
        assert!(matches!(build_outcome, AdmitOrQueue::Queued(_)));
        drop(build_outcome);

        // A read-only research worker admits immediately in its separate lane.
        let mut ro_req = ticket("ro-sweep");
        ro_req.read_only = true;
        let ro_permit = match admit_or_queue(&core, ro_req).expect("read-only admit") {
            AdmitOrQueue::Admitted(permit) => permit,
            AdmitOrQueue::Queued(_) => {
                panic!("read-only research worker must not be starved by build lane cap")
            }
        };
        drop(ro_permit);

        // Critical memory pressure still blocks read-only workers too.
        core.host_watch()
            .set_memory_pressure_for_test(Some(Pressure::Critical));
        let mut crit_ro = ticket("ro-crit");
        crit_ro.read_only = true;
        let crit_outcome = admit_or_queue(&core, crit_ro).expect("critical queues");
        assert!(matches!(crit_outcome, AdmitOrQueue::Queued(_)));
    }

    #[tokio::test]
    async fn auto_ram_dual_lane_bounds_combined_cap_marks_throttled_and_counts_queued_load() {
        let core = Arc::new(Core::new(Default::default(), None).expect("core"));
        let root = tempfile::tempdir().expect("tempdir");

        let (auto_cap, combined_cap) = {
            let state = core.swarm_safety().state.locked();
            let eval = evaluate(&core, &state);
            (eval.auto_cap, eval.combined_cap)
        };
        assert!(auto_cap >= 1);
        if auto_cap >= 2 {
            assert!(
                combined_cap < auto_cap * 2,
                "combined_cap ({combined_cap}) must prevent 2*auto_cap ({}) runaway",
                auto_cap * 2
            );
        }

        // Fill build lane to auto_cap.
        for idx in 0..auto_cap {
            let chat = insert_ready_chat(&core, &format!("b-{idx}"), root.path());
            chat.start_prompted();
        }

        // Read-only workers can run up to `combined_cap - auto_cap`, then MUST queue (no 2*auto_cap).
        let extra_ro = combined_cap.saturating_sub(auto_cap);
        let mut ro_permits = Vec::new();
        for idx in 0..extra_ro {
            let mut ro = ticket(&format!("ro-{idx}"));
            ro.read_only = true;
            match admit_or_queue(&core, ro).expect("ro admit within combined cap") {
                AdmitOrQueue::Admitted(permit) => ro_permits.push(permit),
                AdmitOrQueue::Queued(_) => {
                    panic!("read-only worker #{idx} within combined_cap should admit")
                }
            }
        }
        // Next read-only worker hits combined_cap and queues; eval reports throttled = true and
        // active_workers_here() accounts for the queued spawn so placement bursts to peers.
        let mut overflow_ro = ticket("ro-overflow");
        overflow_ro.read_only = true;
        let queued = match admit_or_queue(&core, overflow_ro).expect("overflow queues") {
            AdmitOrQueue::Queued(t) => t,
            AdmitOrQueue::Admitted(_) => {
                panic!("read-only worker beyond combined_cap must queue")
            }
        };
        {
            let state = core.swarm_safety().state.locked();
            let eval = evaluate(&core, &state);
            assert!(
                eval.throttled,
                "full combined lane must mark eval.throttled"
            );
        }
        assert!(
            pending_local_spawns_count(&core) >= 1,
            "queued local spawn must count toward pending local load"
        );
        assert!(
            crate::server::hosts::machine::active_workers_here(&core, None) > auto_cap,
            "active_workers_here must include queued local spawns"
        );
        drop(queued);
        drop(ro_permits);
    }

    #[tokio::test]
    async fn plain_unfreeze_refuses_over_spend_limit_and_rearms_after_raise_or_reset() {
        let core = Arc::new(Core::new(Default::default(), None).expect("core"));
        set_config(
            &core,
            SwarmSafetyConfigParams {
                max_workers: None,
                spend_warn_usd: None,
                spend_limit_usd: Some(50.0),
            },
        )
        .expect("set spend limit");

        record_estimated_cost(&core, "worker-1", "/tmp/proj", 52.0);
        let tripped = summary(&core);
        assert!(tripped.frozen);
        assert_eq!(tripped.freeze_reason, Some(FreezeReason::SpendLimit));
        assert!(tripped.hard_limit_tripped);
        assert_eq!(tripped.session_spend_usd, 52.0);
        assert_eq!(tripped.breaker_spend_usd, Some(52.0));

        // Plain unfreeze must refuse while spend >= hard limit instead of disarming the breaker.
        let refused = unfreeze_all(
            &core,
            UnfreezeAllParams {
                include_hosts: false,
                reset_spend_breaker: false,
                raise_spend_limit_usd: None,
            },
        )
        .await
        .expect_err("plain unfreeze must refuse while over limit");
        assert!(
            refused.contains("--raise-limit") && refused.contains("--reset-spend"),
            "unexpected refusal message: {refused}"
        );
        let still_frozen = summary(&core);
        assert!(still_frozen.frozen);
        assert!(still_frozen.hard_limit_tripped);

        // Raising to a value still <= breaker_spend must refuse without mutating preferences.
        assert!(unfreeze_all(
            &core,
            UnfreezeAllParams {
                include_hosts: false,
                reset_spend_breaker: false,
                raise_spend_limit_usd: Some(51.0),
            },
        )
        .await
        .is_err());
        assert_eq!(core.preferences().get().swarm_spend_limit_usd, Some(50.0));
        assert!(summary(&core).frozen);

        // Raising strictly above breaker_spend unfreezes and re-arms the circuit breaker.
        unfreeze_all(
            &core,
            UnfreezeAllParams {
                include_hosts: false,
                reset_spend_breaker: false,
                raise_spend_limit_usd: Some(100.0),
            },
        )
        .await
        .expect("raise above spend unfreezes");
        let after_raise = summary(&core);
        assert!(!after_raise.frozen);
        assert!(!after_raise.hard_limit_tripped);
        assert_eq!(after_raise.breaker_spend_usd, Some(52.0));

        // Subsequent spend hitting the raised ceiling must re-freeze.
        record_estimated_cost(&core, "worker-1", "/tmp/proj", 48.0);
        let retripped = summary(&core);
        assert!(retripped.frozen);
        assert!(retripped.hard_limit_tripped);
        assert_eq!(retripped.breaker_spend_usd, Some(100.0));

        // Resetting the spend breaker zeroes breaker_spend_usd while keeping session_spend_usd.
        unfreeze_all(
            &core,
            UnfreezeAllParams {
                include_hosts: false,
                reset_spend_breaker: true,
                raise_spend_limit_usd: None,
            },
        )
        .await
        .expect("reset spend unfreezes");
        let after_reset = summary(&core);
        assert!(!after_reset.frozen);
        assert!(!after_reset.hard_limit_tripped);
        assert_eq!(after_reset.session_spend_usd, 100.0);
        assert_eq!(after_reset.breaker_spend_usd, Some(0.0));

        // Further spend reaching $100 past the reset baseline must trip again.
        record_estimated_cost(&core, "worker-1", "/tmp/proj", 100.0);
        let retripped_again = summary(&core);
        assert!(retripped_again.frozen);
        assert!(retripped_again.hard_limit_tripped);
        assert_eq!(retripped_again.session_spend_usd, 200.0);
        assert_eq!(retripped_again.breaker_spend_usd, Some(100.0));
    }

    #[tokio::test]
    async fn remote_spend_limit_freeze_tracks_origin_without_clobbering_local_limit() {
        let core = Arc::new(Core::new(Default::default(), None).expect("core"));
        host_freeze_here(
            &core,
            "peer-monolith",
            HostFreezeParams {
                reason: FreezeReason::SpendLimit,
                detail: Some("Session spend $52.00 reached hard ceiling $50.00".to_owned()),
                cancel_queued: true,
                spend_usd: Some(52.0),
                spend_limit_usd: Some(50.0),
            },
        )
        .expect("remote freeze applied");

        let snap = summary(&core);
        assert!(snap.frozen);
        assert_eq!(snap.freeze_reason, Some(FreezeReason::SpendLimit));
        assert!(!snap.hard_limit_tripped);
        assert_eq!(snap.freeze_origin_host_id.as_deref(), Some("peer-monolith"));
        assert_eq!(snap.freeze_spend_usd, Some(52.0));
        assert_eq!(snap.freeze_spend_limit_usd, Some(50.0));
        assert_eq!(
            view(&core).freeze.origin_host_id.as_deref(),
            Some("peer-monolith")
        );

        // Raising while the origin host is no longer linked refuses instead of overwriting local prefs.
        let unreachable_err = unfreeze_all(
            &core,
            UnfreezeAllParams {
                include_hosts: true,
                reset_spend_breaker: false,
                raise_spend_limit_usd: Some(150.0),
            },
        )
        .await
        .expect_err("unlinked origin must refuse raise");
        assert!(
            unreachable_err.contains("no longer linked")
                && unreachable_err.contains("--local-only"),
            "unexpected error: {unreachable_err}"
        );
        assert_eq!(core.preferences().get().swarm_spend_limit_usd, None);
        assert!(summary(&core).frozen);

        // Local-only unfreeze clears the local freeze and origin metadata.
        unfreeze_all(
            &core,
            UnfreezeAllParams {
                include_hosts: false,
                reset_spend_breaker: false,
                raise_spend_limit_usd: None,
            },
        )
        .await
        .expect("local-only unfreeze succeeds");
        let cleared = summary(&core);
        assert!(!cleared.frozen);
        assert_eq!(cleared.freeze_origin_host_id, None);
        assert_eq!(cleared.freeze_spend_limit_usd, None);
    }
}
