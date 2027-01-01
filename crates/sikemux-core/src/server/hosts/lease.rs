//! Durable SQLite WAL project execution lease manager with monotonic epoch fencing,
//! clock-skew guard, failover/takeover policies, and background lease renewal.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::Method;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sikemux_accounts::triggers::{
    PollerLease, PollerLeaseAcquire, PollerLeaseAcquireResult, PollerLeaseRelease,
    PollerLeaseReleaseResult, PollerLeaseRenew, PollerLeaseRenewResult,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::workspace::{ExecutionLeaseSummary, HomePolicy};

use crate::accounts::live::parse_rfc3339;
use crate::server::account::api::as_host_on;
use crate::server::part::Part;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::Core;

/// Default lease lifetime (30 seconds).
pub const LEASE_TTL_MS: u64 = 30_000;
/// Heartbeat renewal cadence (10 seconds).
pub const LEASE_RENEW_INTERVAL_MS: u64 = 10_000;
/// Refuse firing triggers or starting runs within this skew guard before lease expiry (5 seconds).
pub const LEASE_SKEW_GUARD_MS: u64 = 5_000;

/// Stored single-poller lease row (backed by cloud `/v1/triggers/leases/*` when signed in, with
/// local SQLite fallback when offline/unlinked).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PollerLeaseRecord {
    pub scope_id: String,
    pub poller_key: String,
    pub holder_host: Option<String>,
    pub lease_until: u64,
    pub fencing_epoch: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_capabilities: Vec<String>,
    pub cloud_backed: bool,
    pub updated_at: u64,
}

/// Active poller lease claim returned to a poller (`mail`, `ci`, `rundeck`) with its fencing epoch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PollerLeaseClaim {
    pub scope_id: String,
    pub poller_key: String,
    pub holder_host: String,
    pub fencing_epoch: u64,
    pub lease_until: u64,
    pub cloud_backed: bool,
}

