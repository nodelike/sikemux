//! Simultaneous Multi-Server Registry (`ServerRegistry`) owning `0..N` isolated `ServerContext`
//! planes (Sikemux Cloud + one or more self-hosted Enterprise servers).

pub mod context;
pub mod migrate;

pub use context::{ServerContext, ServerEntry};
pub use migrate::{migrate_legacy_remote_file, PersistedRegistry};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use sikemux_accounts::{OrgRef, ServerId};
use sikemux_process::sync::Locked;
use sikemux_view::device::{AccountOrg, ServerAccountView};
use tokio::sync::Notify;

use crate::server::{CoreError, CoreResult};

/// Runtime socket/keychain parameters captured during `remote::start`, so servers added later at
/// runtime (`servers.add` / `servers.sign_in`) can initialize their own `HostKey`, `remote.json`,
/// and `iroh::Endpoint` with the exact same runtime settings.
#[derive(Clone, Debug)]
pub struct RuntimeConfig {
    pub socket: PathBuf,
    pub direct_only: bool,
    pub secret_store: bool,
}

pub struct ServerRegistry {
    data_dir: Option<PathBuf>,
    servers: Mutex<BTreeMap<ServerId, Arc<ServerContext>>>,
    primary_id: Mutex<ServerId>,
    runtime: Mutex<Option<RuntimeConfig>>,
    lifecycle_locks: Mutex<BTreeMap<ServerId, Arc<tokio::sync::Mutex<()>>>>,
    policy_renewal_wake: Arc<Notify>,
    policy_renewal_reset_backoff: AtomicBool,
}

impl Drop for ServerRegistry {
    fn drop(&mut self) {
        self.policy_renewal_wake.notify_waiters();
    }
}

/// Outcome of atomically preparing a server entry for `servers.remove`.
pub enum RemovedServer {
    /// Server was not present in the registry.
    NotFound,
    /// Server was detached and persisted; `ServerRegistry::get(id)` is now `None`.
    Detached(Arc<ServerContext>),
    /// Cloud is the sole remaining server; caller must tear it down before swapping in fallback.
    SoleRemaining(Arc<ServerContext>),
}

impl ServerRegistry {
    /// Loads `<data_dir>/servers/registry.json` (or auto-migrates legacy single-server state) and
    /// initializes isolated `ServerContext` instances for all configured servers.
    pub fn new(data_dir: Option<&Path>, default_api_override: Option<&str>) -> Self {
        let persisted = migrate::load_or_migrate(data_dir, default_api_override);
        let policy_renewal_wake = Arc::new(Notify::new());
        let mut map = BTreeMap::new();
        for entry in persisted.servers {
            if let Ok(ctx) = ServerContext::new(entry, data_dir) {
                ctx.account
                    .attach_policy_renewal_wake(Arc::clone(&policy_renewal_wake));
                map.insert(ctx.server_id.clone(), Arc::new(ctx));
            }
        }
        if map.is_empty() {
            let ctx = ServerContext::cloud_default(data_dir);
            ctx.account
                .attach_policy_renewal_wake(Arc::clone(&policy_renewal_wake));
            map.insert(ctx.server_id.clone(), Arc::new(ctx));
        }

        let primary_id = ServerId::parse_id(&persisted.primary_server_id)
            .filter(|id| map.contains_key(id))
            .or_else(|| {
                map.values()
                    .find(|ctx| ctx.is_primary())
                    .or_else(|| map.values().next())
                    .map(|ctx| ctx.server_id.clone())
            })
            .unwrap_or_else(ServerId::cloud);

        for (id, ctx) in &map {
            ctx.set_primary(*id == primary_id);
        }

        Self {
            data_dir: data_dir.map(Path::to_path_buf),
            servers: Mutex::new(map),
            primary_id: Mutex::new(primary_id),
            runtime: Mutex::new(None),
            lifecycle_locks: Mutex::new(BTreeMap::new()),
            policy_renewal_wake,
            policy_renewal_reset_backoff: AtomicBool::new(false),
        }
    }

    pub fn policy_renewal_wake(&self) -> Arc<Notify> {
        Arc::clone(&self.policy_renewal_wake)
    }

