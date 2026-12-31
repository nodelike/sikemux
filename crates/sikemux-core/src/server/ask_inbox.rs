//! Core E2EE person-scoped ask lifecycle, live receipt + reconnect catch-up sync,
//! atomic CAS conflict reconciliation, and periodic 3-tier ghost-host sweeping.
//!
//! Strict multi-server isolation:
//! - Org-scoped asks resolve strictly via `shares::caller_boundary_org` ->
//!   `core.servers().for_org_str(&org)` and fail closed (`None`) if the org's server is missing
//!   or signed out. Never falls back to Cloud.
//! - Personal asks target `core.servers().personal_default()`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use sikemux_accounts::ask_inbox::{
    is_device_key, AskInboxConflictError, AskInboxItem, AskInboxKeysUpsertRequest,
    AskInboxListQuery, AskInboxStatus, AskInboxSyncReceipt, AskInboxTransitionRequest,
    ASK_INBOX_DEFAULT_TTL_MS,
};
use sikemux_accounts::ServerId;
use sikemux_calls::questions::AnswerParams;
use sikemux_crypto::Key;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_remote::server::ask_inbox::{
    answer_cas, create_or_upsert, evaluate_ghost_hosts, get, list, list_devices, open_ask_answer,
    seal_ask_answer, seal_ask_body, seal_create_request, snooze_cas, sweep_ghost_hosts_on,
    transition, unsnooze_cas, unwrap_dek_for_device, upsert_keys, withdraw_cas,
    wrap_dek_for_recipients, AskInboxAnswerPayload, AskInboxBodyPayload, AskInboxChoice,
    AskInboxClientError, AskInboxLink, AskInboxRecipient, AskInboxScope, GhostHostSweepPolicy,
    GhostHostSweepReport, ASK_INBOX_PAYLOAD_VERSION,
};
use sikemux_remote::server::registry::ServerContext;

use crate::server::changed::{ChangedCore, What};
use crate::server::parts::Parts;
use crate::server::questions::PersonAskSnapshot;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::Core;

const MAX_SETTLED_MEMORY: usize = 2048;
const GHOST_SWEEP_INTERVAL: Duration = Duration::from_secs(15 * 60);

/// Resolved server plane and optional raw org ID for a person-scoped ask.
#[derive(Clone)]
pub(crate) struct AskTarget {
    pub(crate) server: Arc<ServerContext>,
    pub(crate) raw_org_id: Option<String>,
}

/// Resolves which `ServerContext` owns an ask for `(agent_id, project)`.
///
/// Org-scoped asks route strictly to the owning org's server and fail closed (`None`) if that
/// server is missing or signed out (zero Cloud fallbacks). Personal asks route to
/// `core.servers().personal_default()` when signed in.
pub(crate) fn resolve_ask_target(core: &Core, agent_id: &str, project: &str) -> Option<AskTarget> {
    if let Some(org_str) = crate::server::shares::caller_boundary_org(core, Some(agent_id), project)
    {
        let (server, raw_org) = core.servers().for_org_str(&org_str)?;
        if server.remote.signed_in_api().is_none()
            || server.remote.owner().is_none()
            || server.remote.host_key().is_none()
        {
            return None;
        }
        return Some(AskTarget {
            server,
            raw_org_id: Some(raw_org.into_inner()),
        });
    }

    let server = core.servers().personal_default();
    if server.remote.signed_in_api().is_none()
        || server.remote.owner().is_none()
        || server.remote.host_key().is_none()
    {
        return None;
    }
    Some(AskTarget {
        server,
        raw_org_id: None,
    })
}

/// Outcome of reconciling an authoritative server `AskInboxItem` into local core state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReconcileOutcome {
    /// Delivered a remote answer to the local open question once.
    DeliveredAnswer,
    /// Closed a local open question because the server marked it withdrawn or expired.
    ClosedLocal,
    /// Ask was already settled locally; skipped without duplicate execution or ghost re-open.
    AlreadySettled,
    /// Server answer arrived after local question was already closed; converged cleanly.
    ConvergedAlreadyClosed,
    /// Active non-terminal state synced (open or snoozed).
    ActiveSynced,
    /// Failed to unwrap or authenticate the remote answer payload.
    CryptoError(String),
}

