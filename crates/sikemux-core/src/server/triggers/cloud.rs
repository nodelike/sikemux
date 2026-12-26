//! Class A vs Class B cloud trigger sync, E2EE `sealed_spec` encryption under the Scope Epoch Key,
//! explicit IANA timezone capture, cross-host capability-aware dispatch, and `waiting_capability`
//! surfacing via core's `person_calls` Ask path.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use sikemux_accounts::hooks::{TriggerDelivery, TriggerWaitingCapability};
use sikemux_accounts::triggers::{
    ScopeTriggerPatch, ScopeTriggerPut, TriggerKind, TriggerMisfirePolicy, TriggerScheduleSpec,
    TriggerTargetKind,
};
use sikemux_crypto::{open_bytes, seal_bytes};
use sikemux_fold::trigger as fired;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_remote::server::cloud_state::{
    unlock_from_local_keychain, CloudStateApi, HttpCloudStateClient, LocalCloudStateMeta,
    ScopeKeyManager, SystemKeychainStore,
};
use sikemux_view::calls::{CallAsker, CallOption};
use sikemux_view::chat::{TriggerFired, TriggerWhen};

use crate::accounts::live::parse_rfc3339;
use crate::cloud_state::{CloudStateSyncEngine, SyncPolicy};
use crate::server::account::api::host_request;
use crate::server::parts::Parts;
use crate::server::person_calls::{self, Raise};
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;

use super::super::{messages, Core};
use super::Trigger;

/// Stable key prefix for `person_calls` Ask cards raised when no capable host is online.
pub(crate) const TRIGGER_WAITING_CAP: &str = "trigger_waiting_cap|";

/// Split between host-ephemeral (Class A) and cloud-synced durable (Class B) triggers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TriggerClass {
    /// Strictly host-local (`park`, local shell `check`) — never synced to `/v1/triggers`.
    HostEphemeral,
    /// Durable trigger (`once`, `daily`, `every`, `webhook`, `mod`, `mail`, `ci`, `rundeck`)
    /// synced to `/v1/triggers` with E2EE `sealed_spec`.
    CloudDurable,
}

/// Encrypted payload inside `scope_triggers.sealed_spec` (AES-256-GCM under Scope Epoch Key).
/// The server never sees prompts, titles, or target chat metadata in plaintext.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SealedTriggerSpec {
    pub title: String,
    pub prompt: String,
    pub target: TriggerTargetSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_trigger_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by_host_key: Option<String>,
    /// Logical host-independent repository directory (`repo:<identity>[#<subpath>]`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_dir: Option<String>,
}

/// Target descriptor stored inside the E2EE `sealed_spec` for cross-host failover dispatch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum TriggerTargetSpec {
    Chief {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_identity: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_folder: Option<String>,
    },
    Role {
        role_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_identity: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_folder: Option<String>,
    },
    Work {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_identity: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_folder: Option<String>,
        work_id: u64,
    },
    Board {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_identity: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_folder: Option<String>,
    },
    Chat {
        agent_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_identity: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_folder: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pinned_host_key: Option<String>,
    },
}

/// Classifies a trigger into Class A (host-ephemeral) vs Class B (cloud-synced durable).
pub(super) fn classify(trigger: &Trigger) -> TriggerClass {
    if trigger.park.is_some() || trigger.check.is_some() {
        TriggerClass::HostEphemeral
    } else {
        TriggerClass::CloudDurable
    }
}

/// Deterministic idempotency key for scheduled slots, shared byte-for-byte with the cloud ticker
/// (`sched:<triggerId>:<dueAtMs>`) so offline local firing and cloud delivery never double-fire.
pub(crate) fn schedule_idempotency_key(cloud_id: &str, due_at_ms: u64) -> String {
    format!("sched:{cloud_id}:{due_at_ms}")
}

/// Generates a random opaque cloud trigger identifier (`trg_<24 hex chars>`).
pub(super) fn new_cloud_trigger_id() -> String {
    let mut bytes = [0u8; 12];
    if SystemRandom::new().fill(&mut bytes).is_err() {
        return format!("trg_{}", epoch_ms());
    }
    format!("trg_{}", hex::encode(bytes))
}