    pub fn wake_policy_renewal(&self, reset_backoff: bool) {
        if reset_backoff {
            self.policy_renewal_reset_backoff
                .store(true, Ordering::Release);
        }
        self.policy_renewal_wake.notify_one();
    }

    pub(crate) fn take_policy_renewal_backoff_reset(&self) -> bool {
        self.policy_renewal_reset_backoff
            .swap(false, Ordering::AcqRel)
    }

    /// Returns the per-server async lifecycle mutex used to serialize `add`/`remove`/`sign_in`/`sign_out`.
    pub fn lifecycle_lock(&self, id: &ServerId) -> Arc<tokio::sync::Mutex<()>> {
        self.lifecycle_locks
            .locked()
            .entry(id.clone())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    pub fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }

    pub fn init_runtime(&self, socket: PathBuf, direct_only: bool, secret_store: bool) {
        *self.runtime.locked() = Some(RuntimeConfig {
            socket,
            direct_only,
            secret_store,
        });
    }

    pub fn runtime(&self) -> Option<RuntimeConfig> {
        self.runtime.locked().clone()
    }

    /// Returns all registered servers with the primary server first and the rest ordered by
    /// `ServerId`.
    pub fn list(&self) -> Vec<Arc<ServerContext>> {
        let primary = self.primary_id.locked().clone();
        let map = self.servers.locked();
        let mut out = Vec::with_capacity(map.len());
        if let Some(first) = map.get(&primary) {
            out.push(first.clone());
        }
        for (id, ctx) in map.iter() {
            if *id != primary {
                out.push(ctx.clone());
            }
        }
        out
    }

    pub fn get(&self, id: &ServerId) -> Option<Arc<ServerContext>> {
        self.servers.locked().get(id).cloned()
    }

    pub fn get_str(&self, id: &str) -> Option<Arc<ServerContext>> {
        let parsed = ServerId::parse_id(id)?;
        self.get(&parsed)
    }

    pub fn primary(&self) -> Arc<ServerContext> {
        let primary = self.primary_id.locked().clone();
        let mut map = self.servers.locked();
        if let Some(found) = map.get(&primary).or_else(|| map.values().next()) {
            return found.clone();
        }
        let fallback = Arc::new(ServerContext::cloud_default(self.data_dir.as_deref()));
        fallback
            .account
            .attach_policy_renewal_wake(Arc::clone(&self.policy_renewal_wake));
        map.insert(fallback.server_id.clone(), fallback.clone());
        fallback
    }

    pub fn for_api_origin(&self, api_origin: &str) -> Option<Arc<ServerContext>> {
        let id = ServerId::from_origin(api_origin).ok()?;
        self.get(&id)
    }

    /// Strict lookup by canonical server `api_origin` (or a registered server's verified
    /// `app_origin`). Never falls back to `primary()`.
    pub fn for_origin(&self, origin: &str) -> Option<Arc<ServerContext>> {
        let canonical = sikemux_client::accounts::config::canonical_origin(origin).ok()?;
        if let Some(exact) = self.for_api_origin(&canonical) {
            return Some(exact);
        }
        let map = self.servers.locked();
        map.values()
            .find(|ctx| {
                sikemux_client::accounts::config::canonical_origin(&ctx.entry().app_origin)
                    .ok()
                    .as_deref()
                    == Some(canonical.as_str())
            })
            .cloned()
    }

    /// Strict org-to-server lookup by parsed `OrgRef` — NEVER falls back across servers.
    pub fn for_org(&self, org: &OrgRef) -> Option<Arc<ServerContext>> {
        self.get(&org.server_id)
    }

    /// Resolves a canonical org identifier (`<org_id>` for Cloud, `<server_id>/<org_id>` for
    /// self-hosted) to its owning `(ServerContext, raw_org_id)`.
    ///
    /// **Zero cross-server fallback:**
    /// - A scoped `<server_id>/<org_id>` ONLY matches that exact `server_id`.
    /// - A bare `<org_id>` routes to Cloud when Cloud is registered. Only in a single-server
    ///   deployment with no Cloud server (e.g., an air-gapped single-server install or local test
    ///   core pointing `accounts_api` at localhost) does a bare `<org_id>` resolve to that sole
    ///   server. If 2+ non-Cloud servers exist with no Cloud server, bare org IDs are rejected.
    pub fn for_org_str(&self, org_id: &str) -> Option<(Arc<ServerContext>, String)> {
        let trimmed = org_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let parsed = OrgRef::parse(trimmed)?;
        let explicit_scope = trimmed.contains('/');
        let map = self.servers.locked();
        if let Some(ctx) = map.get(&parsed.server_id) {
            return Some((ctx.clone(), parsed.org_id));
        }
        if !explicit_scope && map.len() == 1 {
            let sole = map.values().next()?.clone();
            return Some((sole, parsed.org_id));
        }
        None
    }

