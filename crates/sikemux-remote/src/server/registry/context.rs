//! Isolated per-server state (`ServerContext`) and persisted registry metadata (`ServerEntry`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sikemux_accounts::auth_config::AuthConfig;
use sikemux_accounts::{CanonicalOrgId, OrgRef, RawOrgId, ServerId};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::device::{
    AccountInfo, AccountOrg, ServerAccountView, ServerOrgView, ServerReach,
};

use crate::server::{account, remote, share, CoreError, CoreResult};

/// Persisted metadata for one configured server in `<data_dir>/servers/registry.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerEntry {
    pub server_id: String,
    pub server_name: String,
    pub api_origin: String,
    pub app_origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_ca_certs: Option<String>,
    #[serde(default = "default_auth_mode")]
    pub auth_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_label: Option<String>,
    #[serde(default)]
    pub added_at: u64,
    #[serde(default)]
    pub primary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_domains: Vec<String>,
}

fn default_auth_mode() -> String {
    "clerk".into()
}

impl ServerEntry {
    /// Builds a default entry for Sikemux Cloud (`api.sikemux.com`).
    pub fn cloud_default(api_origin: String, app_origin: String) -> Self {
        Self {
            server_id: ServerId::cloud().as_str().to_owned(),
            server_name: "Sikemux Cloud".into(),
            api_origin,
            app_origin,
            icon_url: None,
            extra_ca_certs: None,
            auth_mode: "clerk".into(),
            provider_kind: None,
            provider_label: None,
            added_at: epoch_ms(),
            primary: true,
            policy_public_key: None,
            policy_key_id: None,
            join_public_key: None,
            join_key_id: None,
            allowed_domains: Vec::new(),
        }
    }

    /// Builds a new entry from a validated API origin (and optional discovered `AuthConfig`).
    pub fn from_origin(
        api_origin: &str,
        extra_ca_certs: Option<String>,
        config: Option<&AuthConfig>,
        primary: bool,
    ) -> CoreResult<Self> {
        let server_id = ServerId::from_origin(api_origin)
            .map_err(|error| CoreError::from(error.to_string()))?;
        let canonical_api = sikemux_accounts::canonical_origin(api_origin)
            .map_err(|error| CoreError::from(error.to_string()))?;
        let default_name = default_server_name(&server_id, &canonical_api);
        let default_app = if server_id.is_cloud() {
            crate::accounts::default_app_base().to_owned()
        } else {
            canonical_api.clone()
        };
        let mut entry = Self {
            server_id: server_id.as_str().to_owned(),
            server_name: default_name,
            api_origin: canonical_api,
            app_origin: default_app,
            icon_url: None,
            extra_ca_certs,
            auth_mode: default_auth_mode(),
            provider_kind: None,
            provider_label: None,
            added_at: epoch_ms(),
            primary,
            policy_public_key: None,
            policy_key_id: None,
            join_public_key: None,
            join_key_id: None,
            allowed_domains: Vec::new(),
        };
        if let Some(config) = config {
            entry.apply_auth_config(config);
        }
        Ok(entry)
    }

    pub fn is_cloud(&self) -> bool {
        ServerId::parse_id(&self.server_id).is_some_and(|id| id.is_cloud())
            || ServerId::from_origin(&self.api_origin).is_ok_and(|id| id.is_cloud())
    }

    pub fn apply_auth_config(&mut self, config: &AuthConfig) {
        self.app_origin = config.app_origin().to_owned();
        self.auth_mode = config.provider_name().to_owned();
        self.provider_kind = config.oidc_provider_kind().map(str::to_owned);
        self.provider_label = config.provider_label().map(str::to_owned);
        if let Some(name) = config.server_name() {
            self.server_name = name.to_owned();
        }
        if let Some(icon) = config.icon_url() {
            self.icon_url = Some(icon.to_owned());
        }
        if let Some(key) = config.policy_public_key() {
            self.policy_public_key = Some(key.to_owned());
            self.policy_key_id = config.policy_key_id().map(str::to_owned);
        }
        if self.is_cloud() {
            self.join_public_key = None;
            self.join_key_id = None;
        } else if config.join_public_key().is_some() || config.join_key_id().is_some() {
            self.join_public_key = config.join_public_key().map(str::to_owned);
            self.join_key_id = config.join_key_id().map(str::to_owned);
        }
        if !config.allowed_domains().is_empty() {
            self.allowed_domains = config.allowed_domains().to_vec();
        }
    }
}

