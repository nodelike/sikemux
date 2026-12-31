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
use sikemux_calls::org_catalog::OrgCatalogResponse;
use sikemux_crypto::{open_bytes, seal_bytes};
use sikemux_fold::trigger as fired;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_remote::server::cloud_state::{
    org_project_scope_id, org_scope_id, unlock_from_local_keychain, CloudStateApi,
    HttpCloudStateClient, LocalCloudStateMeta, ScopeKeyManager, SystemKeychainStore,
};
use sikemux_view::calls::{CallAsker, CallOption};
use sikemux_view::chat::{TriggerFired, TriggerWhen};

use crate::accounts::live::parse_rfc3339;
use crate::cloud_state::{CloudStateSyncEngine, SyncPolicy};
use crate::server::account::api::host_request_on;
use crate::server::parts::Parts;
use crate::server::person_calls::{self, Raise};
use crate::server::registry::ServerContext;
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
    sikemux_base::json::from_slice(&plain)
        .map_err(|err| format!("parse unsealed trigger spec: {err}"))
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
    sikemux_base::json::from_slice(&plain)
        .map_err(|err| format!("parse unsealed trigger sync state: {err}"))
}

fn parse_org_scope(scope_id: &str) -> Option<(&str, Option<&str>)> {
    if let Some(rest) = scope_id.strip_prefix("project:") {
        let (org_id, project_id) = rest.rsplit_once(':')?;
        if !org_id.is_empty() && !project_id.is_empty() {
            return Some((org_id, Some(project_id)));
        }
        return None;
    }
    if let Some(org_id) = scope_id.strip_prefix("org:") {
        if !org_id.is_empty() {
            return Some((org_id, None));
        }
    }
    None
}

fn u64_to_epoch(epoch: u64) -> i64 {
    i64::try_from(epoch).unwrap_or(i64::MAX)
}

fn org_variants_for(core: &Core, org_id: &str) -> Vec<String> {
    let mut variants = Vec::new();
    let mut push = |value: String| {
        if !value.is_empty() && !variants.iter().any(|existing| existing == &value) {
            variants.push(value);
        }
    };
    push(org_id.to_owned());
    let canonical = crate::server::shares::canonical_org_id(core, org_id);
    push(canonical);
    if let Some((_, raw)) = core.servers().for_org_str(org_id) {
        push(raw.into_inner());
    }
    variants
}

/// Computes the highest active revocation epoch floor governing `scope_id`, combining
/// explicit scope floors, parent org floors, cached org catalogs, and local org-project links.
pub(crate) fn min_revocation_epoch_for_scope(core: &Core, scope_id: &str) -> Option<i64> {
    let floors = core.triggers().scope_revocation_epochs.locked();
    let mut min_epoch = floors.get(scope_id).copied();
    let mut raise = |candidate: i64| {
        if candidate > 0 {
            min_epoch = Some(min_epoch.map_or(candidate, |prev| prev.max(candidate)));
        }
    };

    if let Some((org_id, org_project_id)) = parse_org_scope(scope_id) {
        for org_variant in org_variants_for(core, org_id) {
            if let Some(&floor) = floors.get(&org_scope_id(&org_variant)) {
                raise(floor);
            }
            if let Some(project_id) = org_project_id {
                if let Some(&floor) = floors.get(&org_project_scope_id(&org_variant, project_id)) {
                    raise(floor);
                }
            }
        }
        drop(floors);

        if let Some(catalog) = core.org_catalog_sync().cached_catalog(org_id) {
            if catalog.revocation_epoch > 0 {
                raise(u64_to_epoch(catalog.revocation_epoch));
            }
            if let Some(project_id) = org_project_id {
                if let Some(project) = catalog.projects.iter().find(|p| p.id == project_id) {
                    if project.vault_epoch > 0 {
                        raise(u64_to_epoch(project.vault_epoch));
                    }
                }
            }
        }
        if let Some(project_id) = org_project_id {
            for project in core.workspaces().projects() {
                let Some(link) = project.org_project.as_ref() else {
                    continue;
                };
                if link.org_project_id == project_id
                    && crate::server::shares::orgs_equal(core, &link.org_id, org_id)
                {
                    if let Some(vault_epoch) = link.vault_epoch.filter(|&e| e > 0) {
                        raise(u64_to_epoch(vault_epoch));
                    }
                }
            }
        }
    }
    min_epoch
}

