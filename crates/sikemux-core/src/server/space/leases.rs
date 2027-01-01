use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

const FILE: &str = "space/leases.json";
pub(crate) const DEFAULT_TTL_MS: u64 = 60_000;
pub(crate) const MIN_TTL_MS: u64 = 5_000;
pub(crate) const MAX_TTL_MS: u64 = 15 * 60_000;
const MAX_RESOURCE_LEN: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Lease {
    pub(crate) scope: String,
    pub(crate) resource: String,
    pub(crate) holder: String,
    pub(crate) fencing_token: u64,
    pub(crate) acquired_at: u64,
    pub(crate) expires_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AcquireResult {
    pub(crate) acquired: bool,
    pub(crate) lease: Lease,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct State {
    next_token: u64,
    leases: BTreeMap<String, Lease>,
}

pub(crate) struct LeaseStore {
    path: Option<PathBuf>,
    state: Mutex<State>,
}

impl LeaseStore {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let path = data_dir.map(|dir| dir.join(FILE));
        let mut state: State = path
            .as_ref()
            .and_then(|file| fs::read(file).ok())
            .and_then(|bytes| sikemux_base::json::from_slice(&bytes).ok())
            .unwrap_or_default();
        reap_expired(&mut state, epoch_ms());
        Self {
            path,
            state: Mutex::new(state),
        }
    }

    pub(crate) fn acquire(
        &self,
        scope: &str,
        resource: &str,
        holder: &str,
        ttl_ms: Option<u64>,
    ) -> Result<AcquireResult, String> {
        let resource = validate_resource(resource)?;
        let ttl = ttl_ms
            .unwrap_or(DEFAULT_TTL_MS)
            .clamp(MIN_TTL_MS, MAX_TTL_MS);
        let now = epoch_ms();
        let key = lease_key(scope, resource);
        let mut state = self.state.locked();
        reap_expired(&mut state, now);

        if let Some(existing) = state.leases.get(&key) {
            if existing.holder != holder {
                return Ok(AcquireResult {
                    acquired: false,
                    lease: existing.clone(),
                });
            }
            let mut renewed = existing.clone();
            renewed.expires_at = now.saturating_add(ttl);
            state.leases.insert(key, renewed.clone());
            self.save(&state);
            return Ok(AcquireResult {
                acquired: true,
                lease: renewed,
            });
        }

        state.next_token = state.next_token.saturating_add(1);
        let lease = Lease {
            scope: scope.to_owned(),
            resource: resource.to_owned(),
            holder: holder.to_owned(),
            fencing_token: state.next_token,
            acquired_at: now,
            expires_at: now.saturating_add(ttl),
        };
        state.leases.insert(key, lease.clone());
        self.save(&state);
        Ok(AcquireResult {
            acquired: true,
            lease,
        })
    }

    pub(crate) fn renew(
        &self,
        scope: &str,
        resource: &str,
        holder: &str,
        fencing_token: u64,
        ttl_ms: Option<u64>,
    ) -> Result<Lease, String> {
        let resource = validate_resource(resource)?;
        let ttl = ttl_ms
            .unwrap_or(DEFAULT_TTL_MS)
            .clamp(MIN_TTL_MS, MAX_TTL_MS);
        let now = epoch_ms();
        let key = lease_key(scope, resource);
        let mut state = self.state.locked();
        reap_expired(&mut state, now);

        let lease = state
            .leases
            .get_mut(&key)
            .ok_or_else(|| format!("no active lease on {resource}"))?;
        if lease.holder != holder || lease.fencing_token != fencing_token {
            return Err(format!(
                "lease on {resource} is held by {} (token {}), not {holder} (token {fencing_token})",
                lease.holder, lease.fencing_token
            ));
        }
        lease.expires_at = now.saturating_add(ttl);
        let updated = lease.clone();
        self.save(&state);
        Ok(updated)
    }

    pub(crate) fn release(
        &self,
        scope: &str,
        resource: &str,
        holder: &str,
        fencing_token: u64,
    ) -> Result<bool, String> {
        let resource = validate_resource(resource)?;
        let now = epoch_ms();
        let key = lease_key(scope, resource);
        let mut state = self.state.locked();
        reap_expired(&mut state, now);

        let Some(existing) = state.leases.get(&key) else {
            return Ok(false);
        };
        if existing.holder != holder || existing.fencing_token != fencing_token {
            return Err(format!(
                "lease on {resource} is held by {} (token {}), not {holder}",
                existing.holder, existing.fencing_token
            ));
        }
        state.leases.remove(&key);
        self.save(&state);
        Ok(true)
    }

    pub(crate) fn verify_fencing(
        &self,
        scope: &str,
        resource: &str,
        holder: &str,
        fencing_token: u64,
    ) -> Result<(), String> {
        let now = epoch_ms();
        let key = lease_key(scope, resource);
        let mut state = self.state.locked();
        reap_expired(&mut state, now);
        match state.leases.get(&key) {
            Some(lease) if lease.holder == holder && lease.fencing_token == fencing_token => Ok(()),
            Some(lease) => Err(format!(
                "stale lease token {fencing_token} for {resource}; active holder is {} (token {})",
                lease.holder, lease.fencing_token
            )),
            None => Err(format!("lease on {resource} expired or was not acquired")),
        }
    }

    pub(crate) fn active(&self, scope: &str) -> Vec<Lease> {
        let now = epoch_ms();
        let mut state = self.state.locked();
        reap_expired(&mut state, now);
        state
            .leases
            .values()
            .filter(|lease| lease.scope == scope)
            .cloned()
            .collect()
    }

    fn save(&self, state: &State) {
        let Some(path) = &self.path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let Ok(bytes) = serde_json::to_vec(state) else {
            return;
        };
        let tmp = path.with_extension("writing");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }
}

fn reap_expired(state: &mut State, now: u64) {
    state.leases.retain(|_, lease| lease.expires_at > now);
}

fn lease_key(scope: &str, resource: &str) -> String {
    format!("{scope}::{resource}")
}

fn validate_resource(resource: &str) -> Result<&str, String> {
    let trimmed = resource.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_RESOURCE_LEN {
        return Err(format!(
            "resource must be 1 to {MAX_RESOURCE_LEN} characters"
        ));
    }
    Ok(trimmed)
}
