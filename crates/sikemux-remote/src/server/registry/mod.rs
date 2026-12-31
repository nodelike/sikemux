//! Simultaneous Multi-Server Registry (`ServerRegistry`) owning `0..N` isolated `ServerContext`
//! planes (Sikemux Cloud + one or more self-hosted Enterprise servers).

pub mod context;
pub mod migrate;

pub use context::{AuthConfigRefreshFlight, AuthConfigRefreshOutcome, ServerContext, ServerEntry};
pub use migrate::{migrate_legacy_remote_file, PersistedRegistry};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use sikemux_accounts::{CanonicalOrgId, OrgRef, RawOrgId, ServerId};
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

    /// Explicit multi-server fan-out helper returning every registered server context.
    pub fn all(&self) -> Vec<Arc<ServerContext>> {
        self.list()
    }

    pub fn get(&self, id: &ServerId) -> Option<Arc<ServerContext>> {
        self.servers.locked().get(id).cloned()
    }

    /// Explicit server-scoped lookup by `ServerId` (fail-closed; never falls back to primary).
    pub fn for_server(&self, id: &ServerId) -> Option<Arc<ServerContext>> {
        self.get(id)
    }

    pub fn get_str(&self, id: &str) -> Option<Arc<ServerContext>> {
        let parsed = ServerId::parse_id(id)?;
        self.get(&parsed)
    }

    /// Explicit server-scoped lookup by string `server_id` (fail-closed; never falls back).
    pub fn for_server_str(&self, id: &str) -> Option<Arc<ServerContext>> {
        self.get_str(id)
    }

    /// Strict peer lookup by `server_id` string (fail-closed; never falls back to Cloud/primary).
    pub fn for_peer(&self, server_id: &str) -> Option<Arc<ServerContext>> {
        self.get_str(server_id)
    }

    /// Strict lookup for the server holding linked host `link_id` (fail-closed; never falls back).
    pub fn for_link(&self, link_id: &str) -> Option<Arc<ServerContext>> {
        self.list()
            .into_iter()
            .find(|server| server.remote.link(link_id).is_some())
    }

    /// Aggregates linked hosts across every connected server (primary first, deduplicated by id).
    pub fn all_links(&self) -> Vec<crate::server::remote::StoredLink> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for server in self.list() {
            for link in server.remote.links() {
                if seen.insert(link.id.clone()) {
                    out.push(link);
                }
            }
        }
        out
    }

    /// Looks up a linked host across every connected server.
    pub fn find_link(&self, host_key: &str) -> Option<crate::server::remote::StoredLink> {
        self.list()
            .into_iter()
            .find_map(|server| server.remote.link(host_key))
    }

    /// True if any connected server's iroh endpoint is currently listening.
    pub fn any_endpoint_listening(&self) -> bool {
        self.list()
            .into_iter()
            .any(|server| server.remote.endpoint().is_some())
    }

    /// True if any connected server reports that this host build is too old and must update.
    pub fn any_too_old(&self) -> bool {
        self.list()
            .into_iter()
            .any(|server| server.remote.too_old())
    }

    /// Looks up a paired device's display name across every connected server.
    pub fn device_name(&self, device_id: &str) -> Option<String> {
        self.list()
            .into_iter()
            .find_map(|server| server.remote.device_name(device_id))
    }

    /// Returns this host's `core_id` on the personal default server, or the first loaded server.
    pub fn any_core_id(&self) -> Option<String> {
        self.personal_default().remote.core_id().or_else(|| {
            self.list()
                .into_iter()
                .find_map(|server| server.remote.core_id())
        })
    }

    /// Returns this host's secret key on the personal default server, or the first loaded server.
    pub fn any_host_key(&self) -> Option<iroh::SecretKey> {
        self.personal_default().remote.host_key().or_else(|| {
            self.list()
                .into_iter()
                .find_map(|server| server.remote.host_key())
        })
    }

    /// Aggregates known host public keys (own + linked hosts) across every connected server.
    pub fn all_host_keys(&self) -> Vec<iroh::PublicKey> {
        let mut seen = std::collections::HashSet::new();
        let mut keys = Vec::new();
        for server in self.list() {
            for key in server.remote.host_keys() {
                if seen.insert(key) {
                    keys.push(key);
                }
            }
        }
        keys
    }

    /// True if `host_id` matches this host's `core_id` on any connected server.
    pub fn is_own_host_id(&self, host_id: &str) -> bool {
        self.list()
            .into_iter()
            .any(|server| server.remote.core_id().as_deref() == Some(host_id))
    }

    /// True if this host is signed in on at least one connected server.
    pub fn any_signed_in(&self) -> bool {
        self.list().into_iter().any(|server| {
            server.remote.owner().is_some() || server.remote.signed_in_api().is_some()
        })
    }

    /// Forgets a linked host across whichever server(s) hold it.
    pub fn forget_link_any(&self, host_key: &str) -> bool {
        let mut removed = false;
        for server in self.list() {
            if server.remote.forget_link(host_key) {
                removed = true;
            }
        }
        removed
    }

    /// Updates a linked host's kind on whichever server holds it.
    pub fn set_link_kind_any(&self, host_key: &str, kind: sikemux_view::device::HostKind) -> bool {
        let mut changed = false;
        for server in self.list() {
            if server.remote.link_kind(host_key, kind) {
                changed = true;
            }
        }
        changed
    }

    /// Strict lookup for the server holding paired device `device_id` (fail-closed; never falls back).
    pub fn for_device(&self, device_id: &str) -> Option<Arc<ServerContext>> {
        self.list()
            .into_iter()
            .find(|server| server.remote.is_paired(device_id))
    }

    /// Strict lookup for the server holding pending pairing request `device_id` (fail-closed).
    pub fn for_pending_device(&self, device_id: &str) -> Option<Arc<ServerContext>> {
        self.list()
            .into_iter()
            .find(|server| server.remote.is_pending(device_id))
    }

    /// Returns Sikemux Cloud ONLY if Cloud is registered; never falls back to an EE server.
    pub fn cloud(&self) -> Option<Arc<ServerContext>> {
        self.get(&ServerId::cloud())
    }

    /// Dynamically resolves the current primary server.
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

    /// Explicitly named lookup for genuinely Cloud-only / single-personal-plane features
    /// (such as personal vault, personal mods sync, bug reports, or Cloud telemetry).
    /// Prefers Sikemux Cloud when registered even if an EE server is primary, falling back to
    /// `primary()` only for EE-only installs without Cloud.
    /// Do NOT call this from org/EE/A2A/catalog/shares code; use `for_org`, `for_server`,
    /// `for_peer`, or `all` instead.
    pub fn primary_for_cloud_only(&self, _reason: &'static str) -> Arc<ServerContext> {
        self.cloud().unwrap_or_else(|| self.primary())
    }

    /// Dynamically resolves the personal default server: primary when signed in, otherwise the
    /// sole signed-in server (supporting EE-only users without Cloud sign-in), else primary.
    pub fn personal_default(&self) -> Arc<ServerContext> {
        let primary = self.primary();
        if primary.remote.signed_in_api().is_some() || primary.remote.owner().is_some() {
            return primary;
        }
        let mut signed_in = self
            .list()
            .into_iter()
            .filter(|s| s.remote.signed_in_api().is_some() || s.remote.owner().is_some());
        if let Some(only) = signed_in.next() {
            if signed_in.next().is_none() {
                return only;
            }
        }
        primary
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

    /// Strict org-to-server lookup by parsed `OrgRef` -- NEVER falls back across servers.
    pub fn for_org_ref(&self, org: &OrgRef) -> Option<Arc<ServerContext>> {
        self.get(&org.server_id)
    }

    /// Strict compile-time typed lookup from [`CanonicalOrgId`] to `(ServerContext, RawOrgId)`.
    ///
    /// **Zero cross-server fallback:**
    /// - A scoped `<server_id>/<org_id>` ONLY matches that exact `server_id`.
    /// - A bare Cloud `<org_id>` routes to Cloud when Cloud is registered. Only in a single-server
    ///   deployment with no Cloud server (e.g., an air-gapped single-server install or local test
    ///   core pointing `accounts_api` at localhost) does a bare `<org_id>` resolve to that sole
    ///   server. If 2+ non-Cloud servers exist with no Cloud server, bare org IDs are rejected.
    pub fn for_org(&self, org: &CanonicalOrgId) -> Option<(Arc<ServerContext>, RawOrgId)> {
        let server_id = org.server_id();
        let raw = org.raw_org_id();
        let explicit_scope = org.is_explicitly_scoped();
        let map = self.servers.locked();
        if let Some(ctx) = map.get(&server_id) {
            return Some((ctx.clone(), raw));
        }
        if !explicit_scope && map.len() == 1 {
            let sole = map.values().next()?.clone();
            return Some((sole, raw));
        }
        None
    }

    /// Parses a wire/storage canonical org string and resolves it via [`Self::for_org`].
    pub fn for_org_str(&self, org_id: &str) -> Option<(Arc<ServerContext>, RawOrgId)> {
        let canonical = CanonicalOrgId::parse(org_id)?;
        self.for_org(&canonical)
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