pub(crate) fn default_server_name(server_id: &ServerId, api_origin: &str) -> String {
    if server_id.is_cloud() {
        return "Sikemux Cloud".into();
    }
    url::Url::parse(api_origin)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_owned))
        .unwrap_or_else(|| server_id.as_str().to_owned())
}

/// Result of a forced `/v1/auth/config` refresh used to choose the positive vs negative cooldown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthConfigRefreshOutcome {
    /// `/v1/auth/config` succeeded and advertised a valid `joinPublicKey` + `joinKeyId`.
    KeyPopulated { key_changed: bool },
    /// Fetch failed or `/v1/auth/config` returned missing/malformed join key metadata.
    FailedOrEmpty,
}

/// Single-flight coordination handle for on-demand `/v1/auth/config` refreshes per server.
pub enum AuthConfigRefreshFlight {
    /// Caller owns the active single-flight fetch and must finish via `finish_auth_config_refresh`.
    Leader {
        done_tx: tokio::sync::watch::Sender<bool>,
        done_rx: tokio::sync::watch::Receiver<bool>,
    },
    /// Another refresh is already in flight for this server; await `done_rx` to coalesce.
    Wait(tokio::sync::watch::Receiver<bool>),
    /// Refresh skipped (Cloud server or currently inside cooldown window).
    Skipped,
}

#[derive(Default)]
struct AuthConfigRefreshState {
    in_flight: Option<tokio::sync::watch::Receiver<bool>>,
    cooldown_until: Option<Instant>,
}

/// One isolated server plane (`0..N` in `ServerRegistry`).
///
/// Owns its own:
/// - `Remote` (Ed25519 host keypair, `iroh::Endpoint` bound exclusively to this server's `RelayMap`,
///   `remote.json`, `/v1/live` WebSocket, paired devices/links).
/// - `Account` (cached profile, orgs, autonomy policies, in-flight browser/code sign-in).
/// - `Shares` (`/v1/share` WebSocket and active read-only chat shares).
/// - Per-server storage directories under `<data_dir>/servers/<server_id>/` and TLS config.
pub struct ServerContext {
    pub server_id: ServerId,
    entry: Mutex<ServerEntry>,
    reach: Mutex<(ServerReach, Option<String>)>,
    auth_config_refresh: Mutex<AuthConfigRefreshState>,
    /// `<data_dir>/servers/<server_id>` (when a data directory is configured).
    pub root_dir: Option<PathBuf>,
    /// `<data_dir>/servers/<server_id>/account`
    pub account_dir: Option<PathBuf>,
    /// `<data_dir>/servers/<server_id>/remote.json`
    pub remote_path: Option<PathBuf>,
    pub remote: remote::Remote,
    pub account: account::Account,
    pub shares: share::Shares,
}

impl ServerContext {
    pub fn new(entry: ServerEntry, data_dir: Option<&Path>) -> CoreResult<Self> {
        let server_id = ServerId::parse_id(&entry.server_id)
            .ok_or_else(|| CoreError::from(format!("invalid server_id: {}", entry.server_id)))?;
        Ok(Self::from_parts(server_id, entry, data_dir))
    }

    /// Infallible default Cloud `ServerContext` used when a registry is empty.
    pub fn cloud_default(data_dir: Option<&Path>) -> Self {
        let entry = ServerEntry::cloud_default(
            crate::accounts::default_api_base().to_owned(),
            crate::accounts::default_app_base().to_owned(),
        );
        Self::from_parts(ServerId::cloud(), entry, data_dir)
    }