#[derive(Clone)]
struct TrackedAsk {
    ask_id: String,
    server_id: ServerId,
    user_id: String,
    org_id: Option<String>,
    origin_host_id: String,
    dek: Key,
    version: i64,
    status: AskInboxStatus,
    payload_hash: [u8; 32],
    wrapped_for: HashSet<String>,
}

#[derive(Clone, Copy, Debug)]
struct SettledAsk {
    status: AskInboxStatus,
    version: i64,
    settled_at_ms: u64,
}

#[derive(Default)]
struct SyncState {
    tracked: HashMap<String, TrackedAsk>,
    settled: HashMap<String, SettledAsk>,
    in_flight_publish: HashSet<String>,
    applying_remote: HashSet<String>,
    since_by_server: HashMap<ServerId, String>,
    last_sweep_by_server: HashMap<ServerId, Instant>,
}

/// Per-core state coordinating outbound E2EE ask publication, inbound live/reconnect sync,
/// atomic CAS conflict convergence, and 3-tier ghost-host sweeping.
#[derive(Default)]
pub(crate) struct AskInboxSync {
    state: Mutex<SyncState>,
}

impl AskInboxSync {
    pub(crate) fn is_settled(&self, ask_id: &str) -> bool {
        self.state.locked().settled.contains_key(ask_id)
    }

    #[cfg(test)]
    pub(crate) fn tracked_version(&self, ask_id: &str) -> Option<i64> {
        self.state
            .locked()
            .tracked
            .get(ask_id)
            .map(|entry| entry.version)
    }

    fn record_settled(&self, ask_id: &str, status: AskInboxStatus, version: i64) {
        let mut state = self.state.locked();
        let entry = state
            .settled
            .entry(ask_id.to_owned())
            .or_insert(SettledAsk {
                status,
                version,
                settled_at_ms: epoch_ms(),
            });
        if version >= entry.version {
            entry.status = status;
            entry.version = version;
        }
        state.tracked.remove(ask_id);
        state.in_flight_publish.remove(ask_id);
        if state.settled.len() > MAX_SETTLED_MEMORY {
            let mut oldest: Vec<(u64, String)> = state
                .settled
                .iter()
                .map(|(id, settled)| (settled.settled_at_ms, id.clone()))
                .collect();
            oldest.sort_by_key(|(ts, _)| *ts);
            let drop_count = state.settled.len().saturating_sub(MAX_SETTLED_MEMORY / 2);
            for (_, id) in oldest.into_iter().take(drop_count) {
                state.settled.remove(&id);
            }
        }
    }
}

fn format_rfc3339_ms(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let millis = ms % 1000;
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    // Howard Hinnant's civil-from-days algorithm (epoch 1970-01-01).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn live_host_keys_on(core: &Core, server: &ServerContext) -> HashSet<String> {
    server
        .remote
        .links()
        .into_iter()
        .filter(|link| core.hosts().reachable(&link.id))
        .map(|link| link.id)
        .collect()
}

fn build_body_payload(
    snapshot: &PersonAskSnapshot,
    server_id: &str,
    org_id: Option<String>,
    origin_host_id: &str,
    now_ms: u64,
) -> (AskInboxBodyPayload, [u8; 32]) {
    let pick = snapshot
        .choices
        .iter()
        .find(|choice| choice.recommended)
        .map(|choice| choice.label.clone());
    let choices = snapshot
        .choices
        .iter()
        .map(|choice| AskInboxChoice {
            label: choice.label.clone(),
            detail: choice.detail.clone(),
        })
        .collect();
    let link = snapshot.link.as_ref().map(|link| AskInboxLink {
        label: (!link.label.trim().is_empty()).then(|| link.label.clone()),
        url: link.url.clone(),
    });
    // Hash only content fields (not `updated_at_ms`) so unchanged open asks are not re-published.
    let hash_input = serde_json::json!({
        "id": snapshot.id,
        "serverId": server_id,
        "orgId": org_id,
        "originHostId": origin_host_id,
        "agentId": snapshot.agent_id,
        "name": snapshot.name,
        "project": snapshot.project,
        "workId": snapshot.work_id,
        "header": snapshot.header,
        "text": snapshot.text,
        "choices": choices,
        "pick": pick,
        "pages": snapshot.pages,
        "link": link,
    });
    let hash_bytes = serde_json::to_vec(&hash_input).unwrap_or_default();
    let digest: [u8; 32] = Sha256::digest(&hash_bytes).into();
    let payload = AskInboxBodyPayload {
        v: ASK_INBOX_PAYLOAD_VERSION,
        ask_id: snapshot.id.clone(),
        server_id: server_id.to_owned(),
        org_id,
        origin_host_id: origin_host_id.to_owned(),
        origin_agent_id: snapshot.agent_id.clone(),
        agent_name: (!snapshot.name.is_empty()).then(|| snapshot.name.clone()),
        project: (!snapshot.project.is_empty()).then(|| snapshot.project.clone()),
        work_id: snapshot.work_id.clone(),
        title: snapshot.header.clone(),
        question: snapshot.text.clone(),
        choices,
        pick,
        pages: snapshot.pages.clone(),
        link,
        created_at_ms: snapshot.at,
        updated_at_ms: now_ms,
    };
    (payload, digest)
}