/// True when `epoch` is strictly below the revocation epoch floor for `scope_id`.
pub(crate) fn is_epoch_revoked(core: &Core, scope_id: &str, epoch: i64) -> bool {
    min_revocation_epoch_for_scope(core, scope_id).is_some_and(|floor| epoch < floor)
}

fn is_scope_revoked_or_inactive(core: &Core, scope_id: &str) -> bool {
    let Some((org_id, Some(org_project_id))) = parse_org_scope(scope_id) else {
        return false;
    };
    core.workspaces().projects().into_iter().any(|project| {
        project.org_project.as_ref().is_some_and(|link| {
            link.org_project_id == org_project_id
                && crate::server::shares::orgs_equal(core, &link.org_id, org_id)
                && !link.is_active()
        })
    })
}

/// Monotonically advances the revocation epoch floor for `scope_id` and evicts stale keys.
pub(crate) fn set_scope_revocation_epoch(core: &Core, scope_id: &str, min_epoch: i64) {
    if min_epoch <= 0 {
        return;
    }
    {
        let mut floors = core.triggers().scope_revocation_epochs.locked();
        let entry = floors.entry(scope_id.to_owned()).or_insert(min_epoch);
        if min_epoch > *entry {
            *entry = min_epoch;
        }
    }
    let org_prefix = scope_id
        .strip_prefix("org:")
        .filter(|org| !org.is_empty())
        .map(|org| format!("project:{org}:"));
    core.triggers()
        .scope_keys
        .locked()
        .retain(|(scope, epoch), _| {
            let affected = scope == scope_id
                || org_prefix
                    .as_deref()
                    .is_some_and(|prefix| scope.starts_with(prefix));
            !affected || *epoch >= min_epoch
        });
}

/// Applies org-level and per-project revocation epochs from an authoritative org catalog snapshot.
pub(crate) fn enforce_org_catalog_revocation_epochs(
    core: &Core,
    canonical_org: &str,
    raw_org: Option<&str>,
    catalog: &OrgCatalogResponse,
) {
    let mut orgs = vec![canonical_org];
    if let Some(raw) = raw_org.filter(|raw| !raw.is_empty() && *raw != canonical_org) {
        orgs.push(raw);
    }
    let org_floor = u64_to_epoch(catalog.revocation_epoch);
    for org in orgs {
        if org_floor > 0 {
            set_scope_revocation_epoch(core, &org_scope_id(org), org_floor);
        }
        for project in &catalog.projects {
            let project_floor = org_floor.max(u64_to_epoch(project.vault_epoch));
            if project_floor > 0 {
                set_scope_revocation_epoch(
                    core,
                    &org_project_scope_id(org, &project.id),
                    project_floor,
                );
            }
        }
    }
}

/// Applies revocation and vault epoch floors for a newly connected org project.
pub(crate) fn enforce_org_project_revocation_epoch(
    core: &Core,
    canonical_org: &str,
    raw_org: Option<&str>,
    org_project_id: &str,
    revocation_epoch: u64,
    vault_epoch: u64,
) {
    let org_floor = u64_to_epoch(revocation_epoch);
    let project_floor = org_floor.max(u64_to_epoch(vault_epoch));
    let mut orgs = vec![canonical_org];
    if let Some(raw) = raw_org.filter(|raw| !raw.is_empty() && *raw != canonical_org) {
        orgs.push(raw);
    }
    for org in orgs {
        if org_floor > 0 {
            set_scope_revocation_epoch(core, &org_scope_id(org), org_floor);
        }
        if project_floor > 0 {
            set_scope_revocation_epoch(
                core,
                &org_project_scope_id(org, org_project_id),
                project_floor,
            );
        }
    }
}

