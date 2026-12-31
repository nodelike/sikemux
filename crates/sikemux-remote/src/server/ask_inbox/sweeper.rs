//! 3-tier ghost-host sweeper for person-scoped asks and standing device hygiene.
//!
//! Classifies account devices into 3 safety-preserving tiers so stale or abandoned ghost hosts
//! never bloat DEK key slots or linger as dead entries, while strictly preserving active hosts,
//! multi-host setups, this host's own key, and all standing client devices (phones/tablets):
//! - Tier 1: Revoked devices or offline duplicate ghost hosts superseded by a newer active host
//!   with the same normalized `(name, platform)` -> skip slots + retire ghost host.
//! - Tier 2: Offline hosts inactive for 24h..30d (not live-linked) -> skip DEK slots to keep
//!   slot counts bounded, but do NOT revoke (machine may just be asleep or away).
//! - Tier 3: Abandoned ghost hosts inactive for >=30d (or never seen and created >=7d ago)
//!   -> skip slots + auto-retire via `DELETE /v1/devices/:key` (bounded per sweep).

use std::collections::{HashMap, HashSet};

use sikemux_accounts::ask_inbox::{
    is_device_key, ASK_INBOX_MAX_SLOTS_PER_REQUEST, ASK_INBOX_RETENTION_MS, ASK_INBOX_STALE_HOST_MS,
};
use sikemux_accounts::live::parse_rfc3339;
use sikemux_accounts::protocol::{Device, DeviceRole, Platform};
use sikemux_process::clock::epoch_ms;

use crate::server::registry::ServerContext;

use super::client::{delete_device, list_devices, AskInboxClientError};
use super::crypto::AskInboxRecipient;

pub const DEFAULT_ACTIVE_WINDOW_MS: u64 = ASK_INBOX_STALE_HOST_MS;
pub const DEFAULT_DUPLICATE_GRACE_MS: u64 = ASK_INBOX_STALE_HOST_MS;
pub const DEFAULT_STALE_HOST_MS: u64 = ASK_INBOX_STALE_HOST_MS;
pub const DEFAULT_NEVER_SEEN_RETIRE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
pub const DEFAULT_RETIRE_GHOST_MS: u64 = ASK_INBOX_RETENTION_MS;
pub const DEFAULT_MAX_RETIRE_PER_SWEEP: usize = 8;

/// Threshold configuration for the 3-tier ghost-host sweeper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GhostHostSweepPolicy {
    /// Hosts seen within this window are treated as active standing hosts (default 24h).
    pub active_window_ms: u64,
    /// Minimum offline age before an older duplicate `(name, platform)` ghost host is retired (default 24h).
    pub duplicate_grace_ms: u64,
    /// Tier 2: offline hosts older than this are excluded from DEK slots (default 24h).
    pub stale_host_ms: u64,
    /// Tier 3: hosts with `last_seen_at == None` and `created_at` older than this are retired (default 7d).
    pub never_seen_retire_ms: u64,
    /// Tier 3: hosts inactive for at least this duration are retired (default 30d).
    pub retire_ghost_ms: u64,
    /// Safety cap on how many ghost hosts are retired in a single sweep pass (default 8).
    pub max_retire_per_sweep: usize,
    /// Maximum wrapped DEK slots emitted for a single ask create/keys request (<= 64).
    pub max_slots: usize,
}

impl Default for GhostHostSweepPolicy {
    fn default() -> Self {
        Self {
            active_window_ms: DEFAULT_ACTIVE_WINDOW_MS,
            duplicate_grace_ms: DEFAULT_DUPLICATE_GRACE_MS,
            stale_host_ms: DEFAULT_STALE_HOST_MS,
            never_seen_retire_ms: DEFAULT_NEVER_SEEN_RETIRE_MS,
            retire_ghost_ms: DEFAULT_RETIRE_GHOST_MS,
            max_retire_per_sweep: DEFAULT_MAX_RETIRE_PER_SWEEP,
            max_slots: ASK_INBOX_MAX_SLOTS_PER_REQUEST,
        }
    }
}

/// Classification tier assigned to a host or device during ghost-host evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GhostHostTier {
    /// Active standing host or client: preserve and include in ask DEK slots.
    Active,
    /// Tier 1: device is already revoked or has an unusable key -> never wrap DEK slots.
    Tier1Revoked,
    /// Tier 1: offline older host superseded by a newer active host with the same `(name, platform)`.
    Tier1DuplicateGhost { superseded_by: String },
    /// Tier 2: offline host past `stale_host_ms` but under `retire_ghost_ms` -> skip slots, keep registered.
    Tier2StaleOffline,
    /// Tier 3: abandoned ghost host past `retire_ghost_ms` (or never-seen past `never_seen_retire_ms`).
    Tier3AbandonedGhost,
}

/// Detailed classification for one device evaluated by the sweeper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GhostHostDecision {
    pub key: String,
    pub role: DeviceRole,
    pub name: String,
    pub tier: GhostHostTier,
}