/// Schedules E2EE publication (or ciphertext edit update) for any open person-facing questions
/// that are not yet synced to their target `ServerContext`'s `/v1/ask-inbox`.
pub(crate) fn sync_open_questions(core: &Core) {
    let Some(core_arc) = core.arc() else {
        return;
    };
    let snapshots = core.harness().questions.open_person_snapshots();
    if snapshots.is_empty() {
        return;
    }

    let mut to_publish = Vec::new();
    {
        let mut state = core.harness().ask_inbox.state.locked();
        for snap in snapshots {
            if state.settled.contains_key(&snap.id) || state.in_flight_publish.contains(&snap.id) {
                continue;
            }
            let Some(target) = resolve_ask_target(core, &snap.agent_id, &snap.project) else {
                continue;
            };
            let Some(origin_host_id) = target.server.remote.core_id() else {
                continue;
            };
            let (_, hash) = build_body_payload(
                &snap,
                target.server.server_id.as_str(),
                target.raw_org_id.clone(),
                &origin_host_id,
                0,
            );
            let unchanged = state
                .tracked
                .get(&snap.id)
                .is_some_and(|tracked| tracked.payload_hash == hash && tracked.status.is_active());
            if unchanged {
                continue;
            }
            state.in_flight_publish.insert(snap.id.clone());
            to_publish.push((snap, target));
        }
    }

    for (snapshot, target) in to_publish {
        let core = core_arc.clone();
        sikemux_base::runtime::spawn_task(async move {
            let _ = publish_snapshot(&core, &target, &snapshot).await;
            core.harness()
                .ask_inbox
                .state
                .locked()
                .in_flight_publish
                .remove(&snapshot.id);
        });
    }
}