/// Sanitizes an arbitrary poller identifier to match the Postgres `poller_key` check constraint
/// (`[A-Za-z0-9_.:/@-]`, 1..=256 chars).
pub fn sanitize_poller_key(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(256));
    for ch in raw.chars() {
        if out.len() >= 256 {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | ':' | '/' | '@' | '-') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "poller:default".to_owned()
    } else {
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionLease {
    pub project_identity: String,
    pub policy: HomePolicy,
    pub holder_host: String,
    pub holder_name: String,
    pub holder_is_shed: bool,
    pub lease_epoch: u64,
    pub acquired_at: u64,
    pub renewed_at: u64,
    pub expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_takeover_host: Option<String>,
}

impl ExecutionLease {
    pub fn summary(&self) -> ExecutionLeaseSummary {
        ExecutionLeaseSummary {
            policy: self.policy,
            holder_host: self.holder_host.clone(),
            holder_name: self.holder_name.clone(),
            holder_is_shed: self.holder_is_shed,
            lease_epoch: self.lease_epoch,
        }
    }

    pub fn is_active(&self, now: u64) -> bool {
        self.expires_at > now
    }

    pub fn is_valid_to_fire(&self, host_id: &str, now: u64) -> bool {
        self.holder_host == host_id && now.saturating_add(LEASE_SKEW_GUARD_MS) < self.expires_at
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaseDenial {
    NotHolder {
        holder_host: String,
        holder_name: String,
    },
    Expired {
        expires_at: u64,
    },
    SkewGuard {
        expires_at: u64,
    },
    NoLease,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaseError {
    PolicyForbidsHost(&'static str),
    HeldByActiveHost {
        holder_host: String,
        expires_at: u64,
    },
    ActiveRunsInFlight {
        active_runs: usize,
    },
    StaleEpoch {
        incoming: u64,
        local: u64,
    },
    NotFound,
    Storage(String),
}

impl std::fmt::Display for LeaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PolicyForbidsHost(msg) => write!(f, "lease policy forbids host: {msg}"),
            Self::HeldByActiveHost {
                holder_host,
                expires_at,
            } => write!(
                f,
                "lease is actively held by {holder_host} until {expires_at}"
            ),
            Self::ActiveRunsInFlight { active_runs } => write!(
                f,
                "takeover deferred while {active_runs} active run(s) remain in flight"
            ),
            Self::StaleEpoch { incoming, local } => {
                write!(f, "stale lease epoch {incoming} < local epoch {local}")
            }
            Self::NotFound => write!(f, "no execution lease recorded for project"),
            Self::Storage(err) => write!(f, "lease storage error: {err}"),
        }
    }
}

pub struct LeaseStore {
    conn: Mutex<Connection>,
}

impl LeaseStore {
    #[expect(
        clippy::panic,
        reason = "an in-memory sqlite fails only when the process is broken"
    )]
    pub fn new(data_dir: Option<&Path>) -> Self {
        let conn = open_db(data_dir).unwrap_or_else(|error| {
            eprintln!("sikemux core: lease store fell back to in-memory sqlite: {error}");
            open_db(None)
                .unwrap_or_else(|err| panic!("sqlite lease store cannot open in memory: {err}"))
        });
        Self {
            conn: Mutex::new(conn),
        }
    }

    pub fn get(&self, project_identity: &str) -> Option<ExecutionLease> {
        let conn = self.conn.locked();
        read_lease(&conn, project_identity).ok().flatten()
    }

    pub fn list(&self) -> Vec<ExecutionLease> {
        let conn = self.conn.locked();
        let Ok(mut stmt) = conn.prepare(
            "SELECT project_identity, policy, holder_host, holder_name, holder_is_shed,
                    lease_epoch, acquired_at, renewed_at, expires_at, pending_takeover_host
             FROM execution_leases
             ORDER BY project_identity ASC",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([], row_to_lease) else {
            return Vec::new();
        };
        rows.filter_map(Result::ok).collect()
    }

    pub fn summary_for(&self, project_identity: &str, now: u64) -> Option<ExecutionLeaseSummary> {
        let lease = self.get(project_identity)?;
        (lease.expires_at > now).then(|| lease.summary())
    }

    pub fn active_count_for_host(&self, host_id: &str, now: u64) -> u32 {
        let conn = self.conn.locked();
        conn.query_row(
            "SELECT COUNT(*) FROM execution_leases WHERE holder_host = ?1 AND expires_at > ?2",
            params![host_id, now as i64],
            |row| row.get::<_, i64>(0),
        )
        .ok()
        .map(|count| count.max(0) as u32)
        .unwrap_or(0)
    }

    pub fn current_epoch(&self, project_identity: &str) -> u64 {
        self.get(project_identity)
            .map(|lease| lease.lease_epoch)
            .unwrap_or(0)
    }

    /// Acquires or refreshes the execution lease for `project_identity`, respecting `HomePolicy`
    /// and advancing `lease_epoch` monotonically whenever ownership changes or a lease expired.
    pub fn acquire(
        &self,
        project_identity: &str,
        policy: HomePolicy,
        host_id: &str,
        host_name: &str,
        is_shed: bool,
        now: u64,
    ) -> Result<ExecutionLease, LeaseError> {
        check_policy_allows(policy, is_shed)?;
        let conn = self.conn.locked();
        let existing = read_lease(&conn, project_identity)?;
        if let Some(current) = existing {
            if current.holder_host == host_id {
                let renewed = ExecutionLease {
                    project_identity: project_identity.to_owned(),
                    policy,
                    holder_host: host_id.to_owned(),
                    holder_name: host_name.to_owned(),
                    holder_is_shed: is_shed,
                    lease_epoch: current.lease_epoch.max(1),
                    acquired_at: current.acquired_at,
                    renewed_at: now,
                    expires_at: now.saturating_add(LEASE_TTL_MS),
                    pending_takeover_host: current.pending_takeover_host,
                };
                write_lease(&conn, &renewed)?;
                return Ok(renewed);
            }
            if current.expires_at > now {
                return Err(LeaseError::HeldByActiveHost {
                    holder_host: current.holder_host,
                    expires_at: current.expires_at,
                });
            }
            let next = ExecutionLease {
                project_identity: project_identity.to_owned(),
                policy,
                holder_host: host_id.to_owned(),
                holder_name: host_name.to_owned(),
                holder_is_shed: is_shed,
                lease_epoch: current.lease_epoch.saturating_add(1),
                acquired_at: now,
                renewed_at: now,
                expires_at: now.saturating_add(LEASE_TTL_MS),
                pending_takeover_host: None,
            };
            write_lease(&conn, &next)?;
            return Ok(next);
        }

        let lease = ExecutionLease {
            project_identity: project_identity.to_owned(),
            policy,
            holder_host: host_id.to_owned(),
            holder_name: host_name.to_owned(),
            holder_is_shed: is_shed,
            lease_epoch: 1,
            acquired_at: now,
            renewed_at: now,
            expires_at: now.saturating_add(LEASE_TTL_MS),
            pending_takeover_host: None,
        };
        write_lease(&conn, &lease)?;
        Ok(lease)
    }

    pub fn renew(
        &self,
        project_identity: &str,
        host_id: &str,
        now: u64,
    ) -> Result<ExecutionLease, LeaseError> {
        let conn = self.conn.locked();
        let Some(mut lease) = read_lease(&conn, project_identity)? else {
            return Err(LeaseError::NotFound);
        };
        if lease.holder_host != host_id {
            return Err(LeaseError::HeldByActiveHost {
                holder_host: lease.holder_host,
                expires_at: lease.expires_at,
            });
        }
        lease.renewed_at = now;
        lease.expires_at = now.saturating_add(LEASE_TTL_MS);
        write_lease(&conn, &lease)?;
        Ok(lease)
    }

    /// Checks whether `host_id` is allowed to fire a trigger or start a run at `now`.
    /// Enforces `now + LEASE_SKEW_GUARD_MS < expires_at`.
    pub fn can_fire(
        &self,
        project_identity: &str,
        host_id: &str,
        now: u64,
    ) -> Result<u64, LeaseDenial> {
        let Some(lease) = self.get(project_identity) else {
            return Err(LeaseDenial::NoLease);
        };
        if lease.holder_host != host_id {
            return Err(LeaseDenial::NotHolder {
                holder_host: lease.holder_host,
                holder_name: lease.holder_name,
            });
        }
        if lease.expires_at <= now {
            return Err(LeaseDenial::Expired {
                expires_at: lease.expires_at,
            });
        }
        if now.saturating_add(LEASE_SKEW_GUARD_MS) >= lease.expires_at {
            return Err(LeaseDenial::SkewGuard {
                expires_at: lease.expires_at,
            });
        }
        Ok(lease.lease_epoch)
    }

    /// Permits unmanaged projects (no lease row yet) for personal/single-host compatibility while
    /// strictly enforcing lease fencing and skew guard once a project participates in leasing.
    pub fn can_fire_or_unmanaged(
        &self,
        project_identity: &str,
        host_id: &str,
        now: u64,
    ) -> Result<u64, LeaseDenial> {
        match self.can_fire(project_identity, host_id, now) {
            Err(LeaseDenial::NoLease) => Ok(0),
            other => other,
        }
    }

    /// Fails over an expired `FailoverToShed` or `ShedPinned` project to a Shed host, bumping the
    /// monotonic `lease_epoch`. Never hijacks a `LaptopOwned` project or an unexpired lease.
    pub fn failover_to_shed(
        &self,
        project_identity: &str,
        shed_host_id: &str,
        shed_name: &str,
        now: u64,
    ) -> Result<ExecutionLease, LeaseError> {
        let conn = self.conn.locked();
        let Some(current) = read_lease(&conn, project_identity)? else {
            return Err(LeaseError::NotFound);
        };
        match current.policy {
            HomePolicy::LaptopOwned => {
                return Err(LeaseError::PolicyForbidsHost(
                    "LaptopOwned projects never fail over to a Shed",
                ));
            }
            HomePolicy::ShedPinned | HomePolicy::FailoverToShed | HomePolicy::Unknown => {}
        }
        if current.holder_host != shed_host_id && current.expires_at > now {
            return Err(LeaseError::HeldByActiveHost {
                holder_host: current.holder_host,
                expires_at: current.expires_at,
            });
        }
        let next = ExecutionLease {
            project_identity: project_identity.to_owned(),
            policy: current.policy,
            holder_host: shed_host_id.to_owned(),
            holder_name: shed_name.to_owned(),
            holder_is_shed: true,
            lease_epoch: current.lease_epoch.saturating_add(1),
            acquired_at: now,
            renewed_at: now,
            expires_at: now.saturating_add(LEASE_TTL_MS),
            pending_takeover_host: None,
        };
        write_lease(&conn, &next)?;
        Ok(next)
    }

    /// Requests a graceful `TakeoverWhenIdle` handback (e.g. a returning laptop reclaiming a
    /// `FailoverToShed` project from a Shed). Completes immediately if `active_runs == 0`;
    /// otherwise records `pending_takeover_host` and returns `ActiveRunsInFlight`.
    pub fn request_takeover_when_idle(
        &self,
        project_identity: &str,
        requester_host_id: &str,
        requester_name: &str,
        requester_is_shed: bool,
        active_runs: usize,
        now: u64,
    ) -> Result<ExecutionLease, LeaseError> {
        let conn = self.conn.locked();
        let Some(mut current) = read_lease(&conn, project_identity)? else {
            return Err(LeaseError::NotFound);
        };
        check_policy_allows(current.policy, requester_is_shed)?;
        if active_runs > 0 {
            current.pending_takeover_host = Some(requester_host_id.to_owned());
            write_lease(&conn, &current)?;
            return Err(LeaseError::ActiveRunsInFlight { active_runs });
        }
        let next = ExecutionLease {
            project_identity: project_identity.to_owned(),
            policy: current.policy,
            holder_host: requester_host_id.to_owned(),
            holder_name: requester_name.to_owned(),
            holder_is_shed: requester_is_shed,
            lease_epoch: current.lease_epoch.saturating_add(1),
            acquired_at: now,
            renewed_at: now,
            expires_at: now.saturating_add(LEASE_TTL_MS),
            pending_takeover_host: None,
        };
        write_lease(&conn, &next)?;
        Ok(next)
    }

    pub fn set_policy(
        &self,
        project_identity: &str,
        policy: HomePolicy,
    ) -> Result<ExecutionLease, LeaseError> {
        let conn = self.conn.locked();
        let Some(mut lease) = read_lease(&conn, project_identity)? else {
            return Err(LeaseError::NotFound);
        };
        lease.policy = policy;
        write_lease(&conn, &lease)?;
        Ok(lease)
    }

    /// Validates an incoming replicated `lease_epoch` against the locally persisted epoch and
    /// advances the local fencing watermark if the remote epoch is higher.
    pub fn accept_remote_epoch(
        &self,
        project_identity: &str,
        remote_host: &str,
        remote_name: &str,
        remote_is_shed: bool,
        incoming_epoch: u64,
        now: u64,
    ) -> Result<(), LeaseError> {
        if incoming_epoch == 0 {
            return Ok(());
        }
        let conn = self.conn.locked();
        if let Some(mut local) = read_lease(&conn, project_identity)? {
            if incoming_epoch < local.lease_epoch {
                return Err(LeaseError::StaleEpoch {
                    incoming: incoming_epoch,
                    local: local.lease_epoch,
                });
            }
            if incoming_epoch > local.lease_epoch {
                local.holder_host = remote_host.to_owned();
                local.holder_name = remote_name.to_owned();
                local.holder_is_shed = remote_is_shed;
                local.lease_epoch = incoming_epoch;
                local.renewed_at = now;
                local.expires_at = now.saturating_add(LEASE_TTL_MS);
                local.pending_takeover_host = None;
                write_lease(&conn, &local)?;
            }
            return Ok(());
        }
        let lease = ExecutionLease {
            project_identity: project_identity.to_owned(),
            policy: if remote_is_shed {
                HomePolicy::FailoverToShed
            } else {
                HomePolicy::LaptopOwned
            },
            holder_host: remote_host.to_owned(),
            holder_name: remote_name.to_owned(),
            holder_is_shed: remote_is_shed,
            lease_epoch: incoming_epoch,
            acquired_at: now,
            renewed_at: now,
            expires_at: now.saturating_add(LEASE_TTL_MS),
            pending_takeover_host: None,
        };
        write_lease(&conn, &lease)?;
        Ok(())
    }

    /// Expires a lease held by `host_id` immediately (preserving monotonic `lease_epoch`).
    pub fn release(&self, project_identity: &str, host_id: &str, now: u64) -> bool {
        let conn = self.conn.locked();
        let Ok(Some(mut lease)) = read_lease(&conn, project_identity) else {
            return false;
        };
        if lease.holder_host != host_id {
            return false;
        }
        lease.expires_at = now.saturating_sub(1);
        lease.pending_takeover_host = None;
        write_lease(&conn, &lease).is_ok()
    }

    /// Releases every active lease currently held by `host_id` (used during graceful Shed drain).
    pub fn release_all_for_host(&self, host_id: &str, now: u64) -> usize {
        let conn = self.conn.locked();
        let expired = now.saturating_sub(1) as i64;
        conn.execute(
            "UPDATE execution_leases
             SET expires_at = ?1, pending_takeover_host = NULL
             WHERE holder_host = ?2 AND expires_at > ?3",
            params![expired, host_id, expired],
        )
        .unwrap_or(0)
    }

    /// Renews all currently valid leases held by `host_id` that do not have a pending takeover.
    pub fn renew_owned_for_host(&self, host_id: &str, now: u64) -> usize {
        let conn = self.conn.locked();
        let next_expiry = now.saturating_add(LEASE_TTL_MS) as i64;
        conn.execute(
            "UPDATE execution_leases
             SET renewed_at = ?1, expires_at = ?2
             WHERE holder_host = ?3 AND expires_at > ?1 AND pending_takeover_host IS NULL",
            params![now as i64, next_expiry, host_id],
        )
        .unwrap_or(0)
    }

    pub fn get_poller(&self, scope_id: &str, poller_key: &str) -> Option<PollerLeaseRecord> {
        let conn = self.conn.locked();
        read_poller_lease(&conn, scope_id, poller_key)
            .ok()
            .flatten()
    }

    pub fn owned_poller_leases(&self, host_id: &str, now: u64) -> Vec<PollerLeaseRecord> {
        let conn = self.conn.locked();
        let Ok(mut stmt) = conn.prepare(
            "SELECT scope_id, poller_key, holder_host, lease_until, fencing_epoch,
                    required_capabilities, cloud_backed, updated_at
             FROM poller_leases
             WHERE holder_host = ?1 AND lease_until > ?2
             ORDER BY scope_id ASC, poller_key ASC",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![host_id, now as i64], row_to_poller_lease) else {
            return Vec::new();
        };
        rows.filter_map(Result::ok).collect()
    }

    /// Acquires or takes over a poller lease in local SQLite (`state/leases.sqlite`) with
    /// monotonic `fencing_epoch` bumping on expiry or ownership change.
    pub fn acquire_poller_local(
        &self,
        scope_id: &str,
        poller_key: &str,
        host_id: &str,
        required_capabilities: &[String],
        ttl_ms: u64,
        now: u64,
    ) -> Result<PollerLeaseClaim, LeaseError> {
        let ttl = ttl_ms.clamp(5_000, 300_000);
        let lease_until = now.saturating_add(ttl);
        let conn = self.conn.locked();
        let existing = read_poller_lease(&conn, scope_id, poller_key)?;
        if let Some(current) = existing {
            if current.holder_host.as_deref() == Some(host_id) && current.lease_until > now {
                let record = PollerLeaseRecord {
                    scope_id: scope_id.to_owned(),
                    poller_key: poller_key.to_owned(),
                    holder_host: Some(host_id.to_owned()),
                    lease_until,
                    fencing_epoch: current.fencing_epoch.max(1),
                    required_capabilities: if required_capabilities.is_empty() {
                        current.required_capabilities
                    } else {
                        required_capabilities.to_vec()
                    },
                    cloud_backed: false,
                    updated_at: now,
                };
                write_poller_lease(&conn, &record)?;
                return Ok(PollerLeaseClaim {
                    scope_id: record.scope_id,
                    poller_key: record.poller_key,
                    holder_host: host_id.to_owned(),
                    fencing_epoch: record.fencing_epoch,
                    lease_until: record.lease_until,
                    cloud_backed: false,
                });
            }
            if let Some(other) = current.holder_host.as_deref() {
                if other != host_id && current.lease_until > now {
                    return Err(LeaseError::HeldByActiveHost {
                        holder_host: other.to_owned(),
                        expires_at: current.lease_until,
                    });
                }
            }
            let next_epoch = current.fencing_epoch.saturating_add(1).max(1);
            let record = PollerLeaseRecord {
                scope_id: scope_id.to_owned(),
                poller_key: poller_key.to_owned(),
                holder_host: Some(host_id.to_owned()),
                lease_until,
                fencing_epoch: next_epoch,
                required_capabilities: if required_capabilities.is_empty() {
                    current.required_capabilities
                } else {
                    required_capabilities.to_vec()
                },
                cloud_backed: false,
                updated_at: now,
            };
            write_poller_lease(&conn, &record)?;
            return Ok(PollerLeaseClaim {
                scope_id: record.scope_id,
                poller_key: record.poller_key,
                holder_host: host_id.to_owned(),
                fencing_epoch: record.fencing_epoch,
                lease_until: record.lease_until,
                cloud_backed: false,
            });
        }

        let record = PollerLeaseRecord {
            scope_id: scope_id.to_owned(),
            poller_key: poller_key.to_owned(),
            holder_host: Some(host_id.to_owned()),
            lease_until,
            fencing_epoch: 1,
            required_capabilities: required_capabilities.to_vec(),
            cloud_backed: false,
            updated_at: now,
        };
        write_poller_lease(&conn, &record)?;
        Ok(PollerLeaseClaim {
            scope_id: record.scope_id,
            poller_key: record.poller_key,
            holder_host: host_id.to_owned(),
            fencing_epoch: 1,
            lease_until,
            cloud_backed: false,
        })
    }

    pub fn renew_poller_local(
        &self,
        scope_id: &str,
        poller_key: &str,
        host_id: &str,
        fencing_epoch: u64,
        ttl_ms: u64,
        now: u64,
    ) -> Result<PollerLeaseClaim, LeaseError> {
        let ttl = ttl_ms.clamp(5_000, 300_000);
        let conn = self.conn.locked();
        let Some(mut current) = read_poller_lease(&conn, scope_id, poller_key)? else {
            return Err(LeaseError::NotFound);
        };
        if fencing_epoch < current.fencing_epoch {
            return Err(LeaseError::StaleEpoch {
                incoming: fencing_epoch,
                local: current.fencing_epoch,
            });
        }
        if current.holder_host.as_deref() != Some(host_id) || current.fencing_epoch != fencing_epoch
        {
            return Err(LeaseError::HeldByActiveHost {
                holder_host: current.holder_host.unwrap_or_default(),
                expires_at: current.lease_until,
            });
        }
        if current.lease_until <= now {
            return Err(LeaseError::NotFound);
        }
        current.lease_until = now.saturating_add(ttl);
        current.updated_at = now;
        write_poller_lease(&conn, &current)?;
        Ok(PollerLeaseClaim {
            scope_id: current.scope_id,
            poller_key: current.poller_key,
            holder_host: host_id.to_owned(),
            fencing_epoch: current.fencing_epoch,
            lease_until: current.lease_until,
            cloud_backed: current.cloud_backed,
        })
    }

    pub fn release_poller_local(
        &self,
        scope_id: &str,
        poller_key: &str,
        host_id: &str,
        fencing_epoch: u64,
        now: u64,
    ) -> bool {
        let conn = self.conn.locked();
        let Ok(Some(mut current)) = read_poller_lease(&conn, scope_id, poller_key) else {
            return false;
        };
        if current.holder_host.as_deref() != Some(host_id) || current.fencing_epoch != fencing_epoch
        {
            return false;
        }
        current.holder_host = None;
        current.lease_until = now.saturating_sub(1);
        current.updated_at = now;
        write_poller_lease(&conn, &current).is_ok()
    }

    /// Persists an authoritative cloud `PollerLease` response into the local SQLite watermark,
    /// ensuring monotonic `fencing_epoch` so stale waking pollers are fenced out immediately.
    pub fn record_poller_remote(&self, lease: &PollerLease, now: u64) -> PollerLeaseRecord {
        let lease_until =
            parse_rfc3339(&lease.lease_until).unwrap_or_else(|| now.saturating_add(LEASE_TTL_MS));
        let epoch = lease.fencing_epoch.max(1) as u64;
        let conn = self.conn.locked();
        if let Ok(Some(existing)) = read_poller_lease(&conn, &lease.scope_id, &lease.poller_key) {
            if epoch < existing.fencing_epoch {
                return existing;
            }
        }
        let record = PollerLeaseRecord {
            scope_id: lease.scope_id.clone(),
            poller_key: lease.poller_key.clone(),
            holder_host: lease.holder_host_key.clone(),
            lease_until,
            fencing_epoch: epoch,
            required_capabilities: lease.required_capabilities.clone(),
            cloud_backed: true,
            updated_at: now,
        };
        let _ = write_poller_lease(&conn, &record);
        record
    }

    /// Checks whether `host_id` still holds `(scope_id, poller_key)` at `expected_epoch` with
    /// enough runway (`LEASE_SKEW_GUARD_MS`) to safely emit poller events without duplicating work.
    pub fn can_emit_poller(
        &self,
        scope_id: &str,
        poller_key: &str,
        host_id: &str,
        expected_epoch: u64,
        now: u64,
    ) -> Result<(), LeaseDenial> {
        let Some(record) = self.get_poller(scope_id, poller_key) else {
            return Err(LeaseDenial::NoLease);
        };
        if record.holder_host.as_deref() != Some(host_id) || record.fencing_epoch != expected_epoch
        {
            return Err(LeaseDenial::NotHolder {
                holder_host: record.holder_host.unwrap_or_default(),
                holder_name: format!("epoch {}", record.fencing_epoch),
            });
        }
        if record.lease_until <= now {
            return Err(LeaseDenial::Expired {
                expires_at: record.lease_until,
            });
        }
        if now.saturating_add(LEASE_SKEW_GUARD_MS) >= record.lease_until {
            return Err(LeaseDenial::SkewGuard {
                expires_at: record.lease_until,
            });
        }
        Ok(())
    }

    /// Acquires a single-poller lease via cloud `/v1/triggers/leases/acquire` when signed in,
    /// falling back to local SQLite (`state/leases.sqlite`) only when offline or unlinked.
    /// Returns `Ok(None)` when another host actively holds the lease or this host lacks capabilities.
    pub async fn acquire_poller(
        &self,
        core: &Core,
        scope_id: &str,
        poller_key: &str,
        required_capabilities: &[String],
        host_capabilities: &[String],
        ttl_ms: u64,
    ) -> Result<Option<PollerLeaseClaim>, String> {
        let poller_key = sanitize_poller_key(poller_key);
        let server = (!scope_id.ends_with(":local"))
            .then(|| crate::server::shares::server_for_scope(core, scope_id))
            .flatten()
            .filter(|server| server.remote.signed_in_api().is_some());
        let host_id = server
            .as_ref()
            .and_then(|s| s.remote.core_id())
            .or_else(|| {
                crate::server::shares::default_personal_server(core)
                    .remote
                    .core_id()
            })
            .unwrap_or_else(|| "local-host".to_owned());
        let now = epoch_ms();

        if let Some(server) = server {
            let payload = PollerLeaseAcquire {
                scope_id: scope_id.to_owned(),
                poller_key: poller_key.clone(),
                ttl_ms: Some(ttl_ms.clamp(5_000, 300_000) as i64),
                required_capabilities: (!required_capabilities.is_empty())
                    .then(|| required_capabilities.to_vec()),
                host_capabilities: (!host_capabilities.is_empty())
                    .then(|| host_capabilities.to_vec()),
            };
            if let Ok(body) = serde_json::to_value(&payload) {
                match as_host_on::<PollerLeaseAcquireResult>(
                    core,
                    &server,
                    Method::POST,
                    "/v1/triggers/leases/acquire",
                    Some(body),
                )
                .await
                {
                    Ok(result) => {
                        let rec = self.record_poller_remote(&result.lease, now);
                        if result.acquired && rec.holder_host.as_deref() == Some(host_id.as_str()) {
                            return Ok(Some(PollerLeaseClaim {
                                scope_id: rec.scope_id,
                                poller_key: rec.poller_key,
                                holder_host: host_id,
                                fencing_epoch: rec.fencing_epoch,
                                lease_until: rec.lease_until,
                                cloud_backed: true,
                            }));
                        }
                        return Ok(None);
                    }
                    Err(err) if !err.is_unreachable() => {
                        // Server explicitly rejected (e.g. 403 capability/scope mismatch) -> never poll locally.
                        return Ok(None);
                    }
                    Err(_) => {
                        // Offline/network error -> fall through to local SQLite fallback.
                    }
                }
            }
        }

        match self.acquire_poller_local(
            scope_id,
            &poller_key,
            &host_id,
            required_capabilities,
            ttl_ms,
            now,
        ) {
            Ok(claim) => Ok(Some(claim)),
            Err(LeaseError::HeldByActiveHost { .. }) => Ok(None),
            Err(err) => Err(err.to_string()),
        }
    }

    /// Renews a held poller lease against its owning server's `/v1/triggers/leases/renew` (or local SQLite).
    /// Returns `false` if fenced out by a newer epoch or another holder.
    pub async fn renew_poller(
        &self,
        core: &Core,
        scope_id: &str,
        poller_key: &str,
        fencing_epoch: u64,
        ttl_ms: u64,
    ) -> bool {
        let poller_key = sanitize_poller_key(poller_key);
        let server = (!scope_id.ends_with(":local"))
            .then(|| crate::server::shares::server_for_scope(core, scope_id))
            .flatten()
            .filter(|server| server.remote.signed_in_api().is_some());
        let host_id = server
            .as_ref()
            .and_then(|s| s.remote.core_id())
            .or_else(|| {
                crate::server::shares::default_personal_server(core)
                    .remote
                    .core_id()
            })
            .unwrap_or_else(|| "local-host".to_owned());
        let now = epoch_ms();
        let cloud_backed = self
            .get_poller(scope_id, &poller_key)
            .is_some_and(|rec| rec.cloud_backed);

        if cloud_backed {
            if let Some(server) = server {
                let payload = PollerLeaseRenew {
                    scope_id: scope_id.to_owned(),
                    poller_key: poller_key.clone(),
                    fencing_epoch: fencing_epoch as i64,
                    ttl_ms: Some(ttl_ms.clamp(5_000, 300_000) as i64),
                };
                if let Ok(body) = serde_json::to_value(&payload) {
                    match as_host_on::<PollerLeaseRenewResult>(
                        core,
                        &server,
                        Method::POST,
                        "/v1/triggers/leases/renew",
                        Some(body),
                    )
                    .await
                    {
                        Ok(res) => {
                            if let Some(lease) = &res.lease {
                                self.record_poller_remote(lease, now);
                            } else if !res.renewed {
                                self.release_poller_local(
                                    scope_id,
                                    &poller_key,
                                    &host_id,
                                    fencing_epoch,
                                    now,
                                );
                            }
                            return res.renewed;
                        }
                        Err(err) if !err.is_unreachable() => {
                            self.release_poller_local(
                                scope_id,
                                &poller_key,
                                &host_id,
                                fencing_epoch,
                                now,
                            );
                            return false;
                        }
                        Err(_) => {
                            // Transient network error: do not extend past server TTL indefinitely,
                            // keep checking local guard until network returns or lease expires.
                            return self
                                .can_emit_poller(
                                    scope_id,
                                    &poller_key,
                                    &host_id,
                                    fencing_epoch,
                                    now,
                                )
                                .is_ok();
                        }
                    }
                }
            } else {
                // Scope's owning server is disconnected: never silently renew against Cloud.
                return self
                    .can_emit_poller(scope_id, &poller_key, &host_id, fencing_epoch, now)
                    .is_ok();
            }
        }

        self.renew_poller_local(scope_id, &poller_key, &host_id, fencing_epoch, ttl_ms, now)
            .is_ok()
    }

    /// Voluntarily releases a held poller lease locally and on its owning server (preserving monotonic epoch).
    pub async fn release_poller(
        &self,
        core: &Core,
        scope_id: &str,
        poller_key: &str,
        fencing_epoch: u64,
    ) {
        let poller_key = sanitize_poller_key(poller_key);
        let server = (!scope_id.ends_with(":local"))
            .then(|| crate::server::shares::server_for_scope(core, scope_id))
            .flatten()
            .filter(|server| server.remote.signed_in_api().is_some());
        let host_id = server
            .as_ref()
            .and_then(|s| s.remote.core_id())
            .or_else(|| {
                crate::server::shares::default_personal_server(core)
                    .remote
                    .core_id()
            })
            .unwrap_or_else(|| "local-host".to_owned());
        let now = epoch_ms();
        let cloud_backed = self
            .get_poller(scope_id, &poller_key)
            .is_some_and(|rec| rec.cloud_backed);
        self.release_poller_local(scope_id, &poller_key, &host_id, fencing_epoch, now);

        if cloud_backed {
            if let Some(server) = server {
                let payload = PollerLeaseRelease {
                    scope_id: scope_id.to_owned(),
                    poller_key,
                    fencing_epoch: fencing_epoch as i64,
                };
                if let Ok(body) = serde_json::to_value(&payload) {
                    let _ = as_host_on::<PollerLeaseReleaseResult>(
                        core,
                        &server,
                        Method::POST,
                        "/v1/triggers/leases/release",
                        Some(body),
                    )
                    .await;
                }
            }
        }
    }
}

