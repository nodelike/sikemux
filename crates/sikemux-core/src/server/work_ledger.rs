//! Canonical E2EE Work Ledger sync engine (Work OS Final Reset Phase 2).
//!
//! Replaces split-brain P2P board mirroring, `PeerTicketV2` fanout, and 72h dead-drop queues
//! with ONE canonical E2EE Work item per collaboration stored on the account server (`work_items`
//! with optimistic CAS + append-only `work_events`) and pushed over `/v1/live` (<100ms).
//!
//! - Zero plaintext on the server: every title, summary, decision, comment, and deliverable is
//!   sealed client-side with domain-separated HKDF-SHA256 + AES-256-GCM under the scope's
//!   `ScopeEpoch` key (`project:<org>:<project>`, `org:<org>`, `space:<space>`, or `personal:<me>`).
//! - Org-first and domain-agnostic (Rule #134): zero hardcoded departments, dev stages, or git/PR
//!   assumptions.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_accounts::live::parse_rfc3339;
use sikemux_accounts::peer::ForwardedAskAction;
use sikemux_accounts::work_ledger::{
    format_work_item_etag, WorkLedgerEventAppendRequest, WorkLedgerEventKind as WireEventKind,
    WorkLedgerInitialEventInput, WorkLedgerItemCreateRequest, WorkLedgerItemUpdateRequest,
    WorkLedgerListQuery, WorkLedgerStatus as WireStatus, WorkLedgerSyncReceipt,
};
use sikemux_accounts::{CanonicalOrgId, ServerId};
use sikemux_calls::baton::BatonResumed;
use sikemux_calls::send_teammate::{
    CancelSendParams, ContinueReceivedChatParams, ForwardAskParams, ReclaimAskParams,
    SendArtifactParams, SendBackAskParams, SendChatParams, SendDeliveryResult, SendHtmlParams,
    SendScreenshotParams, SendTargetsParams, SendTeammateTarget,
};
use sikemux_crypto::work_ledger::{
    open_work_event, open_work_item, seal_work_event, seal_work_item, SealedWorkPayload,
    WorkLedgerKey,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_remote::server::cloud_state::{org_project_scope_id, org_scope_id, CloudStateApi};
use sikemux_remote::server::work_ledger::{
    HttpWorkLedgerClient, WorkLedgerApi, WorkLedgerClientError,
};
use sikemux_view::calls::{CallOutcome, CallResult, PersonCall};
use sikemux_view::teammates::Teammate;
use sikemux_view::work::{BatonHop, WorkLifecycle, WorkState, WorkStreamItem, WorkTrustTier};

use crate::cli::protocol::HarnessRequest;
use crate::server::access::Peer as ClientPeer;
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::kept::Kept;
use crate::server::memory::org_cloud_state;
use crate::server::parts::Parts;
use crate::server::peer::{self, TeammateStatus};
use crate::server::person_calls::{self, TeammateWorkRequest};
use crate::server::remote_state::RemoteParts;
use crate::server::shares;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, CoreError, CoreResult};
use crate::sessions::asked::may_hold_secret;

const FILE: &str = "work-ledger.json";
const BODY_SCHEMA_VERSION: u32 = 1;
const MAX_CAS_ATTEMPTS: usize = 4;
const MAX_TITLE_CHARS: usize = 160;
const MAX_DETAILS_BYTES: usize = 16 * 1024;
const MAX_FILES: usize = 16;
const AGENT_RATE_WINDOW_MS: u64 = 60 * 1000;
const AGENT_RATE_MAX_PER_MIN: usize = 20;

/// Domain-agnostic canonical Work status stored strictly inside the E2EE payload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkLedgerStatus {
    #[default]
    Open,
    InProgress,
    NeedsDecision,
    Blocked,
    Done,
    Cancelled,
}

impl WorkLedgerStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::InProgress => "in_progress",
            Self::NeedsDecision => "needs_decision",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        }
    }

    pub(crate) fn to_wire(self) -> WireStatus {
        match self {
            Self::Open => WireStatus::Open,
            Self::InProgress => WireStatus::InProgress,
            Self::NeedsDecision => WireStatus::NeedsYou,
            Self::Blocked => WireStatus::Waiting,
            Self::Done => WireStatus::Done,
            Self::Cancelled => WireStatus::Cancelled,
        }
    }

    pub(crate) fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "in_progress" | "running" | "accepted" | "started" => Self::InProgress,
            "needs_decision" | "needs_you" | "waiting" => Self::NeedsDecision,
            "blocked" => Self::Blocked,
            "done" | "completed" | "finished" => Self::Done,
            "cancelled" | "declined" | "dropped" => Self::Cancelled,
            _ => Self::Open,
        }
    }
}

/// Human or agent actor inside encrypted Work Ledger records.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkActor {
    pub(crate) member_id: String,
    pub(crate) name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) agent: Option<String>,
}

/// Decision card tracked directly inside a canonical Work item (replaces split forwarded asks).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkLedgerDecision {
    pub(crate) decision_id: String,
    pub(crate) question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) options: Vec<String>,
    pub(crate) requested_by: WorkActor,
    pub(crate) assigned_to_member: String,
    pub(crate) state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) answer_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) answer_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) answered_by: Option<WorkActor>,
    pub(crate) opened_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) answered_at_ms: Option<u64>,
}

/// Deliverable reference attached to a canonical Work item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkLedgerDeliverable {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<String>,
    pub(crate) attached_at_ms: u64,
}

/// Plaintext body encrypted inside `work_items.ciphertext`. Never sent in plaintext to the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkLedgerItemBody {
    pub(crate) schema_version: u32,
    pub(crate) title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) summary: String,
    #[serde(default)]
    pub(crate) status: WorkLedgerStatus,
    #[serde(default)]
    pub(crate) lifecycle: WorkLifecycle,
    pub(crate) scope_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) org_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) project_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) project_name: Option<String>,
    pub(crate) created_by: WorkActor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) owner: Option<WorkActor>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) participants: Vec<WorkActor>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) decisions: Vec<WorkLedgerDecision>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) deliverables: Vec<WorkLedgerDeliverable>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) stage: Option<String>,
    pub(crate) created_at_ms: u64,
    pub(crate) updated_at_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkLedgerEventKind {
    Created,
    StatusChanged,
    Comment,
    DecisionOpened,
    DecisionAnswered,
    DecisionReclaimed,
    DecisionSentBack,
    DeliverableAttached,
    A2aMessage,
}

impl WorkLedgerEventKind {
    pub(crate) fn to_wire(self) -> WireEventKind {
        match self {
            Self::Created => WireEventKind::Created,
            Self::StatusChanged => WireEventKind::StatusChanged,
            Self::Comment | Self::A2aMessage => WireEventKind::Comment,
            Self::DecisionOpened => WireEventKind::DecisionOpened,
            Self::DecisionAnswered | Self::DecisionReclaimed | Self::DecisionSentBack => {
                WireEventKind::DecisionAnswered
            }
            Self::DeliverableAttached => WireEventKind::ArtifactAttached,
        }
    }
}