/// Publishes (or updates after edit) a single person-facing ask snapshot on `target`,
/// skipping revoked/stale/ghost hosts via the 3-tier ghost-host classifier.
pub(crate) async fn publish_snapshot(
    core: &Arc<Core>,
    target: &AskTarget,
    snapshot: &PersonAskSnapshot,
) -> Result<Option<AskInboxItem>, AskInboxClientError> {
    if core.harness().ask_inbox.is_settled(&snapshot.id) {
        return Ok(None);
    }
    let Some(host_key) = target.server.remote.host_key() else {
        return Err(AskInboxClientError::NotSignedIn);
    };
    let Some(user_id) = target.server.remote.owner() else {
        return Err(AskInboxClientError::NotSignedIn);
    };
    let own_host_id = host_key.public().to_string();
    let now_ms = epoch_ms();
    let (payload, payload_hash) = build_body_payload(
        snapshot,
        target.server.server_id.as_str(),
        target.raw_org_id.clone(),
        &own_host_id,
        now_ms,
    );
    let scope = AskInboxScope {
        server_id: target.server.server_id.as_str().to_owned(),
        user_id: user_id.clone(),
        org_id: target.raw_org_id.clone(),
        ask_id: snapshot.id.clone(),
        origin_host_id: own_host_id.clone(),
    };

    let existing = core
        .harness()
        .ask_inbox
        .state
        .locked()
        .tracked
        .get(&snapshot.id)
        .cloned();

    if let Some(tracked) = existing {
        if tracked.payload_hash == payload_hash && tracked.status.is_active() {
            return Ok(None);
        }
        let next_version = tracked.version + 1;
        let sealed = seal_ask_body(&tracked.dek, &scope, next_version, &payload)
            .map_err(AskInboxClientError::InvalidInput)?;
        let patch = AskInboxTransitionRequest {
            expected_version: tracked.version,
            status: None,
            close_reason: None,
            snoozed_until: None,
            expires_at: None,
            ciphertext: Some(sealed.ciphertext),
            nonce: Some(sealed.nonce),
            aad: Some(sealed.aad),
            answer_ciphertext: None,
            answer_nonce: None,
            answer_aad: None,
            answered_by_device_id: None,
            key_slots: None,
        };
        match transition(&target.server, &snapshot.id, &patch).await {
            Ok(item) => {
                let mut state = core.harness().ask_inbox.state.locked();
                if let Some(entry) = state.tracked.get_mut(&snapshot.id) {
                    entry.version = item.version;
                    entry.status = item.status;
                    entry.payload_hash = payload_hash;
                }
                return Ok(Some(item));
            }
            Err(AskInboxClientError::Conflict(conflict)) => {
                let _ = reconcile_conflict(core, &target.server, &snapshot.id, &conflict).await;
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
    }

    let device_list = list_devices(&target.server).await?;
    let live_hosts = live_host_keys_on(core, &target.server);
    let revoked_keys = target.server.remote.revoked_keys();
    let plan = evaluate_ghost_hosts(
        &device_list.devices,
        &own_host_id,
        &live_hosts,
        &revoked_keys,
        now_ms,
        GhostHostSweepPolicy::default(),
    );
    let recipients = plan.slot_recipients();
    let expires_at = format_rfc3339_ms(now_ms.saturating_add(ASK_INBOX_DEFAULT_TTL_MS));
    let (dek, create_req) = seal_create_request(
        &host_key,
        &scope,
        &payload,
        &recipients,
        None,
        Some(expires_at),
    )
    .map_err(AskInboxClientError::InvalidInput)?;

    let wrapped_for: HashSet<String> = create_req
        .key_slots
        .iter()
        .map(|slot| slot.recipient_device_id.clone())
        .collect();

    match create_or_upsert(&target.server, &create_req).await {
        Ok(outcome) => {
            let item = outcome.into_item();
            let mut state = core.harness().ask_inbox.state.locked();
            if !state.settled.contains_key(&item.ask_id) {
                state.tracked.insert(
                    item.ask_id.clone(),
                    TrackedAsk {
                        ask_id: item.ask_id.clone(),
                        server_id: target.server.server_id.clone(),
                        user_id,
                        org_id: target.raw_org_id.clone(),
                        origin_host_id: own_host_id,
                        dek,
                        version: item.version,
                        status: item.status,
                        payload_hash,
                        wrapped_for,
                    },
                );
            }
            Ok(Some(item))
        }
        Err(AskInboxClientError::Conflict(conflict)) => {
            let _ = reconcile_conflict(core, &target.server, &snapshot.id, &conflict).await;
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Pushes a local answer to the target server using atomic CAS `expectedVersion`.
/// On HTTP 409 conflict, reconciles cleanly without duplicating answers or ghost re-opening.
pub(crate) fn on_local_answered(
    core: &Arc<Core>,
    ask_id: String,
    choice: Option<String>,
    answer_text: Option<String>,
) {
    let tracked = {
        let mut state = core.harness().ask_inbox.state.locked();
        if state.applying_remote.contains(&ask_id) {
            return;
        }
        let tracked = state.tracked.get(&ask_id).cloned();
        let ver = tracked.as_ref().map_or(1, |entry| entry.version);
        state.settled.insert(
            ask_id.clone(),
            SettledAsk {
                status: AskInboxStatus::Answered,
                version: ver,
                settled_at_ms: epoch_ms(),
            },
        );
        tracked
    };

    let Some(tracked) = tracked else {
        return;
    };
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let _ = push_local_answer(&core, &tracked, choice, answer_text).await;
    });
}

async fn push_local_answer(
    core: &Arc<Core>,
    tracked: &TrackedAsk,
    choice: Option<String>,
    answer_text: Option<String>,
) -> Result<(), AskInboxClientError> {
    let Some(server) = core.servers().for_server(&tracked.server_id) else {
        return Ok(());
    };
    let Some(own_host_id) = server.remote.core_id() else {
        return Err(AskInboxClientError::NotSignedIn);
    };
    let scope = AskInboxScope {
        server_id: tracked.server_id.as_str().to_owned(),
        user_id: tracked.user_id.clone(),
        org_id: tracked.org_id.clone(),
        ask_id: tracked.ask_id.clone(),
        origin_host_id: tracked.origin_host_id.clone(),
    };
    let next_version = tracked.version + 1;
    let payload = AskInboxAnswerPayload {
        v: ASK_INBOX_PAYLOAD_VERSION,
        ask_id: tracked.ask_id.clone(),
        server_id: tracked.server_id.as_str().to_owned(),
        org_id: tracked.org_id.clone(),
        choice,
        answer: answer_text,
        answered_by_device_id: Some(own_host_id.clone()),
        answered_at_ms: epoch_ms(),
    };
    let sealed = seal_ask_answer(
        &tracked.dek,
        &scope,
        next_version,
        Some(&own_host_id),
        &payload,
    )
    .map_err(AskInboxClientError::InvalidInput)?;

    match answer_cas(
        &server,
        &tracked.ask_id,
        tracked.version,
        sealed.ciphertext,
        sealed.nonce,
        sealed.aad,
        Some(own_host_id),
    )
    .await
    {
        Ok(item) => {
            core.harness()
                .ask_inbox
                .record_settled(&item.ask_id, item.status, item.version);
            Ok(())
        }
        Err(AskInboxClientError::Conflict(conflict)) => {
            let _ = reconcile_conflict(core, &server, &tracked.ask_id, &conflict).await;
            Ok(())
        }
        Err(error) => Err(error),
    }
}

/// Pushes a local withdraw (`status: "withdrawn"`) using atomic CAS `expectedVersion`.
pub(crate) fn on_local_withdrawn(core: &Arc<Core>, ask_id: String) {
    let tracked = {
        let mut state = core.harness().ask_inbox.state.locked();
        if state.applying_remote.contains(&ask_id) {
            return;
        }
        let tracked = state.tracked.remove(&ask_id);
        let ver = tracked.as_ref().map_or(1, |entry| entry.version);
        state.settled.insert(
            ask_id.clone(),
            SettledAsk {
                status: AskInboxStatus::Withdrawn,
                version: ver,
                settled_at_ms: epoch_ms(),
            },
        );
        tracked
    };

    let Some(tracked) = tracked else {
        return;
    };
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let Some(server) = core.servers().for_server(&tracked.server_id) else {
            return;
        };
        match withdraw_cas(&server, &tracked.ask_id, tracked.version).await {
            Ok(item) => {
                core.harness()
                    .ask_inbox
                    .record_settled(&item.ask_id, item.status, item.version);
            }
            Err(AskInboxClientError::Conflict(conflict)) => {
                let _ = reconcile_conflict(&core, &server, &tracked.ask_id, &conflict).await;
            }
            Err(_) => {}
        }
    });
}

/// Pushes snooze/unsnooze transitions for every question covered by `call_id`.
pub(crate) fn on_call_snoozed(core: &Arc<Core>, call_id: &str) {
    for question_id in core.person_calls().questions_of(call_id) {
        let until = core.person_calls().question_snoozed_until(&question_id);
        on_local_snoozed(core, question_id, until);
    }
}

/// Pushes a local snooze or unsnooze transition using atomic CAS `expectedVersion`.
pub(crate) fn on_local_snoozed(core: &Arc<Core>, ask_id: String, snoozed_until_ms: Option<u64>) {
    let tracked = {
        let state = core.harness().ask_inbox.state.locked();
        if state.settled.contains_key(&ask_id) {
            return;
        }
        state.tracked.get(&ask_id).cloned()
    };

    let Some(tracked) = tracked else {
        return;
    };
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let Some(server) = core.servers().for_server(&tracked.server_id) else {
            return;
        };
        let result = match snoozed_until_ms {
            Some(until_ms) => {
                snooze_cas(
                    &server,
                    &tracked.ask_id,
                    tracked.version,
                    format_rfc3339_ms(until_ms),
                )
                .await
            }
            None => unsnooze_cas(&server, &tracked.ask_id, tracked.version).await,
        };
        match result {
            Ok(item) => {
                let mut state = core.harness().ask_inbox.state.locked();
                if let Some(entry) = state.tracked.get_mut(&item.ask_id) {
                    entry.version = item.version;
                    entry.status = item.status;
                }
            }
            Err(AskInboxClientError::Conflict(conflict)) => {
                let _ = reconcile_conflict(&core, &server, &tracked.ask_id, &conflict).await;
            }
            Err(_) => {}
        }
    });
}