impl Part for LeaseStore {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        let core = core.clone();
        vec![sikemux_base::runtime::spawn_task(async move {
            let mut interval =
                tokio::time::interval(Duration::from_millis(LEASE_RENEW_INTERVAL_MS));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                let mut host_ids: Vec<String> = Vec::new();
                for server in core.servers().list() {
                    if let Some(id) = server.remote.core_id() {
                        if !host_ids.contains(&id) {
                            host_ids.push(id);
                        }
                    }
                }
                if host_ids.is_empty() {
                    host_ids.push("local-host".to_owned());
                }
                let now = epoch_ms();
                if core.host_mode().is_draining_or_standby() {
                    for host_id in &host_ids {
                        let owned = core.leases().owned_poller_leases(host_id, now);
                        for lease in owned {
                            core.leases()
                                .release_poller(
                                    &core,
                                    &lease.scope_id,
                                    &lease.poller_key,
                                    lease.fencing_epoch,
                                )
                                .await;
                        }
                    }
                    continue;
                }
                for host_id in &host_ids {
                    if host_id != "local-host" {
                        let _ = core.leases().renew_owned_for_host(host_id, now);
                    }
                    let owned = core.leases().owned_poller_leases(host_id, now);
                    for lease in owned {
                        let _ = core
                            .leases()
                            .renew_poller(
                                &core,
                                &lease.scope_id,
                                &lease.poller_key,
                                lease.fencing_epoch,
                                LEASE_TTL_MS,
                            )
                            .await;
                    }
                }
            }
        })]
    }
}