/// Deterministic output of evaluating the account's device roster.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GhostHostPlan {
    pub decisions: Vec<GhostHostDecision>,
    pub active_hosts: Vec<String>,
    pub standing_clients: Vec<String>,
    pub stale_hosts: Vec<String>,
    pub retire_hosts: Vec<String>,
    pub revoked_devices: Vec<String>,
    /// Bounded, deduplicated recipient keys ordered: own host, standing clients, active hosts.
    pub slot_recipient_keys: Vec<String>,
}

impl GhostHostPlan {
    pub fn slot_recipients(&self) -> Vec<AskInboxRecipient> {
        self.slot_recipient_keys
            .iter()
            .map(AskInboxRecipient::ed25519)
            .collect()
    }
}

/// Outcome of executing a ghost-host sweep against a single `ServerContext`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GhostHostSweepReport {
    pub plan: GhostHostPlan,
    pub retired: Vec<String>,
    pub failed_retirements: Vec<(String, String)>,
}

fn normalized_host_identity(name: &str, platform: Platform) -> Option<(String, Platform)> {
    let normalized: String = name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    (!normalized.is_empty()).then_some((normalized, platform))
}

fn device_created_ms(device: &Device) -> Option<u64> {
    parse_rfc3339(&device.created_at)
}

fn device_last_seen_ms(device: &Device) -> Option<u64> {
    device.last_seen_at.as_deref().and_then(parse_rfc3339)
}

fn device_activity_ms(device: &Device) -> u64 {
    device_last_seen_ms(device)
        .or_else(|| device_created_ms(device))
        .unwrap_or(0)
}