/// Plaintext body encrypted inside `work_events.ciphertext`. Never sent in plaintext to the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkLedgerEventBody {
    pub(crate) schema_version: u32,
    pub(crate) kind: WorkLedgerEventKind,
    pub(crate) actor: WorkActor,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) status: Option<WorkLedgerStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) decision_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) answer_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) answer_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) deliverable: Option<WorkLedgerDeliverable>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) a2a_thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) a2a_to_agent: Option<String>,
    pub(crate) created_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncedWorkEvent {
    pub(crate) event_id: String,
    pub(crate) seq: u64,
    pub(crate) epoch: u32,
    pub(crate) created_at_ms: u64,
    pub(crate) body: WorkLedgerEventBody,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncedWorkItem {
    pub(crate) work_id: String,
    pub(crate) server_id: String,
    pub(crate) scope_id: String,
    pub(crate) epoch: u32,
    pub(crate) version: u64,
    pub(crate) etag: String,
    pub(crate) last_synced_seq: u64,
    pub(crate) updated_at_ms: u64,
    pub(crate) body: WorkLedgerItemBody,
    #[serde(default)]
    pub(crate) events: Vec<SyncedWorkEvent>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalTaskBinding {
    project: String,
    task_id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ForwardedQuestionBinding {
    work_id: String,
    decision_id: String,
    call_id: String,
    org_id: String,
    member_id: String,
    teammate_name: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredLedger {
    #[serde(default)]
    items: BTreeMap<String, SyncedWorkItem>,
    #[serde(default)]
    task_bindings: BTreeMap<String, LocalTaskBinding>,
    #[serde(default)]
    question_bindings: BTreeMap<String, ForwardedQuestionBinding>,
    #[serde(default)]
    scope_cursors: BTreeMap<String, String>,
}

/// Persisted canonical E2EE Work Ledger mirror owned by `Peer`.
pub(crate) struct WorkLedger {
    kept: Kept,
    state: Mutex<StoredLedger>,
    agent_rate: Mutex<HashMap<String, VecDeque<u64>>>,
}

impl WorkLedger {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let kept = Kept::new(data_dir, FILE);
        let state = Mutex::new(kept.load());
        Self {
            kept,
            state,
            agent_rate: Mutex::default(),
        }
    }

    pub(crate) fn flush_file(&self) {
        self.kept.flush();
    }

    pub(crate) fn check_agent_rate_limit(&self, agent_id: &str) -> Result<(), String> {
        let now = epoch_ms();
        let cutoff = now.saturating_sub(AGENT_RATE_WINDOW_MS);
        let mut rates = self.agent_rate.locked();
        let entry = rates.entry(agent_id.to_owned()).or_default();
        while entry.front().is_some_and(|&ts| ts < cutoff) {
            entry.pop_front();
        }
        if entry.len() >= AGENT_RATE_MAX_PER_MIN {
            return Err(format!(
                "Rate limit exceeded: at most {AGENT_RATE_MAX_PER_MIN} outbound teammate requests per minute per agent."
            ));
        }
        entry.push_back(now);
        Ok(())
    }

    pub(crate) fn upsert_item(&self, item: SyncedWorkItem) {
        let mut state = self.state.locked();
        state.items.insert(item.work_id.clone(), item);
        self.kept.save_soon(&*state);
    }

    pub(crate) fn get_item(&self, work_id: &str) -> Option<SyncedWorkItem> {
        self.state.locked().items.get(work_id).cloned()
    }

    pub(crate) fn items_for_scope(&self, scope_id: &str) -> Vec<SyncedWorkItem> {
        self.state
            .locked()
            .items
            .values()
            .filter(|item| item.scope_id == scope_id)
            .cloned()
            .collect()
    }

    pub(crate) fn bind_local_task(&self, work_id: &str, project: &str, task_id: u64) {
        let mut state = self.state.locked();
        state.task_bindings.insert(
            work_id.to_owned(),
            LocalTaskBinding {
                project: project.to_owned(),
                task_id,
            },
        );
        self.kept.save_soon(&*state);
    }

    pub(crate) fn work_id_for_local_task(&self, project: &str, task_id: u64) -> Option<String> {
        let norm = normalize_folder_key(project);
        self.state
            .locked()
            .task_bindings
            .iter()
            .find_map(|(work_id, binding)| {
                (binding.task_id == task_id && normalize_folder_key(&binding.project) == norm)
                    .then(|| work_id.clone())
            })
    }

    pub(crate) fn purge_org_project(
        &self,
        org_id: &str,
        org_project_id: &str,
        raw_org: &str,
    ) -> bool {
        let mut scope_prefixes = vec![org_project_scope_id(raw_org, org_project_id)];
        if org_id != raw_org {
            scope_prefixes.push(org_project_scope_id(org_id, org_project_id));
        }
        let mut state = self.state.locked();
        let before = state.items.len();
        let removed_ids: HashSet<String> = state
            .items
            .iter()
            .filter(|(_, item)| scope_prefixes.iter().any(|s| s == &item.scope_id))
            .map(|(id, _)| id.clone())
            .collect();
        state.items.retain(|id, _| !removed_ids.contains(id));
        state
            .task_bindings
            .retain(|id, _| !removed_ids.contains(id));
        state
            .question_bindings
            .retain(|_, binding| !removed_ids.contains(&binding.work_id));
        for scope in &scope_prefixes {
            state.scope_cursors.remove(scope);
        }
        let changed = state.items.len() != before;
        if changed {
            self.kept.save_soon(&*state);
        }
        changed
    }

    #[cfg(test)]
    pub(crate) fn save_soon_for_test(&self) {
        let state = self.state.locked();
        self.kept.save_soon(&*state);
    }

    #[cfg(test)]
    pub(crate) fn has_scope_items_for_test(&self, scope_id: &str) -> bool {
        self.state
            .locked()
            .items
            .values()
            .any(|item| item.scope_id == scope_id)
    }
}

/// Abstracts ScopeEpoch key derivation so live `ScopeKeyManager` and deterministic tests share the
/// exact same E2EE sealing, AAD binding, and CAS convergence engine.
pub(crate) trait WorkLedgerKeyProvider: Send + Sync {
    fn write_key<'a>(
        &'a self,
        scope_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = CoreResult<(u32, WorkLedgerKey)>> + Send + 'a>>;

    fn read_key<'a>(
        &'a self,
        scope_id: &'a str,
        epoch: u32,
    ) -> Pin<Box<dyn Future<Output = CoreResult<WorkLedgerKey>> + Send + 'a>>;
}

/// Live ScopeEpoch key provider backed by the server's cached `ScopeKeyManager`.
struct LiveScopeKeyProvider {
    cloud_api: Arc<dyn CloudStateApi>,
    scopes: Arc<tokio::sync::Mutex<sikemux_remote::server::cloud_state::ScopeKeyManager>>,
}

impl WorkLedgerKeyProvider for LiveScopeKeyProvider {
    fn write_key<'a>(
        &'a self,
        scope_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = CoreResult<(u32, WorkLedgerKey)>> + Send + 'a>> {
        Box::pin(async move {
            let mut mgr = self.scopes.lock().await;
            let (epoch, seal_key) = if scope_id.starts_with("project:") {
                let (epoch, epoch_key) = mgr
                    .ensure_org_project_epoch(self.cloud_api.as_ref(), scope_id)
                    .await?;
                (
                    epoch,
                    sikemux_remote::server::cloud_state::ScopeSealKey::Shared(epoch_key),
                )
            } else {
                mgr.active_write_key(self.cloud_api.as_ref(), scope_id)
                    .await?
            };
            let derived = seal_key.derive_work_ledger_key(scope_id, epoch)?;
            Ok((epoch, derived))
        })
    }

    fn read_key<'a>(
        &'a self,
        scope_id: &'a str,
        epoch: u32,
    ) -> Pin<Box<dyn Future<Output = CoreResult<WorkLedgerKey>> + Send + 'a>> {
        Box::pin(async move {
            let mut mgr = self.scopes.lock().await;
            let seal_key = mgr
                .read_key_for_epoch(self.cloud_api.as_ref(), scope_id, epoch)
                .await?;
            seal_key.derive_work_ledger_key(scope_id, epoch)
        })
    }
}

/// Creates ONE canonical E2EE Work item on `api` with its initial encrypted `created` event,
/// and caches the decrypted state in `ledger`.
pub(crate) async fn create_canonical_work(
    api: &dyn WorkLedgerApi,
    keys: &dyn WorkLedgerKeyProvider,
    ledger: &WorkLedger,
    server_id: &str,
    scope_id: &str,
    body: WorkLedgerItemBody,
) -> CoreResult<SyncedWorkItem> {
    let work_id = format!("wrk_{}", uuid::Uuid::now_v7().simple());
    let (epoch, key) = keys.write_key(scope_id).await?;
    let plaintext = serde_json::to_vec(&body)
        .map_err(|err| CoreError::from(format!("serialize work item: {err}")))?;
    let sealed_item = seal_work_item(&key, scope_id, epoch, &work_id, 1, &plaintext)
        .map_err(|err| CoreError::from(format!("seal work item: {err}")))?;

    let initial_event_id = format!("evt_{}", uuid::Uuid::now_v7().simple());
    let initial_event_body = WorkLedgerEventBody {
        schema_version: BODY_SCHEMA_VERSION,
        kind: WorkLedgerEventKind::Created,
        actor: body.created_by.clone(),
        summary: format!("Created {}", body.title),
        text: (!body.summary.is_empty()).then(|| body.summary.clone()),
        status: Some(body.status),
        decision_id: None,
        answer_label: None,
        answer_note: None,
        deliverable: None,
        a2a_thread_id: None,
        a2a_to_agent: None,
        created_at_ms: body.created_at_ms,
    };
    let event_plain = serde_json::to_vec(&initial_event_body)
        .map_err(|err| CoreError::from(format!("serialize work event: {err}")))?;
    let sealed_event = seal_work_event(
        &key,
        scope_id,
        epoch,
        &work_id,
        &initial_event_id,
        &event_plain,
    )
    .map_err(|err| CoreError::from(format!("seal work event: {err}")))?;

    let created = api
        .create_item(&WorkLedgerItemCreateRequest {
            work_id: work_id.clone(),
            scope_id: scope_id.to_owned(),
            epoch,
            status: Some(body.status.to_wire()),
            owner_user_id: body.owner.as_ref().map(|o| o.member_id.clone()),
            requester_user_id: Some(body.created_by.member_id.clone()),
            ciphertext: sealed_item.ciphertext,
            nonce: sealed_item.nonce,
            aad: sealed_item.aad,
            initial_event: Some(WorkLedgerInitialEventInput {
                event_id: initial_event_id.clone(),
                kind: WireEventKind::Created,
                ciphertext: sealed_event.ciphertext,
                nonce: sealed_event.nonce,
                aad: sealed_event.aad,
            }),
        })
        .await
        .map_err(|err| CoreError::from(err.to_string()))?;

    let updated_at_ms = parse_rfc3339(&created.updated_at).unwrap_or(body.updated_at_ms);
    let created_seq = created.latest_event_seq.max(1);
    let synced = SyncedWorkItem {
        work_id: created.work_id.clone(),
        server_id: server_id.to_owned(),
        scope_id: created.scope_id.clone(),
        epoch: created.epoch,
        version: created.version,
        etag: format_work_item_etag(&created.work_id, created.version),
        last_synced_seq: created_seq,
        updated_at_ms,
        body,
        events: vec![SyncedWorkEvent {
            event_id: initial_event_id,
            seq: created_seq,
            epoch: created.epoch,
            created_at_ms: updated_at_ms,
            body: initial_event_body,
        }],
    };
    ledger.upsert_item(synced.clone());
    Ok(synced)
}