    fn from_parts(server_id: ServerId, mut entry: ServerEntry, data_dir: Option<&Path>) -> Self {
        if server_id.is_cloud() || entry.is_cloud() {
            entry.join_public_key = None;
            entry.join_key_id = None;
        }
        let root_dir = data_dir.map(|dir| dir.join("servers").join(server_id.as_str()));
        let account_dir = root_dir.as_ref().map(|root| root.join("account"));
        let remote_path = root_dir.as_ref().map(|root| root.join("remote.json"));
        let remote = remote::Remote::new_for_server(server_id.clone());
        remote.set_accounts_api(&entry.api_origin);
        let ctx = Self {
            server_id,
            entry: Mutex::new(entry),
            reach: Mutex::new((ServerReach::SignedOut, None)),
            auth_config_refresh: Mutex::new(AuthConfigRefreshState::default()),
            root_dir,
            account_dir,
            remote_path,
            remote,
            account: account::Account::default(),
            shares: share::Shares::default(),
        };
        ctx.sync_join_keys();
        ctx
    }

    pub fn is_cloud(&self) -> bool {
        self.server_id.is_cloud()
    }

    pub fn entry(&self) -> ServerEntry {
        self.entry.locked().clone()
    }

    pub fn api_origin(&self) -> String {
        self.entry.locked().api_origin.clone()
    }

    pub fn app_origin(&self) -> String {
        self.entry.locked().app_origin.clone()
    }

    pub fn server_name(&self) -> String {
        self.entry.locked().server_name.clone()
    }

    pub fn icon_url(&self) -> Option<String> {
        self.entry.locked().icon_url.clone()
    }

    pub fn extra_ca_certs(&self) -> Option<String> {
        self.entry.locked().extra_ca_certs.clone()
    }

    pub fn auth_mode(&self) -> String {
        self.entry.locked().auth_mode.clone()
    }

    pub fn provider_kind(&self) -> Option<String> {
        self.entry.locked().provider_kind.clone()
    }

    pub fn provider_label(&self) -> Option<String> {
        self.entry.locked().provider_label.clone()
    }

    pub fn policy_signing_key(&self) -> Option<(Option<String>, String)> {
        let entry = self.entry.locked();
        entry
            .policy_public_key
            .clone()
            .map(|key| (entry.policy_key_id.clone(), key))
    }

    /// Returns validated `(join_key_id, key_bytes)` for a non-Cloud server, or `None` if Cloud,
    /// missing, or malformed.
    pub fn join_signing_key(&self) -> Option<(String, [u8; 32])> {
        let entry = self.entry.locked();
        if self.server_id.is_cloud()
            || ServerId::from_origin(&entry.api_origin).is_ok_and(|id| id.is_cloud())
        {
            return None;
        }
        parse_valid_join_key(
            entry.join_key_id.as_deref(),
            entry.join_public_key.as_deref(),
        )
    }

    /// Syncs non-Cloud `joinPublicKey`/`joinKeyId` from `ServerEntry` into `self.remote`.
    /// Cloud servers stay strictly pinned to compile-time `TrustedKeys::for_this_build()`.
    /// Malformed non-Cloud key metadata fails closed with an empty `TrustedKeys`.
    pub fn sync_join_keys(&self) {
        let (api_origin, key_id, public_key) = {
            let entry = self.entry.locked();
            (
                entry.api_origin.clone(),
                entry.join_key_id.clone(),
                entry.join_public_key.clone(),
            )
        };
        if self.server_id.is_cloud()
            || ServerId::from_origin(&api_origin).is_ok_and(|id| id.is_cloud())
        {
            return;
        }
        if key_id.is_none() && public_key.is_none() {
            self.remote.set_join_keys(None);
            return;
        }
        match parse_valid_join_key(key_id.as_deref(), public_key.as_deref()) {
            Some((id, bytes)) => {
                let mut keys = sikemux_corekit::join::TrustedKeys::default();
                keys.insert(&id, bytes);
                self.remote.set_join_keys(Some(keys));
            }
            None => {
                eprintln!(
                    "sikemux core: ignoring malformed joinPublicKey/joinKeyId for {}; failing closed",
                    self.server_id
                );
                self.remote
                    .set_join_keys(Some(sikemux_corekit::join::TrustedKeys::default()));
            }
        }
    }