    /// Adds a new `ServerContext` (or updates metadata of an existing one with the same
    /// `server_id`) and persists `registry.json`.
    pub fn add_or_update(
        &self,
        mut entry: ServerEntry,
        make_primary: bool,
    ) -> CoreResult<Arc<ServerContext>> {
        let server_id = ServerId::parse_id(&entry.server_id)
            .ok_or_else(|| CoreError::from(format!("invalid server_id: {}", entry.server_id)))?;
        if server_id.is_cloud() || entry.is_cloud() {
            entry.join_public_key = None;
            entry.join_key_id = None;
        }
        let ctx = {
            let mut map = self.servers.locked();
            let ctx = if let Some(existing) = map.get(&server_id) {
                existing.update_entry(|current| {
                    current.server_name = entry.server_name;
                    current.api_origin = entry.api_origin;
                    current.app_origin = entry.app_origin;
                    if entry.icon_url.is_some() {
                        current.icon_url = entry.icon_url;
                    }
                    if entry.extra_ca_certs.is_some() {
                        current.extra_ca_certs = entry.extra_ca_certs;
                    }
                    current.auth_mode = entry.auth_mode;
                    if entry.provider_kind.is_some() {
                        current.provider_kind = entry.provider_kind;
                    }
                    if entry.provider_label.is_some() {
                        current.provider_label = entry.provider_label;
                    }
                    if entry.policy_public_key.is_some() {
                        current.policy_public_key = entry.policy_public_key;
                        current.policy_key_id = entry.policy_key_id;
                    }
                    if server_id.is_cloud() || current.is_cloud() {
                        current.join_public_key = None;
                        current.join_key_id = None;
                    } else if entry.join_public_key.is_some() || entry.join_key_id.is_some() {
                        current.join_public_key = entry.join_public_key;
                        current.join_key_id = entry.join_key_id;
                    }
                    if !entry.allowed_domains.is_empty() {
                        current.allowed_domains = entry.allowed_domains;
                    }
                });
                existing.clone()
            } else {
                let created = Arc::new(ServerContext::new(entry, self.data_dir.as_deref())?);
                created
                    .account
                    .attach_policy_renewal_wake(Arc::clone(&self.policy_renewal_wake));
                map.insert(server_id.clone(), created.clone());
                created
            };
            if make_primary {
                *self.primary_id.locked() = server_id.clone();
                for (id, item) in map.iter() {
                    item.set_primary(*id == server_id);
                }
            }
            ctx
        };
        self.persist()?;
        self.wake_policy_renewal(false);
        Ok(ctx)
    }

    /// Atomically detaches `id` for `servers.remove`, unless `id` is the sole remaining Cloud
    /// server (where `remove()` would immediately re-insert a fallback `cloud` slot sharing the
    /// same `ServerId` and `root_dir`).
    pub fn detach_for_remove(&self, id: &ServerId) -> CoreResult<RemovedServer> {
        let outcome = {
            let mut map = self.servers.locked();
            if map.len() == 1 && id.is_cloud() {
                let Some(ctx) = map.get(id).cloned() else {
                    return Ok(RemovedServer::NotFound);
                };
                return Ok(RemovedServer::SoleRemaining(ctx));
            }
            let Some(ctx) = map.remove(id) else {
                return Ok(RemovedServer::NotFound);
            };
            if map.is_empty() {
                let fallback = ServerEntry::cloud_default(
                    crate::accounts::default_api_base().to_owned(),
                    crate::accounts::default_app_base().to_owned(),
                );
                let created = Arc::new(ServerContext::new(fallback, self.data_dir.as_deref())?);
                created
                    .account
                    .attach_policy_renewal_wake(Arc::clone(&self.policy_renewal_wake));
                let fallback_id = created.server_id.clone();
                map.insert(fallback_id.clone(), created);
                *self.primary_id.locked() = fallback_id;
            } else if *self.primary_id.locked() == *id {
                let next_primary = if map.contains_key(&ServerId::cloud()) {
                    ServerId::cloud()
                } else {
                    map.keys().next().cloned().unwrap_or_else(ServerId::cloud)
                };
                *self.primary_id.locked() = next_primary.clone();
                for (sid, item) in map.iter() {
                    item.set_primary(*sid == next_primary);
                }
            }
            RemovedServer::Detached(ctx)
        };
        self.persist()?;
        Ok(outcome)
    }