/// Updates a canonical E2EE Work item using optimistic CAS (`expectedVersion` + `If-Match`),
/// fetching, decrypting, re-applying `mutate`, and retrying up to 4 times on 409 Conflict.
pub(crate) async fn update_canonical_work_cas<F>(
    api: &dyn WorkLedgerApi,
    keys: &dyn WorkLedgerKeyProvider,
    ledger: &WorkLedger,
    server_id: &str,
    work_id: &str,
    mut mutate: F,
) -> CoreResult<SyncedWorkItem>
where
    F: FnMut(&mut WorkLedgerItemBody),
{
    for attempt in 0..MAX_CAS_ATTEMPTS {
        let current = match ledger.get_item(work_id) {
            Some(cached) if attempt == 0 => cached,
            _ => sync_item_and_events(api, keys, ledger, server_id, work_id).await?,
        };
        let mut next_body = current.body.clone();
        mutate(&mut next_body);
        next_body.updated_at_ms = epoch_ms().max(current.body.updated_at_ms.saturating_add(1));

        let next_version = current.version.saturating_add(1);
        let (write_epoch, write_key) = keys.write_key(&current.scope_id).await?;
        let epoch = write_epoch.max(current.epoch);
        let key = if epoch == write_epoch {
            write_key
        } else {
            keys.read_key(&current.scope_id, epoch).await?
        };
        let plaintext = serde_json::to_vec(&next_body)
            .map_err(|err| CoreError::from(format!("serialize work item: {err}")))?;
        let sealed = seal_work_item(
            &key,
            &current.scope_id,
            epoch,
            work_id,
            next_version,
            &plaintext,
        )
        .map_err(|err| CoreError::from(format!("seal work item: {err}")))?;

        match api
            .update_item(
                work_id,
                &WorkLedgerItemUpdateRequest {
                    expected_version: current.version,
                    epoch,
                    status: Some(next_body.status.to_wire()),
                    owner_user_id: next_body.owner.as_ref().map(|o| o.member_id.clone()),
                    clear_owner: None,
                    requester_user_id: None,
                    ciphertext: sealed.ciphertext,
                    nonce: sealed.nonce,
                    aad: sealed.aad,
                },
            )
            .await
        {
            Ok(updated) => {
                let mut merged = current;
                merged.epoch = updated.epoch;
                merged.version = updated.version;
                merged.etag = format_work_item_etag(&updated.work_id, updated.version);
                merged.updated_at_ms =
                    parse_rfc3339(&updated.updated_at).unwrap_or(next_body.updated_at_ms);
                merged.body = next_body;
                ledger.upsert_item(merged.clone());
                return Ok(merged);
            }
            Err(WorkLedgerClientError::Conflict(_)) if attempt + 1 < MAX_CAS_ATTEMPTS => {
                continue;
            }
            Err(err) => return Err(CoreError::from(err.to_string())),
        }
    }
    Err(CoreError::from(
        "work item CAS conflict persisted after retries",
    ))
}

/// Appends an idempotent encrypted event to `work_id`, optionally applying an atomic CAS snapshot
/// update (`mutate`) in the same transaction on the server.
pub(crate) async fn append_canonical_event<F>(
    api: &dyn WorkLedgerApi,
    keys: &dyn WorkLedgerKeyProvider,
    ledger: &WorkLedger,
    server_id: &str,
    work_id: &str,
    event_id: Option<String>,
    event_body: WorkLedgerEventBody,
    mut mutate: Option<F>,
) -> CoreResult<SyncedWorkItem>
where
    F: FnMut(&mut WorkLedgerItemBody),
{
    let event_id = event_id.unwrap_or_else(|| format!("evt_{}", uuid::Uuid::now_v7().simple()));
    for attempt in 0..MAX_CAS_ATTEMPTS {
        let current = match ledger.get_item(work_id) {
            Some(cached) if attempt == 0 => cached,
            _ => sync_item_and_events(api, keys, ledger, server_id, work_id).await?,
        };
        let (write_epoch, write_key) = keys.write_key(&current.scope_id).await?;
        let epoch = write_epoch.max(current.epoch);
        let key = if epoch == write_epoch {
            write_key
        } else {
            keys.read_key(&current.scope_id, epoch).await?
        };

        let event_plain = serde_json::to_vec(&event_body)
            .map_err(|err| CoreError::from(format!("serialize work event: {err}")))?;
        let sealed_event = seal_work_event(
            &key,
            &current.scope_id,
            epoch,
            work_id,
            &event_id,
            &event_plain,
        )
        .map_err(|err| CoreError::from(format!("seal work event: {err}")))?;

        let (item_update, updated_body) = if let Some(ref mut f) = mutate {
            let mut next_body = current.body.clone();
            f(&mut next_body);
            next_body.updated_at_ms = epoch_ms().max(current.body.updated_at_ms.saturating_add(1));
            let next_version = current.version.saturating_add(1);
            let item_plain = serde_json::to_vec(&next_body)
                .map_err(|err| CoreError::from(format!("serialize work item: {err}")))?;
            let sealed_item = seal_work_item(
                &key,
                &current.scope_id,
                epoch,
                work_id,
                next_version,
                &item_plain,
            )
            .map_err(|err| CoreError::from(format!("seal work item: {err}")))?;
            (
                Some(WorkLedgerItemUpdateRequest {
                    expected_version: current.version,
                    epoch,
                    status: Some(next_body.status.to_wire()),
                    owner_user_id: next_body.owner.as_ref().map(|o| o.member_id.clone()),
                    clear_owner: None,
                    requester_user_id: None,
                    ciphertext: sealed_item.ciphertext,
                    nonce: sealed_item.nonce,
                    aad: sealed_item.aad,
                }),
                Some(next_body),
            )
        } else {
            (None, None)
        };

        match api
            .append_event(
                work_id,
                &WorkLedgerEventAppendRequest {
                    event_id: event_id.clone(),
                    epoch,
                    kind: event_body.kind.to_wire(),
                    ciphertext: sealed_event.ciphertext,
                    nonce: sealed_event.nonce,
                    aad: sealed_event.aad,
                    item_update,
                },
            )
            .await
        {
            Ok(resp) => {
                let mut merged = current;
                if let Some(next_body) = updated_body {
                    merged.epoch = resp.item.epoch;
                    merged.version = resp.item.version;
                    merged.etag = format_work_item_etag(&resp.item.work_id, resp.item.version);
                    merged.updated_at_ms =
                        parse_rfc3339(&resp.item.updated_at).unwrap_or(next_body.updated_at_ms);
                    merged.body = next_body;
                }
                if !merged
                    .events
                    .iter()
                    .any(|existing| existing.event_id == resp.event.event_id)
                {
                    let ev_ms =
                        parse_rfc3339(&resp.event.created_at).unwrap_or(event_body.created_at_ms);
                    merged.events.push(SyncedWorkEvent {
                        event_id: resp.event.event_id,
                        seq: resp.event.seq,
                        epoch: resp.event.epoch,
                        created_at_ms: ev_ms,
                        body: event_body.clone(),
                    });
                    merged.events.sort_by_key(|ev| ev.seq);
                }
                merged.last_synced_seq = merged.last_synced_seq.max(resp.event.seq);
                ledger.upsert_item(merged.clone());
                return Ok(merged);
            }
            Err(WorkLedgerClientError::Conflict(_)) if attempt + 1 < MAX_CAS_ATTEMPTS => {
                continue;
            }
            Err(err) => return Err(CoreError::from(err.to_string())),
        }
    }
    Err(CoreError::from(
        "work event CAS conflict persisted after retries",
    ))
}

/// Fetches latest encrypted item snapshot + incremental encrypted events after `last_synced_seq`,
/// decrypts them using `ScopeEpoch` keys, and updates `ledger`.
pub(crate) async fn sync_item_and_events(
    api: &dyn WorkLedgerApi,
    keys: &dyn WorkLedgerKeyProvider,
    ledger: &WorkLedger,
    server_id: &str,
    work_id: &str,
) -> CoreResult<SyncedWorkItem> {
    let wire_item = api
        .get_item(work_id)
        .await
        .map_err(|err| CoreError::from(err.to_string()))?;
    let item_key = keys.read_key(&wire_item.scope_id, wire_item.epoch).await?;
    let sealed_item = SealedWorkPayload {
        ciphertext: wire_item.ciphertext.clone(),
        nonce: wire_item.nonce.clone(),
        aad: wire_item.aad.clone(),
    };
    let item_plain = open_work_item(
        &item_key,
        &wire_item.scope_id,
        wire_item.epoch,
        &wire_item.work_id,
        wire_item.version,
        &sealed_item,
    )
    .map_err(|err| CoreError::from(format!("open work item {}: {err}", wire_item.work_id)))?;
    let body: WorkLedgerItemBody = serde_json::from_slice(&item_plain)
        .map_err(|err| CoreError::from(format!("parse work item body: {err}")))?;

    let existing = ledger.get_item(work_id);
    let mut events = existing
        .as_ref()
        .map(|e| e.events.clone())
        .unwrap_or_default();
    let mut after_seq = existing.as_ref().map_or(0, |e| e.last_synced_seq);

    loop {
        let page = api
            .list_events(work_id, (after_seq > 0).then_some(after_seq), Some(100))
            .await
            .map_err(|err| CoreError::from(err.to_string()))?;
        for wire_ev in page.events {
            let ev_key = keys.read_key(&wire_ev.scope_id, wire_ev.epoch).await?;
            let sealed_ev = SealedWorkPayload {
                ciphertext: wire_ev.ciphertext.clone(),
                nonce: wire_ev.nonce.clone(),
                aad: wire_ev.aad.clone(),
            };
            let ev_plain = open_work_event(
                &ev_key,
                &wire_ev.scope_id,
                wire_ev.epoch,
                &wire_ev.work_id,
                &wire_ev.event_id,
                &sealed_ev,
            )
            .map_err(|err| {
                CoreError::from(format!("open work event {}: {err}", wire_ev.event_id))
            })?;
            let ev_body: WorkLedgerEventBody = serde_json::from_slice(&ev_plain)
                .map_err(|err| CoreError::from(format!("parse work event body: {err}")))?;
            if !events.iter().any(|e| e.event_id == wire_ev.event_id) {
                let ev_ms = parse_rfc3339(&wire_ev.created_at).unwrap_or(ev_body.created_at_ms);
                events.push(SyncedWorkEvent {
                    event_id: wire_ev.event_id,
                    seq: wire_ev.seq,
                    epoch: wire_ev.epoch,
                    created_at_ms: ev_ms,
                    body: ev_body,
                });
            }
            after_seq = after_seq.max(wire_ev.seq);
        }
        if !page.has_more {
            break;
        }
    }
    events.sort_by_key(|ev| ev.seq);

    let updated_at_ms = parse_rfc3339(&wire_item.updated_at).unwrap_or(body.updated_at_ms);
    let synced = SyncedWorkItem {
        work_id: wire_item.work_id.clone(),
        server_id: server_id.to_owned(),
        scope_id: wire_item.scope_id,
        epoch: wire_item.epoch,
        version: wire_item.version,
        etag: format_work_item_etag(&wire_item.work_id, wire_item.version),
        last_synced_seq: after_seq,
        updated_at_ms,
        body,
        events,
    };
    ledger.upsert_item(synced.clone());
    Ok(synced)
}