    pub fn is_primary(&self) -> bool {
        self.entry.locked().primary
    }

    pub fn set_primary(&self, primary: bool) {
        self.entry.locked().primary = primary;
    }

    pub fn update_entry(&self, update: impl FnOnce(&mut ServerEntry)) {
        let mut entry = self.entry.locked();
        update(&mut entry);
        let api_origin = entry.api_origin.clone();
        drop(entry);
        self.remote.set_accounts_api(&api_origin);
        self.sync_join_keys();
    }

    pub fn update_from_auth_config(&self, config: &AuthConfig) -> bool {
        let changed = {
            let mut entry = self.entry.locked();
            let before = entry.clone();
            entry.apply_auth_config(config);
            *entry != before
        };
        self.sync_join_keys();
        changed
    }

    /// Acquires or joins the per-server single-flight `/v1/auth/config` refresh slot at `now`.
    /// Always returns `Skipped` for Cloud servers or while an active cooldown has not elapsed.
    pub fn begin_auth_config_refresh_at(&self, now: Instant) -> AuthConfigRefreshFlight {
        if self.is_cloud() {
            return AuthConfigRefreshFlight::Skipped;
        }
        let mut state = self.auth_config_refresh.locked();
        if let Some(existing) = state.in_flight.as_ref().filter(|rx| !*rx.borrow()) {
            return AuthConfigRefreshFlight::Wait(existing.clone());
        }
        if state.cooldown_until.is_some_and(|until| now < until) {
            return AuthConfigRefreshFlight::Skipped;
        }
        let (done_tx, done_rx) = tokio::sync::watch::channel(false);
        state.in_flight = Some(done_rx.clone());
        AuthConfigRefreshFlight::Leader { done_tx, done_rx }
    }

    /// Acquires or joins the per-server single-flight `/v1/auth/config` refresh slot now.
    pub fn begin_auth_config_refresh(&self) -> AuthConfigRefreshFlight {
        self.begin_auth_config_refresh_at(Instant::now())
    }

    /// Completes the active single-flight `/v1/auth/config` refresh at `now`, setting a longer
    /// positive cooldown when a valid key was populated or a short negative cooldown otherwise.
    pub fn finish_auth_config_refresh_at(
        &self,
        now: Instant,
        outcome: AuthConfigRefreshOutcome,
        positive_cooldown: Duration,
        negative_cooldown: Duration,
    ) {
        let cooldown = match outcome {
            AuthConfigRefreshOutcome::KeyPopulated { .. } => positive_cooldown,
            AuthConfigRefreshOutcome::FailedOrEmpty => negative_cooldown,
        };
        let mut state = self.auth_config_refresh.locked();
        state.in_flight = None;
        state.cooldown_until = Some(now + cooldown);
    }

    /// Completes the active single-flight `/v1/auth/config` refresh now.
    pub fn finish_auth_config_refresh(
        &self,
        outcome: AuthConfigRefreshOutcome,
        positive_cooldown: Duration,
        negative_cooldown: Duration,
    ) {
        self.finish_auth_config_refresh_at(
            Instant::now(),
            outcome,
            positive_cooldown,
            negative_cooldown,
        );
    }

    /// Rate-limits on-demand `/v1/auth/config` refreshes (e.g. after `Refusal::UnknownKey`).
    /// Always returns `false` for Cloud servers.
    pub fn try_claim_auth_config_refresh(&self, cooldown: Duration) -> bool {
        if self.is_cloud() {
            return false;
        }
        let now = Instant::now();
        let mut state = self.auth_config_refresh.locked();
        if state.in_flight.as_ref().is_some_and(|rx| !*rx.borrow())
            || state.cooldown_until.is_some_and(|until| now < until)
        {
            return false;
        }
        state.cooldown_until = Some(now + cooldown);
        true
    }

    /// Builds a rustls `ClientConfig` using the OS trust store plus this server's optional custom
    /// enterprise CA PEM bundle (never leaking one server's CA bundle to another).
    pub fn tls_config(&self) -> CoreResult<Arc<crate::accounts::TlsClientConfig>> {
        let ca = self.extra_ca_certs();
        crate::accounts::tls_config_for(ca.as_deref().map(Path::new)).map_err(CoreError::from)
    }

