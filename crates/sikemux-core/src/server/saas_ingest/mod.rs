//! Passive Cited SaaS Ingestion Engine (`SaasIngest`).
//!
//! Discovers connected Slack, Notion, HubSpot, Stripe, Google Drive, and Gmail accounts, runs
//! incremental cursor-based background polling with exponential backoff / rate-limit awareness,
//! ingests cited `external_untrusted` primary sources into `memory.sqlite3`, and auto-links
//! scoped Living Topic Cards without ever crossing ACL boundaries.

pub(crate) mod adapters;
pub(crate) mod store;
pub(crate) mod types;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use sikemux_calls::vault::VaultEntryDetail;
use sikemux_process::clock::epoch_ms;
use sikemux_process::files::write_atomic;
use sikemux_process::sync::Locked;
use sikemux_view::plugins::RemoteSpaceScope;
use tokio::sync::Notify;

use crate::server::connection::blocking;
use crate::server::parts::Parts;
use crate::server::plugins::Provided;
use crate::server::Core;

use types::{
    AdapterError, SaasAccountConfig, SaasConnectorKind, SaasIngestConfig, SaasTokenProvider,
    SecretToken, SyncContext, SyncRunReport,
};

const CONFIG_FILE: &str = "saas-ingest.json";
const INITIAL_DELAY: Duration = Duration::from_secs(15);
const MIN_INTERVAL_SECS: u64 = 30;
const MAX_INTERVAL_SECS: u64 = 24 * 60 * 60;
const SLACK_KEYCHAIN_SERVICE: &str = "sikemux-slack-token";

type InFlightLocks = Mutex<HashMap<(SaasConnectorKind, String), Arc<tokio::sync::Mutex<()>>>>;

pub(crate) struct SaasIngest {
    data_dir: Option<PathBuf>,
    config: RwLock<SaasIngestConfig>,
    token_provider: RwLock<Option<Arc<dyn SaasTokenProvider>>>,
    http: OnceLock<Result<reqwest::Client, String>>,
    in_flight: InFlightLocks,
    wake: Arc<Notify>,
}