/// Called from `RemoteAbove::ask_inbox_changed` on live `ask_inbox.changed` receipts
/// (non-empty `receipts`) or `/v1/live` reconnect catch-up (empty `receipts`).
pub(crate) fn on_live_receipts(
    core: &Arc<Core>,
    server_id: ServerId,
    receipts: Vec<AskInboxSyncReceipt>,
) {
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let Some(server) = core.servers().for_server(&server_id) else {
            return;
        };
        if receipts.is_empty() {
            let _ = sync_server(&core, &server).await;
            maybe_sweep_ghost_hosts(&core, &server).await;
            sync_open_questions(&core);
            return;
        }
        let own_host_id = server.remote.core_id();
        let mut to_fetch = Vec::new();
        let mut seen = HashSet::new();
        {
            let state = core.harness().ask_inbox.state.locked();
            for receipt in receipts {
                if !seen.insert(receipt.ask_id.clone()) {
                    continue;
                }
                if let Some(settled) = state.settled.get(&receipt.ask_id) {
                    if receipt.version <= settled.version || settled.status.is_terminal() {
                        continue;
                    }
                }
                if let Some(tracked) = state.tracked.get(&receipt.ask_id) {
                    if receipt.version <= tracked.version && receipt.status == tracked.status {
                        continue;
                    }
                }
                to_fetch.push(receipt.ask_id);
            }
        }
        for ask_id in to_fetch {
            if let Ok(item) = get(&server, &ask_id, own_host_id.as_deref()).await {
                let _ = apply_remote_item(&core, &server, &item).await;
            }
        }
    });
}