    /// Removes `id` from the registry and persists `registry.json`.
    /// Callers MUST tear down the returned `ServerContext` (live WS, network watcher, iroh
    /// endpoint, host key, direct cache, keychain token, disk files) after removal.
    pub fn remove(&self, id: &ServerId) -> CoreResult<Option<Arc<ServerContext>>> {
        let removed = {
            let mut map = self.servers.locked();
            let Some(ctx) = map.remove(id) else {
                return Ok(None);
            };
            if map.is_empty() {
                // Keep a signed-out Cloud slot as the fallback primary so single-server RPCs
                // always have a valid primary ServerContext handle.
                let fallback = ServerEntry::cloud_default(
                    crate::accounts::default_api_base().to_owned(),
                    crate::accounts::default_app_base().to_owned(),
                );
                let created = Arc::new(ServerContext::new(fallback, self.data_dir.as_deref())?);
                created
                    .account
                    .attach_policy_renewal_wake(Arc::clone(&self.policy_renewal_wake));
                let fallback_id = created.server_id.clone();
                map.insert(fallback_id.clone(), created);
                *self.primary_id.locked() = fallback_id;
            } else if *self.primary_id.locked() == *id {
                let next_primary = if map.contains_key(&ServerId::cloud()) {
                    ServerId::cloud()
                } else {
                    map.keys().next().cloned().unwrap_or_else(ServerId::cloud)
                };
                *self.primary_id.locked() = next_primary.clone();
                for (sid, item) in map.iter() {
                    item.set_primary(*sid == next_primary);
                }
            }
            ctx
        };
        self.persist()?;
        Ok(Some(removed))
    }

    /// Persists the current server registry to `<data_dir>/servers/registry.json`.
    pub fn persist(&self) -> CoreResult<()> {
        let Some(data_dir) = &self.data_dir else {
            return Ok(());
        };
        let primary_server_id = self.primary_id.locked().as_str().to_owned();
        let servers: Vec<ServerEntry> = self.list().into_iter().map(|ctx| ctx.entry()).collect();
        let persisted = PersistedRegistry {
            version: 1,
            primary_server_id,
            servers,
        };
        migrate::write_registry(data_dir, &persisted)
    }

    /// Aggregates all org memberships heard across every connected `ServerContext`.
    /// Each `AccountOrg.id` is canonicalized via `ServerContext::canonical_org_id`.
    pub fn all_orgs(&self) -> Vec<AccountOrg> {
        let mut orgs = Vec::new();
        for server in self.list() {
            if let Some(list) = server.account.orgs() {
                orgs.extend(list.into_iter().map(|mut org| {
                    org.id = server.canonical_org_id(&org.id);
                    org
                }));
            }
        }
        orgs
    }

    /// Aggregates all currently shown orgs across every `ServerContext` (including cached orgs
    /// before live confirmation, matching `Account::shown()`).
    pub fn shown_orgs(&self) -> Vec<AccountOrg> {
        let mut orgs = Vec::new();
        for server in self.list() {
            if let Some(shown) = server.account.shown() {
                orgs.extend(shown.orgs.into_iter().map(|mut org| {
                    org.id = server.canonical_org_id(&org.id);
                    org
                }));
            }
        }
        orgs
    }

    /// Builds PII-free `ServerAccountView` projections for all configured servers.
    pub fn views(&self) -> Vec<ServerAccountView> {
        self.list()
            .into_iter()
            .map(|server| server.to_view())
            .collect()
    }
}

#[cfg(test)]
mod tests;
