//! 3-tier ghost-host sweeper for person-scoped asks and standing device hygiene.
//!
//! Strictly non-destructive in background execution: classifies account devices into 3 safety-
//! preserving tiers so revoked, stale, duplicate, or abandoned ghost hosts are excluded from DEK
//! slot wrapping without ever calling destructive `DELETE /v1/devices/:key` (which revokes all
//! account sessions and triggers host lockout on `server/api`).
//! - Tier 1: Revoked devices or offline duplicate ghost hosts superseded by a newer active host
//!   on the exact same normalized `(name, platform, channel)` -> skip DEK slots and record in
//!   advisory `retire_hosts`.
//! - Tier 2: Offline hosts inactive for `24h..30d` (not live-linked) -> skip DEK slots to keep
//!   slot counts bounded while preserving registration.
//! - Tier 3: Abandoned ghost hosts inactive for `>=30d` (or never seen and created `>=7d` ago)
//!   -> skip DEK slots and record in advisory `retire_hosts` for explicit future retirement.
//!
//! Fail-closed guards:
//! - Missing `own_host_key` in the device list (partial/corrupt roster) skips age/duplicate
//!   classification and preserves valid standing recipients.
//! - Malformed `created_at` timestamps never fall back to `0` for duplicate comparisons.
//! - Age classification is bounded by authoritative server time (`server_time` or HTTP `Date`);
//!   if no server clock is available, age-based ghost classification fails closed.

use std::collections::{HashMap, HashSet};

use sikemux_accounts::ask_inbox::{
    is_device_key, ASK_INBOX_MAX_SLOTS_PER_REQUEST, ASK_INBOX_RETENTION_MS, ASK_INBOX_STALE_HOST_MS,
};
use sikemux_accounts::live::parse_rfc3339;
use sikemux_accounts::protocol::{Channel, Device, DeviceRole, Platform};
use sikemux_process::clock::epoch_ms;

use crate::server::registry::ServerContext;

use super::client::{list_devices_with_time, AskInboxClientError};
use super::crypto::AskInboxRecipient;

pub const DEFAULT_ACTIVE_WINDOW_MS: u64 = ASK_INBOX_STALE_HOST_MS;
pub const DEFAULT_DUPLICATE_GRACE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
pub const DEFAULT_STALE_HOST_MS: u64 = ASK_INBOX_STALE_HOST_MS;
pub const DEFAULT_NEVER_SEEN_RETIRE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
pub const DEFAULT_RETIRE_GHOST_MS: u64 = ASK_INBOX_RETENTION_MS;
pub const DEFAULT_MAX_RETIRE_PER_SWEEP: usize = 8;
pub const DEFAULT_MAX_CLOCK_DRIFT_MS: u64 = 15 * 60 * 1000;
const MIN_PLAUSIBLE_EPOCH_MS: u64 = 1_577_836_800_000; // 2020-01-01T00:00:00Z

/// Threshold configuration for the 3-tier ghost-host classifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GhostHostSweepPolicy {
    /// Hosts seen within this window are treated as active standing hosts (default 24h).
    pub active_window_ms: u64,
    /// Minimum offline age before an older duplicate `(name, platform, channel)` host is flagged
    /// as a Tier 1 duplicate ghost (default 7d; hosts in 24h..7d are already slot-excluded via Tier 2).
    pub duplicate_grace_ms: u64,
    /// Tier 2: offline hosts older than this are excluded from DEK slots (default 24h).
    pub stale_host_ms: u64,
    /// Tier 3: hosts with `last_seen_at == None` and `created_at` older than this are flagged (default 7d).
    pub never_seen_retire_ms: u64,
    /// Tier 3: hosts inactive for at least this duration are flagged (default 30d).
    pub retire_ghost_ms: u64,
    /// Safety cap on how many advisory retirement candidates are listed per sweep (default 8).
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
    /// Tier 1: offline older host superseded by a newer active host with the same
    /// normalized `(name, platform, channel)`.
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

/// Source of the clock timestamp used for age-based ghost classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GhostHostClockSource {
    /// Authoritative server timestamp from `/v1/devices` HTTP `Date` or `/v1/ask-inbox` `serverTime`.
    ServerTime,
    /// Local clock clamped to `[cached_server_time, cached_server_time + DEFAULT_MAX_CLOCK_DRIFT_MS]`.
    ServerBoundedLocal,
    /// No server clock available: age-based ghost classification failed closed.
    UnavailableFailClosed,
}