    /// Builds a `reqwest::Client` configured exclusively with this server's TLS trust settings.
    pub fn http_client(&self) -> CoreResult<reqwest::Client> {
        let ca = self.extra_ca_certs();
        crate::accounts::client_for(ca.as_deref().map(Path::new)).map_err(CoreError::from)
    }

    /// Keychain account slot for this server's saved browser sign-in metadata.
    /// Cloud preserves the legacy `"default"` / `"dev"` slot so existing installs never re-auth.
    /// Non-Cloud servers use `"{base}-{server_id}"` (`-` instead of `/`, matching `sikemux-keychain`'s
    /// safe account character set and `org_vaults_keychain_item` / `host_key::Keeper`).
    pub fn keychain_account(&self) -> String {
        let base = if cfg!(debug_assertions) {
            "dev"
        } else {
            "default"
        };
        if self.server_id.is_cloud() {
            base.to_owned()
        } else {
            format!("{base}-{}", self.server_id)
        }
    }

    /// Keychain item name for this server's Org Vault keys.
    /// Cloud preserves `"org-vaults"`; non-Cloud servers use `"org-vaults-<server_id>"`.
    pub fn org_vaults_keychain_item(&self) -> String {
        if self.server_id.is_cloud() {
            "org-vaults".to_owned()
        } else {
            format!("org-vaults-{}", self.server_id)
        }
    }

    /// Directory where this server's sealed Org Vault entries are stored.
    /// Cloud preserves `<data_dir>/org-vault-entries`; non-Cloud uses
    /// `<data_dir>/servers/<server_id>/org-vault-entries`.
    pub fn org_vault_entries_dir(&self, data_dir: &Path) -> PathBuf {
        if self.server_id.is_cloud() {
            data_dir.join("org-vault-entries")
        } else {
            data_dir
                .join("servers")
                .join(self.server_id.as_str())
                .join("org-vault-entries")
        }
    }

    /// File tracking the last computer hostname sent to this server.
    pub fn name_sent_path(&self, data_dir: &Path) -> PathBuf {
        if self.server_id.is_cloud() {
            data_dir.join("account-host-name")
        } else {
            data_dir
                .join("servers")
                .join(self.server_id.as_str())
                .join("account-host-name")
        }
    }

    /// Scopes a validated server-local [`RawOrgId`] into this server's [`CanonicalOrgId`].
    pub fn canonical_org(&self, raw_org_id: &RawOrgId) -> CanonicalOrgId {
        raw_org_id.scope_to(&self.server_id)
    }

    /// Extracts the server-local [`RawOrgId`] iff `org` belongs to this server.
    pub fn extract_raw_org(&self, org: &CanonicalOrgId) -> Option<RawOrgId> {
        (org.server_id() == self.server_id).then(|| org.raw_org_id())
    }

    /// Scopes a server-local raw org ID into its canonical cross-server identifier:
    /// bare `<org_id>` for Cloud, `<server_id>/<org_id>` for self-hosted servers.
    pub fn canonical_org_id(&self, raw_org_id: &str) -> String {
        if raw_org_id.contains('/') {
            // Already scoped; preserve if it belongs to this server.
            if let Some(parsed) = CanonicalOrgId::parse(raw_org_id) {
                if parsed.server_id() == self.server_id {
                    return parsed.into_inner();
                }
            }
        }
        if let Some(raw) = RawOrgId::parse(raw_org_id) {
            return self.canonical_org(&raw).into_inner();
        }
        OrgRef::new(self.server_id.clone(), raw_org_id).to_canonical()
    }

    /// Extracts the raw server-local org ID if `org_id` belongs to this server.
    pub fn raw_org_id(&self, org_id: &str) -> Option<String> {
        let parsed = CanonicalOrgId::parse(org_id)?;
        self.extract_raw_org(&parsed).map(RawOrgId::into_inner)
    }

    pub fn reach(&self) -> (ServerReach, Option<String>) {
        self.reach.locked().clone()
    }