fn check_policy_allows(policy: HomePolicy, is_shed: bool) -> Result<(), LeaseError> {
    match policy {
        HomePolicy::ShedPinned if !is_shed => Err(LeaseError::PolicyForbidsHost(
            "ShedPinned projects may only be leased by an Org Shed host",
        )),
        HomePolicy::LaptopOwned if is_shed => Err(LeaseError::PolicyForbidsHost(
            "LaptopOwned projects may not be leased by an Org Shed host",
        )),
        _ => Ok(()),
    }
}

fn open_db(data_dir: Option<&Path>) -> Result<Connection, rusqlite::Error> {
    let conn = match data_dir {
        Some(dir) => {
            let state_dir = dir.join("state");
            let _ = std::fs::create_dir_all(&state_dir);
            Connection::open(state_dir.join("leases.sqlite"))?
        }
        None => Connection::open_in_memory()?,
    };
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;
         PRAGMA busy_timeout = 5000;
         CREATE TABLE IF NOT EXISTS execution_leases (
             project_identity TEXT PRIMARY KEY,
             policy TEXT NOT NULL,
             holder_host TEXT NOT NULL,
             holder_name TEXT NOT NULL,
             holder_is_shed INTEGER NOT NULL,
             lease_epoch INTEGER NOT NULL,
             acquired_at INTEGER NOT NULL,
             renewed_at INTEGER NOT NULL,
             expires_at INTEGER NOT NULL,
             pending_takeover_host TEXT
         );
         CREATE TABLE IF NOT EXISTS poller_leases (
             scope_id TEXT NOT NULL,
             poller_key TEXT NOT NULL,
             holder_host TEXT,
             lease_until INTEGER NOT NULL,
             fencing_epoch INTEGER NOT NULL,
             required_capabilities TEXT NOT NULL DEFAULT '[]',
             cloud_backed INTEGER NOT NULL DEFAULT 0,
             updated_at INTEGER NOT NULL,
             PRIMARY KEY (scope_id, poller_key)
         );",
    )?;
    Ok(conn)
}