/// Called from `RemoteAbove::ask_inbox_device_added`: wraps DEKs of active tracked asks on
/// `server_id` for the newly joined device via `POST /v1/ask-inbox/:id/keys`.
pub(crate) fn on_device_added(core: &Arc<Core>, server_id: ServerId, device_key: String) {
    if !is_device_key(&device_key) {
        return;
    }
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let Some(server) = core.servers().for_server(&server_id) else {
            return;
        };
        if server.remote.revoked_keys().contains(&device_key) {
            return;
        }
        let Some(host_key) = server.remote.host_key() else {
            return;
        };
        let active: Vec<TrackedAsk> = {
            let state = core.harness().ask_inbox.state.locked();
            state
                .tracked
                .values()
                .filter(|tracked| {
                    tracked.server_id == server_id
                        && tracked.status.is_active()
                        && !tracked.wrapped_for.contains(&device_key)
                })
                .cloned()
                .collect()
        };
        for tracked in active {
            let scope = AskInboxScope {
                server_id: tracked.server_id.as_str().to_owned(),
                user_id: tracked.user_id.clone(),
                org_id: tracked.org_id.clone(),
                ask_id: tracked.ask_id.clone(),
                origin_host_id: tracked.origin_host_id.clone(),
            };
            let Ok(key_slots) = wrap_dek_for_recipients(
                &tracked.dek,
                &host_key,
                &scope,
                &[AskInboxRecipient::ed25519(device_key.clone())],
            ) else {
                continue;
            };
            if upsert_keys(
                &server,
                &tracked.ask_id,
                &AskInboxKeysUpsertRequest { key_slots },
            )
            .await
            .is_ok()
            {
                let mut state = core.harness().ask_inbox.state.locked();
                if let Some(entry) = state.tracked.get_mut(&tracked.ask_id) {
                    entry.wrapped_for.insert(device_key.clone());
                }
            }
        }
    });
}