/// Captures the host OS's explicit IANA timezone (e.g. `Asia/Kolkata`, `America/New_York`, `UTC`)
/// with zero extra crate dependencies. Never returns `Host` or numeric offsets.
pub(crate) fn detect_local_iana_timezone() -> String {
    if let Ok(tz) = std::env::var("TZ") {
        let candidate = tz.trim().strip_prefix(':').unwrap_or(tz.trim());
        if is_valid_iana_timezone(candidate) {
            return candidate.to_owned();
        }
        if let Some(parsed) = parse_zoneinfo_path(candidate) {
            return parsed;
        }
    }
    if let Ok(target) = std::fs::read_link("/etc/localtime") {
        if let Some(parsed) = parse_zoneinfo_path(&target.to_string_lossy()) {
            return parsed;
        }
    }
    if let Ok(contents) = std::fs::read_to_string("/etc/timezone") {
        let candidate = contents.trim();
        if is_valid_iana_timezone(candidate) {
            return candidate.to_owned();
        }
    }
    "UTC".to_owned()
}

/// Extracts an IANA timezone name from a zoneinfo symlink target path.
pub(crate) fn parse_zoneinfo_path(path: &str) -> Option<String> {
    let markers = ["zoneinfo.default/", "zoneinfo/"];
    for marker in markers {
        if let Some((_, rest)) = path.rsplit_once(marker) {
            let trimmed = rest.trim_matches('/');
            if is_valid_iana_timezone(trimmed) {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Validates that `tz` looks like an explicit IANA timezone name (never `"Host"` or numeric offset).
pub(crate) fn is_valid_iana_timezone(tz: &str) -> bool {
    let tz = tz.trim();
    if tz.is_empty()
        || tz.len() > 64
        || tz.eq_ignore_ascii_case("host")
        || tz.eq_ignore_ascii_case("local")
        || tz.contains("..")
    {
        return false;
    }
    if matches!(tz, "UTC" | "Etc/UTC" | "Etc/GMT" | "GMT") {
        return true;
    }
    if !tz.contains('/') {
        return false;
    }
    let mut parts = tz.split('/');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.is_empty() || !first.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    let mut count = 1usize;
    for part in parts {
        count += 1;
        if count > 3 || part.is_empty() {
            return false;
        }
        if !part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+'))
        {
            return false;
        }
    }
    count >= 2
}

/// AAD binding ciphertext to its `(scope_id, trigger_id, epoch)` tuple.
pub(crate) fn trigger_aad(scope_id: &str, trigger_id: &str, epoch: i64) -> String {
    format!("sikemux:trigger:v1|{scope_id}|{trigger_id}|{epoch}")
}

/// Encrypts `spec` under the Scope Epoch Key (`AES-256-GCM`) and encodes as standard base64.
pub(crate) fn seal_spec(
    scope_id: &str,
    trigger_id: &str,
    epoch: i64,
    key: &[u8; 32],
    spec: &SealedTriggerSpec,
) -> Result<String, String> {
    let plain = serde_json::to_vec(spec).map_err(|err| format!("serialize trigger spec: {err}"))?;
    let aad = trigger_aad(scope_id, trigger_id, epoch);
    let sealed = seal_bytes(key, &aad, &plain)
        .ok_or_else(|| "encrypt trigger sealed_spec failed".to_owned())?;
    Ok(STANDARD.encode(sealed))
}

/// Decrypts a base64 `sealed_spec` ciphertext under the Scope Epoch Key (`AES-256-GCM`).
pub(crate) fn open_spec(
    scope_id: &str,
    trigger_id: &str,
    epoch: i64,
    key: &[u8; 32],
    sealed_b64: &str,
) -> Result<SealedTriggerSpec, String> {
    let ciphertext = STANDARD
        .decode(sealed_b64)
        .map_err(|err| format!("decode sealed_spec base64: {err}"))?;
    let aad = trigger_aad(scope_id, trigger_id, epoch);
    let plain = open_bytes(key, &aad, &ciphertext).ok_or_else(|| {
        "decrypt trigger sealed_spec failed (wrong key or tampered AAD)".to_owned()
    })?;
    serde_json::from_slice(&plain).map_err(|err| format!("parse unsealed trigger spec: {err}"))
}

/// AAD binding Tier-1 trigger cursor/dedupe state ciphertext to its `(scope_id, epoch)` tuple.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn trigger_state_aad(scope_id: &str, epoch: i64) -> String {
    format!("sikemux:trigger-state:v1|{scope_id}|{epoch}")
}

/// Encrypts a bounded [`TriggerSyncState`] under the Scope Epoch Key (`AES-256-GCM`).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn seal_trigger_sync_state(
    scope_id: &str,
    epoch: i64,
    key: &[u8; 32],
    state: &crate::cloud_state::TriggerSyncState,
) -> Result<String, String> {
    let plain =
        serde_json::to_vec(state).map_err(|err| format!("serialize trigger sync state: {err}"))?;
    let aad = trigger_state_aad(scope_id, epoch);
    let sealed = seal_bytes(key, &aad, &plain)
        .ok_or_else(|| "encrypt trigger sync state failed".to_owned())?;
    Ok(STANDARD.encode(sealed))
}

/// Decrypts a base64 [`TriggerSyncState`] ciphertext under the Scope Epoch Key (`AES-256-GCM`).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn open_trigger_sync_state(
    scope_id: &str,
    epoch: i64,
    key: &[u8; 32],
    sealed_b64: &str,
) -> Result<crate::cloud_state::TriggerSyncState, String> {
    let ciphertext = STANDARD
        .decode(sealed_b64)
        .map_err(|err| format!("decode trigger sync state base64: {err}"))?;
    let aad = trigger_state_aad(scope_id, epoch);
    let plain = open_bytes(key, &aad, &ciphertext).ok_or_else(|| {
        "decrypt trigger sync state failed (wrong key or tampered AAD)".to_owned()
    })?;
    serde_json::from_slice(&plain)
        .map_err(|err| format!("parse unsealed trigger sync state: {err}"))
}

/// Registers an active Scope Epoch Key on this host for sealing/unsealing Class B triggers.
#[allow(dead_code)]
pub(crate) fn register_scope_trigger_key(
    core: &Core,
    scope_id: impl Into<String>,
    epoch: i64,
    key: [u8; 32],
) {
    let scope_id = scope_id.into();
    core.triggers()
        .scope_keys
        .locked()
        .insert((scope_id.clone(), epoch), key);
    super::super::hooks::add_scope_subscription(core, scope_id);
}

pub(crate) fn find_scope_trigger_key(core: &Core, scope_id: &str, epoch: i64) -> Option<[u8; 32]> {
    core.triggers()
        .scope_keys
        .locked()
        .get(&(scope_id.to_owned(), epoch))
        .copied()
}

pub(crate) fn latest_scope_trigger_key(core: &Core, scope_id: &str) -> Option<(i64, [u8; 32])> {
    let keys = core.triggers().scope_keys.locked();
    keys.iter()
        .filter(|((scope, _), _)| scope == scope_id)
        .max_by_key(|((_, epoch), _)| *epoch)
        .map(|((_, epoch), key)| (*epoch, *key))
}

/// Resolves the org-agnostic default scope id (`personal:*`, `org:*`, `space:*`, `project:*`)
/// for a trigger on this host when none is explicitly set.
pub(super) fn default_scope_id(core: &Core) -> Option<String> {
    if let Some(owner) = core.servers().primary().remote.owner() {
        return Some(format!("personal:{owner}"));
    }
    let keys = core.triggers().scope_keys.locked();
    let mut scopes: Vec<&String> = keys.keys().map(|(scope, _)| scope).collect();
    scopes.sort();
    scopes.dedup();
    (scopes.len() == 1)
        .then(|| scopes.into_iter().next().cloned())
        .flatten()
}

/// Resolves the org-agnostic scope id used for poller leases (`mail`, `ci`, `rundeck`).
pub(super) fn poller_scope_id(core: &Core, trigger: Option<&Trigger>) -> String {
    trigger
        .and_then(|t| t.scope_id.clone())
        .or_else(|| default_scope_id(core))
        .unwrap_or_else(|| "personal:local".to_owned())
}

/// Merges poller-specific capabilities (prioritized first) with this host's advertised
/// capabilities, deduped and capped to the protocol `PollerLeaseAcquire` limit (32 items).
pub(super) fn poller_host_capabilities(core: &Core, extra: &[&str]) -> Vec<String> {
    let mut caps: Vec<String> = Vec::new();
    for cap in extra {
        let trimmed = cap.trim();
        if !trimmed.is_empty() && !caps.iter().any(|existing| existing == trimmed) {
            caps.push(trimmed.to_owned());
        }
    }
    for cap in super::super::hooks::host_capabilities(core) {
        if caps.len() >= 32 {
            break;
        }
        if !caps.iter().any(|existing| existing == &cap) {
            caps.push(cap);
        }
    }
    caps.truncate(32);
    caps
}

/// Records a cloud/offline schedule deduplication key under `(scope_id, 0, idempotency_key)`.
/// Returns `true` if this is the first time seeing this slot, `false` if already fired.
pub(crate) fn record_cloud_dedupe(
    core: &Core,
    scope_id: &str,
    idempotency_key: &str,
    now: u64,
) -> bool {
    core.triggers()
        .dedupe()
        .check_and_record(scope_id, 0, idempotency_key, now)
}

/// Builds a `ScopeTriggerPut` request for a Class B trigger. Returns `None` for Class A triggers
/// or when no scope/epoch key is loaded on this host (preserving standalone/offline mode).
pub(super) fn build_put_payload(
    core: &Core,
    trigger: &Trigger,
) -> Option<(String, ScopeTriggerPut)> {
    if classify(trigger) == TriggerClass::HostEphemeral {
        return None;
    }
    let cloud_id = trigger.cloud_id.clone()?;
    let scope_id = trigger
        .scope_id
        .clone()
        .or_else(|| default_scope_id(core))?;
    let (epoch, key) = latest_scope_trigger_key(core, &scope_id)?;
    let (kind, schedule_spec) = trigger_schedule_parts(trigger);
    let timezone = trigger
        .timezone
        .as_deref()
        .filter(|tz| is_valid_iana_timezone(tz))
        .map(str::to_owned)
        .unwrap_or_else(detect_local_iana_timezone);
    let (target_kind, target) = build_target_spec(core, trigger);
    let repo_dir = trigger
        .ci
        .as_ref()
        .map(|ci| super::repo_path::encode_for_core(core, &ci.dir))
        .or_else(|| {
            trigger
                .check
                .as_ref()
                .map(|check| super::repo_path::encode_for_core(core, &check.dir))
        });
    let required_capabilities = repo_dir
        .as_deref()
        .and_then(super::repo_path::repo_capability_for)
        .map(|cap| vec![cap]);
    let spec = SealedTriggerSpec {
        title: trigger.title.clone(),
        prompt: trigger.prompt.clone(),
        target,
        local_trigger_id: Some(trigger.id),
        created_by_host_key: core.remote().core_id(),
        repo_dir,
    };
    let sealed_spec = seal_spec(&scope_id, &cloud_id, epoch, &key, &spec).ok()?;
    let preferred_host_key = core.remote().core_id();

    let put = ScopeTriggerPut {
        scope_id,
        kind,
        schedule_spec,
        timezone,
        misfire_policy: Some(TriggerMisfirePolicy::FireOnce),
        required_capabilities,
        preferred_host_key,
        target_kind,
        epoch,
        sealed_spec,
        enabled: Some(trigger.stopped.is_none()),
        paused_reason: None,
    };
    Some((cloud_id, put))
}

fn trigger_schedule_parts(trigger: &Trigger) -> (TriggerKind, TriggerScheduleSpec) {
    let empty = TriggerScheduleSpec {
        at_ms: None,
        seconds: None,
        anchor_ms: None,
        minute: None,
        weekdays: None,
        cron: None,
    };
    if trigger.rundeck.is_some() {
        return (TriggerKind::Rundeck, empty);
    }
    match &trigger.when {
        TriggerWhen::Once { at } => (
            TriggerKind::Once,
            TriggerScheduleSpec {
                at_ms: i64::try_from(*at).ok(),
                ..empty
            },
        ),
        TriggerWhen::Every { seconds } => (
            TriggerKind::Every,
            TriggerScheduleSpec {
                seconds: i64::try_from(*seconds).ok(),
                anchor_ms: trigger.next_at.and_then(|at| {
                    let step = seconds.saturating_mul(1000);
                    i64::try_from(at.saturating_sub(step)).ok()
                }),
                ..empty
            },
        ),
        TriggerWhen::Daily { minute, weekdays } => (
            TriggerKind::Daily,
            TriggerScheduleSpec {
                minute: Some(i64::from(*minute)),
                weekdays: (!weekdays.is_empty())
                    .then(|| weekdays.iter().map(|day| i64::from(*day)).collect()),
                ..empty
            },
        ),
        TriggerWhen::Webhook { .. } => (TriggerKind::Webhook, empty),
        TriggerWhen::Mod { .. } => (TriggerKind::Mod, empty),
        TriggerWhen::Mail { .. } => (TriggerKind::Mail, empty),
        TriggerWhen::Ci { .. } => (TriggerKind::Ci, empty),
    }
}

fn build_target_spec(core: &Core, trigger: &Trigger) -> (TriggerTargetKind, TriggerTargetSpec) {
    let project_identity_of = |folder: &str| {
        core.workspaces()
            .projects()
            .into_iter()
            .find(|project| project.path.as_os_str() == folder)
            .and_then(|project| project.identity)
    };
    if let (Some(folder), Some(work_id)) = (&trigger.work_project, trigger.work_id) {
        return (
            TriggerTargetKind::Work,
            TriggerTargetSpec::Work {
                project_identity: project_identity_of(folder),
                project_folder: Some(folder.clone()),
                work_id,
            },
        );
    }
    if let Some(folder) = &trigger.board {
        return (
            TriggerTargetKind::Board,
            TriggerTargetSpec::Board {
                project_identity: project_identity_of(folder),
                project_folder: Some(folder.clone()),
            },
        );
    }
    if let Some(project) = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|project| project.chief.as_deref() == Some(trigger.agent_id.as_str()))
    {
        return (
            TriggerTargetKind::Chief,
            TriggerTargetSpec::Chief {
                project_identity: project.identity,
                project_folder: Some(project.path.to_string_lossy().into_owned()),
            },
        );
    }
    let project_folder = core
        .names()
        .get(&trigger.agent_id)
        .map(|named| named.project);
    let project_identity = project_folder.as_deref().and_then(project_identity_of);
    let session_id = trigger.paused.as_ref().map(|held| held.session_id.clone());
    (
        TriggerTargetKind::Chat,
        TriggerTargetSpec::Chat {
            agent_id: trigger.agent_id.clone(),
            session_id,
            project_identity,
            project_folder,
            pinned_host_key: None,
        },
    )
}