/// Syncs all changed items in `scope_id` since the stored cursor.
pub(crate) async fn sync_scope(
    api: &dyn WorkLedgerApi,
    keys: &dyn WorkLedgerKeyProvider,
    ledger: &WorkLedger,
    server_id: &str,
    scope_id: &str,
) -> CoreResult<Vec<SyncedWorkItem>> {
    let since = ledger.state.locked().scope_cursors.get(scope_id).cloned();
    let list = api
        .list_items(
            scope_id,
            &WorkLedgerListQuery {
                since,
                limit: Some(100),
                ..Default::default()
            },
        )
        .await
        .map_err(|err| CoreError::from(err.to_string()))?;
    let mut synced = Vec::with_capacity(list.items.len());
    for item in list.items {
        match sync_item_and_events(api, keys, ledger, server_id, &item.work_id).await {
            Ok(one) => synced.push(one),
            Err(err) => {
                eprintln!(
                    "sikemux core: work ledger skipped unreadable item {} in {scope_id}: {err}",
                    item.work_id
                );
            }
        }
    }
    if !list.server_time.is_empty() {
        let mut state = ledger.state.locked();
        state
            .scope_cursors
            .insert(scope_id.to_owned(), list.server_time);
        ledger.kept.save_soon(&*state);
    }
    Ok(synced)
}

/// Handles `/v1/live` `work_ledger.changed` receipts (or empty catch-up on reconnect) in <100ms.
pub(crate) fn on_live_receipts(
    core: &Arc<Core>,
    server_id: ServerId,
    receipts: Vec<WorkLedgerSyncReceipt>,
) {
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let Some((cloud_api, server, scopes)) =
            org_cloud_state::session_for_server(&core, &server_id).await
        else {
            return;
        };
        let api = HttpWorkLedgerClient::new(server.clone());
        let keys = LiveScopeKeyProvider { cloud_api, scopes };
        let server_str = server_id.as_str();

        if receipts.is_empty() {
            for scope_id in active_scopes_for_server(&core, &server_id) {
                if let Ok(items) =
                    sync_scope(&api, &keys, &core.peer().ledger, server_str, &scope_id).await
                {
                    for item in items {
                        reconcile_synced_item_into_core(&core, &item).await;
                    }
                }
            }
        } else {
            let mut seen = HashSet::new();
            for receipt in receipts {
                if !seen.insert(receipt.work_id.clone()) {
                    continue;
                }
                if let Ok(item) = sync_item_and_events(
                    &api,
                    &keys,
                    &core.peer().ledger,
                    server_str,
                    &receipt.work_id,
                )
                .await
                {
                    reconcile_synced_item_into_core(&core, &item).await;
                }
            }
        }
        core.changed(What::Read(Topic::Boards));
        core.changed(What::View);
    });
}

fn active_scopes_for_server(core: &Core, server_id: &ServerId) -> Vec<String> {
    let mut scopes = Vec::new();
    let mut seen = HashSet::new();
    for project in core.workspaces().projects() {
        if let Some(link) = project.org_project.as_ref().filter(|l| l.is_active()) {
            if let Some((server, raw_org)) = core.servers().for_org_str(&link.org_id) {
                if server.server_id == *server_id {
                    let scope = org_project_scope_id(raw_org.as_str(), &link.org_project_id);
                    if seen.insert(scope.clone()) {
                        scopes.push(scope);
                    }
                }
            }
        }
    }
    if let Some(server) = core.servers().get(server_id) {
        if let Some(orgs) = server.account.orgs() {
            for org in orgs.iter().filter(|o| o.active) {
                let raw = org.id.rsplit_once(':').map_or(org.id.as_str(), |(_, r)| r);
                let scope = org_scope_id(raw);
                if seen.insert(scope.clone()) {
                    scopes.push(scope);
                }
            }
        }
    }
    scopes
}

async fn reconcile_synced_item_into_core(core: &Arc<Core>, item: &SyncedWorkItem) {
    let my_member = my_member_id_for_org(core, &item.body.org_id);
    // 1) Deliver any newly answered decisions back to our local waiting agent question.
    let matching_bindings: Vec<(String, ForwardedQuestionBinding)> = {
        let state = core.peer().ledger.state.locked();
        state
            .question_bindings
            .iter()
            .filter(|(_, b)| b.work_id == item.work_id)
            .map(|(qid, b)| (qid.clone(), b.clone()))
            .collect()
    };
    for (question_id, binding) in matching_bindings {
        let Some(decision) = item
            .body
            .decisions
            .iter()
            .find(|d| d.decision_id == binding.decision_id)
        else {
            continue;
        };
        if decision.state == "answered" {
            let answer_text = decision
                .answer_label
                .clone()
                .or_else(|| decision.answer_note.clone())
                .unwrap_or_else(|| "Answered".to_owned());
            let _ = super::questions::answer(
                core,
                sikemux_calls::questions::AnswerParams {
                    id: question_id.clone(),
                    answer: Some(answer_text),
                    answered_by: Some(binding.teammate_name.clone()),
                    ..Default::default()
                },
            )
            .await;
            person_calls::set_outcome(
                core,
                &binding.call_id,
                CallOutcome {
                    result: CallResult::Heard,
                    healthy: None,
                    roll_back: false,
                    why: None,
                    at: epoch_ms(),
                },
            );
            let mut state = core.peer().ledger.state.locked();
            state.question_bindings.remove(&question_id);
            core.peer().ledger.kept.save_soon(&*state);
        }
    }

    // 2) Surface any open decision addressed to us in our Story Deck (linked to the canonical work_id).
    if let Some(me) = my_member.as_deref() {
        let folder = local_folder_for_item(core, item).unwrap_or_default();
        for decision in &item.body.decisions {
            if decision.state == "open" && decision.assigned_to_member == me {
                let request_id = format!("ledger:{}:{}", item.work_id, decision.decision_id);
                let _ = person_calls::raise_teammate_work_request(
                    core,
                    TeammateWorkRequest {
                        project: folder.clone(),
                        request_id,
                        title: decision
                            .title
                            .clone()
                            .unwrap_or_else(|| item.body.title.clone()),
                        question: decision.question.clone(),
                        details: (!item.body.summary.is_empty()).then(|| item.body.summary.clone()),
                        from_person: Teammate {
                            member: decision.requested_by.member_id.clone(),
                            name: decision.requested_by.name.clone(),
                            picture: None,
                            you: false,
                        },
                        from_note: None,
                        from_agent: decision.requested_by.agent.clone(),
                        pages: Vec::new(),
                        files: item.body.files.clone(),
                    },
                );
            }
        }
    }
}

/// Projects synced canonical E2EE Work Ledger items for `folder` into `WorkStreamItem`s so sender
/// and receiver share ONE live Work item in `WorkStreamView` and `WorkFeed`.
pub(crate) fn projected_items(core: &Core, folder: &str, now_ms: u64) -> Vec<WorkStreamItem> {
    let scope_ids = scope_ids_for_folder(core, folder);
    if scope_ids.is_empty() {
        return Vec::new();
    }
    let state = core.peer().ledger.state.locked();
    let my_member = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|p| normalize_folder_key(&p.path.to_string_lossy()) == normalize_folder_key(folder))
        .and_then(|p| p.org_project.map(|l| l.org_id))
        .or_else(|| shares::shared_with(core, folder))
        .and_then(|org| my_member_id_for_org(core, &org));

    let mut out = Vec::new();
    for item in state.items.values() {
        if !scope_ids.contains(&item.scope_id) {
            continue;
        }
        if state.task_bindings.contains_key(&item.work_id) {
            continue;
        }
        out.push(project_single_item(item, my_member.as_deref(), now_ms));
    }
    out
}