fn policy_to_str(policy: HomePolicy) -> &'static str {
    match policy {
        HomePolicy::ShedPinned => "shed_pinned",
        HomePolicy::FailoverToShed => "failover_to_shed",
        HomePolicy::LaptopOwned => "laptop_owned",
        HomePolicy::Unknown => "laptop_owned",
    }
}

fn policy_from_str(raw: &str) -> HomePolicy {
    match raw {
        "shed_pinned" => HomePolicy::ShedPinned,
        "failover_to_shed" => HomePolicy::FailoverToShed,
        "laptop_owned" => HomePolicy::LaptopOwned,
        _ => HomePolicy::Unknown,
    }
}

fn row_to_lease(row: &rusqlite::Row<'_>) -> rusqlite::Result<ExecutionLease> {
    let policy_raw: String = row.get(1)?;
    let holder_is_shed: i64 = row.get(4)?;
    Ok(ExecutionLease {
        project_identity: row.get(0)?,
        policy: policy_from_str(&policy_raw),
        holder_host: row.get(2)?,
        holder_name: row.get(3)?,
        holder_is_shed: holder_is_shed != 0,
        lease_epoch: row.get::<_, i64>(5)?.max(0) as u64,
        acquired_at: row.get::<_, i64>(6)?.max(0) as u64,
        renewed_at: row.get::<_, i64>(7)?.max(0) as u64,
        expires_at: row.get::<_, i64>(8)?.max(0) as u64,
        pending_takeover_host: row.get(9)?,
    })
}