/// Non-blocking best-effort PUT to `/v1/triggers/{id}` for Class B triggers when signed in.
/// Strict no-op for Class A triggers or when offline / signed out.
pub(super) fn sync_put_async(core: &Arc<Core>, trigger: &Trigger) {
    if core.servers().primary().remote.signed_in_api().is_none() {
        return;
    }
    let Some((cloud_id, payload)) = build_put_payload(core, trigger) else {
        return;
    };
    let Ok(body) = serde_json::to_value(&payload) else {
        return;
    };
    let core = core.clone();
    tokio::spawn(async move {
        let path = format!("/v1/triggers/{cloud_id}");
        if let Err(error) = host_request(&core, Method::PUT, &path, Some(body)).await {
            eprintln!("sikemux core: cloud trigger {cloud_id} sync deferred: {error}");
            return;
        }
        super::super::hooks::connect(&core);
    });
}

/// Non-blocking best-effort PATCH to toggle `enabled` on `/v1/triggers/{id}` for Class B triggers.
pub(super) fn sync_patch_enabled_async(core: &Arc<Core>, trigger: &Trigger) {
    if classify(trigger) == TriggerClass::HostEphemeral
        || core.servers().primary().remote.signed_in_api().is_none()
    {
        return;
    }
    let Some(cloud_id) = trigger.cloud_id.clone() else {
        return;
    };
    let patch = ScopeTriggerPatch {
        schedule_spec: None,
        timezone: None,
        misfire_policy: None,
        required_capabilities: None,
        preferred_host_key: None,
        clear_preferred_host_key: None,
        target_kind: None,
        epoch: None,
        sealed_spec: None,
        enabled: Some(trigger.stopped.is_none()),
        paused_reason: None,
        clear_paused_reason: None,
    };
    let Ok(body) = serde_json::to_value(&patch) else {
        return;
    };
    let core = core.clone();
    tokio::spawn(async move {
        let path = format!("/v1/triggers/{cloud_id}");
        if let Err(error) = host_request(&core, Method::PATCH, &path, Some(body)).await {
            eprintln!("sikemux core: cloud trigger {cloud_id} pause sync deferred: {error}");
        }
    });
}