fn project_single_item(
    item: &SyncedWorkItem,
    my_member: Option<&str>,
    now_ms: u64,
) -> WorkStreamItem {
    let has_open_decision_for_me = my_member.is_some_and(|me| {
        item.body
            .decisions
            .iter()
            .any(|d| d.state == "open" && d.assigned_to_member == me)
    });
    let work_state = if has_open_decision_for_me {
        WorkState::NeedsYou
    } else {
        match item.body.status {
            WorkLedgerStatus::Open | WorkLedgerStatus::InProgress => {
                if item
                    .body
                    .owner
                    .as_ref()
                    .is_some_and(|o| Some(o.member_id.as_str()) != my_member)
                {
                    WorkState::WithOthers
                } else {
                    WorkState::Running
                }
            }
            WorkLedgerStatus::NeedsDecision => WorkState::WithOthers,
            WorkLedgerStatus::Blocked => WorkState::BlockedExternal,
            WorkLedgerStatus::Done | WorkLedgerStatus::Cancelled => WorkState::Done,
        }
    };
    let done_today = work_state.is_done()
        && now_ms.saturating_sub(item.updated_at_ms) < sikemux_view::work::MS_PER_DAY;
    let one_line_summary = item
        .events
        .last()
        .map(|ev| ev.body.summary.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if item.body.summary.trim().is_empty() {
                format!("Shared work ({})", item.body.status.as_str())
            } else {
                item.body.summary.chars().take(140).collect()
            }
        });
    let baton_history: Vec<BatonHop> = item
        .events
        .iter()
        .map(|ev| BatonHop {
            actor: ev.body.actor.name.clone(),
            agent: ev.body.actor.agent.is_some(),
            through: ev.body.actor.agent.clone(),
            at: ev.created_at_ms,
            summary: ev.body.summary.clone(),
            kind: None,
            from_group: None,
            to_group: None,
        })
        .collect();
    let mut projected = WorkStreamItem {
        id: format!("ledger:{}", item.work_id),
        task_id: None,
        title: item.body.title.clone(),
        state: work_state,
        done_today,
        one_line_summary,
        details: (!item.body.summary.trim().is_empty()).then(|| item.body.summary.clone()),
        external_url: None,
        owner: item.body.owner.as_ref().map(|o| o.name.clone()),
        owner_agent: item.body.owner.as_ref().is_some_and(|o| o.agent.is_some()),
        owner_through: item.body.owner.as_ref().and_then(|o| o.agent.clone()),
        requester: Some(item.body.created_by.name.clone()),
        requester_agent: item.body.created_by.agent.is_some(),
        trust_tier: WorkTrustTier::Internal,
        group: item.body.group.clone(),
        stage: item.body.stage.clone(),
        ask_id: None,
        linked_ask_ids: Vec::new(),
        quick_actions: Vec::new(),
        proof_summary: None,
        grade: None,
        artifact_ids: item
            .body
            .deliverables
            .iter()
            .map(|d| d.id.clone())
            .collect(),
        external_blocker: None,
        external_blockers: Vec::new(),
        wait_barriers: Vec::new(),
        internal_wait: None,
        baton_history,
        lifecycle: item.body.lifecycle,
        standing: None,
        trigger_count: 0,
        rule_count: 0,
        suggested_rule_count: 0,
        triggers: Vec::new(),
        rules: Vec::new(),
        execution_host: None,
        with: None,
        updated_at: item.updated_at_ms,
        created_at: item.body.created_at_ms,
    };
    projected.with = projected.derived_with();
    projected
}