fn read_lease(
    conn: &Connection,
    project_identity: &str,
) -> Result<Option<ExecutionLease>, LeaseError> {
    conn.query_row(
        "SELECT project_identity, policy, holder_host, holder_name, holder_is_shed,
                lease_epoch, acquired_at, renewed_at, expires_at, pending_takeover_host
         FROM execution_leases
         WHERE project_identity = ?1",
        params![project_identity],
        row_to_lease,
    )
    .optional()
    .map_err(|error| LeaseError::Storage(error.to_string()))
}

fn write_lease(conn: &Connection, lease: &ExecutionLease) -> Result<(), LeaseError> {
    conn.execute(
        "INSERT INTO execution_leases (
             project_identity, policy, holder_host, holder_name, holder_is_shed,
             lease_epoch, acquired_at, renewed_at, expires_at, pending_takeover_host
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(project_identity) DO UPDATE SET
             policy = excluded.policy,
             holder_host = excluded.holder_host,
             holder_name = excluded.holder_name,
             holder_is_shed = excluded.holder_is_shed,
             lease_epoch = excluded.lease_epoch,
             acquired_at = excluded.acquired_at,
             renewed_at = excluded.renewed_at,
             expires_at = excluded.expires_at,
             pending_takeover_host = excluded.pending_takeover_host",
        params![
            lease.project_identity,
            policy_to_str(lease.policy),
            lease.holder_host,
            lease.holder_name,
            i64::from(lease.holder_is_shed),
            lease.lease_epoch as i64,
            lease.acquired_at as i64,
            lease.renewed_at as i64,
            lease.expires_at as i64,
            lease.pending_takeover_host,
        ],
    )
    .map(|_| ())
    .map_err(|error| LeaseError::Storage(error.to_string()))
}

