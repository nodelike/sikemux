//! Local OCEL 2.0 Work Graph & Evolution Ledger subsystem (MIT).
//!
//! Collects strictly structural friction signals without storing any prompts,
//! code, transcript text, emails, or URL paths/queries, while enforcing
//! fail-closed `OrgAutonomyPolicy::InsightSharingLevel`.

pub mod sink;
pub mod store;
pub mod types;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use sikemux_process::clock::epoch_ms;
use sikemux_view::work::BatonHopKind;
use uuid::Uuid;

use super::part::Part;
use super::{yolo_policy, Core};

pub use sink::{LocalSqliteWorkGraphSink, NoopWorkGraphSink, WorkGraphSink};
pub use store::{WorkGraphStore, DEFAULT_MAX_EVENTS, DEFAULT_RETENTION_DAYS, WORK_GRAPH_DB_FILE};
pub use types::{
    classify_takeover_reason, extract_host_only, sanitize_catalog_token, stable_hash_short,
    ActorKind, DraftKind, EdgeKind, EvolutionProposal, EvolutionRecord, EvolutionStatus,
    EvolutionSummary, EvolutionSurface, ExecutorSwitchKind, FrictionDigest, FrictionSignal,
    NamedCount, ObjectKind, RollbackReason, TakeoverReason, WorkGraphEvent, WorkGraphMetrics,
    WorkGraphObjectRef, LOW_SCRUTINY_DWELL_MS,
};

const WORK_TO_CHAT_BOUNCE_WINDOW_MS: u64 = 30_000;
const MAX_RECENT_WORK_VIEWS: usize = 64;
const MAX_ACTIVE_TAKEOVERS: usize = 128;

#[derive(Clone, Debug)]
struct RecentWorkView {
    work_id: u64,
    agent_ids: HashSet<String>,
    viewed_at_ms: u64,
}

#[derive(Clone, Debug)]
struct ActiveTakeover {
    host_domain: Option<String>,
    reason: TakeoverReason,
    started_at_ms: u64,
    work_id: Option<u64>,
    harness: Option<String>,
    interacted: bool,
}

pub struct WorkGraph {
    sink: RwLock<Arc<dyn WorkGraphSink>>,
    data_dir: Option<PathBuf>,
    recent_work_views: Mutex<VecDeque<RecentWorkView>>,
    active_takeovers: Mutex<HashMap<String, ActiveTakeover>>,
}

impl WorkGraph {
    pub fn new(data_dir: Option<&Path>) -> Self {
        let sink: Arc<dyn WorkGraphSink> = match data_dir {
            Some(dir) => Arc::new(LocalSqliteWorkGraphSink::open(dir)),
            None => Arc::new(NoopWorkGraphSink),
        };
        Self {
            sink: RwLock::new(sink),
            data_dir: data_dir.map(Path::to_path_buf),
            recent_work_views: Mutex::new(VecDeque::new()),
            active_takeovers: Mutex::new(HashMap::new()),
        }
    }

    /// Replaces the active [`WorkGraphSink`] (used by Sikemux EE or tests).
    pub fn set_sink(&self, sink: Arc<dyn WorkGraphSink>) {
        if let Ok(mut guard) = self.sink.write() {
            *guard = sink;
        }
    }