// ---------------------------------------------------------------------------
// Production entry points replacing legacy peer_work.rs & peer_send.rs
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct ResolvedAgentTeammate {
    pub(crate) org: String,
    pub(crate) person: Teammate,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub(crate) struct A2ATarget {
    pub(crate) org: String,
    pub(crate) local_project_id: Option<String>,
    pub(crate) member: String,
    pub(crate) hosts: Vec<String>,
    pub(crate) server_id: Option<ServerId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum A2ADeliveryMethod {
    Ledger,
}

impl A2ADeliveryMethod {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Ledger => "work_ledger",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct A2ASendResult {
    pub(crate) delivery: A2ADeliveryMethod,
    pub(crate) recipient_online: bool,
    pub(crate) work_id: String,
}

pub(crate) fn resolve_agent_teammate(
    core: &Core,
    project: &str,
    target_name: &str,
) -> Result<ResolvedAgentTeammate, String> {
    let trimmed = target_name.trim().trim_start_matches('@');
    if trimmed.is_empty() {
        return Err("teammate name is required".into());
    }
    let teammates = peer::teammates_of(core, project);
    let matched: Vec<_> = teammates
        .iter()
        .filter(|tm| {
            tm.person.member.eq_ignore_ascii_case(trimmed)
                || tm.ask_target.eq_ignore_ascii_case(trimmed)
                || tm.person.name.eq_ignore_ascii_case(trimmed)
                || first_name(&tm.person.name).eq_ignore_ascii_case(trimmed)
        })
        .collect();
    if matched.is_empty() {
        return Err(format!("No org teammate matching `{trimmed}` was found."));
    }
    if matched.len() > 1 {
        let names: Vec<String> = matched.iter().map(|tm| tm.person.name.clone()).collect();
        return Err(format!(
            "More than one teammate matches `{trimmed}`: {}. Be more specific.",
            names.join(", ")
        ));
    }
    let Some(&tm) = matched.first() else {
        return Err(format!("No org teammate matching `{trimmed}` was found."));
    };
    Ok(ResolvedAgentTeammate {
        org: tm.org_id.clone(),
        person: tm.person.clone(),
    })
}

pub(crate) fn check_agent_egress_and_rate_limit(
    core: &Core,
    agent_id: &str,
    texts: &[&str],
) -> Result<(), String> {
    for text in texts {
        if !text.is_empty() && may_hold_secret(text) {
            return Err(
                "Refused: outbound teammate content looks like it may contain a secret.".into(),
            );
        }
    }
    core.peer().ledger.check_agent_rate_limit(agent_id)
}

pub(crate) fn bind_task_to_work_request(core: &Core, work_id: &str, project: &str, task_id: u64) {
    let trimmed = work_id.trim();
    if trimmed.is_empty() {
        return;
    }
    core.peer()
        .ledger
        .bind_local_task(trimmed, project, task_id);
}

pub(crate) fn on_task_done(core: &Core, project: &str, task_id: u64, result: Option<&str>) {
    let Some(work_id) = core.peer().ledger.work_id_for_local_task(project, task_id) else {
        return;
    };
    let Some(core) = core.arc() else {
        return;
    };
    let summary = result
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(240).collect::<String>())
        .unwrap_or_else(|| format!("Completed task #{task_id}"));
    sikemux_base::runtime::spawn_task(async move {
        let Some(cached) = core.peer().ledger.get_item(&work_id) else {
            return;
        };
        let Some((api, keys, server_id)) = live_client_for_org(&core, &cached.body.org_id).await
        else {
            return;
        };
        let actor = local_actor(&core, &cached.body.org_id, None);
        let event = WorkLedgerEventBody {
            schema_version: BODY_SCHEMA_VERSION,
            kind: WorkLedgerEventKind::StatusChanged,
            actor,
            summary: summary.clone(),
            text: Some(summary),
            status: Some(WorkLedgerStatus::Done),
            decision_id: None,
            answer_label: None,
            answer_note: None,
            deliverable: None,
            a2a_thread_id: None,
            a2a_to_agent: None,
            created_at_ms: epoch_ms(),
        };
        let _ = append_canonical_event(
            api.as_ref(),
            keys.as_ref(),
            &core.peer().ledger,
            &server_id,
            &work_id,
            None,
            event,
            Some(|body: &mut WorkLedgerItemBody| {
                body.status = WorkLedgerStatus::Done;
            }),
        )
        .await;
        core.changed(What::Read(Topic::Boards));
    });
}

pub(crate) async fn work_request_call_answered(
    core: &Arc<Core>,
    call: &PersonCall,
    key: &str,
    typed: Option<String>,
) {
    person_calls::set_outcome(
        core,
        &call.id,
        CallOutcome {
            result: CallResult::Heard,
            healthy: None,
            roll_back: false,
            why: None,
            at: epoch_ms(),
        },
    );
    let Some(rest) = key.strip_prefix("ledger:") else {
        return;
    };
    let Some((work_id, decision_id)) = rest.split_once(':') else {
        return;
    };
    let Some(cached) = core.peer().ledger.get_item(work_id) else {
        return;
    };
    let Some((api, keys, server_id)) = live_client_for_org(core, &cached.body.org_id).await else {
        return;
    };
    let answer_label = call
        .answer
        .as_ref()
        .and_then(|a| a.option.clone().or_else(|| a.words.clone()));
    let answer_note = typed.or_else(|| call.answer.as_ref().and_then(|a| a.note.clone()));
    let declined = answer_label
        .as_deref()
        .is_some_and(|l| l.eq_ignore_ascii_case("decline"));
    let actor = local_actor(core, &cached.body.org_id, None);
    let decision_id_owned = decision_id.to_owned();
    let label_clone = answer_label.clone();
    let note_clone = answer_note.clone();
    let actor_clone = actor.clone();
    let event = WorkLedgerEventBody {
        schema_version: BODY_SCHEMA_VERSION,
        kind: WorkLedgerEventKind::DecisionAnswered,
        actor,
        summary: format!(
            "Answered decision: {}",
            answer_label.as_deref().unwrap_or("replied")
        ),
        text: answer_note.clone(),
        status: Some(if declined {
            WorkLedgerStatus::Cancelled
        } else {
            WorkLedgerStatus::InProgress
        }),
        decision_id: Some(decision_id_owned.clone()),
        answer_label: answer_label.clone(),
        answer_note: answer_note.clone(),
        deliverable: None,
        a2a_thread_id: None,
        a2a_to_agent: None,
        created_at_ms: epoch_ms(),
    };
    let _ = append_canonical_event(
        api.as_ref(),
        keys.as_ref(),
        &core.peer().ledger,
        &server_id,
        work_id,
        None,
        event,
        Some(move |body: &mut WorkLedgerItemBody| {
            let now = epoch_ms();
            if let Some(d) = body
                .decisions
                .iter_mut()
                .find(|d| d.decision_id == decision_id_owned)
            {
                d.state = "answered".to_owned();
                d.answer_label = label_clone.clone();
                d.answer_note = note_clone.clone();
                d.answered_by = Some(actor_clone.clone());
                d.answered_at_ms = Some(now);
            }
            body.status = if declined {
                WorkLedgerStatus::Cancelled
            } else {
                WorkLedgerStatus::InProgress
            };
        }),
    )
    .await;
    core.changed(What::Read(Topic::Boards));
}

/// Agent tool `agent.teammate`: creates or updates ONE canonical E2EE Work item in the shared org
/// or org-project scope — zero split copies, zero dead-drops, zero fake "queued" states.
pub(crate) async fn agent_teammate_tool(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let agent_id = request.agent_id.clone().unwrap_or_default();
    let project = super::caller::project_of(core, request);
    let to_raw = request
        .params
        .get("to")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "`to` teammate name is required".to_owned())?;
    let target = resolve_agent_teammate(core, &project, to_raw)?;
    let kind = request
        .params
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("work_request")
        .trim()
        .to_ascii_lowercase();
    let title_raw = request
        .params
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Shared work")
        .trim();
    let details_raw = request
        .params
        .get("details")
        .or_else(|| request.params.get("note"))
        .or_else(|| request.params.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if details_raw.len() > MAX_DETAILS_BYTES {
        return Err(format!("details must be at most {MAX_DETAILS_BYTES} bytes"));
    }
    check_agent_egress_and_rate_limit(core, &agent_id, &[title_raw, details_raw])?;

    let (api, keys, server_id) = live_client_for_org(core, &target.org)
        .await
        .ok_or_else(|| {
            "Cloud State E2EE session is not unlocked for this organization; sign in and unlock Cloud State first."
                .to_owned()
        })?;
    let scope_id = canonical_scope_for_project(core, &project, &target.org)
        .ok_or_else(|| "Could not resolve an authorized org scope for this project.".to_owned())?;

    let files: Vec<String> = request
        .params
        .get("files")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !may_hold_secret(s))
                .take(MAX_FILES)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let agent_name = core.names().name(&agent_id);
    let actor = local_actor(core, &target.org, agent_name);

    if let Some(existing_work_id) = request
        .params
        .get("workId")
        .or_else(|| request.params.get("workRequestId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let next_status = request
            .params
            .get("status")
            .and_then(Value::as_str)
            .map(WorkLedgerStatus::parse);
        let event = WorkLedgerEventBody {
            schema_version: BODY_SCHEMA_VERSION,
            kind: if next_status.is_some() {
                WorkLedgerEventKind::StatusChanged
            } else {
                WorkLedgerEventKind::Comment
            },
            actor,
            summary: if !details_raw.is_empty() {
                details_raw.chars().take(160).collect()
            } else {
                title_raw.chars().take(160).collect()
            },
            text: (!details_raw.is_empty()).then(|| details_raw.to_owned()),
            status: next_status,
            decision_id: None,
            answer_label: None,
            answer_note: None,
            deliverable: None,
            a2a_thread_id: None,
            a2a_to_agent: None,
            created_at_ms: epoch_ms(),
        };
        let synced = append_canonical_event(
            api.as_ref(),
            keys.as_ref(),
            &core.peer().ledger,
            &server_id,
            existing_work_id,
            None,
            event,
            Some(|body: &mut WorkLedgerItemBody| {
                if let Some(st) = next_status {
                    body.status = st;
                }
            }),
        )
        .await
        .map_err(|err| err.to_string())?;
        core.changed(What::Read(Topic::Boards));
        return Ok(json!({
            "workId": synced.work_id,
            "scopeId": synced.scope_id,
            "version": synced.version,
            "delivered": true,
            "teammate": target.person.name,
            "status": synced.body.status.as_str(),
        }));
    }

    let now = epoch_ms();
    let title: String = if title_raw.is_empty() {
        "Shared work".to_owned()
    } else {
        title_raw.chars().take(MAX_TITLE_CHARS).collect()
    };
    let owner = WorkActor {
        member_id: target.person.member.clone(),
        name: target.person.name.clone(),
        agent: None,
    };
    let decision = (kind == "work_request").then(|| WorkLedgerDecision {
        decision_id: format!("dec_{}", uuid::Uuid::now_v7().simple()),
        question: if details_raw.is_empty() {
            title.clone()
        } else {
            details_raw.to_owned()
        },
        title: Some(title.clone()),
        options: vec!["Accept".into(), "Decline".into()],
        requested_by: actor.clone(),
        assigned_to_member: target.person.member.clone(),
        state: "open".to_owned(),
        answer_label: None,
        answer_note: None,
        answered_by: None,
        opened_at_ms: now,
        answered_at_ms: None,
    });
    let body = WorkLedgerItemBody {
        schema_version: BODY_SCHEMA_VERSION,
        title,
        summary: details_raw.to_owned(),
        status: if decision.is_some() {
            WorkLedgerStatus::NeedsDecision
        } else {
            WorkLedgerStatus::Open
        },
        lifecycle: WorkLifecycle::Finite,
        scope_id: scope_id.clone(),
        org_id: target.org.clone(),
        project_key: shares::share_keys(core, Path::new(&project))
            .into_iter()
            .next(),
        project_name: Path::new(&project)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned),
        created_by: actor.clone(),
        owner: Some(owner.clone()),
        participants: vec![actor, owner],
        decisions: decision.into_iter().collect(),
        deliverables: Vec::new(),
        files,
        group: None,
        stage: None,
        created_at_ms: now,
        updated_at_ms: now,
    };
    let synced = create_canonical_work(
        api.as_ref(),
        keys.as_ref(),
        &core.peer().ledger,
        &server_id,
        &scope_id,
        body,
    )
    .await
    .map_err(|err| err.to_string())?;
    core.changed(What::Read(Topic::Boards));
    Ok(json!({
        "workId": synced.work_id,
        "workRequestId": synced.work_id,
        "scopeId": synced.scope_id,
        "version": synced.version,
        "delivered": true,
        "queued": false,
        "teammate": target.person.name,
        "status": synced.body.status.as_str(),
    }))
}

pub(crate) async fn forward_ask_for_agent(
    core: &Arc<Core>,
    call: PersonCall,
    org: String,
    member: String,
    note: Option<String>,
    agent_id: Option<&str>,
    question_id: Option<String>,
) -> CoreResult<SendDeliveryResult> {
    let (api, keys, server_id) = live_client_for_org(core, &org)
        .await
        .ok_or_else(|| CoreError::from("Cloud State E2EE session is not unlocked for this org"))?;
    let scope_id = canonical_scope_for_project(core, &call.project, &org)
        .ok_or_else(|| CoreError::from("could not resolve org scope for ask"))?;
    let teammate = peer::member_teammate(core, &org, &member).unwrap_or_else(|| Teammate {
        member: member.clone(),
        name: member.clone(),
        picture: None,
        you: false,
    });
    let now = epoch_ms();
    let actor = local_actor(core, &org, agent_id.and_then(|id| core.names().name(id)));
    let decision_id = format!("dec_{}", uuid::Uuid::now_v7().simple());
    let decision = WorkLedgerDecision {
        decision_id: decision_id.clone(),
        question: call.question.clone(),
        title: call.title.clone(),
        options: call.options.iter().map(|o| o.label.clone()).collect(),
        requested_by: actor.clone(),
        assigned_to_member: member.clone(),
        state: "open".to_owned(),
        answer_label: None,
        answer_note: None,
        answered_by: None,
        opened_at_ms: now,
        answered_at_ms: None,
    };
    let owner = WorkActor {
        member_id: member.clone(),
        name: teammate.name.clone(),
        agent: None,
    };
    let body = WorkLedgerItemBody {
        schema_version: BODY_SCHEMA_VERSION,
        title: call
            .title
            .clone()
            .unwrap_or_else(|| call.question.chars().take(MAX_TITLE_CHARS).collect()),
        summary: note.unwrap_or_else(|| call.question.clone()),
        status: WorkLedgerStatus::NeedsDecision,
        lifecycle: WorkLifecycle::Finite,
        scope_id: scope_id.clone(),
        org_id: org.clone(),
        project_key: shares::share_keys(core, Path::new(&call.project))
            .into_iter()
            .next(),
        project_name: Path::new(&call.project)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned),
        created_by: actor.clone(),
        owner: Some(owner.clone()),
        participants: vec![actor, owner],
        decisions: vec![decision],
        deliverables: Vec::new(),
        files: Vec::new(),
        group: None,
        stage: None,
        created_at_ms: now,
        updated_at_ms: now,
    };
    let synced = create_canonical_work(
        api.as_ref(),
        keys.as_ref(),
        &core.peer().ledger,
        &server_id,
        &scope_id,
        body,
    )
    .await?;

    if let Some(question_id) = question_id {
        let mut state = core.peer().ledger.state.locked();
        state.question_bindings.insert(
            question_id,
            ForwardedQuestionBinding {
                work_id: synced.work_id.clone(),
                decision_id,
                call_id: call.id.clone(),
                org_id: org,
                member_id: member,
                teammate_name: teammate.name.clone(),
            },
        );
        core.peer().ledger.kept.save_soon(&*state);
    }
    core.changed(What::Read(Topic::Boards));
    Ok(SendDeliveryResult {
        delivered: true,
        queued: false,
        teammate_name: teammate.name,
        item_id: Some(synced.work_id),
    })
}

pub(crate) fn reply_forwarded_ask<'a>(
    core: &'a Arc<Core>,
    org: String,
    _member: String,
    work_id: String,
    action: ForwardedAskAction,
) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
    Box::pin(async move {
        let Some((api, keys, server_id)) = live_client_for_org(core, &org).await else {
            return Err("Cloud State E2EE session is not unlocked for this org".into());
        };
        let actor = local_actor(core, &org, None);
        let (kind, summary, label, note) = match action {
            ForwardedAskAction::Answer {
                option,
                options,
                note,
                words,
            } => {
                let primary = option.or_else(|| options.into_iter().next()).or(words);
                let desc = primary.as_deref().or(note.as_deref()).unwrap_or("replied");
                (
                    WorkLedgerEventKind::DecisionAnswered,
                    format!("Answered: {desc}"),
                    primary,
                    note,
                )
            }
            ForwardedAskAction::SendBack { note } => (
                WorkLedgerEventKind::DecisionSentBack,
                "Sent decision back to requester".to_owned(),
                None,
                note,
            ),
        };
        let label_clone = label.clone();
        let note_clone = note.clone();
        let actor_clone = actor.clone();
        let event = WorkLedgerEventBody {
            schema_version: BODY_SCHEMA_VERSION,
            kind,
            actor,
            summary,
            text: note.clone(),
            status: Some(WorkLedgerStatus::InProgress),
            decision_id: None,
            answer_label: label,
            answer_note: note,
            deliverable: None,
            a2a_thread_id: None,
            a2a_to_agent: None,
            created_at_ms: epoch_ms(),
        };
        let _ = append_canonical_event(
            api.as_ref(),
            keys.as_ref(),
            &core.peer().ledger,
            &server_id,
            &work_id,
            None,
            event,
            Some(move |body: &mut WorkLedgerItemBody| {
                if let Some(d) = body.decisions.iter_mut().find(|d| d.state == "open") {
                    d.state = if kind == WorkLedgerEventKind::DecisionSentBack {
                        "sent_back".to_owned()
                    } else {
                        "answered".to_owned()
                    };
                    d.answer_label = label_clone.clone();
                    d.answer_note = note_clone.clone();
                    d.answered_by = Some(actor_clone.clone());
                    d.answered_at_ms = Some(epoch_ms());
                }
                body.status = WorkLedgerStatus::InProgress;
            }),
        )
        .await
        .map_err(|err| err.to_string())?;
        Ok(())
    })
}