/// Pulls changed asks for this host on `server` (reconnect catch-up) and reconciles each item.
pub(crate) async fn sync_server(
    core: &Arc<Core>,
    server: &ServerContext,
) -> Result<Vec<(String, ReconcileOutcome)>, AskInboxClientError> {
    let Some(own_host_id) = server.remote.core_id() else {
        return Err(AskInboxClientError::NotSignedIn);
    };
    let since = core
        .harness()
        .ask_inbox
        .state
        .locked()
        .since_by_server
        .get(&server.server_id)
        .cloned();

    let mut cursor: Option<String> = None;
    let mut latest_server_time: Option<String> = None;
    let mut outcomes = Vec::new();

    for _ in 0..20 {
        let query = AskInboxListQuery {
            status: None,
            since: since.clone(),
            cursor: cursor.clone(),
            origin_host_id: Some(own_host_id.clone()),
            org_id: None,
            limit: Some(100),
            requested_device_id: Some(own_host_id.clone()),
        };
        let page = list(server, &query).await?;
        latest_server_time = Some(page.server_time);
        for item in &page.items {
            let outcome = apply_remote_item(core, server, item).await;
            outcomes.push((item.ask_id.clone(), outcome));
        }
        match page.next_cursor {
            Some(next) if !next.is_empty() => cursor = Some(next),
            _ => break,
        }
    }

    if let Some(server_time) = latest_server_time {
        core.harness()
            .ask_inbox
            .state
            .locked()
            .since_by_server
            .insert(server.server_id.clone(), server_time);
    }
    Ok(outcomes)
}

/// Reconciles an HTTP 409 CAS conflict by fetching the authoritative server item and converging
/// local state without duplicate answer execution or ghost re-opening.
pub(crate) async fn reconcile_conflict(
    core: &Arc<Core>,
    server: &ServerContext,
    ask_id: &str,
    conflict: &AskInboxConflictError,
) -> Result<ReconcileOutcome, AskInboxClientError> {
    let own_host_id = server.remote.core_id();
    match get(server, ask_id, own_host_id.as_deref()).await {
        Ok(item) => Ok(apply_remote_item(core, server, &item).await),
        Err(AskInboxClientError::NotFound(_)) => {
            if conflict.conflict.current_status.is_terminal() {
                core.harness().ask_inbox.record_settled(
                    ask_id,
                    conflict.conflict.current_status,
                    conflict.conflict.current_version,
                );
            }
            Ok(ReconcileOutcome::AlreadySettled)
        }
        Err(error) => Err(error),
    }
}

/// Applies an authoritative server `AskInboxItem` to local state, enforcing idempotency,
/// AAD/scope verification, zero duplicate answer delivery, and zero ghost re-opening.
pub(crate) async fn apply_remote_item(
    core: &Arc<Core>,
    server: &ServerContext,
    item: &AskInboxItem,
) -> ReconcileOutcome {
    {
        let mut state = core.harness().ask_inbox.state.locked();
        if let Some(settled) = state.settled.get_mut(&item.ask_id) {
            if item.version > settled.version && item.status.is_terminal() {
                settled.version = item.version;
                settled.status = item.status;
            }
            state.tracked.remove(&item.ask_id);
            return ReconcileOutcome::AlreadySettled;
        }
        if let Some(tracked) = state.tracked.get_mut(&item.ask_id) {
            if item.version >= tracked.version {
                tracked.version = item.version;
                tracked.status = item.status;
            }
        }
    }

    match item.status {
        AskInboxStatus::Answered => {
            let dek = match resolve_dek_for_item(core, server, item) {
                Ok(dek) => dek,
                Err(error) => return ReconcileOutcome::CryptoError(error),
            };
            let payload = match open_ask_answer(&dek, server.server_id.as_str(), item) {
                Ok(payload) => payload,
                Err(error) => return ReconcileOutcome::CryptoError(error),
            };

            // Atomically claim settlement before delivering so concurrent receipts or local
            // CAS races cannot deliver the same answer twice.
            {
                let mut state = core.harness().ask_inbox.state.locked();
                if state.settled.contains_key(&item.ask_id) {
                    return ReconcileOutcome::AlreadySettled;
                }
                state.settled.insert(
                    item.ask_id.clone(),
                    SettledAsk {
                        status: AskInboxStatus::Answered,
                        version: item.version,
                        settled_at_ms: epoch_ms(),
                    },
                );
                state.tracked.remove(&item.ask_id);
                state.applying_remote.insert(item.ask_id.clone());
            }

            let outcome = match core
                .harness()
                .questions
                .match_choice_index(&item.ask_id, payload.choice.as_deref())
            {
                None => ReconcileOutcome::ConvergedAlreadyClosed,
                Some(choice_idx) => {
                    let answer_text = payload.answer.clone().or_else(|| {
                        if choice_idx.is_none() {
                            payload.choice.clone()
                        } else {
                            None
                        }
                    });
                    let params = AnswerParams {
                        id: item.ask_id.clone(),
                        choice: choice_idx,
                        answer: answer_text,
                        ..AnswerParams::default()
                    };
                    match crate::server::questions::answer(core, params).await {
                        Ok(()) => ReconcileOutcome::DeliveredAnswer,
                        Err(_) => ReconcileOutcome::ConvergedAlreadyClosed,
                    }
                }
            };

            core.harness()
                .ask_inbox
                .state
                .locked()
                .applying_remote
                .remove(&item.ask_id);
            outcome
        }
        AskInboxStatus::Withdrawn | AskInboxStatus::Expired => {
            core.harness()
                .ask_inbox
                .record_settled(&item.ask_id, item.status, item.version);
            if let Some((project, task_id)) =
                core.harness().questions.close_from_inbox(&item.ask_id)
            {
                crate::server::board::on_ask_withdrawn(core, &project, task_id, &item.ask_id);
                core.changed(What::ViewNow);
                ReconcileOutcome::ClosedLocal
            } else {
                ReconcileOutcome::ConvergedAlreadyClosed
            }
        }
        AskInboxStatus::Open | AskInboxStatus::Snoozed | AskInboxStatus::Unknown => {
            ReconcileOutcome::ActiveSynced
        }
    }
}