/// Deterministic output of evaluating the account's device roster.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GhostHostPlan {
    pub decisions: Vec<GhostHostDecision>,
    pub active_hosts: Vec<String>,
    pub standing_clients: Vec<String>,
    pub stale_hosts: Vec<String>,
    /// Advisory Tier 1 duplicate and Tier 3 abandoned ghost host keys (never auto-deleted).
    pub retire_hosts: Vec<String>,
    pub revoked_devices: Vec<String>,
    /// Bounded, deduplicated recipient keys ordered: own host, standing clients, active hosts.
    pub slot_recipient_keys: Vec<String>,
    /// True if `own_host_key` was absent from the roster or server time was unavailable,
    /// causing age/duplicate ghost classification to fail closed.
    pub degraded: bool,
}

impl GhostHostPlan {
    pub fn slot_recipients(&self) -> Vec<AskInboxRecipient> {
        self.slot_recipient_keys
            .iter()
            .map(AskInboxRecipient::ed25519)
            .collect()
    }
}

/// Outcome of executing a non-destructive advisory ghost-host sweep against a `ServerContext`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GhostHostSweepReport {
    pub plan: GhostHostPlan,
    pub server_time_ms: Option<u64>,
    pub clock_source: GhostHostClockSource,
}

/// Resolves a bounded reference timestamp for ghost-host age evaluation using authoritative
/// server timestamps (`http_date_ms` from `/v1/devices`, `cached_server_time_ms` from
/// `/v1/ask-inbox` `serverTime`). Never trusts an unbounded local wall clock.
pub fn resolve_sweeper_now_ms(
    http_date_ms: Option<u64>,
    cached_server_time_ms: Option<u64>,
    local_now_ms: u64,
) -> (Option<u64>, GhostHostClockSource) {
    let valid_http = http_date_ms.filter(|ts| *ts >= MIN_PLAUSIBLE_EPOCH_MS);
    let valid_cached = cached_server_time_ms.filter(|ts| *ts >= MIN_PLAUSIBLE_EPOCH_MS);
    match (valid_http, valid_cached) {
        (Some(http_ms), Some(cached_ms)) => (
            Some(http_ms.max(cached_ms)),
            GhostHostClockSource::ServerTime,
        ),
        (Some(http_ms), None) => (Some(http_ms), GhostHostClockSource::ServerTime),
        (None, Some(cached_ms)) => {
            let max_allowed = cached_ms.saturating_add(DEFAULT_MAX_CLOCK_DRIFT_MS);
            let bounded = local_now_ms.clamp(cached_ms, max_allowed);
            (Some(bounded), GhostHostClockSource::ServerBoundedLocal)
        }
        (None, None) => (None, GhostHostClockSource::UnavailableFailClosed),
    }
}

type HostIdentity = (String, Platform, Option<Channel>);

fn normalized_host_identity(
    name: &str,
    platform: Platform,
    channel: Option<Channel>,
) -> Option<HostIdentity> {
    let normalized: String = name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    (!normalized.is_empty()).then_some((normalized, platform, channel))
}

fn device_created_ms(device: &Device) -> Option<u64> {
    parse_rfc3339(&device.created_at).filter(|ts| *ts > 0)
}

fn device_last_seen_ms(device: &Device) -> Option<u64> {
    device
        .last_seen_at
        .as_deref()
        .and_then(parse_rfc3339)
        .filter(|ts| *ts > 0)
}

fn device_activity_ms(device: &Device) -> u64 {
    device_last_seen_ms(device)
        .or_else(|| device_created_ms(device))
        .unwrap_or(0)
}