impl SaasIngest {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let config = data_dir
            .and_then(|dir| std::fs::read(dir.join(CONFIG_FILE)).ok())
            .and_then(|bytes| sikemux_base::json::from_slice::<SaasIngestConfig>(&bytes).ok())
            .unwrap_or_default();
        Self {
            data_dir: data_dir.map(Path::to_path_buf),
            config: RwLock::new(config),
            token_provider: RwLock::new(None),
            http: OnceLock::new(),
            in_flight: Mutex::new(HashMap::new()),
            wake: Arc::new(Notify::new()),
        }
    }

    fn account_lock(
        &self,
        connector: SaasConnectorKind,
        account_id: &str,
    ) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.in_flight.locked();
        map.entry((connector, account_id.to_owned()))
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    #[allow(dead_code)]
    pub(crate) fn set_token_provider(&self, provider: Arc<dyn SaasTokenProvider>) {
        if let Ok(mut guard) = self.token_provider.write() {
            *guard = Some(provider);
        }
    }

    pub(crate) fn config(&self) -> SaasIngestConfig {
        self.config.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub(crate) fn set_config(
        &self,
        mut next: SaasIngestConfig,
    ) -> Result<SaasIngestConfig, String> {
        next.interval_secs = next
            .interval_secs
            .clamp(MIN_INTERVAL_SECS, MAX_INTERVAL_SECS);
        next.max_items_per_sync = next.max_items_per_sync.clamp(1, 100);
        if let Ok(mut guard) = self.config.write() {
            *guard = next.clone();
        }
        if let Some(dir) = &self.data_dir {
            let bytes = sikemux_base::json::to_vec_pretty(&next)
                .map_err(|e| format!("failed to serialize saas-ingest config: {e}"))?;
            write_atomic(&dir.join(CONFIG_FILE), &bytes, true)
                .map_err(|e| format!("failed to write saas-ingest config: {e}"))?;
        }
        self.wake.notify_one();
        Ok(next)
    }

    pub(crate) fn http(&self) -> Result<&reqwest::Client, String> {
        let res = self.http.get_or_init(|| {
            let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(20))
                .build()
                .map_err(|e| format!("failed to build hardened SaaS HTTP client: {e}"))
        });
        match res {
            Ok(client) => Ok(client),
            Err(err) => Err(err.clone()),
        }
    }

    pub(crate) fn discover_accounts(&self, core: &Core) -> Vec<SaasAccountConfig> {
        let cfg = self.config();
        let mut out = cfg.accounts;
        let mut seen: HashSet<(SaasConnectorKind, String)> = out
            .iter()
            .map(|a| (a.connector, a.account_id.clone()))
            .collect();

        if let Some(dir) = self.data_dir.as_deref() {
            for discovered in discover_remote_mcp_accounts(dir) {
                if seen.insert((discovered.connector, discovered.account_id.clone())) {
                    out.push(discovered);
                }
            }
            for discovered in discover_slack_plugin_accounts(dir) {
                if seen.insert((discovered.connector, discovered.account_id.clone())) {
                    out.push(discovered);
                }
            }
        }

        // Also discover connected Gmail accounts from core.mail().
        for mail_acct in core.mail().list_accounts_internal(core) {
            if let crate::server::mail::MailBackend::Gmail {
                remote_mcp_server_id,
                vault_entry_id,
            } = mail_acct.backend
            {
                let key = (SaasConnectorKind::Gmail, mail_acct.id.clone());
                if seen.insert(key) {
                    out.push(SaasAccountConfig {
                        connector: SaasConnectorKind::Gmail,
                        account_id: mail_acct.id.clone(),
                        enabled: true,
                        owner_principal: format!("account:{}", mail_acct.id),
                        org_id: None,
                        project_store_key: None,
                        allow_project_binding: false,
                        remote_mcp_server_id,
                        vault_entry_id,
                        workspace_domain: None,
                        allowed_shared_ids: Vec::new(),
                        #[cfg(test)]
                        api_base_override: None,
                    });
                }
            }
        }

        out
    }

    pub(crate) fn status(&self, core: &Core) -> Value {
        let cfg = self.config();
        let accounts = self.discover_accounts(core);
        let cursors = {
            let db = core.memory().db().locked();
            store::list_cursors_conn(db.connection()).unwrap_or_default()
        };
        json!({
            "enabled": cfg.enabled,
            "intervalSecs": cfg.interval_secs,
            "maxItemsPerSync": cfg.max_items_per_sync,
            "connectors": SaasConnectorKind::ALL.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
            "accounts": accounts,
            "cursors": cursors,
        })
    }

    async fn resolve_credential(
        &self,
        core: &Core,
        account: &SaasAccountConfig,
    ) -> Result<SecretToken, String> {
        if let Ok(guard) = self.token_provider.read() {
            if let Some(provider) = guard.as_ref() {
                if let Some(tok) = provider.resolve_token(
                    account.connector,
                    &account.account_id,
                    account.remote_mcp_server_id.as_deref(),
                ) {
                    if !tok.trim().is_empty() {
                        return Ok(SecretToken::new(tok));
                    }
                }
            }
        }

        if let (Some(server_id), Some(Provided(plugins))) = (
            account.remote_mcp_server_id.as_deref(),
            core.config().plugins,
        ) {
            if let Ok(tok) = plugins.remote_fresh_access_token(server_id).await {
                if !tok.trim().is_empty() {
                    return Ok(SecretToken::new(tok));
                }
            }
        }

        if account.connector == SaasConnectorKind::Slack {
            if let Ok(Some(tok)) =
                sikemux_keychain::read(SLACK_KEYCHAIN_SERVICE, &account.account_id)
            {
                if !tok.trim().is_empty() {
                    return Ok(SecretToken::new(tok));
                }
            }
        }

        if account.connector == SaasConnectorKind::Gmail {
            if let Some(tok) = core.mail().resolve_provider_token(
                &account.account_id,
                account.remote_mcp_server_id.as_deref(),
            ) {
                if !tok.trim().is_empty() {
                    return Ok(SecretToken::new(tok));
                }
            }
        }

        if let Some(entry_id) = account.vault_entry_id.as_deref() {
            let detail = {
                let mut store = core.agent_vault().store.locked();
                store
                    .get(entry_id, true)
                    .map_err(|e| format!("failed to read Vault entry `{entry_id}`: {e}"))?
            };
            if let Some(tok) = vault_token(&detail) {
                return Ok(SecretToken::new(tok));
            }
        }

        Err(format!(
            "no credential available for {} account `{}`",
            account.connector.as_str(),
            account.account_id
        ))
    }

    /// Runs one incremental sync pass for `account`, respecting persisted cursor & backoff unless
    /// `force == true`. Serialized per `(connector, account_id)` to prevent concurrent sync races.
    pub(crate) async fn sync_account(
        &self,
        core: &Arc<Core>,
        account: &SaasAccountConfig,
        force: bool,
    ) -> SyncRunReport {
        let account_lock = self.account_lock(account.connector, &account.account_id);
        let _in_flight_guard = account_lock.lock().await;

        let now = epoch_ms();
        let scope_key = cursor_scope_key(account);
        let cursor_state = {
            let db = core.memory().db().locked();
            store::load_cursor_conn(
                db.connection(),
                account.connector,
                &account.account_id,
                &scope_key,
            )
            .ok()
            .flatten()
        };

        if !force {
            if let Some(ref st) = cursor_state {
                if st.next_allowed_at > now {
                    return SyncRunReport {
                        connector: account.connector.as_str().to_owned(),
                        account_id: account.account_id.clone(),
                        next_cursor: st.cursor.clone(),
                        skipped_reason: Some(format!(
                            "backoff active until {}",
                            st.next_allowed_at
                        )),
                        ..SyncRunReport::default()
                    };
                }
            }
        }

        let http = match self.http() {
            Ok(client) => client,
            Err(err) => {
                return SyncRunReport {
                    connector: account.connector.as_str().to_owned(),
                    account_id: account.account_id.clone(),
                    error: Some(err),
                    ..SyncRunReport::default()
                };
            }
        };

        let credential = match self.resolve_credential(core, account).await {
            Ok(tok) if !tok.is_empty() => tok,
            Ok(_) => {
                return SyncRunReport {
                    connector: account.connector.as_str().to_owned(),
                    account_id: account.account_id.clone(),
                    skipped_reason: Some("empty credential".to_owned()),
                    ..SyncRunReport::default()
                };
            }
            Err(err) => {
                return SyncRunReport {
                    connector: account.connector.as_str().to_owned(),
                    account_id: account.account_id.clone(),
                    skipped_reason: Some(err),
                    ..SyncRunReport::default()
                };
            }
        };

        let ctx = SyncContext {
            connector: account.connector,
            account_id: account.account_id.clone(),
            credential,
            owner_principal: account.owner_principal.clone(),
            default_org_id: account.org_id.clone(),
            default_project_store_key: account.project_store_key.clone(),
            allow_project_binding: account.allow_project_binding,
            cursor: cursor_state.and_then(|s| s.cursor),
            max_items: self.config().max_items_per_sync.clamp(1, 100),
            #[cfg(test)]
            api_base_override: account.api_base_override.clone(),
            workspace_domain: account.workspace_domain.clone(),
            allowed_shared_ids: account.allowed_shared_ids.clone(),
        };

        let adapter = adapters::adapter_for(account.connector);
        debug_assert_eq!(adapter.connector(), ctx.connector);
        let batch = match adapter.fetch_incremental(http, &ctx).await {
            Ok(batch) => batch,
            Err(err) => {
                let retry_after = match &err {
                    AdapterError::RateLimited { retry_after_ms, .. } => Some(*retry_after_ms),
                    _ => None,
                };
                let msg = err.to_string();
                let db = core.memory().db().locked();
                let _ = store::record_cursor_failure_conn(
                    db.connection(),
                    account.connector,
                    &account.account_id,
                    &scope_key,
                    account.org_id.as_deref(),
                    retry_after,
                    &msg,
                    epoch_ms(),
                );
                return SyncRunReport {
                    connector: account.connector.as_str().to_owned(),
                    account_id: account.account_id.clone(),
                    error: Some(msg),
                    ..SyncRunReport::default()
                };
            }
        };

        let core_clone = core.clone();
        let connector = account.connector;
        let account_id = account.account_id.clone();
        let org_id = account.org_id.clone();
        let scope_key_persist = scope_key.clone();
        let persist_res = blocking(move || {
            let (report, touched_scopes) = {
                let mut db = core_clone.memory().db().locked();
                store::persist_sync_batch_conn(
                    db.connection_mut(),
                    connector,
                    &account_id,
                    &scope_key_persist,
                    org_id.as_deref(),
                    &batch,
                    epoch_ms(),
                )?
            };
            for (sk, oid) in touched_scopes {
                if !crate::server::memory::mirror::is_restricted_billing_store_key(&sk) {
                    crate::server::memory::mirror::sync_scope_for_core(
                        &core_clone,
                        &sk,
                        oid.as_deref(),
                    );
                }
            }
            Ok(report)
        })
        .await;

        match persist_res {
            Ok(report) => report,
            Err(err) => {
                let msg = err.to_string();
                let db = core.memory().db().locked();
                let _ = store::record_cursor_failure_conn(
                    db.connection(),
                    account.connector,
                    &account.account_id,
                    &scope_key,
                    account.org_id.as_deref(),
                    None,
                    &msg,
                    epoch_ms(),
                );
                SyncRunReport {
                    connector: account.connector.as_str().to_owned(),
                    account_id: account.account_id.clone(),
                    error: Some(msg),
                    ..SyncRunReport::default()
                }
            }
        }
    }

    /// Runs an incremental sync across all enabled accounts (or a filtered connector/account).
    pub(crate) async fn sync_all(
        &self,
        core: &Arc<Core>,
        connector_filter: Option<SaasConnectorKind>,
        account_filter: Option<&str>,
        force: bool,
    ) -> Vec<SyncRunReport> {
        let accounts = self.discover_accounts(core);
        let mut reports = Vec::new();
        for account in accounts {
            if !account.enabled {
                continue;
            }
            if let Some(cf) = connector_filter {
                if account.connector != cf {
                    continue;
                }
            }
            if let Some(af) = account_filter {
                if account.account_id != af {
                    continue;
                }
            }
            reports.push(self.sync_account(core, &account, force).await);
        }
        reports
    }
}

