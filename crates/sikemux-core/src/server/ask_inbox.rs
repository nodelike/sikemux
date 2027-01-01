//! Core E2EE person-scoped ask lifecycle, live receipt + reconnect catch-up sync,
//! atomic CAS conflict reconciliation, and non-destructive 3-tier ghost-host hygiene.
//!
//! Strict multi-server isolation:
//! - Org-scoped asks resolve strictly via `shares::caller_boundary_org` ->
//!   `core.servers().for_org_str(&org)` and fail closed (`None`) if the org's server is missing
//!   or signed out. Never falls back to Cloud.
//! - Personal asks target `core.servers().personal_default()`.
//! - Inbound sync verifies `item.origin_host_id == own_host_id` and matches `(server_id, org_id)`
//!   against the local open question's owning `ServerContext` before mutating local state.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use sikemux_accounts::ask_inbox::{
    is_device_key, AskInboxConflictError, AskInboxItem, AskInboxKeysUpsertRequest,
    AskInboxListQuery, AskInboxStatus, AskInboxSyncReceipt, AskInboxTransitionRequest,
    ASK_INBOX_DEFAULT_TTL_MS,
};
use sikemux_accounts::live::parse_rfc3339;
use sikemux_accounts::ServerId;
use sikemux_calls::questions::AnswerParams;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_remote::server::ask_inbox::{
    answer_cas, create_or_upsert, evaluate_ghost_hosts, get, list, list_devices_with_time,
    open_ask_answer, open_ask_body, resolve_sweeper_now_ms, seal_ask_answer, seal_ask_body,
    seal_create_request, snooze_cas, sweep_ghost_hosts_on, transition, unsnooze_cas,
    unwrap_dek_for_device, upsert_keys, withdraw_cas, wrap_dek_for_recipients, AskDek,
    AskInboxAnswerPayload, AskInboxBodyPayload, AskInboxChoice, AskInboxClientError, AskInboxLink,
    AskInboxRecipient, AskInboxScope, GhostHostSweepPolicy, GhostHostSweepReport,
    ASK_INBOX_PAYLOAD_VERSION,
};
use sikemux_remote::server::registry::ServerContext;

use crate::server::changed::{ChangedCore, What};
use crate::server::parts::Parts;
use crate::server::questions::PersonAskSnapshot;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::Core;

const MAX_SETTLED_MEMORY: usize = 2048;
const MAX_CAS_RETRIES: usize = 2;
const GHOST_SWEEP_INTERVAL: Duration = Duration::from_secs(15 * 60);

type AskKey = (ServerId, String);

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
    /// Active non-terminal state synced (open or snoozed), rehydrating tracked state if needed.
    ActiveSynced,
    /// Inbound item did not match this host's `origin_host_id` or the local ask's owning server/org.
    IgnoredScopeMismatch,
    /// Failed to unwrap or authenticate the remote payload.
    CryptoError(String),
}

#[derive(Clone)]
struct TrackedAsk {
    ask_id: String,
    server_id: ServerId,
    user_id: String,
    org_id: Option<String>,
    origin_host_id: String,
    dek: AskDek,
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

#[derive(Clone, Debug)]
enum PendingLocalAction {
    Answer {
        choice: Option<String>,
        answer_text: Option<String>,
    },
    Withdraw,
}

#[derive(Default)]
struct SyncState {
    tracked: HashMap<AskKey, TrackedAsk>,
    settled: HashMap<AskKey, SettledAsk>,
    in_flight_publish: HashSet<AskKey>,
    pending_local_action: HashMap<AskKey, PendingLocalAction>,
    applying_remote: HashSet<AskKey>,
    since_by_server: HashMap<ServerId, String>,
    server_time_ms_by_server: HashMap<ServerId, u64>,
    last_sweep_by_server: HashMap<ServerId, Instant>,
}

/// Per-core state coordinating outbound E2EE ask publication, inbound live/reconnect sync,
/// atomic CAS conflict convergence, and non-destructive 3-tier ghost-host hygiene.
#[derive(Default)]
pub(crate) struct AskInboxSync {
    state: Mutex<SyncState>,
}

impl AskInboxSync {
    pub(crate) fn is_settled(&self, server_id: &ServerId, ask_id: &str) -> bool {
        self.state
            .locked()
            .settled
            .contains_key(&(server_id.clone(), ask_id.to_owned()))
    }