/// Pure, deterministic 3-tier ghost-host classifier.
pub fn evaluate_ghost_hosts(
    devices: &[Device],
    own_host_key: &str,
    live_host_keys: &HashSet<String>,
    revoked_keys: &HashSet<String>,
    now_ms: u64,
    policy: GhostHostSweepPolicy,
) -> GhostHostPlan {
    let mut plan = GhostHostPlan::default();

    // Index the newest active host for each normalized `(name, platform)` to detect Tier 1 duplicates.
    let mut newest_active_by_identity: HashMap<(String, Platform), (u64, String)> = HashMap::new();
    for device in devices {
        if device.role != DeviceRole::Host
            || !is_device_key(&device.key)
            || revoked_keys.contains(&device.key)
        {
            continue;
        }
        let is_own = device.key == own_host_key;
        let is_live = live_host_keys.contains(&device.key);
        let seen_recently = device_last_seen_ms(device)
            .is_some_and(|seen| now_ms.saturating_sub(seen) <= policy.active_window_ms);
        if !(is_own || is_live || seen_recently) {
            continue;
        }
        let Some(identity) = normalized_host_identity(&device.name, device.platform) else {
            continue;
        };
        let created = device_created_ms(device).unwrap_or(0);
        let replace =
            newest_active_by_identity
                .get(&identity)
                .is_none_or(|(best_created, best_key)| {
                    created > *best_created
                        || (created == *best_created && is_own && best_key != &device.key)
                });
        if replace {
            newest_active_by_identity.insert(identity, (created, device.key.clone()));
        }
    }

    let mut seen_keys = HashSet::new();
    let mut client_candidates: Vec<(u64, String)> = Vec::new();
    let mut active_host_candidates: Vec<(u64, String)> = Vec::new();
    let mut retire_candidates: Vec<(u8, u64, String)> = Vec::new();

    for device in devices {
        if !seen_keys.insert(device.key.clone()) {
            continue;
        }

        if !is_device_key(&device.key) || revoked_keys.contains(&device.key) {
            plan.revoked_devices.push(device.key.clone());
            plan.decisions.push(GhostHostDecision {
                key: device.key.clone(),
                role: device.role,
                name: device.name.clone(),
                tier: GhostHostTier::Tier1Revoked,
            });
            continue;
        }

        // Standing client devices (phones/tablets) are never retired by the ghost-host sweeper.
        if device.role != DeviceRole::Host {
            plan.standing_clients.push(device.key.clone());
            client_candidates.push((device_activity_ms(device), device.key.clone()));
            plan.decisions.push(GhostHostDecision {
                key: device.key.clone(),
                role: device.role,
                name: device.name.clone(),
                tier: GhostHostTier::Active,
            });
            continue;
        }

        let is_own = device.key == own_host_key;
        let is_live = live_host_keys.contains(&device.key);
        let created = device_created_ms(device);
        let last_seen = device_last_seen_ms(device);
        let last_seen_age = last_seen.map(|ts| now_ms.saturating_sub(ts));
        let created_age = created.map(|ts| now_ms.saturating_sub(ts));
        let offline_age = last_seen_age.or(created_age).unwrap_or(0);

        // Own host, live-linked peer hosts, and hosts seen within the active window are always Active.
        if is_own || is_live || last_seen_age.is_some_and(|age| age <= policy.active_window_ms) {
            plan.active_hosts.push(device.key.clone());
            if !is_own {
                active_host_candidates.push((device_activity_ms(device), device.key.clone()));
            }
            plan.decisions.push(GhostHostDecision {
                key: device.key.clone(),
                role: device.role,
                name: device.name.clone(),
                tier: GhostHostTier::Active,
            });
            continue;
        }

        // Tier 1: offline duplicate ghost superseded by a newer active host with same (name, platform).
        if offline_age >= policy.duplicate_grace_ms {
            if let Some(identity) = normalized_host_identity(&device.name, device.platform) {
                if let Some((newer_created, newer_key)) = newest_active_by_identity.get(&identity) {
                    let my_created = created.unwrap_or(0);
                    if newer_key != &device.key && *newer_created > my_created {
                        retire_candidates.push((1, offline_age, device.key.clone()));
                        plan.decisions.push(GhostHostDecision {
                            key: device.key.clone(),
                            role: device.role,
                            name: device.name.clone(),
                            tier: GhostHostTier::Tier1DuplicateGhost {
                                superseded_by: newer_key.clone(),
                            },
                        });
                        continue;
                    }
                }
            }
        }

        // Tier 3: abandoned ghost host (never seen for >= 7d, or inactive for >= 30d).
        let is_abandoned = match (last_seen_age, created_age) {
            (Some(age), _) => age >= policy.retire_ghost_ms,
            (None, Some(age)) => age >= policy.never_seen_retire_ms,
            (None, None) => false,
        };
        if is_abandoned {
            retire_candidates.push((3, offline_age, device.key.clone()));
            plan.decisions.push(GhostHostDecision {
                key: device.key.clone(),
                role: device.role,
                name: device.name.clone(),
                tier: GhostHostTier::Tier3AbandonedGhost,
            });
            continue;
        }

        // Tier 2: stale offline host (past stale_host_ms, under retirement threshold).
        if offline_age >= policy.stale_host_ms {
            plan.stale_hosts.push(device.key.clone());
            plan.decisions.push(GhostHostDecision {
                key: device.key.clone(),
                role: device.role,
                name: device.name.clone(),
                tier: GhostHostTier::Tier2StaleOffline,
            });
            continue;
        }

        // Freshly registered host (never seen yet, but created within stale_host_ms): keep active.
        plan.active_hosts.push(device.key.clone());
        active_host_candidates.push((device_activity_ms(device), device.key.clone()));
        plan.decisions.push(GhostHostDecision {
            key: device.key.clone(),
            role: device.role,
            name: device.name.clone(),
            tier: GhostHostTier::Active,
        });
    }

    // Prioritize Tier 1 duplicate ghosts first, then oldest Tier 3 ghosts, capped per sweep.
    retire_candidates.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    for (_, _, key) in retire_candidates
        .into_iter()
        .take(policy.max_retire_per_sweep)
    {
        plan.retire_hosts.push(key);
    }

    // Build bounded DEK slot recipient list: own host -> standing clients -> active hosts.
    let slot_cap = policy.max_slots.min(ASK_INBOX_MAX_SLOTS_PER_REQUEST);
    let mut slot_seen = HashSet::new();
    if is_device_key(own_host_key) && !revoked_keys.contains(own_host_key) && slot_cap > 0 {
        slot_seen.insert(own_host_key.to_owned());
        plan.slot_recipient_keys.push(own_host_key.to_owned());
    }

    client_candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (_, key) in client_candidates {
        if plan.slot_recipient_keys.len() >= slot_cap {
            break;
        }
        if slot_seen.insert(key.clone()) {
            plan.slot_recipient_keys.push(key);
        }
    }

    active_host_candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (_, key) in active_host_candidates {
        if plan.slot_recipient_keys.len() >= slot_cap {
            break;
        }
        if slot_seen.insert(key.clone()) {
            plan.slot_recipient_keys.push(key);
        }
    }

    plan
}

/// Runs the 3-tier ghost-host sweeper against `server`: fetches `/v1/devices`, classifies hosts,
/// retires eligible Tier 1 duplicate / Tier 3 abandoned ghost hosts via `DELETE /v1/devices/:key`,
/// and returns both the retirement report and the bounded active DEK slot recipient plan.
pub async fn sweep_ghost_hosts_on(
    server: &ServerContext,
    live_host_keys: &HashSet<String>,
    policy: GhostHostSweepPolicy,
) -> Result<GhostHostSweepReport, AskInboxClientError> {
    let Some(own_host_key) = server.remote.core_id() else {
        return Err(AskInboxClientError::NotSignedIn);
    };
    let devices = list_devices(server).await?;
    let revoked_keys = server.remote.revoked_keys();
    let plan = evaluate_ghost_hosts(
        &devices.devices,
        &own_host_key,
        live_host_keys,
        &revoked_keys,
        epoch_ms(),
        policy,
    );

    let mut retired = Vec::new();
    let mut failed_retirements = Vec::new();
    for ghost_key in &plan.retire_hosts {
        if ghost_key == &own_host_key {
            continue;
        }
        match delete_device(server, ghost_key).await {
            Ok(()) => retired.push(ghost_key.clone()),
            Err(error) => failed_retirements.push((ghost_key.clone(), error.to_string())),
        }
    }

    Ok(GhostHostSweepReport {
        plan,
        retired,
        failed_retirements,
    })
}