/// Non-blocking best-effort DELETE to `/v1/triggers/{id}` for Class B triggers.
pub(super) fn sync_delete_async(core: &Core, trigger: &Trigger) {
    if classify(trigger) == TriggerClass::HostEphemeral
        || core.servers().primary().remote.signed_in_api().is_none()
    {
        return;
    }
    let (Some(cloud_id), Some(core)) = (trigger.cloud_id.clone(), core.arc()) else {
        return;
    };
    tokio::spawn(async move {
        let path = format!("/v1/triggers/{cloud_id}");
        if let Err(error) = host_request(&core, Method::DELETE, &path, None).await {
            eprintln!("sikemux core: cloud trigger {cloud_id} delete deferred: {error}");
        }
    });
}

/// Handles a leased cloud trigger delivery over `/v1/hooks/live`.
/// Returns `true` to ACK (handled, duplicate, or permanently malformed), or `false` to NACK
/// so another capable online host in the scope can claim the delivery.
pub(crate) async fn handle_trigger_delivery(core: &Arc<Core>, delivery: TriggerDelivery) -> bool {
    if super::super::swarm_safety::is_frozen(core) || core.host_mode().is_draining_or_standby() {
        return false;
    }
    let Some(key) = find_scope_trigger_key(core, &delivery.scope_id, delivery.epoch) else {
        eprintln!(
            "sikemux core: cloud trigger delivery {} deferred: scope key ({}, epoch {}) not loaded",
            delivery.id, delivery.scope_id, delivery.epoch
        );
        return false;
    };
    let spec = match open_spec(
        &delivery.scope_id,
        &delivery.trigger_id,
        delivery.epoch,
        &key,
        &delivery.sealed_spec,
    ) {
        Ok(spec) => spec,
        Err(error) => {
            eprintln!(
                "sikemux core: dropped unreadable cloud trigger delivery {}: {error}",
                delivery.id
            );
            return true;
        }
    };
    if let Some(repo_dir) = spec.repo_dir.as_deref() {
        if let super::repo_path::RepoPathResolution::MissingRepo { identity, .. } =
            super::repo_path::resolve_for_core(core, repo_dir)
        {
            eprintln!(
                "sikemux core: cloud trigger delivery {} deferred: repo {identity} not checked out on this host",
                delivery.id
            );
            return false;
        }
    }
    let seen_at = parse_rfc3339(&delivery.due_at).unwrap_or_else(epoch_ms);
    let synthetic = synthetic_trigger(&delivery, &spec);

    match &spec.target {
        TriggerTargetSpec::Board {
            project_identity,
            project_folder,
        } => {
            let Some(folder) =
                resolve_local_project(core, project_identity.as_deref(), project_folder.as_deref())
            else {
                return false;
            };
            if !record_cloud_dedupe(core, &delivery.scope_id, &delivery.idempotency_key, seen_at) {
                return true;
            }
            super::dispatch::on_board(core.clone(), &synthetic, &folder, None, None).await;
            true
        }
        TriggerTargetSpec::Work {
            project_identity,
            project_folder,
            work_id,
        } => {
            let Some(folder) =
                resolve_local_project(core, project_identity.as_deref(), project_folder.as_deref())
            else {
                return false;
            };
            if !record_cloud_dedupe(core, &delivery.scope_id, &delivery.idempotency_key, seen_at) {
                return true;
            }
            super::dispatch::on_work(core.clone(), &synthetic, &folder, *work_id, None).await;
            true
        }
        TriggerTargetSpec::Chief {
            project_identity,
            project_folder,
        } => {
            let Some(chief_id) =
                resolve_local_chief(core, project_identity.as_deref(), project_folder.as_deref())
            else {
                return false;
            };
            if !record_cloud_dedupe(core, &delivery.scope_id, &delivery.idempotency_key, seen_at) {
                return true;
            }
            deliver_prompt_to_agent(core, &chief_id, &delivery, &spec).await
        }
        TriggerTargetSpec::Role {
            role_name,
            project_identity,
            project_folder,
        } => {
            let Some(agent_id) = resolve_local_role_agent(
                core,
                role_name,
                project_identity.as_deref(),
                project_folder.as_deref(),
            ) else {
                return false;
            };
            if !record_cloud_dedupe(core, &delivery.scope_id, &delivery.idempotency_key, seen_at) {
                return true;
            }
            deliver_prompt_to_agent(core, &agent_id, &delivery, &spec).await
        }
        TriggerTargetSpec::Chat {
            agent_id,
            session_id,
            project_identity,
            project_folder,
            pinned_host_key,
        } => {
            // 1. Target chat is already open on this host.
            if core.names().get(agent_id).is_some() && !core.workspaces().closed(agent_id) {
                if !record_cloud_dedupe(
                    core,
                    &delivery.scope_id,
                    &delivery.idempotency_key,
                    seen_at,
                ) {
                    return true;
                }
                return deliver_prompt_to_agent(core, agent_id, &delivery, &spec).await;
            }

            // 2. Strictly pinned to another host's unavailable local checkout -> graceful NACK.
            if let Some(pin) = pinned_host_key.as_deref() {
                if core.remote().core_id().as_deref() != Some(pin) {
                    return false;
                }
            }

            // 3. Try reopening the closed chat locally on this host.
            if let Ok(taken) = super::super::launching::reopen_agent(core, agent_id.clone()).await {
                if !record_cloud_dedupe(
                    core,
                    &delivery.scope_id,
                    &delivery.idempotency_key,
                    seen_at,
                ) {
                    return true;
                }
                return deliver_prompt_to_agent(core, &taken.agent_id, &delivery, &spec).await;
            }

            // 4. Cross-host chat failover: attempt Tier-1/2 Cloud-Canonical State archive restore.
            let archive_chat_id = session_id.as_deref().unwrap_or(agent_id.as_str());
            if let Some(restored_summary) =
                restore_chat_archive_on_host(core, &delivery.scope_id, archive_chat_id).await
            {
                if let Some(chief_id) = resolve_local_chief(
                    core,
                    project_identity.as_deref(),
                    project_folder.as_deref(),
                ) {
                    if !record_cloud_dedupe(
                        core,
                        &delivery.scope_id,
                        &delivery.idempotency_key,
                        seen_at,
                    ) {
                        return true;
                    }
                    let mut failover_spec = spec.clone();
                    failover_spec.prompt = format!(
                        "{}\n\n(Restored from cloud chat archive `{archive_chat_id}`: {restored_summary})",
                        spec.prompt
                    );
                    return deliver_prompt_to_agent(core, &chief_id, &delivery, &failover_spec)
                        .await;
                }
            }

            // Not available on this host; NACK so a host holding the chat or archive can claim it.
            false
        }
    }
}