fn resolve_dek_for_item(
    core: &Core,
    server: &ServerContext,
    item: &AskInboxItem,
) -> Result<Key, String> {
    if let Some(dek) = core
        .harness()
        .ask_inbox
        .state
        .locked()
        .tracked
        .get(&item.ask_id)
        .map(|entry| entry.dek)
    {
        return Ok(dek);
    }
    let host_key = server
        .remote
        .host_key()
        .ok_or_else(|| "host secret key unavailable for ask DEK unwrap".to_owned())?;
    let own_key = host_key.public().to_string();
    let mut allowed: Vec<String> = vec![item.origin_host_id.clone(), own_key];
    for link in server.remote.links() {
        allowed.push(link.id);
    }
    let allowed_refs: Vec<&str> = allowed.iter().map(String::as_str).collect();
    unwrap_dek_for_device(
        &host_key,
        None,
        server.server_id.as_str(),
        item,
        allowed_refs,
    )
}

/// Runs the 3-tier ghost-host sweeper on `server` if the per-server throttle interval has elapsed.
pub(crate) async fn maybe_sweep_ghost_hosts(core: &Arc<Core>, server: &ServerContext) {
    let should_run = {
        let mut state = core.harness().ask_inbox.state.locked();
        let due = state
            .last_sweep_by_server
            .get(&server.server_id)
            .is_none_or(|at| at.elapsed() >= GHOST_SWEEP_INTERVAL);
        if due {
            state
                .last_sweep_by_server
                .insert(server.server_id.clone(), Instant::now());
        }
        due
    };
    if should_run {
        let _ = sweep_ghost_hosts_now(core, server, GhostHostSweepPolicy::default()).await;
    }
}

/// Unconditionally runs the 3-tier ghost-host sweeper on `server`.
pub(crate) async fn sweep_ghost_hosts_now(
    core: &Core,
    server: &ServerContext,
    policy: GhostHostSweepPolicy,
) -> Result<GhostHostSweepReport, AskInboxClientError> {
    let live_hosts = live_host_keys_on(core, server);
    sweep_ghost_hosts_on(server, &live_hosts, policy).await
}

/// Periodic sweeper entry point invoked by core's background `sweep` loop across all signed-in servers.
pub(crate) async fn sweep_due(core: &Arc<Core>) {
    for server in core.servers().list() {
        if server.remote.signed_in_api().is_some() && server.remote.owner().is_some() {
            maybe_sweep_ghost_hosts(core, &server).await;
        }
    }
}

#[cfg(test)]
#[path = "ask_inbox_tests.rs"]
mod tests;