    #[cfg(test)]
    pub(crate) fn tracked_version(&self, server_id: &ServerId, ask_id: &str) -> Option<i64> {
        self.state
            .locked()
            .tracked
            .get(&(server_id.clone(), ask_id.to_owned()))
            .map(|entry| entry.version)
    }

    #[cfg(test)]
    pub(crate) fn since_cursor(&self, server_id: &ServerId) -> Option<String> {
        self.state.locked().since_by_server.get(server_id).cloned()
    }

    fn note_server_time_ms(&self, server_id: &ServerId, ts_ms: u64) {
        let mut state = self.state.locked();
        let entry = state
            .server_time_ms_by_server
            .entry(server_id.clone())
            .or_insert(ts_ms);
        if ts_ms > *entry {
            *entry = ts_ms;
        }
    }

    fn cached_server_time_ms(&self, server_id: &ServerId) -> Option<u64> {
        self.state
            .locked()
            .server_time_ms_by_server
            .get(server_id)
            .copied()
    }

    fn record_settled(
        &self,
        server_id: &ServerId,
        ask_id: &str,
        status: AskInboxStatus,
        version: i64,
    ) {
        let key = (server_id.clone(), ask_id.to_owned());
        let mut state = self.state.locked();
        let entry = state.settled.entry(key.clone()).or_insert(SettledAsk {
            status,
            version,
            settled_at_ms: epoch_ms(),
        });
        if version >= entry.version {
            entry.status = status;
            entry.version = version;
        }
        state.tracked.remove(&key);
        state.in_flight_publish.remove(&key);
        state.pending_local_action.remove(&key);
        if state.settled.len() > MAX_SETTLED_MEMORY {
            let mut oldest: Vec<(u64, AskKey)> = state
                .settled
                .iter()
                .map(|(k, settled)| (settled.settled_at_ms, k.clone()))
                .collect();
            oldest.sort_by_key(|(ts, _)| *ts);
            let drop_count = state.settled.len().saturating_sub(MAX_SETTLED_MEMORY / 2);
            for (_, k) in oldest.into_iter().take(drop_count) {
                state.settled.remove(&k);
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

/// Content hash over semantic ask fields (excluding timestamps) so unchanged open asks are not
/// re-published and post-restart rehydration computes the exact same hash from decrypted payloads.
fn hash_body_payload(payload: &AskInboxBodyPayload) -> [u8; 32] {
    let hash_input = serde_json::json!({
        "id": payload.ask_id,
        "serverId": payload.server_id,
        "orgId": payload.org_id,
        "originHostId": payload.origin_host_id,
        "agentId": payload.origin_agent_id,
        "name": payload.agent_name,
        "project": payload.project,
        "workId": payload.work_id,
        "title": payload.title,
        "question": payload.question,
        "choices": payload.choices,
        "pick": payload.pick,
        "pages": payload.pages,
        "link": payload.link,
    });
    let hash_bytes = serde_json::to_vec(&hash_input).unwrap_or_default();
    Sha256::digest(&hash_bytes).into()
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
    let digest = hash_body_payload(&payload);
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
            let Some(target) = resolve_ask_target(core, &snap.agent_id, &snap.project) else {
                continue;
            };
            let key = (target.server.server_id.clone(), snap.id.clone());
            if state.settled.contains_key(&key) || state.in_flight_publish.contains(&key) {
                continue;
            }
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
                .get(&key)
                .is_some_and(|tracked| tracked.payload_hash == hash && tracked.status.is_active());
            if unchanged {
                continue;
            }
            state.in_flight_publish.insert(key);
            to_publish.push((snap, target));
        }
    }

    for (snapshot, target) in to_publish {
        let core = core_arc.clone();
        let key = (target.server.server_id.clone(), snapshot.id.clone());
        sikemux_base::runtime::spawn_task(async move {
            let _ = publish_snapshot(&core, &target, &snapshot).await;
            let mut state = core.harness().ask_inbox.state.locked();
            state.in_flight_publish.remove(&key);
            state.pending_local_action.remove(&key);
        });
    }
}

/// Publishes (or updates after edit) a single person-facing ask snapshot on `target`,
/// skipping revoked/stale/ghost hosts via the non-destructive 3-tier ghost-host classifier.
pub(crate) async fn publish_snapshot(
    core: &Arc<Core>,
    target: &AskTarget,
    snapshot: &PersonAskSnapshot,
) -> Result<Option<AskInboxItem>, AskInboxClientError> {
    let key = (target.server.server_id.clone(), snapshot.id.clone());
    if core
        .harness()
        .ask_inbox
        .is_settled(&target.server.server_id, &snapshot.id)
    {
        return Ok(None);
    }
    let Some(host_key) = target.server.remote.host_key() else {
        return Err(AskInboxClientError::NotSignedIn);
    };
    let Some(user_id) = target.server.remote.owner() else {
        return Err(AskInboxClientError::NotSignedIn);
    };
    let own_host_id = host_key.public().to_string();
    let local_now_ms = epoch_ms();
    let (payload, payload_hash) = build_body_payload(
        snapshot,
        target.server.server_id.as_str(),
        target.raw_org_id.clone(),
        &own_host_id,
        local_now_ms,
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
        .get(&key)
        .cloned();

    if let Some(tracked) = existing {
        if tracked.payload_hash == payload_hash && tracked.status.is_active() {
            return Ok(None);
        }
        let next_version = tracked.version + 1;
        let sealed = seal_ask_body(tracked.dek.as_bytes(), &scope, next_version, &payload)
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
                if let Some(entry) = state.tracked.get_mut(&key) {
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

    let fetched = list_devices_with_time(&target.server).await?;
    if let Some(http_ts) = fetched.server_time_ms {
        core.harness()
            .ask_inbox
            .note_server_time_ms(&target.server.server_id, http_ts);
    }
    let cached_server_time = core
        .harness()
        .ask_inbox
        .cached_server_time_ms(&target.server.server_id);
    let (sweeper_now_ms, _) =
        resolve_sweeper_now_ms(fetched.server_time_ms, cached_server_time, local_now_ms);
    let live_hosts = live_host_keys_on(core, &target.server);
    let revoked_keys = target.server.remote.revoked_keys();
    let plan = evaluate_ghost_hosts(
        &fetched.list.devices,
        &own_host_id,
        &live_hosts,
        &revoked_keys,
        sweeper_now_ms,
        GhostHostSweepPolicy::default(),
    );
    let recipients = plan.slot_recipients();
    let ttl_base_ms = sweeper_now_ms.unwrap_or(local_now_ms);
    let expires_at = format_rfc3339_ms(ttl_base_ms.saturating_add(ASK_INBOX_DEFAULT_TTL_MS));
    let (dek_bytes, create_req) = seal_create_request(
        &host_key,
        &scope,
        &payload,
        &recipients,
        None,
        Some(expires_at),
    )
    .map_err(AskInboxClientError::InvalidInput)?;
    let dek = AskDek::from_bytes(dek_bytes);

    let wrapped_for: HashSet<String> = create_req
        .key_slots
        .iter()
        .map(|slot| slot.recipient_device_id.clone())
        .collect();

    match create_or_upsert(&target.server, &create_req).await {
        Ok(outcome) => {
            let item = outcome.into_item();
            let tracked = TrackedAsk {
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
            };
            let pending = {
                let mut state = core.harness().ask_inbox.state.locked();
                let pending = state.pending_local_action.remove(&key);
                if pending.is_none() && !state.settled.contains_key(&key) {
                    state.tracked.insert(key.clone(), tracked.clone());
                }
                pending
            };
            // If answered or withdrawn locally while initial POST was in flight, immediately
            // push the terminal transition so the ask is never orphaned open on the server.
            match pending {
                Some(PendingLocalAction::Answer {
                    choice,
                    answer_text,
                }) => {
                    let _ = push_local_answer(core, &tracked, choice, answer_text).await;
                }
                Some(PendingLocalAction::Withdraw) => {
                    let _ = push_local_withdraw(core, &tracked).await;
                }
                None => {}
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

/// Pushes a local answer to the owning server using atomic CAS `expectedVersion`.
/// Retries non-terminal 409 conflicts (e.g., server snooze wake) with freshly sealed AAD;
/// reconciles terminal 409 conflicts cleanly without duplicating answers or ghost re-opening.
pub(crate) fn on_local_answered(
    core: &Arc<Core>,
    ask_id: String,
    choice: Option<String>,
    answer_text: Option<String>,
) {
    let tracked = {
        let mut state = core.harness().ask_inbox.state.locked();
        if state.applying_remote.iter().any(|(_, id)| id == &ask_id) {
            return;
        }
        let tracked = state
            .tracked
            .iter()
            .find(|((_, id), _)| id == &ask_id)
            .map(|(_, entry)| entry.clone());
        if tracked.is_none() {
            let in_flight_key = state
                .in_flight_publish
                .iter()
                .find(|(_, id)| id == &ask_id)
                .cloned();
            if let Some(key) = in_flight_key {
                state.pending_local_action.insert(
                    key,
                    PendingLocalAction::Answer {
                        choice,
                        answer_text,
                    },
                );
            }
            return;
        }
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
    let key = (tracked.server_id.clone(), tracked.ask_id.clone());
    let mut current_version = tracked.version;

    for attempt in 0..=MAX_CAS_RETRIES {
        let next_version = current_version + 1;
        let payload = AskInboxAnswerPayload {
            v: ASK_INBOX_PAYLOAD_VERSION,
            ask_id: tracked.ask_id.clone(),
            server_id: tracked.server_id.as_str().to_owned(),
            org_id: tracked.org_id.clone(),
            choice: choice.clone(),
            answer: answer_text.clone(),
            answered_by_device_id: Some(own_host_id.clone()),
            answered_at_ms: epoch_ms(),
        };
        let sealed = seal_ask_answer(
            tracked.dek.as_bytes(),
            &scope,
            next_version,
            Some(&own_host_id),
            &payload,
        )
        .map_err(AskInboxClientError::InvalidInput)?;

        match answer_cas(
            &server,
            &tracked.ask_id,
            current_version,
            sealed.ciphertext,
            sealed.nonce,
            sealed.aad,
            Some(own_host_id.clone()),
        )
        .await
        {
            Ok(item) => {
                core.harness().ask_inbox.record_settled(
                    &tracked.server_id,
                    &item.ask_id,
                    item.status,
                    item.version,
                );
                return Ok(());
            }
            Err(AskInboxClientError::Conflict(conflict)) => {
                if conflict.conflict.current_status.is_active()
                    && conflict.conflict.current_version > current_version
                    && attempt < MAX_CAS_RETRIES
                {
                    current_version = conflict.conflict.current_version;
                    let mut state = core.harness().ask_inbox.state.locked();
                    if let Some(entry) = state.tracked.get_mut(&key) {
                        entry.version = current_version;
                        entry.status = conflict.conflict.current_status;
                    }
                    continue;
                }
                let _ = reconcile_conflict(core, &server, &tracked.ask_id, &conflict).await;
                return Ok(());
            }
            Err(AskInboxClientError::NotFound(_)) => {
                core.harness().ask_inbox.record_settled(
                    &tracked.server_id,
                    &tracked.ask_id,
                    AskInboxStatus::Answered,
                    current_version,
                );
                return Ok(());
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Pushes a local withdraw (`status: "withdrawn"`) using atomic CAS `expectedVersion`.
/// Retries non-terminal 409 conflicts (e.g., snooze wake) up to `MAX_CAS_RETRIES` times.
pub(crate) fn on_local_withdrawn(core: &Arc<Core>, ask_id: String) {
    let tracked = {
        let mut state = core.harness().ask_inbox.state.locked();
        if state.applying_remote.iter().any(|(_, id)| id == &ask_id) {
            return;
        }
        let tracked = state
            .tracked
            .iter()
            .find(|((_, id), _)| id == &ask_id)
            .map(|(_, entry)| entry.clone());
        if tracked.is_none() {
            let in_flight_key = state
                .in_flight_publish
                .iter()
                .find(|(_, id)| id == &ask_id)
                .cloned();
            if let Some(key) = in_flight_key {
                state
                    .pending_local_action
                    .insert(key, PendingLocalAction::Withdraw);
            }
            return;
        }
        tracked
    };

    let Some(tracked) = tracked else {
        return;
    };
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let _ = push_local_withdraw(&core, &tracked).await;
    });
}

async fn push_local_withdraw(
    core: &Arc<Core>,
    tracked: &TrackedAsk,
) -> Result<(), AskInboxClientError> {
    let Some(server) = core.servers().for_server(&tracked.server_id) else {
        return Ok(());
    };
    let key = (tracked.server_id.clone(), tracked.ask_id.clone());
    let mut current_version = tracked.version;

    for attempt in 0..=MAX_CAS_RETRIES {
        match withdraw_cas(&server, &tracked.ask_id, current_version).await {
            Ok(item) => {
                core.harness().ask_inbox.record_settled(
                    &tracked.server_id,
                    &item.ask_id,
                    item.status,
                    item.version,
                );
                return Ok(());
            }
            Err(AskInboxClientError::Conflict(conflict)) => {
                if conflict.conflict.current_status.is_active()
                    && conflict.conflict.current_version > current_version
                    && attempt < MAX_CAS_RETRIES
                {
                    current_version = conflict.conflict.current_version;
                    let mut state = core.harness().ask_inbox.state.locked();
                    if let Some(entry) = state.tracked.get_mut(&key) {
                        entry.version = current_version;
                        entry.status = conflict.conflict.current_status;
                    }
                    continue;
                }
                let _ = reconcile_conflict(core, &server, &tracked.ask_id, &conflict).await;
                return Ok(());
            }
            Err(AskInboxClientError::NotFound(_)) => {
                core.harness().ask_inbox.record_settled(
                    &tracked.server_id,
                    &tracked.ask_id,
                    AskInboxStatus::Withdrawn,
                    current_version,
                );
                return Ok(());
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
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
        state
            .tracked
            .iter()
            .find(|((server_id, id), _)| {
                id == &ask_id && !state.settled.contains_key(&(server_id.clone(), id.clone()))
            })
            .map(|(_, entry)| entry.clone())
    };

    let Some(tracked) = tracked else {
        return;
    };
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let Some(server) = core.servers().for_server(&tracked.server_id) else {
            return;
        };
        let key = (tracked.server_id.clone(), tracked.ask_id.clone());
        let mut current_version = tracked.version;

        for attempt in 0..=1 {
            let result = match snoozed_until_ms {
                Some(until_ms) => {
                    snooze_cas(
                        &server,
                        &tracked.ask_id,
                        current_version,
                        format_rfc3339_ms(until_ms),
                    )
                    .await
                }
                None => unsnooze_cas(&server, &tracked.ask_id, current_version).await,
            };
            match result {
                Ok(item) => {
                    let mut state = core.harness().ask_inbox.state.locked();
                    if let Some(entry) = state.tracked.get_mut(&key) {
                        entry.version = item.version;
                        entry.status = item.status;
                    }
                    return;
                }
                Err(AskInboxClientError::Conflict(conflict)) => {
                    if conflict.conflict.current_status.is_active()
                        && conflict.conflict.current_version > current_version
                        && attempt == 0
                    {
                        current_version = conflict.conflict.current_version;
                        let mut state = core.harness().ask_inbox.state.locked();
                        if let Some(entry) = state.tracked.get_mut(&key) {
                            entry.version = current_version;
                            entry.status = conflict.conflict.current_status;
                        }
                        continue;
                    }
                    let _ = reconcile_conflict(&core, &server, &tracked.ask_id, &conflict).await;
                    return;
                }
                Err(_) => return,
            }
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
                let key = (server_id.clone(), receipt.ask_id.clone());
                if let Some(settled) = state.settled.get(&key) {
                    if receipt.version <= settled.version || settled.status.is_terminal() {
                        continue;
                    }
                }
                if let Some(tracked) = state.tracked.get(&key) {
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
                tracked.dek.as_bytes(),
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
                let key = (server_id.clone(), tracked.ask_id.clone());
                if let Some(entry) = state.tracked.get_mut(&key) {
                    entry.wrapped_for.insert(device_key.clone());
                }
            }
        }
    });
}

/// Pulls changed asks for this host on `server` (initial sync + reconnect catch-up), reconciles
/// each item, and tops up missing DEK slots for newly paired standing devices on `/v1/devices`.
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
    // Without `since`, `server/api` defaults to active-only (`["open", "snoozed"]`), which would
    // omit offline terminal `answered`/`withdrawn`/`expired` updates. Pass `status: "all"`.
    let status_filter = since.is_none().then(|| "all".to_owned());

    let mut cursor: Option<String> = None;
    let mut first_page_server_time: Option<String> = None;
    let mut completed_all_pages = false;
    let mut outcomes = Vec::new();

    for _ in 0..20 {
        let query = AskInboxListQuery {
            status: status_filter.clone(),
            since: since.clone(),
            cursor: cursor.clone(),
            origin_host_id: Some(own_host_id.clone()),
            org_id: None,
            limit: Some(100),
            requested_device_id: Some(own_host_id.clone()),
        };
        let page = list(server, &query).await?;
        if let Some(server_ms) = parse_rfc3339(&page.server_time) {
            core.harness()
                .ask_inbox
                .note_server_time_ms(&server.server_id, server_ms);
        }
        if first_page_server_time.is_none() {
            first_page_server_time = Some(page.server_time.clone());
        }
        for item in &page.items {
            let outcome = apply_remote_item(core, server, item).await;
            outcomes.push((item.ask_id.clone(), outcome));
        }
        match page.next_cursor {
            Some(next) if !next.is_empty() => cursor = Some(next),
            _ => {
                completed_all_pages = true;
                break;
            }
        }
    }

    if completed_all_pages {
        if let Some(server_time) = first_page_server_time {
            core.harness()
                .ask_inbox
                .state
                .locked()
                .since_by_server
                .insert(server.server_id.clone(), server_time);
        }
    }

    reconcile_missing_key_slots(core, server).await;
    Ok(outcomes)
}

/// Reconciles missing DEK slots for active tracked asks on `server` against `/v1/devices`.
/// Covers newly paired phones/other hosts whose `device.added` event was only routed to them.
async fn reconcile_missing_key_slots(core: &Arc<Core>, server: &ServerContext) {
    let Some(host_key) = server.remote.host_key() else {
        return;
    };
    let own_host_id = host_key.public().to_string();
    let active: Vec<TrackedAsk> = {
        let state = core.harness().ask_inbox.state.locked();
        state
            .tracked
            .values()
            .filter(|tracked| tracked.server_id == server.server_id && tracked.status.is_active())
            .cloned()
            .collect()
    };
    if active.is_empty() {
        return;
    }

    let Ok(fetched) = list_devices_with_time(server).await else {
        return;
    };
    if let Some(http_ts) = fetched.server_time_ms {
        core.harness()
            .ask_inbox
            .note_server_time_ms(&server.server_id, http_ts);
    }
    let cached_server_time = core
        .harness()
        .ask_inbox
        .cached_server_time_ms(&server.server_id);
    let (sweeper_now_ms, _) =
        resolve_sweeper_now_ms(fetched.server_time_ms, cached_server_time, epoch_ms());
    let live_hosts = live_host_keys_on(core, server);
    let revoked_keys = server.remote.revoked_keys();
    let plan = evaluate_ghost_hosts(
        &fetched.list.devices,
        &own_host_id,
        &live_hosts,
        &revoked_keys,
        sweeper_now_ms,
        GhostHostSweepPolicy::default(),
    );
    let standing = plan.slot_recipients();

    for tracked in active {
        let missing: Vec<AskInboxRecipient> = standing
            .iter()
            .filter(|recipient| !tracked.wrapped_for.contains(&recipient.device_id))
            .cloned()
            .collect();
        if missing.is_empty() {
            continue;
        }
        let scope = AskInboxScope {
            server_id: tracked.server_id.as_str().to_owned(),
            user_id: tracked.user_id.clone(),
            org_id: tracked.org_id.clone(),
            ask_id: tracked.ask_id.clone(),
            origin_host_id: tracked.origin_host_id.clone(),
        };
        let Ok(key_slots) =
            wrap_dek_for_recipients(tracked.dek.as_bytes(), &host_key, &scope, &missing)
        else {
            continue;
        };
        if upsert_keys(
            server,
            &tracked.ask_id,
            &AskInboxKeysUpsertRequest { key_slots },
        )
        .await
        .is_ok()
        {
            let mut state = core.harness().ask_inbox.state.locked();
            let key = (server.server_id.clone(), tracked.ask_id.clone());
            if let Some(entry) = state.tracked.get_mut(&key) {
                for recipient in missing {
                    entry.wrapped_for.insert(recipient.device_id);
                }
            }
        }
    }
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
                    &server.server_id,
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

/// Applies an authoritative server `AskInboxItem` to local state, enforcing strict server/org/origin
/// isolation, idempotency, AAD verification, restart rehydration, zero duplicate answer delivery,
/// and zero ghost re-opening.
pub(crate) async fn apply_remote_item(
    core: &Arc<Core>,
    server: &ServerContext,
    item: &AskInboxItem,
) -> ReconcileOutcome {
    let Some(own_host_id) = server.remote.core_id() else {
        return ReconcileOutcome::IgnoredScopeMismatch;
    };
    if item.origin_host_id != own_host_id {
        return ReconcileOutcome::IgnoredScopeMismatch;
    }

    // Strict inbound multi-server & org isolation: if this ask is open locally, verify that
    // its authoritative owning `ServerContext` and `org_id` match `server` and `item.org_id`.
    let local_snapshot = core.harness().questions.open_person_snapshot(&item.ask_id);
    if let Some(snapshot) = local_snapshot.as_ref() {
        let Some(target) = resolve_ask_target(core, &snapshot.agent_id, &snapshot.project) else {
            return ReconcileOutcome::IgnoredScopeMismatch;
        };
        if target.server.server_id != server.server_id || target.raw_org_id != item.org_id {
            return ReconcileOutcome::IgnoredScopeMismatch;
        }
    }

    let key = (server.server_id.clone(), item.ask_id.clone());
    let has_tracked = {
        let mut state = core.harness().ask_inbox.state.locked();
        if let Some(settled) = state.settled.get_mut(&key) {
            if item.version > settled.version && item.status.is_terminal() {
                settled.version = item.version;
                settled.status = item.status;
            }
            state.tracked.remove(&key);
            return ReconcileOutcome::AlreadySettled;
        }
        if let Some(tracked) = state.tracked.get_mut(&key) {
            if tracked.org_id != item.org_id {
                return ReconcileOutcome::IgnoredScopeMismatch;
            }
            if item.version >= tracked.version {
                tracked.version = item.version;
                tracked.status = item.status;
            }
            for slot in &item.key_slots {
                tracked.wrapped_for.insert(slot.recipient_device_id.clone());
            }
            true
        } else {
            false
        }
    };

    match item.status {
        AskInboxStatus::Answered => {
            let dek = match resolve_dek_for_item(core, server, item).await {
                Ok(dek) => dek,
                Err(error) => return ReconcileOutcome::CryptoError(error),
            };
            let payload = match open_ask_answer(dek.as_bytes(), server.server_id.as_str(), item) {
                Ok(payload) => payload,
                Err(error) => return ReconcileOutcome::CryptoError(error),
            };

            // Atomically claim settlement before delivering so concurrent receipts or local
            // CAS races cannot deliver the same answer twice.
            {
                let mut state = core.harness().ask_inbox.state.locked();
                if state.settled.contains_key(&key) {
                    return ReconcileOutcome::AlreadySettled;
                }
                state.settled.insert(
                    key.clone(),
                    SettledAsk {
                        status: AskInboxStatus::Answered,
                        version: item.version,
                        settled_at_ms: epoch_ms(),
                    },
                );
                state.tracked.remove(&key);
                state.applying_remote.insert(key.clone());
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
                .remove(&key);
            outcome
        }
        AskInboxStatus::Withdrawn | AskInboxStatus::Expired => {
            core.harness().ask_inbox.record_settled(
                &server.server_id,
                &item.ask_id,
                item.status,
                item.version,
            );
            if local_snapshot.is_some() {
                if let Some((project, task_id)) =
                    core.harness().questions.close_from_inbox(&item.ask_id)
                {
                    crate::server::board::on_ask_withdrawn(core, &project, task_id, &item.ask_id);
                    core.changed(What::ViewNow);
                    return ReconcileOutcome::ClosedLocal;
                }
            }
            ReconcileOutcome::ConvergedAlreadyClosed
        }
        AskInboxStatus::Open | AskInboxStatus::Snoozed => {
            // Rehydrate `state.tracked` after a core restart when an open local question matches
            // an active server item so subsequent answer/withdraw/snooze/edit CAS transitions work.
            if !has_tracked && local_snapshot.is_some() {
                let dek = match resolve_dek_for_item(core, server, item).await {
                    Ok(dek) => dek,
                    Err(error) => return ReconcileOutcome::CryptoError(error),
                };
                let body = match open_ask_body(dek.as_bytes(), server.server_id.as_str(), item) {
                    Ok(body) => body,
                    Err(error) => return ReconcileOutcome::CryptoError(error),
                };
                let payload_hash = hash_body_payload(&body);
                let wrapped_for: HashSet<String> = item
                    .key_slots
                    .iter()
                    .map(|slot| slot.recipient_device_id.clone())
                    .collect();
                let mut state = core.harness().ask_inbox.state.locked();
                if !state.settled.contains_key(&key) {
                    state.tracked.insert(
                        key,
                        TrackedAsk {
                            ask_id: item.ask_id.clone(),
                            server_id: server.server_id.clone(),
                            user_id: item.user_id.clone(),
                            org_id: item.org_id.clone(),
                            origin_host_id: item.origin_host_id.clone(),
                            dek,
                            version: item.version,
                            status: item.status,
                            payload_hash,
                            wrapped_for,
                        },
                    );
                }
            }
            ReconcileOutcome::ActiveSynced
        }
        AskInboxStatus::Unknown => ReconcileOutcome::ActiveSynced,
    }
}

async fn resolve_dek_for_item(
    core: &Core,
    server: &ServerContext,
    item: &AskInboxItem,
) -> Result<AskDek, String> {
    let key = (server.server_id.clone(), item.ask_id.clone());
    if let Some(dek) = core
        .harness()
        .ask_inbox
        .state
        .locked()
        .tracked
        .get(&key)
        .map(|entry| entry.dek.clone())
    {
        return Ok(dek);
    }
    let host_key = server
        .remote
        .host_key()
        .ok_or_else(|| "host secret key unavailable for ask DEK unwrap".to_owned())?;
    let own_key = host_key.public().to_string();
    let needs_pq = item
        .key_slots
        .iter()
        .any(|slot| slot.recipient_device_id == own_key && slot.envelope_version == 3);
    let host_pq = if needs_pq {
        sikemux_remote::server::vault::host_pq_keypair(core, &host_key).await
    } else {
        None
    };
    let mut allowed: Vec<String> = vec![item.origin_host_id.clone(), own_key];
    for link in server.remote.links() {
        allowed.push(link.id);
    }
    let allowed_refs: Vec<&str> = allowed.iter().map(String::as_str).collect();
    let dek = unwrap_dek_for_device(
        &host_key,
        host_pq.as_ref(),
        server.server_id.as_str(),
        item,
        allowed_refs,
    )?;
    Ok(AskDek::from_bytes(dek))
}

/// Runs the non-destructive 3-tier ghost-host classifier on `server` if the per-server throttle
/// interval has elapsed (never calls destructive `DELETE /v1/devices/:key`).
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

/// Unconditionally runs the non-destructive 3-tier ghost-host classifier on `server`.
pub(crate) async fn sweep_ghost_hosts_now(
    core: &Core,
    server: &ServerContext,
    policy: GhostHostSweepPolicy,
) -> Result<GhostHostSweepReport, AskInboxClientError> {
    let live_hosts = live_host_keys_on(core, server);
    let cached_server_time = core
        .harness()
        .ask_inbox
        .cached_server_time_ms(&server.server_id);
    let report = sweep_ghost_hosts_on(server, &live_hosts, cached_server_time, policy).await?;
    if let Some(ts) = report.server_time_ms {
        core.harness()
            .ask_inbox
            .note_server_time_ms(&server.server_id, ts);
    }
    Ok(report)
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