/// Evicts cached cloud trigger keys, raises revocation floors above any evicted epoch, and
/// removes live hook subscriptions when an org project (or whole org) is revoked.
pub(crate) fn revoke_org_project_trigger_keys(
    core: &Core,
    org_id: &str,
    org_project_id: &str,
    whole_org_revoked: bool,
) {
    let variants = org_variants_for(core, org_id);
    let mut revoked_scopes: Vec<String> = variants
        .iter()
        .map(|org| org_project_scope_id(org, org_project_id))
        .collect();
    if whole_org_revoked {
        for org in &variants {
            revoked_scopes.push(org_scope_id(org));
        }
    }
    let org_prefixes: Vec<String> = if whole_org_revoked {
        variants
            .iter()
            .map(|org| format!("project:{org}:"))
            .collect()
    } else {
        Vec::new()
    };

    let mut max_evicted: HashMap<String, i64> = HashMap::new();
    core.triggers()
        .scope_keys
        .locked()
        .retain(|(scope, epoch), _| {
            let matches = revoked_scopes.iter().any(|target| target == scope)
                || org_prefixes.iter().any(|prefix| scope.starts_with(prefix));
            if matches {
                max_evicted
                    .entry(scope.clone())
                    .and_modify(|prev| *prev = (*prev).max(*epoch))
                    .or_insert(*epoch);
                false
            } else {
                true
            }
        });

    for scope in revoked_scopes.iter().chain(max_evicted.keys()) {
        super::super::hooks::remove_scope_subscription(core, scope);
    }
    for (scope, evicted_epoch) in max_evicted {
        set_scope_revocation_epoch(core, &scope, evicted_epoch.saturating_add(1));
    }
}

/// Registers an active Scope Epoch Key on this host for sealing/unsealing Class B triggers.
/// Refuses keys whose epoch is below the scope's revocation epoch floor.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn register_scope_trigger_key(
    core: &Core,
    scope_id: impl Into<String>,
    epoch: i64,
    key: [u8; 32],
) -> bool {
    let scope_id = scope_id.into();
    if is_epoch_revoked(core, &scope_id, epoch) {
        eprintln!("sikemux core: refused revoked scope trigger key ({scope_id}, epoch {epoch})");
        return false;
    }
    core.triggers()
        .scope_keys
        .locked()
        .insert((scope_id.clone(), epoch), key);
    super::super::hooks::add_scope_subscription(core, scope_id);
    true
}

pub(crate) fn find_scope_trigger_key(core: &Core, scope_id: &str, epoch: i64) -> Option<[u8; 32]> {
    if is_epoch_revoked(core, scope_id, epoch) {
        return None;
    }
    core.triggers()
        .scope_keys
        .locked()
        .get(&(scope_id.to_owned(), epoch))
        .copied()
}

pub(crate) fn latest_scope_trigger_key(core: &Core, scope_id: &str) -> Option<(i64, [u8; 32])> {
    let floor = min_revocation_epoch_for_scope(core, scope_id);
    let keys = core.triggers().scope_keys.locked();
    keys.iter()
        .filter(|((scope, epoch), _)| scope == scope_id && floor.is_none_or(|min| *epoch >= min))
        .max_by_key(|((_, epoch), _)| *epoch)
        .map(|((_, epoch), key)| (*epoch, *key))
}