fn row_to_poller_lease(row: &rusqlite::Row<'_>) -> rusqlite::Result<PollerLeaseRecord> {
    let caps_json: String = row.get(5)?;
    let required_capabilities: Vec<String> =
        sikemux_base::json::from_str(&caps_json).unwrap_or_default();
    let cloud_backed: i64 = row.get(6)?;
    Ok(PollerLeaseRecord {
        scope_id: row.get(0)?,
        poller_key: row.get(1)?,
        holder_host: row.get(2)?,
        lease_until: row.get::<_, i64>(3)?.max(0) as u64,
        fencing_epoch: row.get::<_, i64>(4)?.max(1) as u64,
        required_capabilities,
        cloud_backed: cloud_backed != 0,
        updated_at: row.get::<_, i64>(7)?.max(0) as u64,
    })
}

fn read_poller_lease(
    conn: &Connection,
    scope_id: &str,
    poller_key: &str,
) -> Result<Option<PollerLeaseRecord>, LeaseError> {
    conn.query_row(
        "SELECT scope_id, poller_key, holder_host, lease_until, fencing_epoch,
                required_capabilities, cloud_backed, updated_at
         FROM poller_leases
         WHERE scope_id = ?1 AND poller_key = ?2",
        params![scope_id, poller_key],
        row_to_poller_lease,
    )
    .optional()
    .map_err(|error| LeaseError::Storage(error.to_string()))
}