pub(crate) fn cancel_forwarded_ask_async(
    core: &Arc<Core>,
    org: String,
    _member: String,
    work_id: String,
) {
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let Some((api, keys, server_id)) = live_client_for_org(&core, &org).await else {
            return;
        };
        let actor = local_actor(&core, &org, None);
        let event = WorkLedgerEventBody {
            schema_version: BODY_SCHEMA_VERSION,
            kind: WorkLedgerEventKind::DecisionReclaimed,
            actor,
            summary: "Reclaimed decision".to_owned(),
            text: None,
            status: Some(WorkLedgerStatus::Open),
            decision_id: None,
            answer_label: None,
            answer_note: None,
            deliverable: None,
            a2a_thread_id: None,
            a2a_to_agent: None,
            created_at_ms: epoch_ms(),
        };
        let _ = append_canonical_event(
            api.as_ref(),
            keys.as_ref(),
            &core.peer().ledger,
            &server_id,
            &work_id,
            None,
            event,
            Some(|body: &mut WorkLedgerItemBody| {
                for d in &mut body.decisions {
                    if d.state == "open" {
                        d.state = "reclaimed".to_owned();
                    }
                }
                body.status = WorkLedgerStatus::Open;
            }),
        )
        .await;
    });
}

/// Sends a same-org A2A message by appending an encrypted `A2aMessage` event to the canonical
/// Work Ledger item for `message.thread_id` (creating the canonical thread Work item if absent).
pub(crate) async fn send_a2a_message(
    core: &Arc<Core>,
    target: &A2ATarget,
    message: sikemux_accounts::peer::PeerAgentMessage,
    bound_folder: Option<&Path>,
    _from_agent_id: Option<&str>,
) -> Result<A2ASendResult, String> {
    let (api, keys, server_id) = live_client_for_org(core, &target.org)
        .await
        .ok_or_else(|| {
            "Cloud State E2EE session is not unlocked for this organization.".to_owned()
        })?;
    let folder_str = bound_folder
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let scope_id = canonical_scope_for_project(core, &folder_str, &target.org)
        .ok_or_else(|| "Could not resolve an authorized org scope for this message.".to_owned())?;
    let recipient_online = peer::is_member_online(core, &target.org, &target.member);
    let actor = local_actor(core, &target.org, Some(message.from_agent.clone()));
    let thread_work_id = core
        .peer()
        .ledger
        .items_for_scope(&scope_id)
        .into_iter()
        .find(|item| {
            item.events
                .iter()
                .any(|ev| ev.body.a2a_thread_id.as_deref() == Some(message.thread_id.as_str()))
        })
        .map(|item| item.work_id);

    let event = WorkLedgerEventBody {
        schema_version: BODY_SCHEMA_VERSION,
        kind: WorkLedgerEventKind::A2aMessage,
        actor: actor.clone(),
        summary: message.body.chars().take(160).collect(),
        text: Some(message.body.clone()),
        status: None,
        decision_id: None,
        answer_label: None,
        answer_note: None,
        deliverable: None,
        a2a_thread_id: Some(message.thread_id.clone()),
        a2a_to_agent: message.to_agent.clone(),
        created_at_ms: message.created_at_ms,
    };

    let work_id = if let Some(existing_id) = thread_work_id {
        let synced = append_canonical_event::<fn(&mut WorkLedgerItemBody)>(
            api.as_ref(),
            keys.as_ref(),
            &core.peer().ledger,
            &server_id,
            &existing_id,
            Some(message.message_id.clone()),
            event,
            None,
        )
        .await
        .map_err(|err| err.to_string())?;
        synced.work_id
    } else {
        let teammate =
            peer::member_teammate(core, &target.org, &target.member).unwrap_or_else(|| Teammate {
                member: target.member.clone(),
                name: target.member.clone(),
                picture: None,
                you: false,
            });
        let owner = WorkActor {
            member_id: target.member.clone(),
            name: teammate.name,
            agent: message.to_agent.clone(),
        };
        let body = WorkLedgerItemBody {
            schema_version: BODY_SCHEMA_VERSION,
            title: format!("Thread with {}", owner.name),
            summary: message.body.chars().take(240).collect(),
            status: WorkLedgerStatus::Open,
            lifecycle: WorkLifecycle::Finite,
            scope_id: scope_id.clone(),
            org_id: target.org.clone(),
            project_key: None,
            project_name: message.project_name.clone(),
            created_by: actor.clone(),
            owner: Some(owner.clone()),
            participants: vec![actor, owner],
            decisions: Vec::new(),
            deliverables: Vec::new(),
            files: Vec::new(),
            group: None,
            stage: None,
            created_at_ms: message.created_at_ms,
            updated_at_ms: message.created_at_ms,
        };
        let created = create_canonical_work(
            api.as_ref(),
            keys.as_ref(),
            &core.peer().ledger,
            &server_id,
            &scope_id,
            body,
        )
        .await
        .map_err(|err| err.to_string())?;
        let _ = append_canonical_event::<fn(&mut WorkLedgerItemBody)>(
            api.as_ref(),
            keys.as_ref(),
            &core.peer().ledger,
            &server_id,
            &created.work_id,
            Some(message.message_id.clone()),
            event,
            None,
        )
        .await
        .map_err(|err| err.to_string())?;
        created.work_id
    };

    Ok(A2ASendResult {
        delivery: A2ADeliveryMethod::Ledger,
        recipient_online,
        work_id,
    })
}

// ---------------------------------------------------------------------------
// Released Call RPC handlers (backward-compatible with desktop & phone clients)
// ---------------------------------------------------------------------------

pub(crate) fn send_targets(core: &Core, params: SendTargetsParams) -> Vec<SendTeammateTarget> {
    let online = peer::registry_online_members(core);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    if let Some(folder) = params.project.as_deref().filter(|s| !s.trim().is_empty()) {
        for tm in peer::teammates_of(core, folder) {
            if seen.insert((tm.org_id.clone(), tm.person.member.clone())) {
                out.push(SendTeammateTarget {
                    online: tm.org_online || tm.status == TeammateStatus::Online,
                    connected: tm.has_host,
                    person: tm.person,
                    org: tm.org_id,
                    org_name: tm.org_name,
                    queued_count: 0,
                });
            }
        }
    }
    for (org, org_name, person, has_host) in peer::registry_teammates(core) {
        if seen.insert((org.clone(), person.member.clone())) {
            let is_online = online.contains(&(org.clone(), person.member.clone()));
            out.push(SendTeammateTarget {
                online: is_online,
                connected: has_host,
                person,
                org,
                org_name,
                queued_count: 0,
            });
        }
    }
    sikemux_base::sort::by(&mut out, |a, b| {
        b.online.cmp(&a.online).then_with(|| {
            a.person
                .name
                .to_lowercase()
                .cmp(&b.person.name.to_lowercase())
        })
    });
    out
}

pub(crate) async fn forward_ask(
    core: &Arc<Core>,
    _peer: &ClientPeer,
    params: ForwardAskParams,
) -> CoreResult<SendDeliveryResult> {
    let call = person_calls::open_call(core, &params.id)
        .ok_or_else(|| CoreError::from("call is not open"))?;
    forward_ask_for_agent(
        core,
        call,
        params.org,
        params.member,
        params.note,
        None,
        None,
    )
    .await
}

pub(crate) async fn reclaim_ask(
    core: &Arc<Core>,
    _peer: &ClientPeer,
    params: ReclaimAskParams,
) -> CoreResult<()> {
    let binding = {
        let mut state = core.peer().ledger.state.locked();
        let found = state
            .question_bindings
            .iter()
            .find(|(_, b)| b.call_id == params.id || b.work_id == params.id)
            .map(|(qid, b)| (qid.clone(), b.clone()));
        if let Some((qid, _)) = &found {
            state.question_bindings.remove(qid);
            core.peer().ledger.kept.save_soon(&*state);
        }
        found
    };
    if let Some((_, b)) = binding {
        cancel_forwarded_ask_async(core, b.org_id, b.member_id, b.work_id);
    }
    Ok(())
}

pub(crate) async fn send_back_ask(
    core: &Arc<Core>,
    _peer: &ClientPeer,
    params: SendBackAskParams,
) -> CoreResult<()> {
    let Some(item) = core.peer().ledger.get_item(&params.id) else {
        return Ok(());
    };
    reply_forwarded_ask(
        core,
        item.body.org_id,
        item.body.created_by.member_id,
        item.work_id,
        ForwardedAskAction::SendBack { note: params.note },
    )
    .await
    .map_err(CoreError::from)
}

pub(crate) async fn send_artifact(
    core: &Arc<Core>,
    _peer: &ClientPeer,
    params: SendArtifactParams,
) -> CoreResult<SendDeliveryResult> {
    share_deliverable_to_ledger(
        core,
        &params.org,
        &params.member,
        None,
        WorkLedgerDeliverable {
            id: params.page_id.clone(),
            kind: "artifact".into(),
            title: core
                .harness()
                .page_index
                .title_of(&params.page_id)
                .unwrap_or_else(|| "Artifact".into()),
            summary: params.note.clone(),
            note: params.note,
            attached_at_ms: epoch_ms(),
        },
    )
    .await
}