/// Resolves the org-agnostic default scope id (`personal:*`, `org:*`, `space:*`, `project:*`)
/// for a trigger on this host when none is explicitly set.
pub(super) fn default_scope_id(core: &Core) -> Option<String> {
    if let Some(owner) = crate::server::shares::default_personal_server(core)
        .remote
        .owner()
    {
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

/// Strictly resolves the signed-in server owning `scope_id` for cloud trigger RPCs.
/// Returns `None` rather than silently falling back to Cloud `primary()`.
pub(crate) fn server_for_trigger_scope(core: &Core, scope_id: &str) -> Option<Arc<ServerContext>> {
    crate::server::shares::server_for_scope(core, scope_id)
        .filter(|server| server.remote.signed_in_api().is_some())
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
    let host_key = crate::server::shares::server_for_scope(core, &scope_id)
        .and_then(|server| server.remote.core_id())
        .or_else(|| {
            crate::server::shares::default_personal_server(core)
                .remote
                .core_id()
        });
    let spec = SealedTriggerSpec {
        title: trigger.title.clone(),
        prompt: trigger.prompt.clone(),
        target,
        local_trigger_id: Some(trigger.id),
        created_by_host_key: host_key.clone(),
        repo_dir,
    };
    let sealed_spec = seal_spec(&scope_id, &cloud_id, epoch, &key, &spec).ok()?;
    let preferred_host_key = host_key;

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
/// Strict no-op for Class A triggers, offline/signed-out mode, or scopes whose server is disconnected.
pub(super) fn sync_put_async(core: &Arc<Core>, trigger: &Trigger) {
    let Some((cloud_id, payload)) = build_put_payload(core, trigger) else {
        return;
    };
    let Some(server) = server_for_trigger_scope(core, &payload.scope_id) else {
        return;
    };
    let Ok(body) = serde_json::to_value(&payload) else {
        return;
    };
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let path = format!("/v1/triggers/{cloud_id}");
        if let Err(error) = host_request_on(&core, &server, Method::PUT, &path, Some(body)).await {
            eprintln!("sikemux core: cloud trigger {cloud_id} sync deferred: {error}");
            return;
        }
        super::super::hooks::connect_on(&core, server);
    });
}

/// Non-blocking best-effort PATCH to toggle `enabled` on `/v1/triggers/{id}` for Class B triggers.
pub(super) fn sync_patch_enabled_async(core: &Arc<Core>, trigger: &Trigger) {
    if classify(trigger) == TriggerClass::HostEphemeral {
        return;
    }
    let Some(cloud_id) = trigger.cloud_id.clone() else {
        return;
    };
    let Some(scope_id) = trigger.scope_id.clone().or_else(|| default_scope_id(core)) else {
        return;
    };
    let Some(server) = server_for_trigger_scope(core, &scope_id) else {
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
    sikemux_base::runtime::spawn_task(async move {
        let path = format!("/v1/triggers/{cloud_id}");
        if let Err(error) = host_request_on(&core, &server, Method::PATCH, &path, Some(body)).await
        {
            eprintln!("sikemux core: cloud trigger {cloud_id} pause sync deferred: {error}");
        }
    });
}

/// Non-blocking best-effort DELETE to `/v1/triggers/{id}` for Class B triggers.
pub(super) fn sync_delete_async(core: &Core, trigger: &Trigger) {
    if classify(trigger) == TriggerClass::HostEphemeral {
        return;
    }
    let Some(scope_id) = trigger.scope_id.clone().or_else(|| default_scope_id(core)) else {
        return;
    };
    let Some(server) = server_for_trigger_scope(core, &scope_id) else {
        return;
    };
    let (Some(cloud_id), Some(core)) = (trigger.cloud_id.clone(), core.arc()) else {
        return;
    };
    sikemux_base::runtime::spawn_task(async move {
        let path = format!("/v1/triggers/{cloud_id}");
        if let Err(error) = host_request_on(&core, &server, Method::DELETE, &path, None).await {
            eprintln!("sikemux core: cloud trigger {cloud_id} delete deferred: {error}");
        }
    });
}

/// Handles a leased cloud trigger delivery over `/v1/hooks/live`.
/// Returns `true` to ACK (handled, duplicate, or permanently malformed), or `false` to NACK
/// so another capable online host in the scope can claim the delivery.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) async fn handle_trigger_delivery(core: &Arc<Core>, delivery: TriggerDelivery) -> bool {
    let Some(server) =
        crate::server::shares::server_for_scope(core, &delivery.scope_id).or_else(|| {
            delivery
                .scope_id
                .starts_with("personal:")
                .then(|| crate::server::shares::default_personal_server(core))
        })
    else {
        eprintln!(
            "sikemux core: dropped trigger delivery {} for unresolved non-personal scope {}",
            delivery.id, delivery.scope_id
        );
        return true;
    };
    handle_trigger_delivery_on(core, &server, delivery).await
}

/// Handles a leased cloud trigger delivery received from a specific `server`.
pub(crate) async fn handle_trigger_delivery_on(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    delivery: TriggerDelivery,
) -> bool {
    match crate::server::shares::server_for_scope(core, &delivery.scope_id) {
        Some(owner) if owner.server_id != server.server_id => {
            eprintln!(
                "sikemux core: dropped cross-server trigger delivery {} for scope {} from {}",
                delivery.id, delivery.scope_id, server.server_id
            );
            return true;
        }
        None if !delivery.scope_id.starts_with("personal:") => {
            eprintln!(
                "sikemux core: dropped trigger delivery {} for unresolved non-personal scope {} from {}",
                delivery.id, delivery.scope_id, server.server_id
            );
            return true;
        }
        _ => {}
    }
    if super::super::swarm_safety::is_frozen(core) || core.host_mode().is_draining_or_standby() {
        return false;
    }
    if is_epoch_revoked(core, &delivery.scope_id, delivery.epoch)
        || is_scope_revoked_or_inactive(core, &delivery.scope_id)
    {
        eprintln!(
            "sikemux core: dropped cloud trigger delivery {} for revoked scope {} (epoch {})",
            delivery.id, delivery.scope_id, delivery.epoch
        );
        return true;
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
            if target_project_revoked(core, &folder, &delivery) {
                return true;
            }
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
            if target_project_revoked(core, &folder, &delivery) {
                return true;
            }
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
            if let Some(folder) =
                resolve_local_project(core, project_identity.as_deref(), project_folder.as_deref())
            {
                if target_project_revoked(core, &folder, &delivery) {
                    return true;
                }
            }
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
            if let Some(folder) =
                resolve_local_project(core, project_identity.as_deref(), project_folder.as_deref())
            {
                if target_project_revoked(core, &folder, &delivery) {
                    return true;
                }
            }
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
            if let Some(folder) =
                resolve_local_project(core, project_identity.as_deref(), project_folder.as_deref())
                    .or_else(|| {
                        core.workspaces()
                            .agents()
                            .into_iter()
                            .find(|agent| agent.id == *agent_id)
                            .and_then(|agent| {
                                core.workspaces().project_by_path_or_id(&agent.project)
                            })
                            .map(|project| project.path.to_string_lossy().into_owned())
                    })
            {
                if target_project_revoked(core, &folder, &delivery) {
                    return true;
                }
            }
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
                if server.remote.core_id().as_deref() != Some(pin) {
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
                restore_chat_archive_on_host(core, server, &delivery.scope_id, archive_chat_id)
                    .await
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
    server: &Arc<ServerContext>,
    scope_id: &str,
    chat_id: &str,
) -> Option<String> {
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
        external_request: None,
        webhook_filter: None,
        stopped: None,
        set: None,
        held: Vec::new(),
        held_prompts: Vec::new(),
        dropped: 0,
        from_github: false,
        timezone: None,
        cloud_id: Some(delivery.trigger_id.clone()),
        scope_id: Some(delivery.scope_id.clone()),
        wait_chaser: false,
        remaining_fires: None,
    }
}

fn target_project_revoked(core: &Core, folder: &str, delivery: &TriggerDelivery) -> bool {
    let Some(link) = core
        .workspaces()
        .project_by_path_or_id(folder)
        .and_then(|project| project.org_project)
    else {
        return false;
    };
    if !link.is_active() {
        eprintln!(
            "sikemux core: dropped cloud trigger delivery {} for inactive org project {}/{}",
            delivery.id, link.org_id, link.org_project_id
        );
        return true;
    }
    let project_scope = org_project_scope_id(&link.org_id, &link.org_project_id);
    if is_epoch_revoked(core, &project_scope, delivery.epoch) {
        eprintln!(
            "sikemux core: dropped cloud trigger delivery {} for org project {}/{} below revocation epoch (epoch {})",
            delivery.id, link.org_id, link.org_project_id, delivery.epoch
        );
        return true;
    }
    false
}

/// Internal scope key map stored on `Triggers`.
pub(super) type ScopeKeyMap = HashMap<(String, i64), [u8; 32]>;

/// Monotonic per-scope minimum allowed revocation epoch stored on `Triggers`.
pub(super) type RevocationEpochMap = HashMap<String, i64>;