/// Surfaces a rate-limited `waiting_capability` event into core's Ask/notification path
/// (`person_calls`) without modifying any `app/` UI layout.
pub(crate) fn handle_waiting_capability(core: &Core, waiting: TriggerWaitingCapability) {
    let key = format!(
        "{TRIGGER_WAITING_CAP}{}|{}",
        waiting.scope_id, waiting.trigger_id
    );
    if !person_calls::open_keyed_all(core, &key).is_empty() {
        return;
    }
    let caps = if waiting.required_capabilities.is_empty() {
        "a required host capability".to_owned()
    } else {
        waiting.required_capabilities.join(", ")
    };
    let project = core
        .workspaces()
        .projects()
        .into_iter()
        .next()
        .map(|project| project.path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let raise = Raise {
        project,
        asker: CallAsker {
            agent_id: String::new(),
            name: "Sikemux".to_owned(),
            cli: "sikemux".to_owned(),
            chief: false,
        },
        question: format!(
            "Scheduled trigger `{}` is waiting for an online host with {caps}.",
            waiting.trigger_id
        ),
        context: Some(format!(
            "Scope `{}` had a due trigger at {} that requires `{caps}`, but no online host in the scope currently advertises it. Bring a capable host online to run it automatically.",
            waiting.scope_id, waiting.due_at
        )),
        options: vec![CallOption {
            id: "ack".to_owned(),
            label: "Understood".to_owned(),
            detail: Some("Keep waiting until a capable host comes online".to_owned()),
            picture: None,
        }],
        pick: Some("ack".to_owned()),
        against: None,
        evidence: Vec::new(),
        action: None,
        brief: None,
        place: None,
        key: Some(key),
        yes: None,
    };
    if let Err(error) = person_calls::raise(core, raise) {
        eprintln!(
            "sikemux core: waiting_capability notification for trigger {} not raised: {error}",
            waiting.trigger_id
        );
    }
}

async fn deliver_prompt_to_agent(
    core: &Arc<Core>,
    agent_id: &str,
    delivery: &TriggerDelivery,
    spec: &SealedTriggerSpec,
) -> bool {
    let text = fired::text(&TriggerFired {
        title: spec.title.clone(),
        prompt: spec.prompt.clone(),
        request: None,
    });
    let note = format!(
        "Sent by cloud-synced trigger `{}` (due {}, delivery `{}`).",
        delivery.trigger_id, delivery.due_at, delivery.idempotency_key
    );
    match messages::from_trigger_coalescing(
        core,
        agent_id.to_owned(),
        text,
        note,
        Some(format!("cloud-trigger:{}", delivery.trigger_id)),
    )
    .await
    {
        Ok(_) => true,
        Err(error) => {
            eprintln!(
                "sikemux core: cloud trigger {} did not reach chat {agent_id}: {error}",
                delivery.trigger_id
            );
            false
        }
    }
}

fn resolve_local_project(
    core: &Core,
    project_identity: Option<&str>,
    project_folder: Option<&str>,
) -> Option<String> {
    let projects = core.workspaces().projects();
    if let Some(identity) = project_identity {
        if let Some(project) = projects
            .iter()
            .find(|project| project.identity.as_deref() == Some(identity))
        {
            return Some(project.path.to_string_lossy().into_owned());
        }
    }
    if let Some(folder) = project_folder {
        if let Some(project) = projects
            .iter()
            .find(|project| project.path.as_os_str() == folder)
        {
            return Some(project.path.to_string_lossy().into_owned());
        }
    }
    None
}

fn resolve_local_chief(
    core: &Core,
    project_identity: Option<&str>,
    project_folder: Option<&str>,
) -> Option<String> {
    let folder = resolve_local_project(core, project_identity, project_folder)?;
    let chief = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|project| project.path.as_os_str() == folder.as_str())
        .and_then(|project| project.chief)?;
    (core.names().get(&chief).is_some() && !core.workspaces().closed(&chief)).then_some(chief)
}

