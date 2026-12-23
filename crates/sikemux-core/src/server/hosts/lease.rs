//! Durable SQLite WAL project execution lease manager with monotonic epoch fencing,
//! clock-skew guard, failover/takeover policies, and background lease renewal.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::workspace::{ExecutionLeaseSummary, HomePolicy};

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
}

impl Part for LeaseStore {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        let core = core.clone();
        vec![tokio::spawn(async move {
            let mut interval =
                tokio::time::interval(Duration::from_millis(LEASE_RENEW_INTERVAL_MS));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                if core.host_mode().is_draining_or_standby() {
                    continue;
                }
                if let Some(host_id) = core.remote().core_id() {
                    let _ = core.leases().renew_owned_for_host(&host_id, epoch_ms());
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
}