impl super::part::Part for SaasIngest {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        vec![tokio::spawn(passive_scheduler_loop(
            Arc::downgrade(core),
            Arc::clone(&self.wake),
        ))]
    }
}

async fn passive_scheduler_loop(core: Weak<Core>, wake: Arc<Notify>) {
    tokio::time::sleep(INITIAL_DELAY).await;
    loop {
        let interval = {
            let Some(core) = core.upgrade() else {
                return;
            };
            let cfg = core.saas_ingest().config();
            if cfg.enabled {
                let _ = core.saas_ingest().sync_all(&core, None, None, false).await;
            }
            Duration::from_secs(
                cfg.interval_secs
                    .clamp(MIN_INTERVAL_SECS, MAX_INTERVAL_SECS),
            )
        };
        tokio::select! {
            _ = tokio::time::sleep(interval) => {}
            _ = wake.notified() => {}
        }
    }
}

fn cursor_scope_key(account: &SaasAccountConfig) -> String {
    if account.connector == SaasConnectorKind::Stripe {
        if let Some(ref org) = account.org_id {
            if !org.trim().is_empty() {
                let canonical = crate::server::space::taint::canonical_org_key(org);
                return format!("org:{canonical}:billing");
            }
        }
        return "personal".to_owned();
    }
    if let Some(ref pk) = account.project_store_key {
        if !pk.trim().is_empty() {
            return pk.trim().to_owned();
        }
    }
    if let Some(ref org) = account.org_id {
        if !org.trim().is_empty() {
            let canonical = crate::server::space::taint::canonical_org_key(org);
            return format!("org:{canonical}:wide");
        }
    }
    "personal".to_owned()
}