/// Pure, deterministic 3-tier ghost-host classifier.
///
/// Pass `now_ms = Some(server_bounded_ms)` when authoritative server time is available.
/// If `now_ms` is `None` OR `own_host_key` is absent from `devices`, age/duplicate classification
/// fails closed (`plan.degraded = true`, `retire_hosts` and `stale_hosts` empty) while still
/// filtering out revoked/invalid keys from DEK slots.
pub fn evaluate_ghost_hosts(
    devices: &[Device],
    own_host_key: &str,
    live_host_keys: &HashSet<String>,
    revoked_keys: &HashSet<String>,
    now_ms: Option<u64>,
    policy: GhostHostSweepPolicy,
) -> GhostHostPlan {
    let mut plan = GhostHostPlan::default();
    let own_present = devices
        .iter()
        .any(|device| device.role == DeviceRole::Host && device.key == own_host_key);
    let age_clock = if own_present {
        now_ms.filter(|ts| *ts >= MIN_PLAUSIBLE_EPOCH_MS)
    } else {
        None
    };
    plan.degraded = age_clock.is_none();

    // Index the newest active host for each `(name, platform, channel)` with a valid `created_at`.
    let mut newest_active_by_identity: HashMap<HostIdentity, (u64, String)> = HashMap::new();
    if let Some(now) = age_clock {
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
                .is_some_and(|seen| now.saturating_sub(seen) <= policy.active_window_ms);
            if !(is_own || is_live || seen_recently) {
                continue;
            }
            let Some(identity) =
                normalized_host_identity(&device.name, device.platform, device.channel)
            else {
                continue;
            };
            let Some(created) = device_created_ms(device) else {
                continue;
            };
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

        // Standing client devices (phones/tablets) are never classified as ghost hosts.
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

        // Fail closed when roster or server clock is degraded: keep non-revoked hosts Active.
        let Some(now) = age_clock else {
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
        };

        let created = device_created_ms(device);
        let last_seen = device_last_seen_ms(device);
        let last_seen_age = last_seen.map(|ts| now.saturating_sub(ts));
        let created_age = created.map(|ts| now.saturating_sub(ts));
        let offline_age = last_seen_age.or(created_age);

        // Own host, live-linked peer hosts, and hosts seen within the active window are Active.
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

        // Tier 1: offline duplicate ghost superseded by a newer active host with exact same
        // `(name, platform, channel)` and valid non-zero `created_at` timestamps on both sides.
        if let (Some(age), Some(my_created)) = (offline_age, created) {
            if age >= policy.duplicate_grace_ms {
                if let Some(identity) =
                    normalized_host_identity(&device.name, device.platform, device.channel)
                {
                    if let Some((newer_created, newer_key)) =
                        newest_active_by_identity.get(&identity)
                    {
                        if newer_key != &device.key && *newer_created > my_created {
                            retire_candidates.push((1, age, device.key.clone()));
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
        }

        // Tier 3: abandoned ghost host (never seen for >= 7d, or inactive for >= 30d).
        let is_abandoned = match (last_seen_age, created_age) {
            (Some(age), _) => age >= policy.retire_ghost_ms,
            (None, Some(age)) => age >= policy.never_seen_retire_ms,
            (None, None) => false,
        };
        if is_abandoned {
            retire_candidates.push((3, offline_age.unwrap_or(0), device.key.clone()));
            plan.decisions.push(GhostHostDecision {
                key: device.key.clone(),
                role: device.role,
                name: device.name.clone(),
                tier: GhostHostTier::Tier3AbandonedGhost,
            });
            continue;
        }

        // Tier 2: stale offline host (past stale_host_ms, under retirement threshold).
        if offline_age.is_some_and(|age| age >= policy.stale_host_ms) {
            plan.stale_hosts.push(device.key.clone());
            plan.decisions.push(GhostHostDecision {
                key: device.key.clone(),
                role: device.role,
                name: device.name.clone(),
                tier: GhostHostTier::Tier2StaleOffline,
            });
            continue;
        }

        // Freshly registered host (or malformed timestamp): fail closed and keep Active.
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

/// Runs a strictly non-destructive 3-tier ghost-host evaluation against `server`: fetches
/// `/v1/devices` (with HTTP `Date`), resolves a server-bounded clock, classifies hosts so
/// Tier 1/2/3 ghosts are excluded from DEK slot wrapping, and returns an advisory report.
/// Never calls destructive `DELETE /v1/devices/:key`.
pub async fn sweep_ghost_hosts_on(
    server: &ServerContext,
    live_host_keys: &HashSet<String>,
    cached_server_time_ms: Option<u64>,
    policy: GhostHostSweepPolicy,
) -> Result<GhostHostSweepReport, AskInboxClientError> {
    let Some(own_host_key) = server.remote.core_id() else {
        return Err(AskInboxClientError::NotSignedIn);
    };
    let fetched = list_devices_with_time(server).await?;
    let revoked_keys = server.remote.revoked_keys();
    let (now_ms, clock_source) =
        resolve_sweeper_now_ms(fetched.server_time_ms, cached_server_time_ms, epoch_ms());
    let plan = evaluate_ghost_hosts(
        &fetched.list.devices,
        &own_host_key,
        live_host_keys,
        &revoked_keys,
        now_ms,
        policy,
    );

    Ok(GhostHostSweepReport {
        plan,
        server_time_ms: now_ms,
        clock_source,
    })
}