pub(crate) async fn send_html(
    core: &Arc<Core>,
    _peer: &ClientPeer,
    params: SendHtmlParams,
) -> CoreResult<SendDeliveryResult> {
    share_deliverable_to_ledger(
        core,
        &params.org,
        &params.member,
        params.project.as_deref(),
        WorkLedgerDeliverable {
            id: format!("html_{}", uuid::Uuid::now_v7().simple()),
            kind: "html".into(),
            title: params.title,
            summary: Some(format!("{} bytes HTML deliverable", params.html.len())),
            note: params.note,
            attached_at_ms: epoch_ms(),
        },
    )
    .await
}

pub(crate) async fn send_chat(
    core: &Arc<Core>,
    _peer: &ClientPeer,
    params: SendChatParams,
) -> CoreResult<SendDeliveryResult> {
    let title = core
        .names()
        .name(&params.agent_id)
        .unwrap_or_else(|| "Chat snapshot".to_owned());
    share_deliverable_to_ledger(
        core,
        &params.org,
        &params.member,
        None,
        WorkLedgerDeliverable {
            id: params.agent_id,
            kind: "chat".into(),
            title,
            summary: params.note.clone(),
            note: params.note,
            attached_at_ms: epoch_ms(),
        },
    )
    .await
}

pub(crate) async fn send_screenshot(
    core: &Arc<Core>,
    _peer: &ClientPeer,
    params: SendScreenshotParams,
) -> CoreResult<SendDeliveryResult> {
    share_deliverable_to_ledger(
        core,
        &params.org,
        &params.member,
        params.project.as_deref(),
        WorkLedgerDeliverable {
            id: format!("shot_{}", uuid::Uuid::now_v7().simple()),
            kind: "screenshot".into(),
            title: params.name,
            summary: params.note.clone(),
            note: params.note,
            attached_at_ms: epoch_ms(),
        },
    )
    .await
}

pub(crate) async fn cancel_send(
    core: &Arc<Core>,
    _peer: &ClientPeer,
    params: CancelSendParams,
) -> CoreResult<bool> {
    let Some(item) = core.peer().ledger.get_item(&params.item_id) else {
        return Ok(false);
    };
    let Some((api, keys, server_id)) = live_client_for_org(core, &item.body.org_id).await else {
        return Ok(false);
    };
    let _ = update_canonical_work_cas(
        api.as_ref(),
        keys.as_ref(),
        &core.peer().ledger,
        &server_id,
        &item.work_id,
        |body| {
            body.status = WorkLedgerStatus::Cancelled;
        },
    )
    .await?;
    core.changed(What::Read(Topic::Boards));
    Ok(true)
}

pub(crate) async fn continue_received_chat(
    _core: &Arc<Core>,
    _params: ContinueReceivedChatParams,
) -> CoreResult<BatonResumed> {
    Err(CoreError::from(
        "Continuing legacy P2P chat copies has been superseded by shared Work Ledger items.",
    ))
}

async fn share_deliverable_to_ledger(
    core: &Arc<Core>,
    org: &str,
    member: &str,
    project: Option<&str>,
    deliverable: WorkLedgerDeliverable,
) -> CoreResult<SendDeliveryResult> {
    let (api, keys, server_id) = live_client_for_org(core, org)
        .await
        .ok_or_else(|| CoreError::from("Cloud State E2EE session is not unlocked for this org"))?;
    let scope_id = canonical_scope_for_project(core, project.unwrap_or(""), org)
        .ok_or_else(|| CoreError::from("could not resolve org scope"))?;
    let teammate = peer::member_teammate(core, org, member).unwrap_or_else(|| Teammate {
        member: member.to_owned(),
        name: member.to_owned(),
        picture: None,
        you: false,
    });
    let actor = local_actor(core, org, None);
    let owner = WorkActor {
        member_id: member.to_owned(),
        name: teammate.name.clone(),
        agent: None,
    };
    let now = epoch_ms();
    let title = deliverable.title.clone();
    let summary = deliverable
        .note
        .clone()
        .or_else(|| deliverable.summary.clone())
        .unwrap_or_default();
    let body = WorkLedgerItemBody {
        schema_version: BODY_SCHEMA_VERSION,
        title,
        summary,
        status: WorkLedgerStatus::Open,
        lifecycle: WorkLifecycle::Finite,
        scope_id: scope_id.clone(),
        org_id: org.to_owned(),
        project_key: None,
        project_name: project
            .and_then(|p| Path::new(p).file_name())
            .and_then(|n| n.to_str())
            .map(str::to_owned),
        created_by: actor.clone(),
        owner: Some(owner.clone()),
        participants: vec![actor, owner],
        decisions: Vec::new(),
        deliverables: vec![deliverable],
        files: Vec::new(),
        group: None,
        stage: None,
        created_at_ms: now,
        updated_at_ms: now,
    };
    let synced = create_canonical_work(
        api.as_ref(),
        keys.as_ref(),
        &core.peer().ledger,
        &server_id,
        &scope_id,
        body,
    )
    .await?;
    core.changed(What::Read(Topic::Boards));
    Ok(SendDeliveryResult {
        delivered: true,
        queued: false,
        teammate_name: teammate.name,
        item_id: Some(synced.work_id),
    })
}

// ---------------------------------------------------------------------------
// Scope & identity helpers
// ---------------------------------------------------------------------------

async fn live_client_for_org(
    core: &Arc<Core>,
    org_id: &str,
) -> Option<(
    Arc<dyn WorkLedgerApi>,
    Arc<dyn WorkLedgerKeyProvider>,
    String,
)> {
    let canonical = shares::canonical_org_id(core, org_id);
    let parsed = CanonicalOrgId::parse(&canonical).or_else(|| CanonicalOrgId::parse(org_id))?;
    let (cloud_api, _raw_org, scopes) = org_cloud_state::session_for_org(core, &parsed).await?;
    let (server, _) = core.servers().for_org(&parsed)?;
    let api: Arc<dyn WorkLedgerApi> = Arc::new(HttpWorkLedgerClient::new(server.clone()));
    let keys: Arc<dyn WorkLedgerKeyProvider> = Arc::new(LiveScopeKeyProvider { cloud_api, scopes });
    Some((api, keys, server.server_id.as_str().to_owned()))
}

fn canonical_scope_for_project(core: &Core, folder: &str, org_id: &str) -> Option<String> {
    let raw_org = core
        .servers()
        .for_org_str(org_id)
        .map(|(_, raw)| raw.into_inner())
        .unwrap_or_else(|| {
            org_id
                .rsplit_once(':')
                .map_or(org_id, |(_, r)| r)
                .to_owned()
        });
    let norm = normalize_folder_key(folder);
    if !norm.is_empty() {
        if let Some(proj) = core
            .workspaces()
            .projects()
            .into_iter()
            .find(|p| normalize_folder_key(&p.path.to_string_lossy()) == norm)
        {
            if let Some(link) = proj.org_project.filter(|l| l.is_active()) {
                return Some(org_project_scope_id(&raw_org, &link.org_project_id));
            }
        }
    }
    (!raw_org.is_empty()).then(|| org_scope_id(&raw_org))
}

fn scope_ids_for_folder(core: &Core, folder: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let norm = normalize_folder_key(folder);
    for project in core.workspaces().projects() {
        if normalize_folder_key(&project.path.to_string_lossy()) != norm {
            continue;
        }
        if let Some(link) = project.org_project.filter(|l| l.is_active()) {
            let raw_org = core
                .servers()
                .for_org_str(&link.org_id)
                .map(|(_, r)| r.into_inner())
                .unwrap_or_else(|| link.org_id.clone());
            out.insert(org_project_scope_id(&raw_org, &link.org_project_id));
            if raw_org != link.org_id {
                out.insert(org_project_scope_id(&link.org_id, &link.org_project_id));
            }
            out.insert(org_scope_id(&raw_org));
        }
    }
    if let Some(shared) = shares::shared_with(core, folder) {
        let raw_org = core
            .servers()
            .for_org_str(&shared)
            .map(|(_, r)| r.into_inner())
            .unwrap_or_else(|| shared.clone());
        out.insert(org_scope_id(&raw_org));
    }
    out
}

fn local_folder_for_item(core: &Core, item: &SyncedWorkItem) -> Option<String> {
    for project in core.workspaces().projects() {
        let folder = project.path.to_string_lossy().into_owned();
        if scope_ids_for_folder(core, &folder).contains(&item.scope_id) {
            return Some(folder);
        }
    }
    None
}

fn my_member_id_for_org(core: &Core, org_id: &str) -> Option<String> {
    let registry = peer::known_registry(core)?;
    registry
        .orgs
        .iter()
        .find(|list| shares::orgs_equal(core, &list.org, org_id))
        .and_then(|list| list.members.iter().find(|m| m.you))
        .map(|m| m.id.clone())
}

fn local_actor(core: &Core, org_id: &str, agent: Option<String>) -> WorkActor {
    let member_id = my_member_id_for_org(core, org_id).unwrap_or_else(|| "self".to_owned());
    let name = core
        .servers()
        .for_org_str(org_id)
        .and_then(|(s, _)| s.account.shown())
        .and_then(|a| a.name)
        .unwrap_or_else(|| "You".to_owned());
    WorkActor {
        member_id,
        name,
        agent,
    }
}

fn normalize_folder_key(raw: &str) -> &str {
    raw.trim().trim_end_matches('/')
}

fn first_name(name: &str) -> &str {
    name.split_whitespace()
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(name)
}

#[cfg(test)]
#[path = "work_ledger_tests.rs"]
mod tests;