    pub fn set_reach(&self, reach: ServerReach, reason: Option<String>) -> bool {
        let mut guard = self.reach.locked();
        let next = (reach, reason);
        if *guard == next {
            return false;
        }
        *guard = next;
        true
    }

    /// Computes the effective reachability status for UI/mobile clients from both live socket
    /// state and account pending-approval/owner state.
    pub fn effective_reach(&self) -> (ServerReach, Option<String>) {
        if let Some(reason) = self.account.pending_approval_reason() {
            return (ServerReach::PendingApproval, Some(reason));
        }
        let (reach, reason) = self.reach();
        if self.remote.owner().is_none() {
            return match reach {
                ServerReach::Removed | ServerReach::AuthExpired | ServerReach::PendingApproval => {
                    (reach, reason)
                }
                _ => (ServerReach::SignedOut, reason),
            };
        }
        match reach {
            ServerReach::SignedOut => (ServerReach::Connecting, reason),
            other => (other, reason),
        }
    }

    /// Builds a PII-free `ServerAccountView` snapshot for `servers.list` and UI/mobile clients.
    pub fn to_view(&self) -> ServerAccountView {
        let entry = self.entry();
        let (status, status_reason) = self.effective_reach();
        let shown: Option<AccountInfo> = self.account.shown();
        let signed_in = self.remote.owner().is_some() || shown.is_some();
        let pending_approval_reason = self.account.pending_approval_reason();
        let pending_approval = pending_approval_reason.is_some();
        let orgs = shown
            .as_ref()
            .map(|info| {
                info.orgs
                    .iter()
                    .map(|org| self.org_to_view(org, &entry.server_name, status))
                    .collect()
            })
            .unwrap_or_default();
        ServerAccountView {
            server_id: entry.server_id,
            server_name: entry.server_name,
            server_url: entry.api_origin,
            app_origin: entry.app_origin,
            icon_url: entry.icon_url,
            is_cloud: self.is_cloud(),
            primary: entry.primary,
            auth_mode: entry.auth_mode,
            provider_kind: entry.provider_kind,
            provider_label: entry.provider_label,
            status,
            status_reason,
            signed_in,
            user_name: shown.as_ref().and_then(|info| info.name.clone()),
            picture_hash: shown.as_ref().and_then(|info| info.picture_hash.clone()),
            pending_approval,
            pending_approval_reason,
            orgs,
        }
    }

    fn org_to_view(
        &self,
        org: &AccountOrg,
        server_name: &str,
        server_reach: ServerReach,
    ) -> ServerOrgView {
        let raw_org_id = self.raw_org_id(&org.id).unwrap_or_else(|| org.id.clone());
        ServerOrgView {
            id: self.canonical_org_id(&raw_org_id),
            org_id: raw_org_id,
            name: org.name.clone(),
            role: org.role,
            active: org.active,
            preview: org.preview,
            hidden: org.hidden,
            logo: org.logo.clone(),
            server_id: self.server_id.as_str().to_owned(),
            server_name: server_name.to_owned(),
            server_reach,
        }
    }
}

fn parse_valid_join_key(
    key_id: Option<&str>,
    public_key: Option<&str>,
) -> Option<(String, [u8; 32])> {
    let id = key_id?.trim();
    if id.is_empty() || id.len() > 64 || id.bytes().any(|b| b.is_ascii_control() || b == b'|') {
        return None;
    }
    let raw = public_key?.trim();
    if raw.is_empty() {
        return None;
    }
    let bytes = decode_ed25519_public_key(raw)?;
    Some((id.to_owned(), bytes))
}

fn decode_ed25519_public_key(raw: &str) -> Option<[u8; 32]> {
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
    use base64::Engine as _;

    if raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        if let Ok(decoded) = hex::decode(raw) {
            if let Ok(arr) = decoded.try_into() {
                return Some(arr);
            }
        }
    }
    for engine in [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD] {
        if let Ok(decoded) = engine.decode(raw) {
            if let Ok(arr) = decoded.try_into() {
                return Some(arr);
            }
        }
    }
    None
}