fn write_poller_lease(conn: &Connection, record: &PollerLeaseRecord) -> Result<(), LeaseError> {
    let caps_json =
        serde_json::to_string(&record.required_capabilities).unwrap_or_else(|_| "[]".to_owned());
    conn.execute(
        "INSERT INTO poller_leases (
             scope_id, poller_key, holder_host, lease_until, fencing_epoch,
             required_capabilities, cloud_backed, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(scope_id, poller_key) DO UPDATE SET
             holder_host = excluded.holder_host,
             lease_until = excluded.lease_until,
             fencing_epoch = excluded.fencing_epoch,
             required_capabilities = excluded.required_capabilities,
             cloud_backed = excluded.cloud_backed,
             updated_at = excluded.updated_at",
        params![
            record.scope_id,
            record.poller_key,
            record.holder_host,
            record.lease_until as i64,
            record.fencing_epoch as i64,
            caps_json,
            i64::from(record.cloud_backed),
            record.updated_at as i64,
        ],
    )
    .map(|_| ())
    .map_err(|error| LeaseError::Storage(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_lifecycle_skew_guard_failover_and_takeover_when_idle() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = LeaseStore::new(Some(dir.path()));
        let t0 = 1_000_000;

        // Laptop acquires FailoverToShed project.
        let lease = store
            .acquire(
                "org/ops-desk",
                HomePolicy::FailoverToShed,
                "laptop-1",
                "Kishore MBP",
                false,
                t0,
            )
            .expect("acquire");
        assert_eq!(lease.lease_epoch, 1);
        assert_eq!(lease.expires_at, t0 + LEASE_TTL_MS);

        // Within valid window -> can fire.
        assert_eq!(
            store.can_fire("org/ops-desk", "laptop-1", t0 + 10_000),
            Ok(1)
        );
        // Within 5s skew guard -> refused.
        assert_eq!(
            store.can_fire(
                "org/ops-desk",
                "laptop-1",
                t0 + LEASE_TTL_MS - LEASE_SKEW_GUARD_MS
            ),
            Err(LeaseDenial::SkewGuard {
                expires_at: t0 + LEASE_TTL_MS
            })
        );

        // Shed cannot hijack while unexpired.
        assert!(matches!(
            store.failover_to_shed("org/ops-desk", "shed-1", "VPC Shed", t0 + 15_000),
            Err(LeaseError::HeldByActiveHost { .. })
        ));

        // After expiry, Shed fails over and bumps epoch to 2.
        let t_failover = t0 + LEASE_TTL_MS + 1_000;
        let shed_lease = store
            .failover_to_shed("org/ops-desk", "shed-1", "VPC Shed", t_failover)
            .expect("failover");
        assert_eq!(shed_lease.lease_epoch, 2);
        assert!(shed_lease.holder_is_shed);
        assert_eq!(
            store.can_fire("org/ops-desk", "laptop-1", t_failover + 1_000),
            Err(LeaseDenial::NotHolder {
                holder_host: "shed-1".into(),
                holder_name: "VPC Shed".into(),
            })
        );

        // Returning laptop requests TakeoverWhenIdle while 1 run is active -> deferred.
        assert_eq!(
            store.request_takeover_when_idle(
                "org/ops-desk",
                "laptop-1",
                "Kishore MBP",
                false,
                1,
                t_failover + 2_000
            ),
            Err(LeaseError::ActiveRunsInFlight { active_runs: 1 })
        );
        // Pending takeover suppresses automatic renewal on Shed.
        assert_eq!(store.renew_owned_for_host("shed-1", t_failover + 3_000), 0);

        // Once active runs reach 0, laptop reclaims with epoch 3.
        let reclaimed = store
            .request_takeover_when_idle(
                "org/ops-desk",
                "laptop-1",
                "Kishore MBP",
                false,
                0,
                t_failover + 4_000,
            )
            .expect("takeover");
        assert_eq!(reclaimed.lease_epoch, 3);
        assert!(!reclaimed.holder_is_shed);

        // Stale epoch rejected; persisted across reopen.
        assert_eq!(
            store.accept_remote_epoch("org/ops-desk", "shed-1", "VPC Shed", true, 2, t_failover),
            Err(LeaseError::StaleEpoch {
                incoming: 2,
                local: 3
            })
        );
        drop(store);
        let reopened = LeaseStore::new(Some(dir.path()));
        let loaded = reopened.get("org/ops-desk").expect("persisted lease");
        assert_eq!(loaded.lease_epoch, 3);
        assert_eq!(loaded.holder_host, "laptop-1");
    }

    #[test]
    fn policy_isolation_and_drain_release() {
        let store = LeaseStore::new(None);
        let t0 = 5_000_000;

        // LaptopOwned forbids Shed acquisition and failover.
        assert!(matches!(
            store.acquire(
                "personal/work",
                HomePolicy::LaptopOwned,
                "shed-1",
                "VPC Shed",
                true,
                t0
            ),
            Err(LeaseError::PolicyForbidsHost(_))
        ));
        store
            .acquire(
                "personal/work",
                HomePolicy::LaptopOwned,
                "laptop-1",
                "Laptop",
                false,
                t0,
            )
            .expect("laptop acquire");
        assert!(matches!(
            store.failover_to_shed(
                "personal/work",
                "shed-1",
                "VPC Shed",
                t0 + LEASE_TTL_MS + 100
            ),
            Err(LeaseError::PolicyForbidsHost(_))
        ));

        // ShedPinned forbids laptop acquisition; drain releases Shed's leases cleanly.
        assert!(matches!(
            store.acquire(
                "org/always-on",
                HomePolicy::ShedPinned,
                "laptop-1",
                "Laptop",
                false,
                t0
            ),
            Err(LeaseError::PolicyForbidsHost(_))
        ));
        store
            .acquire(
                "org/always-on",
                HomePolicy::ShedPinned,
                "shed-1",
                "VPC Shed",
                true,
                t0,
            )
            .expect("shed acquire");
        assert_eq!(store.active_count_for_host("shed-1", t0 + 1_000), 1);
        assert_eq!(store.release_all_for_host("shed-1", t0 + 2_000), 1);
        assert_eq!(store.active_count_for_host("shed-1", t0 + 2_000), 0);
        // Epoch preserved monotonically after release.
        assert_eq!(store.current_epoch("org/always-on"), 1);
    }

    #[test]
    fn poller_lease_competing_hosts_expiry_failover_and_stale_fencing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = LeaseStore::new(Some(dir.path()));
        let scope = "space:ops";
        let key = "mail:acct_gmail_01";
        let t0 = 2_000_000u64;

        // Host A acquires lease with fencing_epoch = 1; competing Host B is denied.
        let claim_a = store
            .acquire_poller_local(scope, key, "host-a", &["mail".into()], LEASE_TTL_MS, t0)
            .expect("host A acquires");
        assert_eq!(claim_a.fencing_epoch, 1);
        assert!(matches!(
            store.acquire_poller_local(scope, key, "host-b", &["mail".into()], LEASE_TTL_MS, t0 + 1_000),
            Err(LeaseError::HeldByActiveHost { ref holder_host, .. }) if holder_host == "host-a"
        ));
        assert!(store
            .can_emit_poller(scope, key, "host-a", 1, t0 + 10_000)
            .is_ok());

        // Host A expires -> Host B acquires with bumped fencing_epoch = 2.
        let t_failover = t0 + LEASE_TTL_MS + 1_000;
        let claim_b = store
            .acquire_poller_local(
                scope,
                key,
                "host-b",
                &["mail".into()],
                LEASE_TTL_MS,
                t_failover,
            )
            .expect("host B takes over");
        assert_eq!(claim_b.fencing_epoch, 2);

        // Stale Host A waking up with epoch 1 is fenced out on both emit and renew!
        assert!(matches!(
            store.can_emit_poller(scope, key, "host-a", 1, t_failover + 1_000),
            Err(LeaseDenial::NotHolder { ref holder_host, .. }) if holder_host == "host-b"
        ));
        assert_eq!(
            store.renew_poller_local(scope, key, "host-a", 1, LEASE_TTL_MS, t_failover + 1_000),
            Err(LeaseError::StaleEpoch {
                incoming: 1,
                local: 2
            })
        );

        // Authoritative cloud response with epoch 3 advances local watermark monotonically.
        let remote = PollerLease {
            scope_id: scope.to_owned(),
            poller_key: key.to_owned(),
            holder_host_key: Some("host-c".to_owned()),
            lease_until: "2099-01-01T00:00:00.000Z".to_owned(),
            fencing_epoch: 3,
            required_capabilities: vec!["mail".into()],
            updated_at: "2098-12-31T23:59:30.000Z".to_owned(),
        };
        let rec = store.record_poller_remote(&remote, t_failover + 2_000);
        assert_eq!(rec.fencing_epoch, 3);
        assert!(rec.cloud_backed);
        assert!(store
            .can_emit_poller(scope, key, "host-b", 2, t_failover + 2_000)
            .is_err());

        // Reopen from SQLite preserves monotonic watermark.
        drop(store);
        let reopened = LeaseStore::new(Some(dir.path()));
        let loaded = reopened.get_poller(scope, key).expect("persisted poller");
        assert_eq!(loaded.fencing_epoch, 3);
        assert_eq!(loaded.holder_host.as_deref(), Some("host-c"));
    }
}