fn vault_token(entry: &VaultEntryDetail) -> Option<String> {
    for key in [
        "access_token",
        "oauth_token",
        "bearer_token",
        "api_key",
        "secret_key",
        "token",
    ] {
        if let Some(val) = entry
            .fields
            .iter()
            .find(|f| f.key.eq_ignore_ascii_case(key))
            .and_then(|f| f.value.as_deref())
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            return Some(val.to_owned());
        }
    }
    None
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteMcpFile {
    #[serde(default)]
    servers: BTreeMap<String, RemoteMcpServer>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteMcpServer {
    id: String,
    slug: String,
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    space_scope: RemoteSpaceScope,
    #[serde(default)]
    connected: bool,
}

fn discover_remote_mcp_accounts(data_dir: &Path) -> Vec<SaasAccountConfig> {
    let path = data_dir.join("plugins").join("remote_mcp.json");
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    let Ok(parsed) = sikemux_base::json::from_slice::<RemoteMcpFile>(&bytes) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for server in parsed.servers.values() {
        if !server.connected {
            continue;
        }
        let connector = server
            .preset
            .as_deref()
            .and_then(SaasConnectorKind::parse)
            .or_else(|| {
                let prefix = server.id.split(':').next().unwrap_or(&server.id);
                SaasConnectorKind::parse(prefix)
            })
            .or_else(|| SaasConnectorKind::parse(&server.slug));
        let Some(connector) = connector else {
            continue;
        };
        let org_id = match &server.space_scope {
            RemoteSpaceScope::Home => None,
            RemoteSpaceScope::Org { org_id } => {
                // Gmail remains strictly personal unless explicitly project-bound in config.
                if connector == SaasConnectorKind::Gmail {
                    None
                } else {
                    Some(org_id.clone())
                }
            }
        };
        out.push(SaasAccountConfig {
            connector,
            account_id: server.id.clone(),
            enabled: true,
            owner_principal: format!("account:{}", server.id),
            org_id,
            project_store_key: None,
            allow_project_binding: false,
            remote_mcp_server_id: Some(server.id.clone()),
            vault_entry_id: None,
            workspace_domain: None,
            allowed_shared_ids: Vec::new(),
            #[cfg(test)]
            api_base_override: None,
        });
    }
    out
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SlackPluginFile {
    #[serde(default)]
    workspaces: Vec<SlackPluginWorkspace>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SlackPluginWorkspace {
    id: String,
    #[serde(default)]
    domain: String,
    #[serde(default)]
    user_id: String,
}

fn discover_slack_plugin_accounts(data_dir: &Path) -> Vec<SaasAccountConfig> {
    let path = data_dir.join("plugins").join("slack").join("config.json");
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    let Ok(parsed) = sikemux_base::json::from_slice::<SlackPluginFile>(&bytes) else {
        return Vec::new();
    };
    parsed
        .workspaces
        .into_iter()
        .map(|ws| {
            let owner = if ws.user_id.trim().is_empty() {
                format!("account:slack:{}", ws.id)
            } else {
                format!("slack_user:{}", ws.user_id.trim())
            };
            SaasAccountConfig {
                connector: SaasConnectorKind::Slack,
                account_id: ws.id,
                enabled: true,
                owner_principal: owner,
                org_id: None,
                project_store_key: None,
                allow_project_binding: false,
                remote_mcp_server_id: None,
                vault_entry_id: None,
                workspace_domain: (!ws.domain.trim().is_empty()).then_some(ws.domain),
                allowed_shared_ids: Vec::new(),
                #[cfg(test)]
                api_base_override: None,
            }
        })
        .collect()
}