fn resolve_local_role_agent(
    core: &Core,
    role_name: &str,
    project_identity: Option<&str>,
    project_folder: Option<&str>,
) -> Option<String> {
    if role_name.eq_ignore_ascii_case("chief") {
        return resolve_local_chief(core, project_identity, project_folder);
    }
    let folder = resolve_local_project(core, project_identity, project_folder)?;
    let project_id = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|project| project.path.as_os_str() == folder.as_str())
        .map(|project| project.id)?;
    for agent in core.workspaces().agents() {
        if agent.project != project_id || core.workspaces().closed(&agent.id) {
            continue;
        }
        if let Some(named) = core.names().get(&agent.id) {
            if named.name.eq_ignore_ascii_case(role_name) {
                return Some(agent.id);
            }
        }
    }
    None
}

async fn restore_chat_archive_on_host(
    core: &Arc<Core>,
    scope_id: &str,
    chat_id: &str,
) -> Option<String> {
    let server = core.servers().primary();
    server.remote.signed_in_api()?;
    let user_id = server.remote.owner()?;
    let data_dir: PathBuf = core.work_graph().data_dir()?.to_path_buf();
    let api: Arc<dyn CloudStateApi> = Arc::new(HttpCloudStateClient::new(server.clone()));
    let session = unlock_from_local_keychain(
        api.as_ref(),
        &SystemKeychainStore,
        server.server_id.as_str(),
        &user_id,
    )
    .await
    .ok()
    .flatten()?;
    let meta = LocalCloudStateMeta::load(&data_dir);
    let policy = SyncPolicy {
        local_only_transcripts: meta.local_only_transcripts,
        ..SyncPolicy::default()
    };
    let engine = CloudStateSyncEngine::new(api, ScopeKeyManager::new(session), data_dir, policy);
    let restored = engine
        .restore_chat_on_demand(scope_id, chat_id, true)
        .await
        .ok()
        .flatten()?;
    Some(format!("{} events restored", restored.events.len()))
}

fn synthetic_trigger(delivery: &TriggerDelivery, spec: &SealedTriggerSpec) -> Trigger {
    Trigger {
        id: spec.local_trigger_id.unwrap_or(0),
        agent_id: String::new(),
        board: None,
        work_project: None,
        work_id: None,
        title: spec.title.clone(),
        prompt: spec.prompt.clone(),
        when: TriggerWhen::Once {
            at: parse_rfc3339(&delivery.due_at).unwrap_or_else(epoch_ms),
        },
        next_at: None,
        hook_id: None,
        paused: None,
        ci: None,
        park: None,
        rundeck: None,
        check: None,
        watch: None,
        mail: None,
        webhook_filter: None,
        stopped: None,
        set: None,
        held: Vec::new(),
        dropped: 0,
        from_github: false,
        timezone: None,
        cloud_id: Some(delivery.trigger_id.clone()),
        scope_id: Some(delivery.scope_id.clone()),
    }
}

/// Internal scope key map stored on `Triggers`.
pub(super) type ScopeKeyMap = HashMap<(String, i64), [u8; 32]>;