    pub fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }

    pub fn flush(&self) {
        if let Ok(guard) = self.sink.read() {
            guard.flush();
        }
    }

    /// Emits `event` only when the effective `InsightSharingLevel` allows the
    /// local Work Graph (`>= LocalOnly`). Zero-cost no-op when `Off`.
    pub fn emit_for_core(&self, core: &Core, event: WorkGraphEvent) {
        if !yolo_policy::effective_insight_sharing(core).allows_local_graph() {
            return;
        }
        if let Ok(guard) = self.sink.read() {
            let _ = guard.emit(&event);
        }
    }

    /// Gap 1a: Work card reopened after being closed.
    pub fn record_work_reopened(
        &self,
        core: &Core,
        work_id: u64,
        harness: Option<&str>,
        group: Option<&str>,
    ) {
        let event = WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: epoch_ms(),
            edge_kind: EdgeKind::WorkReopened,
            friction_signal: Some(FrictionSignal::WorkReopened),
            actor_kind: ActorKind::Human,
            actor_hash: None,
            work_id: Some(work_id),
            harness: harness.and_then(sanitize_catalog_token),
            group_hash: group
                .map(str::trim)
                .filter(|g| !g.is_empty())
                .map(|g| stable_hash_short("group", g)),
            objects: vec![WorkGraphObjectRef {
                kind: ObjectKind::Work,
                id_hash: stable_hash_short("work", &work_id.to_string()),
            }],
            metrics: WorkGraphMetrics::default(),
            host_domain: None,
            org_hash: current_org_hash(core),
        };
        self.emit_for_core(core, event);
    }

    /// Gap 1b: Pre-land check or guard override (`check.override`) with harness attribution.
    pub fn record_check_override(
        &self,
        core: &Core,
        work_id: Option<u64>,
        harness: Option<&str>,
        check_kind: Option<&str>,
    ) {
        let mut objects = Vec::new();
        if let Some(id) = work_id {
            objects.push(WorkGraphObjectRef {
                kind: ObjectKind::Work,
                id_hash: stable_hash_short("work", &id.to_string()),
            });
        }
        if let Some(kind) = check_kind.and_then(sanitize_catalog_token) {
            objects.push(WorkGraphObjectRef {
                kind: ObjectKind::Check,
                id_hash: stable_hash_short("check", &kind),
            });
        }
        let event = WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: epoch_ms(),
            edge_kind: EdgeKind::CheckOverride,
            friction_signal: Some(FrictionSignal::CheckOverride),
            actor_kind: ActorKind::Human,
            actor_hash: None,
            work_id,
            harness: harness.and_then(sanitize_catalog_token),
            group_hash: None,
            objects,
            metrics: WorkGraphMetrics {
                check_kind: check_kind.and_then(sanitize_catalog_token),
                ..WorkGraphMetrics::default()
            },
            host_domain: None,
            org_hash: current_org_hash(core),
        };
        self.emit_for_core(core, event);
    }

    /// Gap 2: Typed baton hop on a Work item (handoff, rework return, escalation, takeover, approval).
    pub fn record_baton_hop(
        &self,
        core: &Core,
        work_id: u64,
        hop_kind: BatonHopKind,
        actor_kind: ActorKind,
        harness: Option<&str>,
        to_group: Option<&str>,
    ) {
        let event = WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: epoch_ms(),
            edge_kind: EdgeKind::BatonHop,
            friction_signal: Some(FrictionSignal::BatonHop),
            actor_kind,
            actor_hash: None,
            work_id: Some(work_id),
            harness: harness.and_then(sanitize_catalog_token),
            group_hash: to_group
                .map(str::trim)
                .filter(|g| !g.is_empty())
                .map(|g| stable_hash_short("group", g)),
            objects: vec![WorkGraphObjectRef {
                kind: ObjectKind::Work,
                id_hash: stable_hash_short("work", &work_id.to_string()),
            }],
            metrics: WorkGraphMetrics {
                baton_hop_kind: Some(hop_kind),
                ..WorkGraphMetrics::default()
            },
            host_domain: None,
            org_hash: current_org_hash(core),
        };
        self.emit_for_core(core, event);
    }

    /// Gap 3a: Records the start of a live browser takeover (stores host-only domain + reason enum).
    #[allow(clippy::too_many_arguments)]
    pub fn note_browser_takeover_started(
        &self,
        tab_id: &str,
        raw_url: Option<&str>,
        header: Option<&str>,
        text: &str,
        work_id: Option<u64>,
        harness: Option<&str>,
    ) {
        let tab_id = tab_id.trim();
        if tab_id.is_empty() {
            return;
        }
        let host_domain = raw_url.and_then(extract_host_only);
        let reason = classify_takeover_reason(header, text);
        let mut active = match self.active_takeovers.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if active.len() >= MAX_ACTIVE_TAKEOVERS {
            if let Some(oldest_key) = active
                .iter()
                .min_by_key(|(_, v)| v.started_at_ms)
                .map(|(k, _)| k.clone())
            {
                active.remove(&oldest_key);
            }
        }
        active.insert(
            tab_id.to_owned(),
            ActiveTakeover {
                host_domain,
                reason,
                started_at_ms: epoch_ms(),
                work_id,
                harness: harness.and_then(sanitize_catalog_token),
                interacted: false,
            },
        );
    }

    /// Gap 3b: Notes human input on an active browser takeover tab.
    pub fn note_browser_takeover_input(&self, tab_id: &str) {
        let tab_id = tab_id.trim();
        if tab_id.is_empty() {
            return;
        }
        let mut active = match self.active_takeovers.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some(session) = active.get_mut(tab_id) {
            session.interacted = true;
        }
    }

    /// Gap 3c: Completes an active browser takeover and emits the structural event
    /// with host-only domain, reason enum, and dwell time in ms.
    pub fn finish_browser_takeover(
        &self,
        core: &Core,
        tab_id: &str,
        closed_by_user: bool,
        fallback_url: Option<&str>,
    ) {
        let tab_id = tab_id.trim();
        if tab_id.is_empty() {
            return;
        }
        let session = {
            let mut active = match self.active_takeovers.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            active.remove(tab_id)
        };
        let Some(session) = session else {
            return;
        };
        let now = epoch_ms();
        let dwell_ms = now.saturating_sub(session.started_at_ms);
        let host_domain = session
            .host_domain
            .or_else(|| fallback_url.and_then(extract_host_only));
        let reason = if closed_by_user {
            TakeoverReason::UserClosed
        } else {
            session.reason
        };
        let mut objects = vec![WorkGraphObjectRef {
            kind: ObjectKind::BrowserTab,
            id_hash: stable_hash_short("tab", tab_id),
        }];
        if let Some(work_id) = session.work_id {
            objects.push(WorkGraphObjectRef {
                kind: ObjectKind::Work,
                id_hash: stable_hash_short("work", &work_id.to_string()),
            });
        }
        let event = WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: now,
            edge_kind: EdgeKind::BrowserTakeover,
            friction_signal: Some(FrictionSignal::BrowserTakeover),
            actor_kind: ActorKind::Human,
            actor_hash: None,
            work_id: session.work_id,
            harness: session.harness,
            group_hash: None,
            objects,
            metrics: WorkGraphMetrics {
                dwell_ms: Some(dwell_ms),
                takeover_reason: Some(reason),
                interacted: Some(session.interacted),
                ..WorkGraphMetrics::default()
            },
            host_domain,
            org_hash: current_org_hash(core),
        };
        self.emit_for_core(core, event);
    }

    /// Gap 4: Ask settled with dwell time (ms) and `low_scrutiny` (rubber-stamp) flag.
    #[allow(clippy::too_many_arguments)]
    pub fn record_ask_settled(
        &self,
        core: &Core,
        ask_id: &str,
        work_id: Option<u64>,
        harness: Option<&str>,
        waited_ms: u64,
        withdrawn: bool,
        picked_first: Option<bool>,
        had_choices: bool,
        evidence_expanded: Option<bool>,
    ) {
        let low_scrutiny = if withdrawn {
            None
        } else {
            Some(waited_ms < LOW_SCRUTINY_DWELL_MS || evidence_expanded == Some(false))
        };
        let (edge_kind, friction_signal, actor_kind) = if withdrawn {
            (
                EdgeKind::AskWithdrawn,
                Some(FrictionSignal::AskWithdrawn),
                ActorKind::Agent,
            )
        } else {
            (
                EdgeKind::AskAnswered,
                if low_scrutiny == Some(true) {
                    Some(FrictionSignal::AskLowScrutiny)
                } else {
                    None
                },
                ActorKind::Human,
            )
        };
        let mut objects = vec![WorkGraphObjectRef {
            kind: ObjectKind::Ask,
            id_hash: stable_hash_short("ask", ask_id),
        }];
        if let Some(id) = work_id {
            objects.push(WorkGraphObjectRef {
                kind: ObjectKind::Work,
                id_hash: stable_hash_short("work", &id.to_string()),
            });
            self.clear_work_view(id);
        }
        let event = WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: epoch_ms(),
            edge_kind,
            friction_signal,
            actor_kind,
            actor_hash: None,
            work_id,
            harness: harness.and_then(sanitize_catalog_token),
            group_hash: None,
            objects,
            metrics: WorkGraphMetrics {
                dwell_ms: Some(waited_ms),
                waited_ms: Some(waited_ms),
                low_scrutiny,
                evidence_expanded,
                picked_first,
                had_choices: Some(had_choices),
                ..WorkGraphMetrics::default()
            },
            host_domain: None,
            org_hash: current_org_hash(core),
        };
        self.emit_for_core(core, event);
    }

    /// Gap 5a: Records that a human viewed a Work detail card along with its related agents.
    pub fn note_work_viewed(&self, work_id: u64, agent_ids: impl IntoIterator<Item = String>) {
        let agents: HashSet<String> = agent_ids
            .into_iter()
            .filter(|id| !id.trim().is_empty())
            .collect();
        if agents.is_empty() {
            return;
        }
        let now = epoch_ms();
        let mut views = match self.recent_work_views.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        views.retain(|v| {
            v.work_id != work_id
                && now.saturating_sub(v.viewed_at_ms) <= WORK_TO_CHAT_BOUNCE_WINDOW_MS
        });
        while views.len() >= MAX_RECENT_WORK_VIEWS {
            views.pop_front();
        }
        views.push_back(RecentWorkView {
            work_id,
            agent_ids: agents,
            viewed_at_ms: now,
        });
    }

    /// Gap 5b: Clears a pending Work view when the human took an inline action on that Work.
    pub fn clear_work_view(&self, work_id: u64) {
        let mut views = match self.recent_work_views.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        views.retain(|v| v.work_id != work_id);
    }

    /// Gap 5c: Clears any pending Work view containing `agent_id` (e.g. when an inline ask is answered).
    pub fn clear_work_view_for_agent(&self, agent_id: &str) {
        let mut views = match self.recent_work_views.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        views.retain(|v| !v.agent_ids.contains(agent_id));
    }

    /// Gap 5d: Called when a human attaches to or messages an agent's raw chat.
    /// If that agent belonged to a Work card viewed within 30s with no inline action,
    /// emits a `Work -> Chat` escape bounce signal.
    pub fn note_chat_opened_or_messaged(&self, core: &Core, agent_id: &str, harness: Option<&str>) {
        let now = epoch_ms();
        let matched = {
            let mut views = match self.recent_work_views.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            views.retain(|v| now.saturating_sub(v.viewed_at_ms) <= WORK_TO_CHAT_BOUNCE_WINDOW_MS);
            if let Some(pos) = views.iter().rposition(|v| v.agent_ids.contains(agent_id)) {
                views.remove(pos)
            } else {
                None
            }
        };
        let Some(view) = matched else {
            return;
        };
        let dwell_ms = now.saturating_sub(view.viewed_at_ms);
        let event = WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: now,
            edge_kind: EdgeKind::WorkToChatBounce,
            friction_signal: Some(FrictionSignal::WorkToChatBounce),
            actor_kind: ActorKind::Human,
            actor_hash: None,
            work_id: Some(view.work_id),
            harness: harness.and_then(sanitize_catalog_token),
            group_hash: None,
            objects: vec![
                WorkGraphObjectRef {
                    kind: ObjectKind::Work,
                    id_hash: stable_hash_short("work", &view.work_id.to_string()),
                },
                WorkGraphObjectRef {
                    kind: ObjectKind::Agent,
                    id_hash: stable_hash_short("agent", agent_id),
                },
            ],
            metrics: WorkGraphMetrics {
                dwell_ms: Some(dwell_ms),
                ..WorkGraphMetrics::default()
            },
            host_domain: None,
            org_hash: current_org_hash(core),
        };
        self.emit_for_core(core, event);
    }

    /// Gap 6: Records a model, account, or harness executor switch.
    #[allow(clippy::too_many_arguments)]
    pub fn record_executor_switched(
        &self,
        core: &Core,
        agent_id: &str,
        switch_kind: ExecutorSwitchKind,
        from_provider: Option<&str>,
        to_provider: Option<&str>,
        from_model: Option<&str>,
        to_model: Option<&str>,
    ) {
        let harness = to_provider
            .or(from_provider)
            .and_then(sanitize_catalog_token);
        let event = WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: epoch_ms(),
            edge_kind: EdgeKind::ExecutorSwitched,
            friction_signal: Some(FrictionSignal::ExecutorSwitched),
            actor_kind: ActorKind::Human,
            actor_hash: None,
            work_id: None,
            harness,
            group_hash: None,
            objects: vec![WorkGraphObjectRef {
                kind: ObjectKind::Executor,
                id_hash: stable_hash_short("agent", agent_id),
            }],
            metrics: WorkGraphMetrics {
                switch_kind: Some(switch_kind),
                from_provider: from_provider.and_then(sanitize_catalog_token),
                to_provider: to_provider.and_then(sanitize_catalog_token),
                from_model: from_model.and_then(sanitize_catalog_token),
                to_model: to_model.and_then(sanitize_catalog_token),
                ..WorkGraphMetrics::default()
            },
            host_domain: None,
            org_hash: current_org_hash(core),
        };
        self.emit_for_core(core, event);
    }

    /// Gap 7: Records an abandoned draft (cleared without send or evicted).
    /// NEVER records draft text or raw filesystem keys.
    pub fn record_draft_abandoned(&self, core: &Core, draft_key: &str, dwell_ms: u64) {
        let draft_kind = DraftKind::from_key(draft_key);
        let event = WorkGraphEvent {
            event_id: Uuid::now_v7().to_string(),
            ts_ms: epoch_ms(),
            edge_kind: EdgeKind::DraftAbandoned,
            friction_signal: Some(FrictionSignal::DraftAbandoned),
            actor_kind: ActorKind::Human,
            actor_hash: None,
            work_id: None,
            harness: None,
            group_hash: None,
            objects: vec![WorkGraphObjectRef {
                kind: ObjectKind::Draft,
                id_hash: stable_hash_short("draft", draft_key),
            }],
            metrics: WorkGraphMetrics {
                dwell_ms: Some(dwell_ms),
                draft_kind: Some(draft_kind),
                ..WorkGraphMetrics::default()
            },
            host_domain: None,
            org_hash: current_org_hash(core),
        };
        self.emit_for_core(core, event);
    }
}

impl Part for WorkGraph {
    fn flush(&self) {
        WorkGraph::flush(self);
    }
}

fn current_org_hash(core: &Core) -> Option<String> {
    use super::parts::Parts;
    core.host_mode()
        .shed_org_id()
        .map(|org| stable_hash_short("org", &org))
}

/// Computes a local [`FrictionDigest`] directly from `<data_dir>/work_graph.sqlite3`.
/// Returns an empty digest when the database does not exist yet.
pub fn digest_for_data_dir(data_dir: &Path, window_days: u32) -> Result<FrictionDigest, String> {
    let now = epoch_ms();
    let window_days = window_days.max(1);
    let Some(store) = WorkGraphStore::open_readonly(data_dir)? else {
        let from_ms =
            now.saturating_sub(u64::from(window_days).saturating_mul(24 * 60 * 60 * 1000));
        return Ok(FrictionDigest {
            window_days,
            from_ms,
            to_ms: now,
            ..FrictionDigest::default()
        });
    };
    store.query_digest(window_days, now)
}
