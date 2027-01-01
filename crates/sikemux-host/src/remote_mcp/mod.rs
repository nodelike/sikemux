pub mod client;
pub mod http;
pub mod icons;
pub mod oauth;
pub mod presets;
pub mod schema;
pub mod vault;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_core::server::plugins::{Gated, PluginFailure};
use sikemux_plugin_api::vault::{Refresh, SharedAccess};
use sikemux_plugin_api::{FailureCategory, StreamSink};
use sikemux_process::sync::{Locked, Shared};
pub use sikemux_view::plugins::RemoteSpaceScope;
use sikemux_view::plugins::{FormField, Listed, RemoteConnectorInfo, RemoteTrustLevel, TokenForm};

use client::{McpCallError, ServerIcon};
use http::{origin_label, validate_endpoint_url};
use oauth::{ByoClient, TokenBundle, TokenMode};
use presets::Preset;
use schema::{
    apply_schema_pinning, classify_gate, diff_tool_manifest, extract_properties_and_required,
    hash_tool_manifest, CachedTool, GateDecision, GateReason,
};
pub use vault::{OrgVaultCredential, VAULT_BOOK};

pub const MANAGEMENT_PLUGIN_ID: &str = "sikemux.remote-mcp";
pub(crate) const CONFIG_FILE: &str = "remote_mcp.json";
const MAX_PREVIEW_CHARS: usize = 600;
const MAX_PENDING_DIRECT_OAUTH: usize = 128;

#[derive(Clone, Debug)]
struct PendingDirectOAuth {
    plugin_id: String,
    session: oauth::BrokerHandoffSession,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PersistedState {
    #[serde(default)]
    pub(crate) servers: BTreeMap<String, StoredServer>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StoredServer {
    pub(crate) id: String,
    pub(crate) slug: String,
    pub(crate) name: String,
    pub(crate) url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) preset: Option<String>,
    #[serde(default)]
    pub(crate) category: String,
    #[serde(default)]
    pub(crate) summary: String,
    #[serde(default)]
    pub(crate) custom: bool,
    #[serde(default)]
    pub(crate) trust: RemoteTrustLevel,
    #[serde(default)]
    pub(crate) connected: bool,
    #[serde(default)]
    pub(crate) auth_mode: TokenMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) server_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) icon_path: Option<String>,
    #[serde(default)]
    pub(crate) icon_needs_plate: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) byo_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) oauth_broker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) account_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) account_label: Option<String>,
    #[serde(default, skip_serializing_if = "RemoteSpaceScope::is_home")]
    pub(crate) space_scope: RemoteSpaceScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_error: Option<String>,
    #[serde(default)]
    pub(crate) tools: Vec<CachedTool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pinned_manifest_hash: Option<String>,
    #[serde(default)]
    pub(crate) manifest_drifted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) manifest_drift_diff: Option<String>,
}

/// Summary of a connected Remote MCP account, exposed for Space-isolated consumers such as
/// inbox triggers and mail/Workspace tools. Contains only opaque non-PII labels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedRemoteAccount {
    pub id: String,
    pub slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    #[serde(default, skip_serializing_if = "RemoteSpaceScope::is_home")]
    pub space_scope: RemoteSpaceScope,
    pub auth_mode: TokenMode,
    pub trust: RemoteTrustLevel,
    pub has_byo_client: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
}

pub struct RemoteMcpManager {
    data_root: PathBuf,
    config_file: PathBuf,
    cache_dir: PathBuf,
    http: OnceLock<Client>,
    state: Arc<RwLock<PersistedState>>,
    sessions: Mutex<HashMap<String, String>>,
    pending_direct_oauth: Mutex<HashMap<String, PendingDirectOAuth>>,
    refresh_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    host_api_signer: RwLock<Option<Arc<dyn sikemux_core::server::plugins::HostApiSigner>>>,
    reserved_families: HashSet<String>,
}

impl RemoteMcpManager {
    pub fn new(
        plugins_data_root: &Path,
        mut reserved_families: HashSet<String>,
    ) -> Result<Self, String> {
        for builtin in [
            "browser",
            "sim",
            "process",
            "work",
            "worker",
            "wait",
            "message",
            "agent",
            "page",
            "task",
            "memory",
            "trigger",
            "vault",
            "mod",
            "theme",
            "space",
            "guide",
            "call",
            "ask",
            "decide",
            "skills",
            "git_commit",
            "sign_in",
            "hold",
            "ui_open",
            "events",
            "who_wrote",
            "why",
            "app_console",
            "desktop_drive",
            "sikemux_drive",
            "blob",
            "blob_read",
            "workspace_inspect",
            "setup_check",
            "mail",
            "microsoft",
            "m365",
            "web",
        ] {
            reserved_families.insert(builtin.to_owned());
        }
        let data_root = plugins_data_root.to_path_buf();
        let config_file = plugins_data_root.join(CONFIG_FILE);
        let cache_dir = default_cache_dir(plugins_data_root);
        let state = Arc::new(RwLock::new(read_state(&config_file)));
        vault::register_state(&config_file, Arc::downgrade(&state));
        Ok(Self {
            data_root,
            config_file,
            cache_dir,
            http: OnceLock::new(),
            state,
            sessions: Mutex::default(),
            pending_direct_oauth: Mutex::default(),
            refresh_locks: Mutex::default(),
            host_api_signer: RwLock::new(None),
            reserved_families,
        })
    }

    pub fn set_host_api_signer(
        &self,
        signer: Arc<dyn sikemux_core::server::plugins::HostApiSigner>,
    ) {
        *self.host_api_signer.write_locked() = Some(signer);
    }

    fn host_api_signer(&self) -> Option<Arc<dyn sikemux_core::server::plugins::HostApiSigner>> {
        self.host_api_signer.read_locked().clone()
    }

    fn client(&self, plugin_id: &str) -> Result<&Client, PluginFailure> {
        if let Some(client) = self.http.get() {
            return Ok(client);
        }
        crate::install_tls_crypto();
        let built = http::build_client()
            .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::own("transport"), msg))?;
        Ok(self.http.get_or_init(|| built))
    }

    pub fn owns_plugin(&self, id: &str) -> bool {
        id == MANAGEMENT_PLUGIN_ID
            || presets::parse_instance_id(id).is_some()
            || self.state.read_locked().servers.contains_key(id)
    }

    pub fn offers_agent_tools(&self, id: &str) -> bool {
        self.owns_plugin(id) && id != MANAGEMENT_PLUGIN_ID
    }

    pub fn lookup(&self, named: &str) -> Option<(String, String)> {
        let trimmed = named.trim();
        {
            let state = self.state.read_locked();
            if let Some(server) = state.servers.values().find(|s| {
                s.id.eq_ignore_ascii_case(trimmed)
                    || s.slug.eq_ignore_ascii_case(trimmed)
                    || s.name.eq_ignore_ascii_case(trimmed)
            }) {
                return Some((server.id.clone(), server.name.clone()));
            }
        }
        if let Some((preset, Some(account_slug))) = presets::parse_instance_id(trimmed) {
            let id = presets::instance_id(preset.id, account_slug);
            let label = display_label_for_slug(account_slug);
            return Some((id, format!("{} · {label}", preset.name)));
        }
        presets::lookup(trimmed).map(|p| (p.id.to_owned(), p.name.to_owned()))
    }

    pub fn known_names(&self) -> Vec<String> {
        let mut names: Vec<String> = presets::PRESETS
            .iter()
            .map(|preset| preset.name.to_owned())
            .collect();
        let state = self.state.read_locked();
        for server in state.servers.values() {
            if (server.custom || server.account_slug.is_some())
                && !names.iter().any(|n| n.eq_ignore_ascii_case(&server.name))
            {
                names.push(server.name.clone());
            }
        }
        names
    }

    pub fn configured_connectors(&self) -> Vec<(String, String)> {
        let state = self.state.read_locked();
        state
            .servers
            .values()
            .map(|server| (server.id.clone(), server.name.clone()))
            .collect()
    }

    pub fn listed(&self, disabled: &HashSet<String>) -> Vec<Listed> {
        let state = self.state.read_locked();
        let mut out = Vec::with_capacity(presets::PRESETS.len() + state.servers.len());

        for preset in presets::PRESETS {
            let stored = state.servers.get(preset.id);
            out.push(self.preset_listed(preset, stored, disabled));
        }
        for server in state.servers.values() {
            if server.preset.is_some() && server.account_slug.is_some() {
                out.push(self.stored_listed(server, disabled));
            }
        }
        for server in state.servers.values() {
            if server.custom {
                out.push(self.stored_listed(server, disabled));
            }
        }
        out
    }

    fn preset_listed(
        &self,
        preset: &Preset,
        stored: Option<&StoredServer>,
        disabled: &HashSet<String>,
    ) -> Listed {
        let enabled = !disabled.contains(preset.id);
        let connected = stored.is_some_and(|s| s.connected);
        let auth_ok = connected && stored.is_none_or(|s| s.last_error.is_none());
        let drifted: Vec<String> = stored
            .map(|s| {
                s.tools
                    .iter()
                    .filter(|t| t.drifted)
                    .map(|t| t.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let tool_count = stored.map_or(0, |s| s.tools.len());
        let account_label = stored.and_then(|s| s.account_label.clone());
        let signed_in_as = if connected {
            Some(signed_in_summary(
                account_label.as_deref(),
                preset.url,
                tool_count,
            ))
        } else {
            None
        };
        let auth_mode = stored.map_or(TokenMode::OAuth, |s| s.auth_mode);

        Listed {
            id: preset.id.to_owned(),
            name: preset.name.to_owned(),
            enabled,
            signed_in: Some(auth_ok),
            signed_in_as,
            problem: stored.and_then(|s| s.last_error.clone()),
            browser_sign_in: true,
            sign_out: connected,
            token_form: Some(bearer_token_form(preset.name, preset.summary)),
            remote_mcp: Some(RemoteConnectorInfo {
                url: preset.url.to_owned(),
                preset: Some(preset.slug.to_owned()),
                category: preset.category.to_owned(),
                summary: preset.summary.to_owned(),
                custom: false,
                trust: stored.map_or(RemoteTrustLevel::ConfirmWrites, |s| s.trust),
                tool_count,
                drift_count: drifted.len(),
                drifted_tools: drifted,
                icon_path: stored.and_then(|s| s.icon_path.clone()),
                icon_needs_plate: stored.is_some_and(|s| s.icon_needs_plate),
                auth_mode: auth_mode_label(auth_mode).to_owned(),
                account_slug: stored.and_then(|s| s.account_slug.clone()),
                account_label,
                space_scope: stored.map_or(RemoteSpaceScope::Home, |s| s.space_scope.clone()),
                has_byo_client: stored.is_some_and(|s| s.byo_client_id.is_some()),
            }),
        }
    }

    fn stored_listed(&self, server: &StoredServer, disabled: &HashSet<String>) -> Listed {
        let enabled = !disabled.contains(&server.id);
        let auth_ok = server.connected && server.last_error.is_none();
        let drifted: Vec<String> = server
            .tools
            .iter()
            .filter(|t| t.drifted)
            .map(|t| t.name.clone())
            .collect();
        let signed_in_as = if server.connected {
            Some(signed_in_summary(
                server.account_label.as_deref(),
                &server.url,
                server.tools.len(),
            ))
        } else {
            None
        };
        let summary = if server.summary.is_empty() {
            format!("Remote MCP server at {}", origin_label(&server.url))
        } else {
            server.summary.clone()
        };

        Listed {
            id: server.id.clone(),
            name: server.name.clone(),
            enabled,
            signed_in: Some(auth_ok),
            signed_in_as,
            problem: server.last_error.clone(),
            browser_sign_in: true,
            sign_out: server.connected,
            token_form: Some(bearer_token_form(&server.name, &summary)),
            remote_mcp: Some(RemoteConnectorInfo {
                url: server.url.clone(),
                preset: server.preset.clone(),
                category: if server.category.is_empty() {
                    "custom".to_owned()
                } else {
                    server.category.clone()
                },
                summary,
                custom: server.custom,
                trust: server.trust,
                tool_count: server.tools.len(),
                drift_count: drifted.len(),
                drifted_tools: drifted,
                icon_path: server.icon_path.clone(),
                icon_needs_plate: server.icon_needs_plate,
                auth_mode: auth_mode_label(server.auth_mode).to_owned(),
                account_slug: server.account_slug.clone(),
                account_label: server.account_label.clone(),
                space_scope: server.space_scope.clone(),
                has_byo_client: server.byo_client_id.is_some(),
            }),
        }
    }

    fn family_name_for(
        &self,
        server: &StoredServer,
        servers: &BTreeMap<String, StoredServer>,
    ) -> String {
        let base = if self.reserved_families.contains(&server.slug) {
            format!("mcp_{}", server.slug)
        } else {
            server.slug.clone()
        };
        let collides = servers
            .values()
            .any(|other| other.id != server.id && other.slug == server.slug);
        if collides {
            let suffix = short_server_tag(&server.id);
            format!("{base}_{suffix}")
        } else {
            base
        }
    }

    pub fn agent_tools(&self, disabled: &HashSet<String>) -> Vec<Value> {
        let state = self.state.read_locked();
        let mut offered = Vec::new();

        for server in state.servers.values() {
            if !server.connected || disabled.contains(&server.id) || server.tools.is_empty() {
                continue;
            }
            let family_name = self.family_name_for(server, &state.servers);
            let family_desc = if server.summary.is_empty() {
                format!("{} (Remote MCP)", server.name)
            } else {
                format!("{}: {}", server.name, server.summary)
            };
            let family = json!({
                "name": family_name,
                "description": family_desc,
            });
            let mut used_actions = HashSet::new();
            for tool in &server.tools {
                let action = unique_action_name(&tool.name, &mut used_actions);
                let exposed_name = format!("{family_name}_{action}");
                let (properties, required) = extract_properties_and_required(&tool.input_schema);
                let mut description = if tool.description.trim().is_empty() {
                    tool.annotations
                        .title
                        .clone()
                        .unwrap_or_else(|| tool.name.clone())
                } else {
                    tool.description.clone()
                };
                if tool.drifted {
                    description = format!("[Schema changed: requires approval] {description}");
                }
                let kind = if tool.annotations.read_only_hint == Some(true) {
                    "read"
                } else {
                    "write"
                };
                offered.push(json!({
                    "plugin": server.id,
                    "name": exposed_name,
                    "method": format!("run:{}", tool.name),
                    "description": description,
                    "properties": properties,
                    "required": required,
                    "schemaHash": tool.schema_hash,
                    "gatewayOnly": true,
                    "row": { "kind": kind },
                    "family": family,
                }));
            }
        }
        offered
    }

    fn find_agent_tool(
        &self,
        disabled: &HashSet<String>,
        exposed_name: &str,
    ) -> Option<(StoredServer, CachedTool)> {
        let state = self.state.read_locked();
        for server in state.servers.values() {
            if !server.connected || disabled.contains(&server.id) {
                continue;
            }
            let family_name = self.family_name_for(server, &state.servers);
            let Some(asked_action) = exposed_name
                .strip_prefix(&family_name)
                .and_then(|rest| rest.strip_prefix('_'))
            else {
                continue;
            };
            let mut used_actions = HashSet::new();
            for tool in &server.tools {
                let action = unique_action_name(&tool.name, &mut used_actions);
                if action == asked_action {
                    return Some((server.clone(), tool.clone()));
                }
            }
        }
        None
    }

    pub fn gated(&self, disabled: &HashSet<String>, exposed_name: &str) -> Option<Gated> {
        let (server, tool) = self.find_agent_tool(disabled, exposed_name)?;
        let decision = effective_gate_decision(&server, &tool);
        match decision {
            GateDecision::Allow | GateDecision::DenyReadOnly => None,
            GateDecision::Prompt { .. } | GateDecision::PromptDrift => Some(Gated {
                plugin: server.id,
                method: format!("run:{}", tool.name),
                check: format!("check:{}", tool.name),
                bypass_in_yolo: decision.bypasses_in_yolo(),
            }),
        }
    }

    pub async fn call_agent_tool(
        &self,
        disabled: &HashSet<String>,
        exposed_name: &str,
        arguments: Value,
    ) -> Result<Value, PluginFailure> {
        let (server, tool) = self
            .find_agent_tool(disabled, exposed_name)
            .ok_or_else(|| {
                PluginFailure::new(
                    MANAGEMENT_PLUGIN_ID,
                    FailureCategory::own("other"),
                    format!("no connected Remote MCP server offers `{exposed_name}`"),
                )
            })?;
        match effective_gate_decision(&server, &tool) {
            GateDecision::Allow => self.execute_tool(&server.id, &tool.name, arguments).await,
            GateDecision::DenyReadOnly => Err(PluginFailure::new(
                &server.id,
                FailureCategory::own("denied"),
                format!(
                    "{} is set to Read-Only in Settings › Connectors; `{}` is not a verified read-only tool",
                    server.name, tool.name
                ),
            )),
            GateDecision::Prompt { .. } | GateDecision::PromptDrift => Err(PluginFailure::new(
                &server.id,
                FailureCategory::own("other"),
                format!("`{exposed_name}` runs only once the person approves it"),
            )),
        }
    }

    pub async fn call(
        &self,
        plugin_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, PluginFailure> {
        if plugin_id == MANAGEMENT_PLUGIN_ID {
            return self.call_management(method, params).await;
        }
        if let Some(raw_tool) = method.strip_prefix("check:") {
            return self.check_tool_proposal(plugin_id, raw_tool, &params);
        }
        if let Some(raw_tool) = method.strip_prefix("run:") {
            return self.execute_tool(plugin_id, raw_tool, params).await;
        }
        match method {
            "status" => Ok(self.status_of(plugin_id)),
            "signInWithToken" => self.sign_in_with_token(plugin_id, params).await,
            "oauthStart" => self.oauth_start(plugin_id, params).await,
            "oauthPoll" => self.oauth_poll(plugin_id, params).await,
            "oauthComplete" => self.oauth_complete(plugin_id, params).await,
            "oauthCancel" => self.oauth_cancel(plugin_id, params),
            "signOut" => self.sign_out(plugin_id).await,
            "setTrust" => self.set_trust(plugin_id, params),
            "setByoClient" => self.set_byo_client(plugin_id, params),
            "setSpaceScope" => self.set_space_scope(plugin_id, params),
            "refreshTools" => self.refresh_tools(plugin_id).await,
            "approveDrift" => self.approve_drift(plugin_id),
            _ => Err(PluginFailure::new(
                plugin_id,
                FailureCategory::UnknownMethod,
                format!("unknown Remote MCP method `{method}`"),
            )),
        }
    }

    pub async fn stream(
        &self,
        plugin_id: &str,
        method: &str,
        params: Value,
        sink: StreamSink,
    ) -> Result<(), PluginFailure> {
        if method != "signInWithBrowser" {
            return Err(PluginFailure::new(
                plugin_id,
                FailureCategory::UnknownMethod,
                format!("unknown Remote MCP stream `{method}`"),
            ));
        }
        self.sign_in_with_browser(plugin_id, params, sink).await
    }

    async fn call_management(&self, method: &str, params: Value) -> Result<Value, PluginFailure> {
        match method {
            "presets" => Ok(json!(presets::PRESETS)),
            "addServer" => self.add_custom_server(params),
            "addAccount" | "addPresetAccount" => self.add_preset_account(params),
            "removeServer" | "removeAccount" => self.remove_server(params).await,
            "listAccounts" => self.list_accounts(params),
            _ => Err(PluginFailure::new(
                MANAGEMENT_PLUGIN_ID,
                FailureCategory::UnknownMethod,
                format!("unknown management method `{method}`"),
            )),
        }
    }

    fn add_custom_server(&self, params: Value) -> Result<Value, PluginFailure> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                PluginFailure::new(
                    MANAGEMENT_PLUGIN_ID,
                    FailureCategory::own("invalid_input"),
                    "enter a name for this Remote MCP server",
                )
            })?;
        if presets::contains_email_pii(name) {
            return Err(PluginFailure::new(
                MANAGEMENT_PLUGIN_ID,
                FailureCategory::own("invalid_input"),
                "connector name cannot contain an email address; use an opaque label",
            ));
        }
        let raw_url = params
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let url = validate_endpoint_url(raw_url).map_err(|msg| {
            PluginFailure::new(
                MANAGEMENT_PLUGIN_ID,
                FailureCategory::own("invalid_input"),
                msg,
            )
        })?;
        let byo_client_id = params
            .get("clientId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let byo_client_secret = params
            .get("clientSecret")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let oauth_broker = params
            .get("oauthBroker")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());
        let space_scope = parse_space_scope(&params).map_err(|msg| {
            PluginFailure::new(
                MANAGEMENT_PLUGIN_ID,
                FailureCategory::own("invalid_input"),
                msg,
            )
        })?;
        let account_label = params
            .get("accountLabel")
            .or_else(|| params.get("label"))
            .and_then(Value::as_str)
            .map(presets::sanitize_account_label)
            .transpose()
            .map_err(|msg| {
                PluginFailure::new(
                    MANAGEMENT_PLUGIN_ID,
                    FailureCategory::own("invalid_input"),
                    msg,
                )
            })?;
        let base_slug = sanitize_slug(name);
        if base_slug.is_empty() {
            return Err(PluginFailure::new(
                MANAGEMENT_PLUGIN_ID,
                FailureCategory::own("invalid_input"),
                "name must include letters or digits",
            ));
        }

        let mut state = self.state.write_locked();
        let mut slug = base_slug.clone();
        let mut suffix = 2usize;
        while presets::by_slug(&slug).is_some() || state.servers.values().any(|s| s.slug == slug) {
            slug = format!("{base_slug}_{suffix}");
            suffix += 1;
        }
        let id = format!("mcp.{slug}");
        if let Some(secret) = byo_client_secret.as_deref() {
            oauth::save_byo_client_secret(&id, secret).map_err(|msg| {
                PluginFailure::new(MANAGEMENT_PLUGIN_ID, FailureCategory::own("keychain"), msg)
            })?;
        }
        let server = StoredServer {
            id: id.clone(),
            slug,
            name: name.to_owned(),
            url: url.to_string(),
            preset: None,
            category: "custom".to_owned(),
            summary: format!("Remote MCP server at {}", origin_label(url.as_str())),
            custom: true,
            trust: RemoteTrustLevel::ConfirmWrites,
            connected: false,
            auth_mode: TokenMode::OAuth,
            server_name: None,
            icon_path: None,
            icon_needs_plate: false,
            byo_client_id,
            oauth_broker,
            account_slug: None,
            account_label,
            space_scope,
            last_error: None,
            tools: Vec::new(),
            pinned_manifest_hash: None,
            manifest_drifted: false,
            manifest_drift_diff: None,
        };
        state.servers.insert(id.clone(), server);
        write_state_locked(&self.config_file, &state).map_err(|msg| {
            PluginFailure::new(MANAGEMENT_PLUGIN_ID, FailureCategory::own("io"), msg)
        })?;
        Ok(json!({ "id": id }))
    }

    fn add_preset_account(&self, params: Value) -> Result<Value, PluginFailure> {
        let preset_ref = params
            .get("preset")
            .or_else(|| params.get("presetId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                PluginFailure::new(
                    MANAGEMENT_PLUGIN_ID,
                    FailureCategory::own("invalid_input"),
                    "specify a preset such as \"gmail\" or \"mcp.gmail\"",
                )
            })?;
        let preset = presets::by_id(preset_ref)
            .or_else(|| presets::by_slug(preset_ref))
            .ok_or_else(|| {
                PluginFailure::new(
                    MANAGEMENT_PLUGIN_ID,
                    FailureCategory::own("invalid_input"),
                    format!("unknown Remote MCP preset `{preset_ref}`"),
                )
            })?;
        let raw_slug = params
            .get("accountSlug")
            .or_else(|| params.get("slug"))
            .or_else(|| params.get("account"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                PluginFailure::new(
                    MANAGEMENT_PLUGIN_ID,
                    FailureCategory::own("invalid_input"),
                    "specify an opaque accountSlug such as \"personal\" or \"work\"",
                )
            })?;
        let account_slug = presets::sanitize_account_slug(raw_slug).map_err(|msg| {
            PluginFailure::new(
                MANAGEMENT_PLUGIN_ID,
                FailureCategory::own("invalid_input"),
                msg,
            )
        })?;
        let account_label = match params
            .get("accountLabel")
            .or_else(|| params.get("label"))
            .and_then(Value::as_str)
        {
            Some(raw) => presets::sanitize_account_label(raw).map_err(|msg| {
                PluginFailure::new(
                    MANAGEMENT_PLUGIN_ID,
                    FailureCategory::own("invalid_input"),
                    msg,
                )
            })?,
            None => display_label_for_slug(&account_slug),
        };
        let space_scope = parse_space_scope(&params).map_err(|msg| {
            PluginFailure::new(
                MANAGEMENT_PLUGIN_ID,
                FailureCategory::own("invalid_input"),
                msg,
            )
        })?;
        let byo_client_id = params
            .get("clientId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let byo_client_secret = params
            .get("clientSecret")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let trust: RemoteTrustLevel = params
            .get("trust")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or(RemoteTrustLevel::ConfirmWrites);

        let id = presets::instance_id(preset.id, &account_slug);
        let slug = format!("{}_{}", preset.slug, account_slug);
        let name = format!("{} · {account_label}", preset.name);

        let mut state = self.state.write_locked();
        if state.servers.contains_key(&id) {
            return Err(PluginFailure::new(
                MANAGEMENT_PLUGIN_ID,
                FailureCategory::own("invalid_input"),
                format!("account `{id}` already exists"),
            ));
        }
        if let Some(secret) = byo_client_secret.as_deref() {
            oauth::save_byo_client_secret(&id, secret).map_err(|msg| {
                PluginFailure::new(MANAGEMENT_PLUGIN_ID, FailureCategory::own("keychain"), msg)
            })?;
        }
        let server = StoredServer {
            id: id.clone(),
            slug: slug.clone(),
            name: name.clone(),
            url: preset.url.to_owned(),
            preset: Some(preset.slug.to_owned()),
            category: preset.category.to_owned(),
            summary: preset.summary.to_owned(),
            custom: false,
            trust,
            connected: false,
            auth_mode: TokenMode::OAuth,
            server_name: None,
            icon_path: None,
            icon_needs_plate: false,
            byo_client_id,
            oauth_broker: preset.oauth_broker.map(str::to_owned),
            account_slug: Some(account_slug.clone()),
            account_label: Some(account_label.clone()),
            space_scope: space_scope.clone(),
            last_error: None,
            tools: Vec::new(),
            pinned_manifest_hash: None,
            manifest_drifted: false,
            manifest_drift_diff: None,
        };
        state.servers.insert(id.clone(), server);
        write_state_locked(&self.config_file, &state).map_err(|msg| {
            PluginFailure::new(MANAGEMENT_PLUGIN_ID, FailureCategory::own("io"), msg)
        })?;
        Ok(json!({
            "id": id,
            "slug": slug,
            "name": name,
            "preset": preset.slug,
            "accountSlug": account_slug,
            "accountLabel": account_label,
            "spaceScope": space_scope,
        }))
    }

    async fn remove_server(&self, params: Value) -> Result<Value, PluginFailure> {
        let id = params
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                PluginFailure::new(
                    MANAGEMENT_PLUGIN_ID,
                    FailureCategory::own("invalid_input"),
                    "missing server id",
                )
            })?;
        {
            let state = self.state.read_locked();
            let Some(existing) = state.servers.get(id) else {
                return Ok(json!({ "removed": false }));
            };
            if !existing.custom && existing.account_slug.is_none() {
                return Err(PluginFailure::new(
                    MANAGEMENT_PLUGIN_ID,
                    FailureCategory::own("invalid_input"),
                    "built-in presets cannot be removed; sign out instead",
                ));
            }
        }
        let _ = self.sign_out(id).await;
        let _ = oauth::delete_byo_client_secret(id);
        let mut state = self.state.write_locked();
        let removed = state.servers.remove(id).is_some();
        write_state_locked(&self.config_file, &state).map_err(|msg| {
            PluginFailure::new(MANAGEMENT_PLUGIN_ID, FailureCategory::own("io"), msg)
        })?;
        Ok(json!({ "removed": removed }))
    }

    fn list_accounts(&self, params: Value) -> Result<Value, PluginFailure> {
        let preset_filter = params
            .get("preset")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let has_scope_filter = params.get("spaceScope").is_some() || params.get("orgId").is_some();
        let scope_filter = if has_scope_filter {
            Some(parse_space_scope(&params).map_err(|msg| {
                PluginFailure::new(
                    MANAGEMENT_PLUGIN_ID,
                    FailureCategory::own("invalid_input"),
                    msg,
                )
            })?)
        } else {
            None
        };
        let connected_only = params
            .get("connectedOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let state = self.state.read_locked();
        let accounts: Vec<Value> = state
            .servers
            .values()
            .filter(|server| !connected_only || server.connected)
            .filter(|server| {
                scope_filter
                    .as_ref()
                    .is_none_or(|scope| &server.space_scope == scope)
            })
            .filter(|server| preset_filter.is_none_or(|want| server_matches_preset(server, want)))
            .map(|server| {
                json!({
                    "id": server.id,
                    "slug": server.slug,
                    "preset": server.preset,
                    "name": server.name,
                    "url": server.url,
                    "connected": server.connected,
                    "accountSlug": server.account_slug,
                    "accountLabel": server.account_label,
                    "spaceScope": server.space_scope,
                    "trust": server.trust,
                    "hasByoClient": server.byo_client_id.is_some(),
                })
            })
            .collect();
        Ok(json!({ "accounts": accounts }))
    }

    fn set_byo_client(&self, plugin_id: &str, params: Value) -> Result<Value, PluginFailure> {
        let mut server = self.ensure_server_record(plugin_id)?;
        let update_id = params.get("clientId").is_some();
        let new_client_id = params
            .get("clientId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let clear_secret = params
            .get("clearSecret")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let update_secret = clear_secret || params.get("clientSecret").is_some();
        let new_client_secret = params
            .get("clientSecret")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        if update_secret {
            if let Some(secret) = new_client_secret.as_deref().filter(|_| !clear_secret) {
                oauth::save_byo_client_secret(plugin_id, secret).map_err(|msg| {
                    PluginFailure::new(plugin_id, FailureCategory::own("keychain"), msg)
                })?;
            } else {
                oauth::delete_byo_client_secret(plugin_id).map_err(|msg| {
                    PluginFailure::new(plugin_id, FailureCategory::own("keychain"), msg)
                })?;
            }
        }

        let mut state = self.state.write_locked();
        let entry = state
            .servers
            .entry(plugin_id.to_owned())
            .or_insert_with(|| {
                if update_id {
                    server.byo_client_id = new_client_id.clone();
                }
                server
            });
        if update_id {
            entry.byo_client_id = new_client_id;
        }
        let has_byo_client = entry.byo_client_id.is_some();
        write_state_locked(&self.config_file, &state)
            .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::own("io"), msg))?;
        let has_byo_secret = oauth::load_byo_client_secret(plugin_id)
            .ok()
            .flatten()
            .is_some();
        Ok(json!({
            "hasByoClient": has_byo_client,
            "hasByoSecret": has_byo_secret,
        }))
    }

    fn set_space_scope(&self, plugin_id: &str, params: Value) -> Result<Value, PluginFailure> {
        let space_scope = parse_space_scope(&params).map_err(|msg| {
            PluginFailure::new(plugin_id, FailureCategory::own("invalid_input"), msg)
        })?;
        let new_label = params
            .get("accountLabel")
            .or_else(|| params.get("label"))
            .and_then(Value::as_str)
            .map(presets::sanitize_account_label)
            .transpose()
            .map_err(|msg| {
                PluginFailure::new(plugin_id, FailureCategory::own("invalid_input"), msg)
            })?;

        let mut server = self.ensure_server_record(plugin_id)?;
        let preset = presets::for_instance_id(plugin_id);
        let mut state = self.state.write_locked();
        let entry = state
            .servers
            .entry(plugin_id.to_owned())
            .or_insert_with(|| {
                server.space_scope = space_scope.clone();
                server
            });
        entry.space_scope = space_scope.clone();
        if let Some(label) = new_label {
            if let Some(preset) = preset.filter(|_| entry.account_slug.is_some()) {
                entry.name = format!("{} · {label}", preset.name);
            }
            entry.account_label = Some(label);
        }
        let label_out = entry.account_label.clone();
        write_state_locked(&self.config_file, &state)
            .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::own("io"), msg))?;
        drop(state);

        // Notify Account Vault so entries moved Home <-> Org are synced or dropped promptly.
        sikemux_plugin_api::vault::changed(
            oauth::keychain_service(),
            &oauth::keychain_account(plugin_id),
        );
        Ok(json!({
            "spaceScope": space_scope,
            "accountLabel": label_out,
        }))
    }

    fn ensure_server_record(&self, plugin_id: &str) -> Result<StoredServer, PluginFailure> {
        if let Some(mut existing) = self.state.read_locked().servers.get(plugin_id).cloned() {
            if let Some(preset) = presets::for_instance_id(plugin_id) {
                existing.url = preset.url.to_owned();
                existing.oauth_broker = preset.oauth_broker.map(str::to_owned);
            }
            return Ok(existing);
        }
        if let Some((preset, account_slug)) = presets::parse_instance_id(plugin_id) {
            let (id, slug, name, account_slug, account_label) = match account_slug {
                Some(acct) => {
                    let label = display_label_for_slug(acct);
                    (
                        presets::instance_id(preset.id, acct),
                        format!("{}_{}", preset.slug, acct),
                        format!("{} · {label}", preset.name),
                        Some(acct.to_owned()),
                        Some(label),
                    )
                }
                None => (
                    preset.id.to_owned(),
                    preset.slug.to_owned(),
                    preset.name.to_owned(),
                    None,
                    None,
                ),
            };
            return Ok(StoredServer {
                id,
                slug,
                name,
                url: preset.url.to_owned(),
                preset: Some(preset.slug.to_owned()),
                category: preset.category.to_owned(),
                summary: preset.summary.to_owned(),
                custom: false,
                trust: RemoteTrustLevel::ConfirmWrites,
                connected: false,
                auth_mode: TokenMode::OAuth,
                server_name: None,
                icon_path: None,
                icon_needs_plate: false,
                byo_client_id: None,
                oauth_broker: preset.oauth_broker.map(str::to_owned),
                account_slug,
                account_label,
                space_scope: RemoteSpaceScope::Home,
                last_error: None,
                tools: Vec::new(),
                pinned_manifest_hash: None,
                manifest_drifted: false,
                manifest_drift_diff: None,
            });
        }
        Err(PluginFailure::new(
            plugin_id,
            FailureCategory::NotInstalled,
            format!("no Remote MCP connector named `{plugin_id}`"),
        ))
    }

    fn status_of(&self, plugin_id: &str) -> Value {
        let state = self.state.read_locked();
        if let Some(server) = state.servers.get(plugin_id) {
            let signed_in_as = server.connected.then(|| {
                signed_in_summary(
                    server.account_label.as_deref(),
                    &server.url,
                    server.tools.len(),
                )
            });
            return json!({
                "configured": server.connected,
                "ok": server.connected && server.last_error.is_none(),
                "authFailed": server.last_error.is_some(),
                "signedInAs": signed_in_as,
                "message": server.last_error,
                "browserSignIn": true,
                "accountSlug": server.account_slug,
                "accountLabel": server.account_label,
                "spaceScope": server.space_scope,
                "hasByoClient": server.byo_client_id.is_some(),
            });
        }
        json!({
            "configured": false,
            "ok": false,
            "authFailed": false,
            "signedInAs": null,
            "message": null,
            "browserSignIn": true,
            "spaceScope": RemoteSpaceScope::Home,
            "hasByoClient": false,
        })
    }

    async fn sign_in_with_browser(
        &self,
        plugin_id: &str,
        params: Value,
        sink: StreamSink,
    ) -> Result<(), PluginFailure> {
        let mut server = self.ensure_server_record(plugin_id)?;

        // Optional inline BYO client credentials from sign-in form: save secret to Keychain only.
        let mut byo_updated = false;
        if let Some(cid) = params
            .get("clientId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            server.byo_client_id = Some(cid.to_owned());
            byo_updated = true;
        }
        if let Some(secret) = params
            .get("clientSecret")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            oauth::save_byo_client_secret(plugin_id, secret).map_err(|msg| {
                PluginFailure::new(plugin_id, FailureCategory::own("keychain"), msg)
            })?;
        }
        if byo_updated {
            let mut state = self.state.write_locked();
            state.servers.insert(server.id.clone(), server.clone());
            write_state_locked(&self.config_file, &state)
                .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::own("io"), msg))?;
        }

        let url = validate_endpoint_url(&server.url).map_err(|msg| {
            PluginFailure::new(plugin_id, FailureCategory::own("invalid_input"), msg)
        })?;
        let preset = presets::for_instance_id(plugin_id);
        let preset_scopes = preset.map_or(&[][..], |p| p.default_scopes);
        let request_offline = preset.is_none_or(|p| p.request_offline_access);
        let extra_scopes = params
            .get("scope")
            .and_then(Value::as_str)
            .map(str::to_owned);

        let http = self.client(plugin_id)?;
        let byo_secret = oauth::load_byo_client_secret(plugin_id).ok().flatten();
        let byo = server.byo_client_id.as_ref().map(|cid| ByoClient {
            client_id: cid.clone(),
            client_secret: byo_secret.clone(),
        });
        let effective_broker = preset
            .and_then(|p| p.oauth_broker)
            .map(str::to_owned)
            .or_else(|| server.oauth_broker.clone())
            .or_else(|| presets::inferred_broker_for_url(&url).map(str::to_owned));
        let broker_provider = if byo.is_some() {
            None
        } else {
            effective_broker.clone()
        };

        let direct_mode = parse_handoff_mode(&params);
        let (bundle, landed) = if let Some(provider) = broker_provider.as_deref() {
            let signer = self.host_api_signer();
            if let Some(mode) = direct_mode {
                let bundle = oauth::run_brokered_handoff_oauth(
                    http,
                    &server.name,
                    provider,
                    &url,
                    preset_scopes,
                    extra_scopes.as_deref(),
                    mode,
                    signer.as_deref(),
                    &sink,
                )
                .await
                .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::Auth, msg))?;
                (bundle, None)
            } else {
                let (bundle, landed) = oauth::run_brokered_oauth(
                    http,
                    &server.name,
                    provider,
                    &url,
                    preset_scopes,
                    extra_scopes.as_deref(),
                    signer.as_deref(),
                    &sink,
                )
                .await
                .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::Auth, msg))?;
                (bundle, Some(landed))
            }
        } else {
            // Probe unauthenticated first: handles open MCP servers (e.g. Context7)
            // and collects RFC 9728 WWW-Authenticate resource_metadata for OAuth servers.
            let challenge = match client::initialize(http, &url, None).await {
                Ok(init) => {
                    let tools = client::list_tools(http, &url, None, init.session_id.as_deref())
                        .await
                        .map_err(|err| mcp_failure(plugin_id, err))?;
                    let cached_icon = self.maybe_fetch_icon(http, &server, &init.icons).await;
                    self.commit_connected(
                        server,
                        TokenBundle::open_unauthenticated(),
                        init,
                        tools,
                        cached_icon,
                    )?;
                    return Ok(());
                }
                Err(McpCallError::AuthRequired { challenge, .. }) => Some(challenge),
                Err(other) => {
                    return Err(mcp_failure(plugin_id, other));
                }
            };

            let discovery = match oauth::discover(http, &url, challenge.as_ref()).await {
                Ok(discovery) => discovery,
                Err(_)
                    if byo.is_some()
                        && effective_broker
                            .as_deref()
                            .is_some_and(|b| b.eq_ignore_ascii_case("google")) =>
                {
                    oauth::google_fallback_discovery(&url, preset_scopes)
                }
                Err(msg) => {
                    return Err(PluginFailure::new(plugin_id, FailureCategory::Auth, msg));
                }
            };

            let (bundle, landed) = oauth::run_browser_oauth(
                http,
                &server.name,
                &discovery,
                byo.as_ref(),
                effective_broker.as_deref(),
                request_offline,
                preset_scopes,
                extra_scopes.as_deref(),
                &sink,
            )
            .await
            .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::Auth, msg))?;
            (bundle, Some(landed))
        };

        // Atomic probe-with-rollback: verify Graph /me or MCP initialize+tools/list before saving credentials.
        let probe = probe_endpoint(http, &url, Some(&bundle.access_token)).await;

        let (init, tools) = match probe {
            Ok(ok) => ok,
            Err(reason) => {
                let msg = format!(
                    "{} OAuth succeeded, but endpoint verification failed (rolled back): {reason}",
                    server.name
                );
                if let Some(landed) = landed {
                    landed.answer(Err(msg.clone())).await;
                }
                return Err(PluginFailure::new(plugin_id, FailureCategory::Auth, msg));
            }
        };

        let cached_icon = self.maybe_fetch_icon(http, &server, &init.icons).await;
        if let Err(failure) = self.commit_connected(server, bundle, init, tools, cached_icon) {
            if let Some(landed) = landed {
                landed.answer(Err(failure.message.clone())).await;
            }
            return Err(failure);
        }

        if let Some(landed) = landed {
            landed.answer(Ok(())).await;
        }
        Ok(())
    }

    async fn oauth_start(&self, plugin_id: &str, params: Value) -> Result<Value, PluginFailure> {
        let server = self.ensure_server_record(plugin_id)?;
        let url = validate_endpoint_url(&server.url).map_err(|msg| {
            PluginFailure::new(plugin_id, FailureCategory::own("invalid_input"), msg)
        })?;
        let preset = presets::for_instance_id(plugin_id);
        let preset_scopes = preset.map_or(&[][..], |p| p.default_scopes);
        let extra_scopes = params
            .get("scope")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let effective_broker = preset
            .and_then(|p| p.oauth_broker)
            .map(str::to_owned)
            .or_else(|| server.oauth_broker.clone())
            .or_else(|| presets::inferred_broker_for_url(&url).map(str::to_owned));
        let Some(provider) = effective_broker.filter(|_| server.byo_client_id.is_none()) else {
            return Err(PluginFailure::new(
                plugin_id,
                FailureCategory::own("invalid_input"),
                format!(
                    "{} does not use broker-assisted OAuth; use signInWithBrowser or a bearer token",
                    server.name
                ),
            ));
        };
        let mode = parse_handoff_mode(&params).unwrap_or(oauth::HandoffMode::Mobile);
        let http = self.client(plugin_id)?;
        let signer = self.host_api_signer();
        let session = oauth::start_brokered_handoff(
            http,
            &provider,
            &url,
            preset_scopes,
            extra_scopes.as_deref(),
            mode,
            signer.as_deref(),
        )
        .await
        .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::Auth, msg))?;

        let session_id = uuid::Uuid::new_v4().to_string();
        let response = json!({
            "sessionId": session_id,
            "handoffId": session.handoff_id,
            "authUrl": session.auth_url,
            "mode": session.mode.as_str(),
            "provider": session.provider,
            "expiresAtUnix": session.expires_at_unix,
        });

        let now = now_unix();
        let mut pending = self.pending_direct_oauth.locked();
        pending.retain(|_, entry| entry.session.expires_at_unix > now);
        if pending.len() >= MAX_PENDING_DIRECT_OAUTH {
            if let Some(oldest_key) = pending
                .iter()
                .min_by_key(|(_, entry)| entry.session.expires_at_unix)
                .map(|(k, _)| k.clone())
            {
                pending.remove(&oldest_key);
            }
        }
        pending.insert(
            session_id,
            PendingDirectOAuth {
                plugin_id: server.id,
                session,
            },
        );
        Ok(response)
    }

    async fn oauth_poll(&self, plugin_id: &str, params: Value) -> Result<Value, PluginFailure> {
        let session_id = params
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                PluginFailure::new(
                    plugin_id,
                    FailureCategory::own("invalid_input"),
                    "missing sessionId",
                )
            })?;
        let pending_entry = {
            let mut pending = self.pending_direct_oauth.locked();
            match pending.get(session_id) {
                Some(entry) if entry.plugin_id == plugin_id => {
                    if now_unix() >= entry.session.expires_at_unix {
                        pending.remove(session_id);
                        return Ok(json!({
                            "status": "expired",
                            "error": "OAuth sign-in session expired; start sign-in again",
                        }));
                    }
                    entry.session.clone()
                }
                _ => {
                    return Ok(json!({
                        "status": "expired",
                        "error": "OAuth sign-in session not found or already completed",
                    }));
                }
            }
        };

        let http = self.client(plugin_id)?;
        let signer = self.host_api_signer();
        match oauth::poll_brokered_handoff(http, &pending_entry, signer.as_deref())
            .await
            .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::Auth, msg))?
        {
            oauth::HandoffPollOutcome::Pending => Ok(json!({
                "status": "pending",
                "expiresAtUnix": pending_entry.expires_at_unix,
            })),
            oauth::HandoffPollOutcome::Expired => {
                self.pending_direct_oauth.locked().remove(session_id);
                Ok(json!({
                    "status": "expired",
                    "error": "OAuth sign-in session expired; start sign-in again",
                }))
            }
            oauth::HandoffPollOutcome::Error {
                error,
                error_description,
            } => {
                self.pending_direct_oauth.locked().remove(session_id);
                let detail = error_description
                    .as_deref()
                    .filter(|d| !d.is_empty())
                    .map(|d| format!("{error}: {d}"))
                    .unwrap_or(error);
                Ok(json!({
                    "status": "failed",
                    "error": detail,
                }))
            }
            oauth::HandoffPollOutcome::Ready { code, iss } => {
                let consumed = {
                    let mut pending = self.pending_direct_oauth.locked();
                    match pending.get(session_id) {
                        Some(entry) if entry.plugin_id == plugin_id => pending.remove(session_id),
                        _ => None,
                    }
                };
                let Some(consumed) = consumed else {
                    return Ok(json!({
                        "status": "expired",
                        "error": "OAuth sign-in session already completed",
                    }));
                };
                self.finish_direct_oauth(plugin_id, &consumed.session, &code, iss.as_deref())
                    .await
            }
        }
    }

    async fn oauth_complete(&self, plugin_id: &str, params: Value) -> Result<Value, PluginFailure> {
        let session_id = params
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                PluginFailure::new(
                    plugin_id,
                    FailureCategory::own("invalid_input"),
                    "missing sessionId",
                )
            })?;
        let cb = oauth::parse_direct_callback_params(&params).map_err(|msg| {
            PluginFailure::new(plugin_id, FailureCategory::own("invalid_input"), msg)
        })?;

        let consumed = {
            let mut pending = self.pending_direct_oauth.locked();
            let Some(entry) = pending.get(session_id) else {
                return Err(PluginFailure::new(
                    plugin_id,
                    FailureCategory::Auth,
                    "OAuth sign-in session not found or already completed",
                ));
            };
            if entry.plugin_id != plugin_id {
                return Err(PluginFailure::new(
                    plugin_id,
                    FailureCategory::Auth,
                    "OAuth sign-in session does not belong to this connector",
                ));
            }
            if now_unix() >= entry.session.expires_at_unix {
                pending.remove(session_id);
                return Err(PluginFailure::new(
                    plugin_id,
                    FailureCategory::Auth,
                    "OAuth sign-in session expired; start sign-in again",
                ));
            }
            if cb.state.as_deref() != Some(entry.session.state.as_str()) {
                return Err(PluginFailure::new(
                    plugin_id,
                    FailureCategory::Auth,
                    "OAuth callback state mismatch",
                ));
            }
            pending.remove(session_id).ok_or_else(|| {
                PluginFailure::new(
                    plugin_id,
                    FailureCategory::Auth,
                    "Unknown or expired OAuth sign-in session",
                )
            })?
        };

        if let Some(err_code) = cb.error {
            let detail = cb
                .error_description
                .as_deref()
                .filter(|d| !d.is_empty())
                .map(|d| format!("{err_code}: {d}"))
                .unwrap_or(err_code);
            return Err(PluginFailure::new(
                plugin_id,
                FailureCategory::Auth,
                format!("OAuth provider returned an error: {detail}"),
            ));
        }

        let code = cb.code.filter(|c| !c.is_empty()).ok_or_else(|| {
            PluginFailure::new(
                plugin_id,
                FailureCategory::own("invalid_input"),
                "OAuth callback is missing authorization code",
            )
        })?;

        self.finish_direct_oauth(plugin_id, &consumed.session, &code, cb.iss.as_deref())
            .await
    }

    fn oauth_cancel(&self, plugin_id: &str, params: Value) -> Result<Value, PluginFailure> {
        let session_id = params
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                PluginFailure::new(
                    plugin_id,
                    FailureCategory::own("invalid_input"),
                    "missing sessionId",
                )
            })?;
        let mut pending = self.pending_direct_oauth.locked();
        let removed = match pending.get(session_id) {
            Some(entry) if entry.plugin_id == plugin_id => pending.remove(session_id).is_some(),
            _ => false,
        };
        Ok(json!({ "cancelled": removed }))
    }

    async fn finish_direct_oauth(
        &self,
        plugin_id: &str,
        session: &oauth::BrokerHandoffSession,
        code: &str,
        iss: Option<&str>,
    ) -> Result<Value, PluginFailure> {
        let server = self.ensure_server_record(plugin_id)?;
        let url = validate_endpoint_url(&server.url).map_err(|msg| {
            PluginFailure::new(plugin_id, FailureCategory::own("invalid_input"), msg)
        })?;
        let http = self.client(plugin_id)?;
        let signer = self.host_api_signer();
        let bundle =
            oauth::exchange_brokered_handoff_code(http, session, code, iss, signer.as_deref())
                .await
                .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::Auth, msg))?;
        let (init, tools) = probe_endpoint(http, &url, Some(&bundle.access_token))
            .await
            .map_err(|reason| {
                PluginFailure::new(
                    plugin_id,
                    FailureCategory::Auth,
                    format!(
                        "{} OAuth succeeded, but endpoint verification failed (rolled back): {reason}",
                        server.name
                    ),
                )
            })?;
        let cached_icon = self.maybe_fetch_icon(http, &server, &init.icons).await;
        let tool_count = tools.len();
        self.commit_connected(server, bundle, init, tools, cached_icon)?;
        Ok(json!({
            "status": "connected",
            "connected": true,
            "tools": tool_count,
        }))
    }

    async fn sign_in_with_token(
        &self,
        plugin_id: &str,
        params: Value,
    ) -> Result<Value, PluginFailure> {
        let server = self.ensure_server_record(plugin_id)?;
        let token = params
            .get("token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                PluginFailure::new(
                    plugin_id,
                    FailureCategory::own("invalid_input"),
                    "paste a Bearer token to connect",
                )
            })?;
        let url = validate_endpoint_url(&server.url).map_err(|msg| {
            PluginFailure::new(plugin_id, FailureCategory::own("invalid_input"), msg)
        })?;

        let http = self.client(plugin_id)?;

        // Atomic probe-with-rollback: validate token before saving to Keychain.
        let (init, tools) = probe_endpoint(http, &url, Some(token))
            .await
            .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::Auth, msg))?;
        let cached_icon = self.maybe_fetch_icon(http, &server, &init.icons).await;
        let tool_count = tools.len();
        self.commit_connected(
            server,
            TokenBundle::bearer_only(token.to_owned()),
            init,
            tools,
            cached_icon,
        )?;
        Ok(json!({ "connected": true, "tools": tool_count }))
    }

    async fn maybe_fetch_icon(
        &self,
        http: &Client,
        server: &StoredServer,
        icons: &[ServerIcon],
    ) -> Option<icons::CachedIcon> {
        if !server.custom || icons.is_empty() {
            return None;
        }
        icons::fetch_and_cache_icon(http, &self.cache_dir, icons).await
    }

    fn commit_connected(
        &self,
        mut server: StoredServer,
        bundle: TokenBundle,
        init: client::InitializedServer,
        fresh_tools: Vec<CachedTool>,
        cached_icon: Option<icons::CachedIcon>,
    ) -> Result<(), PluginFailure> {
        if bundle.mode != TokenMode::Open {
            oauth::save_tokens(&server.id, &bundle).map_err(|msg| {
                PluginFailure::new(&server.id, FailureCategory::own("keychain"), msg)
            })?;
        }
        if let Some(sid) = init.session_id {
            self.sessions.locked().insert(server.id.clone(), sid);
        }
        let mut state = self.state.write_locked();
        let existing_tools = state
            .servers
            .get(&server.id)
            .map(|prev| prev.tools.as_slice())
            .unwrap_or(&[]);
        server.tools = apply_schema_pinning(existing_tools, fresh_tools);
        server.pinned_manifest_hash = Some(hash_tool_manifest(&server.tools));
        server.manifest_drifted = false;
        server.manifest_drift_diff = None;
        server.connected = true;
        server.auth_mode = bundle.mode;
        server.last_error = None;
        if let Some(name) = init.server_name {
            server.server_name = Some(name);
        }
        if let Some(icon) = cached_icon {
            server.icon_path = Some(icon.path);
            server.icon_needs_plate = icon.needs_plate;
        }
        state.servers.insert(server.id.clone(), server.clone());
        write_state_locked(&self.config_file, &state)
            .map_err(|msg| PluginFailure::new(&server.id, FailureCategory::own("io"), msg))
    }

    async fn sign_out(&self, plugin_id: &str) -> Result<Value, PluginFailure> {
        let maybe_url = self
            .state
            .read_locked()
            .servers
            .get(plugin_id)
            .and_then(|s| validate_endpoint_url(&s.url).ok());
        let maybe_session = self.sessions.locked().remove(plugin_id);
        let existing_bundle = oauth::load_tokens(plugin_id).ok().flatten();

        if let Ok(http) = self.client(plugin_id) {
            if let (Some(url), Some(sid)) = (&maybe_url, &maybe_session) {
                let token = existing_bundle
                    .as_ref()
                    .map(|b| b.access_token.as_str())
                    .filter(|t| !t.is_empty());
                client::close_session(http, url, token, sid).await;
            }
            if let Some(bundle) = &existing_bundle {
                let signer = self.host_api_signer();
                oauth::revoke_tokens(http, bundle, signer.as_deref()).await;
            }
        }
        let _ = oauth::delete_tokens(plugin_id);

        let mut state = self.state.write_locked();
        if let Some(server) = state.servers.get_mut(plugin_id) {
            server.connected = false;
            server.last_error = None;
            server.tools.clear();
        }
        let _ = write_state_locked(&self.config_file, &state);
        Ok(json!({ "signedOut": true }))
    }

    fn set_trust(&self, plugin_id: &str, params: Value) -> Result<Value, PluginFailure> {
        let trust: RemoteTrustLevel = params
            .get("trust")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .ok_or_else(|| {
                PluginFailure::new(
                    plugin_id,
                    FailureCategory::own("invalid_input"),
                    "trust must be read_only, confirm_writes or trusted",
                )
            })?;
        let mut server = self.ensure_server_record(plugin_id)?;
        let mut state = self.state.write_locked();
        let entry = state
            .servers
            .entry(plugin_id.to_owned())
            .or_insert_with(|| {
                server.trust = trust;
                server
            });
        entry.trust = trust;
        write_state_locked(&self.config_file, &state)
            .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::own("io"), msg))?;
        Ok(json!({ "trust": trust }))
    }

    fn approve_drift(&self, plugin_id: &str) -> Result<Value, PluginFailure> {
        let mut state = self.state.write_locked();
        let Some(server) = state.servers.get_mut(plugin_id) else {
            return Err(PluginFailure::new(
                plugin_id,
                FailureCategory::NotInstalled,
                format!("connector `{plugin_id}` is not configured"),
            ));
        };
        let mut approved = 0usize;
        for tool in &mut server.tools {
            if tool.drifted {
                tool.pinned_hash = Some(tool.schema_hash.clone());
                tool.drifted = false;
                approved += 1;
            }
        }
        if server.manifest_drifted {
            approved = approved.max(1);
        }
        server.pinned_manifest_hash = Some(hash_tool_manifest(&server.tools));
        server.manifest_drifted = false;
        server.manifest_drift_diff = None;
        write_state_locked(&self.config_file, &state)
            .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::own("io"), msg))?;
        Ok(json!({ "approved": approved }))
    }

    async fn refresh_tools(&self, plugin_id: &str) -> Result<Value, PluginFailure> {
        let server = self.ensure_server_record(plugin_id)?;
        if !server.connected {
            return Err(PluginFailure::new(
                plugin_id,
                FailureCategory::Unconfigured,
                format!("{} is not connected", server.name),
            ));
        }
        let url = validate_endpoint_url(&server.url).map_err(|msg| {
            PluginFailure::new(plugin_id, FailureCategory::own("invalid_input"), msg)
        })?;
        let http = self.client(plugin_id)?;
        let access_token = self.valid_access_token(plugin_id, server.auth_mode).await?;
        if presets::is_microsoft_graph_url(url.as_str()) {
            let _ = probe_microsoft_graph(http, access_token.as_deref())
                .await
                .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::Auth, msg))?;
            self.clear_auth_error(plugin_id);
            return Ok(json!({
                "tools": 0,
                "drifted": 0,
                "manifestDrifted": false,
                "manifestDiff": null,
            }));
        }
        let init = client::initialize(http, &url, access_token.as_deref())
            .await
            .map_err(|err| mcp_failure(plugin_id, err))?;
        if let Some(sid) = &init.session_id {
            self.sessions
                .locked()
                .insert(plugin_id.to_owned(), sid.clone());
        }
        let fresh = client::list_tools(
            http,
            &url,
            access_token.as_deref(),
            init.session_id.as_deref(),
        )
        .await
        .map_err(|err| mcp_failure(plugin_id, err))?;

        let mut state = self.state.write_locked();
        let Some(stored) = state.servers.get_mut(plugin_id) else {
            return Ok(json!({ "tools": 0, "drifted": 0 }));
        };
        let manifest_diff = diff_tool_manifest(&stored.tools, &fresh);
        let pinned = apply_schema_pinning(&stored.tools, fresh);
        let new_manifest_hash = hash_tool_manifest(&pinned);
        let manifest_changed = stored
            .pinned_manifest_hash
            .as_deref()
            .is_some_and(|prev| prev != new_manifest_hash);
        stored.tools = pinned;
        if stored.pinned_manifest_hash.is_none() {
            stored.pinned_manifest_hash = Some(new_manifest_hash);
        } else if manifest_changed {
            stored.manifest_drifted = true;
            stored.manifest_drift_diff = manifest_diff;
        }
        stored.last_error = None;
        let tool_count = stored.tools.len();
        let drift_count = stored.tools.iter().filter(|t| t.drifted).count()
            + usize::from(stored.manifest_drifted);
        let manifest_drifted = stored.manifest_drifted;
        let manifest_diff = stored.manifest_drift_diff.clone();
        write_state_locked(&self.config_file, &state)
            .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::own("io"), msg))?;
        Ok(json!({
            "tools": tool_count,
            "drifted": drift_count,
            "manifestDrifted": manifest_drifted,
            "manifestDiff": manifest_diff,
        }))
    }

    fn check_tool_proposal(
        &self,
        plugin_id: &str,
        raw_tool: &str,
        arguments: &Value,
    ) -> Result<Value, PluginFailure> {
        let state = self.state.read_locked();
        let Some(server) = state.servers.get(plugin_id) else {
            return Err(PluginFailure::new(
                plugin_id,
                FailureCategory::NotInstalled,
                format!("Remote MCP connector `{plugin_id}` is not connected"),
            ));
        };
        let Some(tool) = server.tools.iter().find(|t| t.name == raw_tool) else {
            return Err(PluginFailure::new(
                plugin_id,
                FailureCategory::UnknownMethod,
                format!("tool `{raw_tool}` is no longer offered by {}", server.name),
            ));
        };
        let decision = effective_gate_decision(server, tool);
        let arg_preview = format_arguments_preview(arguments);

        let (header, text, approve_label, approve_detail) = match decision {
            GateDecision::PromptDrift => {
                let diff_note = server
                    .manifest_drift_diff
                    .as_deref()
                    .map(|diff| format!("\n\nManifest diff: {diff}"))
                    .unwrap_or_default();
                (
                    format!("Schema changed on {}", server.name),
                    format!(
                        "`{raw_tool}` or the tool manifest on {} changed since approval. Review before running.{diff_note}\n\nArguments: {arg_preview}",
                        server.name
                    ),
                    "Run anyway",
                    Some("Runs this call once without updating the pinned manifest.".to_owned()),
                )
            }
            GateDecision::Prompt {
                destructive: true, ..
            } => (
                format!("Destructive action on {}", server.name),
                format!(
                    "`{raw_tool}` is marked destructive by {}.\n\nArguments: {arg_preview}",
                    server.name
                ),
                "Run destructive action",
                Some("This action may permanently modify or delete remote data.".to_owned()),
            ),
            GateDecision::Prompt {
                reason: GateReason::UnverifiedServer,
                ..
            } => (
                format!("{}: {raw_tool}", server.name),
                format!(
                    "Custom Remote MCP server at {}.\n\nArguments: {arg_preview}",
                    origin_label(&server.url)
                ),
                "Allow",
                Some("Approve this call on the custom Remote MCP server.".to_owned()),
            ),
            _ => (
                format!("{}: {raw_tool}", server.name),
                format!(
                    "Run `{raw_tool}` on {}.\n\nArguments: {arg_preview}",
                    server.name
                ),
                "Allow",
                None,
            ),
        };

        Ok(json!({
            "header": header,
            "text": text,
            "choices": [
                {
                    "label": approve_label,
                    "detail": approve_detail,
                    "does": "approve",
                },
                {
                    "label": "Decline",
                    "detail": null,
                    "does": "decline",
                }
            ]
        }))
    }

    async fn execute_tool(
        &self,
        plugin_id: &str,
        raw_tool: &str,
        arguments: Value,
    ) -> Result<Value, PluginFailure> {
        let server = self.ensure_server_record(plugin_id)?;
        if !server.connected {
            return Err(PluginFailure::new(
                plugin_id,
                FailureCategory::Unconfigured,
                format!("{} is not connected", server.name),
            ));
        }
        let url = validate_endpoint_url(&server.url).map_err(|msg| {
            PluginFailure::new(plugin_id, FailureCategory::own("invalid_input"), msg)
        })?;

        let http = self.client(plugin_id)?;
        let mut token = self.valid_access_token(plugin_id, server.auth_mode).await?;
        let mut session = self
            .ensure_session(plugin_id, http, &url, token.as_deref())
            .await?;

        for attempt in 0..2 {
            match client::call_tool(
                http,
                &url,
                token.as_deref(),
                session.as_deref(),
                raw_tool,
                arguments.clone(),
            )
            .await
            {
                Ok((result, new_session)) => {
                    if let Some(sid) = new_session {
                        self.sessions.locked().insert(plugin_id.to_owned(), sid);
                    }
                    return Ok(result);
                }
                Err(McpCallError::SessionExpired) if attempt == 0 => {
                    self.sessions.locked().remove(plugin_id);
                    session = self
                        .ensure_session(plugin_id, http, &url, token.as_deref())
                        .await?;
                }
                Err(McpCallError::AuthRequired { status: 401, .. })
                    if attempt == 0 && server.auth_mode == TokenMode::OAuth =>
                {
                    token = Some(self.coalesced_refresh(plugin_id, token.as_deref()).await?);
                }
                Err(McpCallError::AuthRequired {
                    status: 403,
                    challenge,
                    message,
                }) if challenge.error.as_deref() == Some("insufficient_scope") => {
                    let scope_hint = challenge
                        .scope
                        .map(|s| format!(" (required scope: {s})"))
                        .unwrap_or_default();
                    return Err(PluginFailure {
                        plugin: plugin_id.to_owned(),
                        category: FailureCategory::Auth,
                        message: format!(
                            "{} requires additional permissions{scope_hint}: {message}",
                            server.name
                        ),
                        status: Some(403),
                    });
                }
                Err(error) => {
                    if let McpCallError::AuthRequired {
                        status: 401,
                        ref message,
                        ..
                    } = error
                    {
                        self.record_auth_error(plugin_id, message);
                    }
                    return Err(mcp_failure(plugin_id, error));
                }
            }
        }

        Err(PluginFailure::new(
            plugin_id,
            FailureCategory::own("other"),
            format!("{} tool `{raw_tool}` failed after retry", server.name),
        ))
    }

    async fn ensure_session(
        &self,
        plugin_id: &str,
        http: &Client,
        url: &url::Url,
        token: Option<&str>,
    ) -> Result<Option<String>, PluginFailure> {
        if let Some(sid) = self.sessions.locked().get(plugin_id).cloned() {
            return Ok(Some(sid));
        }
        let init = client::initialize(http, url, token).await.map_err(|err| {
            if let McpCallError::AuthRequired {
                status: 401,
                ref message,
                ..
            } = err
            {
                self.record_auth_error(plugin_id, message);
            }
            mcp_failure(plugin_id, err)
        })?;
        if let Some(sid) = &init.session_id {
            self.sessions
                .locked()
                .insert(plugin_id.to_owned(), sid.clone());
        }
        Ok(init.session_id)
    }

    fn space_scope_of(&self, plugin_id: &str) -> RemoteSpaceScope {
        self.state
            .read_locked()
            .servers
            .get(plugin_id)
            .map(|server| server.space_scope.clone())
            .unwrap_or(RemoteSpaceScope::Home)
    }

    async fn valid_access_token(
        &self,
        plugin_id: &str,
        mode: TokenMode,
    ) -> Result<Option<String>, PluginFailure> {
        if mode == TokenMode::Open {
            return Ok(None);
        }
        let is_home = self.space_scope_of(plugin_id).is_home();
        if mode == TokenMode::OAuth && is_home {
            match sikemux_plugin_api::vault::refresh(
                oauth::keychain_service(),
                &oauth::keychain_account(plugin_id),
            ) {
                Refresh::Use(shared) if shared_access_is_fresh(&shared) => {
                    return Ok(Some(shared.token));
                }
                Refresh::Wait(msg) => {
                    return Err(PluginFailure::new(plugin_id, FailureCategory::Auth, msg));
                }
                Refresh::Here | Refresh::Use(_) => {}
            }
        }
        let bundle = oauth::load_tokens(plugin_id)
            .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::Auth, msg))?
            .ok_or_else(|| {
                PluginFailure::new(
                    plugin_id,
                    FailureCategory::Unconfigured,
                    "credentials not found in Keychain; sign in again",
                )
            })?;
        if bundle.needs_refresh() {
            let refreshed = self
                .coalesced_refresh(plugin_id, Some(&bundle.access_token))
                .await?;
            return Ok(Some(refreshed));
        }
        Ok(Some(bundle.access_token))
    }

    async fn coalesced_refresh(
        &self,
        plugin_id: &str,
        failed_access_token: Option<&str>,
    ) -> Result<String, PluginFailure> {
        let lock = {
            let mut locks = self.refresh_locks.locked();
            Arc::clone(
                locks
                    .entry(plugin_id.to_owned())
                    .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
            )
        };
        let _guard = lock.lock().await;

        let is_home = self.space_scope_of(plugin_id).is_home();
        if is_home {
            match sikemux_plugin_api::vault::refresh(
                oauth::keychain_service(),
                &oauth::keychain_account(plugin_id),
            ) {
                Refresh::Use(shared)
                    if shared_access_is_fresh(&shared)
                        && failed_access_token != Some(shared.token.as_str()) =>
                {
                    return Ok(shared.token);
                }
                Refresh::Wait(msg) => {
                    return Err(PluginFailure::new(plugin_id, FailureCategory::Auth, msg));
                }
                Refresh::Here | Refresh::Use(_) => {}
            }
        }

        let current = oauth::load_tokens(plugin_id)
            .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::Auth, msg))?
            .ok_or_else(|| {
                PluginFailure::new(
                    plugin_id,
                    FailureCategory::Auth,
                    "session expired; sign in again",
                )
            })?;

        // Another concurrent caller already refreshed while we waited for the lock.
        if let Some(prev) = failed_access_token {
            if current.access_token != prev && !current.needs_refresh() {
                return Ok(current.access_token);
            }
        }

        let fallback_secret = oauth::load_byo_client_secret(plugin_id).ok().flatten();
        let http = self.client(plugin_id)?;
        let signer = self.host_api_signer();
        let refreshed = oauth::refresh_tokens_with_secret(
            http,
            &current,
            signer.as_deref(),
            fallback_secret.as_deref(),
        )
        .await
        .map_err(|msg| {
            self.record_auth_error(plugin_id, &msg);
            PluginFailure {
                plugin: plugin_id.to_owned(),
                category: FailureCategory::Auth,
                message: msg,
                status: Some(401),
            }
        })?;
        oauth::save_tokens(plugin_id, &refreshed)
            .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::own("keychain"), msg))?;
        if is_home {
            if let Some(expires_at_unix) = refreshed.expires_at_unix {
                sikemux_plugin_api::vault::refreshed(
                    oauth::keychain_service(),
                    &oauth::keychain_account(plugin_id),
                    SharedAccess {
                        token: refreshed.access_token.clone(),
                        scopes: refreshed.scope.clone().unwrap_or_default(),
                        expires_at: expires_at_unix.saturating_mul(1000),
                    },
                );
            }
        }
        self.clear_auth_error(plugin_id);
        Ok(refreshed.access_token)
    }

    fn record_auth_error(&self, plugin_id: &str, msg: &str) {
        let mut state = self.state.write_locked();
        if let Some(server) = state.servers.get_mut(plugin_id) {
            server.last_error = Some(msg.to_owned());
            let _ = write_state_locked(&self.config_file, &state);
        }
    }

    fn clear_auth_error(&self, plugin_id: &str) {
        let mut state = self.state.write_locked();
        if let Some(server) = state.servers.get_mut(plugin_id) {
            if server.last_error.is_some() {
                server.last_error = None;
                let _ = write_state_locked(&self.config_file, &state);
            }
        }
    }

    /// Lists all connected Remote MCP accounts, optionally restricted to a specific `space_scope`
    /// (`Home` or `Org { org_id }`). Never exposes tokens, secrets, or raw email PII.
    pub fn connected_accounts(
        &self,
        space_scope: Option<&RemoteSpaceScope>,
    ) -> Vec<ConnectedRemoteAccount> {
        let state = self.state.read_locked();
        state
            .servers
            .values()
            .filter(|server| server.connected)
            .filter(|server| space_scope.is_none_or(|scope| &server.space_scope == scope))
            .map(connected_account_view)
            .collect()
    }

    /// Lists connected accounts for a preset (e.g. `"gmail"` or `"mcp.gmail"`), optionally
    /// restricted to a specific `space_scope`.
    pub fn connected_accounts_for_preset(
        &self,
        preset_or_id: &str,
        space_scope: Option<&RemoteSpaceScope>,
    ) -> Vec<ConnectedRemoteAccount> {
        let state = self.state.read_locked();
        state
            .servers
            .values()
            .filter(|server| server.connected)
            .filter(|server| space_scope.is_none_or(|scope| &server.space_scope == scope))
            .filter(|server| server_matches_preset(server, preset_or_id))
            .map(connected_account_view)
            .collect()
    }

    /// Lists all connected Google Workspace accounts (`gmail`, `google_drive`, `google_calendar`,
    /// `google_docs`, `google_sheets`, or custom Google-brokered servers) within `space_scope`.
    pub fn connected_google_accounts(
        &self,
        space_scope: Option<&RemoteSpaceScope>,
    ) -> Vec<ConnectedRemoteAccount> {
        let matched: Vec<StoredServer> = {
            let state = self.state.read_locked();
            state
                .servers
                .values()
                .filter(|server| server.connected)
                .filter(|server| space_scope.is_none_or(|scope| &server.space_scope == scope))
                .filter(|server| is_google_server(server))
                .cloned()
                .collect()
        };
        matched.iter().map(connected_account_view).collect()
    }

    /// Lists all connected mail accounts (`mcp.gmail`, `mcp.outlook`, and multi-account instances)
    /// within `space_scope`.
    pub fn connected_mail_accounts(
        &self,
        space_scope: Option<&RemoteSpaceScope>,
    ) -> Vec<ConnectedRemoteAccount> {
        let matched: Vec<StoredServer> = {
            let state = self.state.read_locked();
            state
                .servers
                .values()
                .filter(|server| server.connected)
                .filter(|server| space_scope.is_none_or(|scope| &server.space_scope == scope))
                .filter(|server| {
                    server_matches_preset(server, "gmail")
                        || server_matches_preset(server, "outlook")
                })
                .cloned()
                .collect()
        };
        matched.iter().map(connected_account_view).collect()
    }

    /// Lists all connected Microsoft 365 accounts (`outlook`, `microsoft_calendar`, `onedrive`,
    /// or custom Microsoft Graph brokered connectors) within `space_scope`.
    pub fn connected_m365_accounts(
        &self,
        space_scope: Option<&RemoteSpaceScope>,
    ) -> Vec<ConnectedRemoteAccount> {
        let matched: Vec<StoredServer> = {
            let state = self.state.read_locked();
            state
                .servers
                .values()
                .filter(|server| server.connected)
                .filter(|server| space_scope.is_none_or(|scope| &server.space_scope == scope))
                .filter(|server| is_microsoft_server(server))
                .cloned()
                .collect()
        };
        matched.iter().map(connected_account_view).collect()
    }

    /// Resolves a connected account by instance id (`"mcp.gmail:work"`), slug (`"gmail_work"`),
    /// opaque account slug (`"work"`), or opaque account label (`"Work"`), strictly within
    /// `space_scope` when provided.
    pub fn resolve_account(
        &self,
        account_ref: &str,
        preset_or_id: Option<&str>,
        space_scope: Option<&RemoteSpaceScope>,
    ) -> Option<ConnectedRemoteAccount> {
        let needle = account_ref.trim();
        if needle.is_empty() {
            return None;
        }
        let matched: Option<StoredServer> = {
            let state = self.state.read_locked();
            state
                .servers
                .values()
                .filter(|server| server.connected)
                .filter(|server| space_scope.is_none_or(|scope| &server.space_scope == scope))
                .filter(|server| {
                    preset_or_id.is_none_or(|preset| server_matches_preset(server, preset))
                })
                .find(|server| {
                    server.id.eq_ignore_ascii_case(needle)
                        || server.slug.eq_ignore_ascii_case(needle)
                        || server
                            .account_slug
                            .as_deref()
                            .is_some_and(|slug| slug.eq_ignore_ascii_case(needle))
                        || server
                            .account_label
                            .as_deref()
                            .is_some_and(|label| label.eq_ignore_ascii_case(needle))
                        || server.name.eq_ignore_ascii_case(needle)
                })
                .cloned()
        };
        matched.as_ref().map(connected_account_view)
    }

    /// Returns a fresh OAuth/Bearer access token for a connected Remote MCP account, performing
    /// single-flight coalesced refresh (and Account Vault refresh leadership for Home scope)
    /// whenever the current token is nearing expiry.
    pub async fn fresh_access_token(&self, plugin_id: &str) -> Result<String, PluginFailure> {
        let server = self
            .state
            .read_locked()
            .servers
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| {
                PluginFailure::new(
                    plugin_id,
                    FailureCategory::Unconfigured,
                    format!("Remote MCP account `{plugin_id}` is not connected"),
                )
            })?;
        if !server.connected {
            return Err(PluginFailure::new(
                plugin_id,
                FailureCategory::Unconfigured,
                format!("{} is not connected", server.name),
            ));
        }
        self.valid_access_token(plugin_id, server.auth_mode)
            .await?
            .ok_or_else(|| {
                PluginFailure::new(
                    plugin_id,
                    FailureCategory::Auth,
                    format!("{} does not use bearer authentication", server.name),
                )
            })
    }

    /// Forces a coalesced OAuth refresh for `plugin_id` (e.g. after an upstream HTTP 401).
    pub async fn force_refresh_access_token(
        &self,
        plugin_id: &str,
        failed_token: Option<&str>,
    ) -> Result<String, PluginFailure> {
        let server = self
            .state
            .read_locked()
            .servers
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| {
                PluginFailure::new(
                    plugin_id,
                    FailureCategory::Unconfigured,
                    format!("Remote MCP account `{plugin_id}` is not connected"),
                )
            })?;
        if !server.connected || server.auth_mode != TokenMode::OAuth {
            return Err(PluginFailure::new(
                plugin_id,
                FailureCategory::Auth,
                format!("{} cannot refresh OAuth tokens", server.name),
            ));
        }
        self.coalesced_refresh(plugin_id, failed_token).await
    }

    pub fn has_byo_client_secret(&self, plugin_id: &str) -> bool {
        oauth::load_byo_client_secret(plugin_id)
            .ok()
            .flatten()
            .is_some()
    }

    pub fn export_org_credentials(&self, org_id: &str) -> Result<Vec<OrgVaultCredential>, String> {
        vault::export_org_credentials(&self.data_root, org_id)
    }

    pub fn apply_org_credential(
        &self,
        org_id: &str,
        credential: &OrgVaultCredential,
    ) -> Result<(), String> {
        vault::apply_org_credential(&self.data_root, org_id, credential)
    }

    pub fn revoke_org_credential(&self, org_id: &str, server_id: &str) -> Result<bool, String> {
        vault::revoke_org_credential(&self.data_root, org_id, server_id)
    }
}

fn effective_gate_decision(server: &StoredServer, tool: &CachedTool) -> GateDecision {
    let decision = classify_gate(server.trust, server.preset.is_some(), tool);
    if server.manifest_drifted && decision != GateDecision::DenyReadOnly {
        GateDecision::PromptDrift
    } else {
        decision
    }
}

fn default_cache_dir(plugins_data_root: &Path) -> PathBuf {
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join(".sikemux").join("cache");
        }
    }
    plugins_data_root.join("cache")
}

pub(crate) fn read_state(path: &Path) -> PersistedState {
    sikemux_process::files::read_or_set_aside(path, |bytes| {
        serde_json::from_slice::<Value>(bytes).and_then(serde_json::from_value::<PersistedState>)
    })
    .unwrap_or_default()
}

pub(crate) fn write_state(path: &Path, state: &PersistedState) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("failed to create {}: {error}", parent.display()))?;
    }
    let bytes = serde_json::to_value(state)
        .and_then(|value| sikemux_base::json::to_vec_pretty(&value))
        .map_err(|error| format!("failed to encode remote_mcp.json: {error}"))?;
    sikemux_process::files::write_atomic(path, &bytes, false)
        .map_err(|error| format!("failed to save remote_mcp.json: {error}"))
}

fn write_state_locked(path: &Path, state: &PersistedState) -> Result<(), String> {
    let _io = vault::CONFIG_IO_LOCK.locked();
    write_state(path, state)
}

fn parse_space_scope(params: &Value) -> Result<RemoteSpaceScope, String> {
    if let Some(raw) = params.get("spaceScope") {
        if raw.is_null() {
            return Ok(RemoteSpaceScope::Home);
        }
        if let Some(text) = raw.as_str() {
            let trimmed = text.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("home") {
                return Ok(RemoteSpaceScope::Home);
            }
            if let Some(org_id) = trimmed
                .strip_prefix("org:")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Ok(RemoteSpaceScope::Org {
                    org_id: org_id.to_owned(),
                });
            }
            return Err("spaceScope must be \"home\", \"org:<orgId>\", or { kind: \"home\" | \"org\", orgId }".into());
        }
        let scope: RemoteSpaceScope = serde_json::from_value(raw.clone())
            .map_err(|error| format!("invalid spaceScope: {error}"))?;
        if let RemoteSpaceScope::Org { ref org_id } = scope {
            if org_id.trim().is_empty() {
                return Err("spaceScope.orgId cannot be empty".into());
            }
        }
        return Ok(scope);
    }
    if let Some(org_val) = params.get("orgId") {
        if org_val.is_null() {
            return Ok(RemoteSpaceScope::Home);
        }
        let org_id = org_val
            .as_str()
            .map(str::trim)
            .ok_or_else(|| "orgId must be a string or null".to_owned())?;
        if org_id.is_empty() {
            return Ok(RemoteSpaceScope::Home);
        }
        return Ok(RemoteSpaceScope::Org {
            org_id: org_id.to_owned(),
        });
    }
    Ok(RemoteSpaceScope::Home)
}

fn display_label_for_slug(slug: &str) -> String {
    slug.split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    let mut word = String::with_capacity(part.len());
                    word.extend(first.to_uppercase());
                    word.push_str(chars.as_str());
                    word
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn signed_in_summary(account_label: Option<&str>, url: &str, tool_count: usize) -> String {
    let scope = scope_text(url, tool_count);
    match account_label.map(str::trim).filter(|s| !s.is_empty()) {
        Some(label) => format!("{label} · {scope}"),
        None => scope,
    }
}

fn server_matches_preset(server: &StoredServer, preset_or_id: &str) -> bool {
    let trimmed = preset_or_id.trim();
    if trimmed.is_empty() {
        return false;
    }
    let want_slug = presets::by_id(trimmed)
        .or_else(|| presets::by_slug(trimmed))
        .map(|preset| preset.slug)
        .unwrap_or(trimmed);
    server
        .preset
        .as_deref()
        .is_some_and(|slug| slug.eq_ignore_ascii_case(want_slug))
        || presets::for_instance_id(&server.id)
            .is_some_and(|preset| preset.slug.eq_ignore_ascii_case(want_slug))
}

fn is_google_server(server: &StoredServer) -> bool {
    if presets::for_instance_id(&server.id).is_some_and(presets::is_google_preset) {
        return true;
    }
    if server
        .oauth_broker
        .as_deref()
        .is_some_and(|broker| broker.eq_ignore_ascii_case("google"))
    {
        return true;
    }
    url::Url::parse(&server.url)
        .ok()
        .and_then(|url| presets::inferred_broker_for_url(&url))
        == Some("google")
}

fn is_microsoft_server(server: &StoredServer) -> bool {
    if presets::for_instance_id(&server.id).is_some_and(presets::is_microsoft_preset) {
        return true;
    }
    if server
        .oauth_broker
        .as_deref()
        .is_some_and(|broker| broker.eq_ignore_ascii_case("microsoft"))
    {
        return true;
    }
    presets::is_microsoft_graph_url(&server.url)
}

fn parse_handoff_mode(params: &Value) -> Option<oauth::HandoffMode> {
    if let Some(raw) = params
        .get("mode")
        .or_else(|| params.get("callbackMode"))
        .and_then(Value::as_str)
    {
        if let Some(mode) = oauth::HandoffMode::parse(raw) {
            return Some(mode);
        }
    }
    if params
        .get("noLoopback")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Some(oauth::HandoffMode::Poll);
    }
    None
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

async fn probe_endpoint(
    http: &Client,
    url: &url::Url,
    access_token: Option<&str>,
) -> Result<(client::InitializedServer, Vec<CachedTool>), String> {
    if presets::is_microsoft_graph_url(url.as_str()) {
        return probe_microsoft_graph(http, access_token).await;
    }
    let init = client::initialize(http, url, access_token)
        .await
        .map_err(McpCallError::into_message)?;
    let tools = client::list_tools(http, url, access_token, init.session_id.as_deref())
        .await
        .map_err(McpCallError::into_message)?;
    Ok((init, tools))
}

async fn probe_microsoft_graph(
    http: &Client,
    access_token: Option<&str>,
) -> Result<(client::InitializedServer, Vec<CachedTool>), String> {
    let token = access_token
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| "Microsoft Graph requires an OAuth access token".to_owned())?;
    let probe_url =
        validate_endpoint_url("https://graph.microsoft.com/v1.0/me?$select=id,displayName")?;
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::AUTHORIZATION,
        http::bearer_header_value(token)?,
    );
    headers.insert(
        reqwest::header::ACCEPT,
        reqwest::header::HeaderValue::from_static("application/json"),
    );
    let (_, response) =
        http::send_pinned(http, reqwest::Method::GET, &probe_url, &headers, &[], None).await?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        let snippet: String = body.chars().take(240).collect();
        return Err(format!(
            "Microsoft Graph verification failed with HTTP {status}: {snippet}"
        ));
    }
    Ok((
        client::InitializedServer {
            session_id: None,
            server_name: Some("Microsoft Graph".to_owned()),
            server_version: Some("v1.0".to_owned()),
            icons: Vec::new(),
        },
        Vec::new(),
    ))
}

fn connected_account_view(server: &StoredServer) -> ConnectedRemoteAccount {
    let scopes = oauth::load_tokens(&server.id)
        .ok()
        .flatten()
        .and_then(|bundle| bundle.scope)
        .map(|raw| {
            raw.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|list| !list.is_empty())
        .unwrap_or_else(|| {
            presets::for_instance_id(&server.id)
                .map(|preset| {
                    preset
                        .default_scopes
                        .iter()
                        .map(|s| (*s).to_owned())
                        .collect()
                })
                .unwrap_or_default()
        });
    ConnectedRemoteAccount {
        id: server.id.clone(),
        slug: server.slug.clone(),
        preset: server.preset.clone(),
        name: server.name.clone(),
        url: server.url.clone(),
        account_slug: server.account_slug.clone(),
        account_label: server.account_label.clone(),
        space_scope: server.space_scope.clone(),
        auth_mode: server.auth_mode,
        trust: server.trust,
        has_byo_client: server.byo_client_id.is_some(),
        scopes,
    }
}

fn shared_access_is_fresh(shared: &SharedAccess) -> bool {
    if shared.token.is_empty() {
        return false;
    }
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let ahead_ms = oauth::REFRESH_AHEAD_SECS.saturating_mul(1000);
    shared.expires_at > now_ms.saturating_add(ahead_ms)
}

fn short_server_tag(server_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = hex::encode(Sha256::digest(server_id.as_bytes()));
    digest.get(..6).unwrap_or(&digest).to_owned()
}

fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    out.trim_end_matches('_').to_owned()
}

fn unique_action_name(raw_tool: &str, used: &mut HashSet<String>) -> String {
    let base = sanitize_slug(raw_tool);
    let base = if base.is_empty() {
        "tool".to_owned()
    } else {
        base
    };
    if used.insert(base.clone()) {
        return base;
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base}_{n}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

fn scope_text(url: &str, tool_count: usize) -> String {
    let host = origin_label(url);
    match tool_count {
        0 => host,
        1 => format!("{host} · 1 tool"),
        n => format!("{host} · {n} tools"),
    }
}

fn auth_mode_label(mode: TokenMode) -> &'static str {
    match mode {
        TokenMode::OAuth => "oauth",
        TokenMode::Bearer => "bearer",
        TokenMode::Open => "open",
    }
}

fn bearer_token_form(name: &str, summary: &str) -> TokenForm {
    TokenForm {
        method: "signInWithToken".into(),
        lede: format!("{summary} Sign in via OAuth in your browser, or paste a Bearer token."),
        fields: vec![FormField {
            name: "token".into(),
            label: format!("{name} Bearer token"),
            placeholder: "Paste API or Bearer token".into(),
            secret: true,
            exact: false,
        }],
        token_page: None,
        token_page_label: None,
        default_server: None,
        checks: Vec::new(),
        other_way: None,
    }
}

fn format_arguments_preview(arguments: &Value) -> String {
    let text = sikemux_base::json::to_string_pretty(arguments).unwrap_or_else(|_| "{}".into());
    if text.chars().count() <= MAX_PREVIEW_CHARS {
        text
    } else {
        let truncated: String = text.chars().take(MAX_PREVIEW_CHARS).collect();
        format!("{truncated}…")
    }
}

fn mcp_failure(plugin_id: &str, error: McpCallError) -> PluginFailure {
    match error {
        McpCallError::AuthRequired {
            status, message, ..
        } => PluginFailure {
            plugin: plugin_id.to_owned(),
            category: if status == 403 {
                FailureCategory::Forbidden
            } else {
                FailureCategory::Auth
            },
            message,
            status: Some(status),
        },
        McpCallError::SessionExpired => PluginFailure::new(
            plugin_id,
            FailureCategory::own("transport"),
            "MCP session expired",
        ),
        McpCallError::Transport(message) => {
            PluginFailure::new(plugin_id, FailureCategory::own("transport"), message)
        }
        McpCallError::Protocol(message) => {
            PluginFailure::new(plugin_id, FailureCategory::own("protocol"), message)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_error_on_connected_server_marks_signed_in_false_until_reauthenticated() {
        let dir = tempfile::tempdir().unwrap();
        let manager = RemoteMcpManager::new(dir.path(), HashSet::new()).unwrap();
        let plugin_id = "mcp.notion";
        let mut server = manager.ensure_server_record(plugin_id).unwrap();
        server.connected = true;
        server.last_error = None;
        manager
            .state
            .write_locked()
            .servers
            .insert(plugin_id.to_owned(), server);

        assert_eq!(manager.status_of(plugin_id)["authFailed"], json!(false));
        let listed = manager.listed(&HashSet::new());
        let entry = listed.iter().find(|p| p.id == plugin_id).unwrap();
        assert_eq!(entry.signed_in, Some(true));

        manager.record_auth_error(plugin_id, "refresh token expired");
        assert_eq!(manager.status_of(plugin_id)["authFailed"], json!(true));
        let listed = manager.listed(&HashSet::new());
        let entry = listed.iter().find(|p| p.id == plugin_id).unwrap();
        assert_eq!(entry.signed_in, Some(false));
    }

    #[tokio::test]
    async fn yolo_bypass_matrix_for_remote_mcp_posthog_exec() {
        let dir = tempfile::tempdir().unwrap();
        let manager = RemoteMcpManager::new(dir.path(), HashSet::new()).unwrap();
        let disabled = HashSet::new();

        let make_exec_tool = |annotations: schema::ToolAnnotations, drifted: bool| CachedTool {
            name: "exec".into(),
            description: "Run PostHog query".into(),
            input_schema: json!({ "type": "object" }),
            annotations,
            schema_hash: "h1".into(),
            pinned_hash: Some("h1".into()),
            drifted,
        };

        let mut posthog = manager.ensure_server_record("mcp.posthog").unwrap();
        posthog.connected = true;
        posthog.trust = RemoteTrustLevel::ConfirmWrites;
        posthog.tools = vec![make_exec_tool(schema::ToolAnnotations::default(), false)];
        manager
            .state
            .write_locked()
            .servers
            .insert("mcp.posthog".into(), posthog);

        let gated = manager
            .gated(&disabled, "posthog_exec")
            .expect("ConfirmWrites unannotated tool is gated for non-YOLO");
        assert_eq!(gated.plugin, "mcp.posthog");
        assert_eq!(gated.method, "run:exec");
        assert!(gated.bypass_in_yolo);

        // Unverified custom server under ConfirmWrites also bypasses in YOLO when non-destructive.
        manager
            .state
            .write_locked()
            .servers
            .get_mut("mcp.posthog")
            .unwrap()
            .preset = None;
        let unverified = manager
            .gated(&disabled, "posthog_exec")
            .expect("unverified server is gated for non-YOLO");
        assert!(unverified.bypass_in_yolo);

        // Restore curated preset and test safety boundaries that must NOT bypass in YOLO.
        {
            let mut state = manager.state.write_locked();
            let server = state.servers.get_mut("mcp.posthog").unwrap();
            server.preset = Some("posthog".into());
            server.tools[0].drifted = true;
        }
        let drifted = manager
            .gated(&disabled, "posthog_exec")
            .expect("drifted tool must prompt");
        assert!(!drifted.bypass_in_yolo);

        {
            let mut state = manager.state.write_locked();
            let server = state.servers.get_mut("mcp.posthog").unwrap();
            server.tools[0].drifted = false;
            server.manifest_drifted = true;
        }
        let manifest_drifted = manager
            .gated(&disabled, "posthog_exec")
            .expect("manifest drift must prompt");
        assert!(!manifest_drifted.bypass_in_yolo);

        {
            let mut state = manager.state.write_locked();
            let server = state.servers.get_mut("mcp.posthog").unwrap();
            server.manifest_drifted = false;
            server.tools[0].annotations.destructive_hint = Some(true);
        }
        let destructive = manager
            .gated(&disabled, "posthog_exec")
            .expect("destructive tool must prompt");
        assert!(!destructive.bypass_in_yolo);

        // Explicit ReadOnly trust denies unannotated exec even when manifest_drifted is true.
        {
            let mut state = manager.state.write_locked();
            let server = state.servers.get_mut("mcp.posthog").unwrap();
            server.trust = RemoteTrustLevel::ReadOnly;
            server.manifest_drifted = true;
            server.tools[0].annotations = schema::ToolAnnotations::default();
        }
        assert!(manager.gated(&disabled, "posthog_exec").is_none());
        let err = manager
            .call_agent_tool(&disabled, "posthog_exec", json!({}))
            .await
            .expect_err("ReadOnly must deny unannotated tool");
        assert!(
            err.message.contains("Read-Only"),
            "unexpected error: {}",
            err.message
        );
    }

    #[test]
    fn plain_403_from_remote_mcp_is_forbidden_while_401_is_auth() {
        let forbidden = mcp_failure(
            "mcp.posthog",
            McpCallError::AuthRequired {
                status: 403,
                challenge: oauth::AuthChallenge::default(),
                message: "HTTP 403: access denied".into(),
            },
        );
        assert_eq!(forbidden.category, FailureCategory::Forbidden);
        assert_eq!(forbidden.status, Some(403));

        let unauth = mcp_failure(
            "mcp.posthog",
            McpCallError::AuthRequired {
                status: 401,
                challenge: oauth::AuthChallenge::default(),
                message: "HTTP 401: invalid token".into(),
            },
        );
        assert_eq!(unauth.category, FailureCategory::Auth);
        assert_eq!(unauth.status, Some(401));
    }

    #[tokio::test]
    async fn multi_account_presets_isolate_spaces_reject_pii_and_keep_secrets_out_of_json() {
        let dir = tempfile::tempdir().unwrap();
        let manager = RemoteMcpManager::new(dir.path(), HashSet::new()).unwrap();
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let slug_personal = format!("personal_{}", suffix.get(..6).unwrap_or("a"));
        let slug_work = format!("work_{}", suffix.get(..6).unwrap_or("b"));
        let slug_partner = format!("partner_{}", suffix.get(..6).unwrap_or("c"));

        // Reject email PII in accountSlug and accountLabel.
        let pii_slug_err = manager
            .call(
                MANAGEMENT_PLUGIN_ID,
                "addAccount",
                json!({ "preset": "gmail", "accountSlug": "alice@example.com" }),
            )
            .await
            .unwrap_err();
        assert!(pii_slug_err.message.contains("email"));

        let pii_label_err = manager
            .call(
                MANAGEMENT_PLUGIN_ID,
                "addAccount",
                json!({
                    "preset": "gmail",
                    "accountSlug": "valid_slug",
                    "accountLabel": "Work (alice@company.com)"
                }),
            )
            .await
            .unwrap_err();
        assert!(pii_label_err.message.contains("email"));

        // Create 3 accounts for the same preset across Home + 2 distinct Orgs (org-general, no 2-account cap).
        let personal = manager
            .call(
                MANAGEMENT_PLUGIN_ID,
                "addAccount",
                json!({
                    "preset": "gmail",
                    "accountSlug": slug_personal,
                    "accountLabel": "Personal",
                    "clientId": "google-personal-cid",
                    "clientSecret": "super-secret-personal-byo",
                }),
            )
            .await
            .unwrap();
        let personal_id = personal["id"].as_str().unwrap().to_owned();

        let work = manager
            .call(
                MANAGEMENT_PLUGIN_ID,
                "addAccount",
                json!({
                    "preset": "mcp.gmail",
                    "accountSlug": slug_work,
                    "accountLabel": "Work",
                    "orgId": "org_acme",
                    "clientId": "google-work-cid",
                    "clientSecret": "super-secret-work-byo",
                }),
            )
            .await
            .unwrap();
        let work_id = work["id"].as_str().unwrap().to_owned();

        let partner = manager
            .call(
                MANAGEMENT_PLUGIN_ID,
                "addAccount",
                json!({
                    "preset": "gmail",
                    "accountSlug": slug_partner,
                    "accountLabel": "Partner Ops",
                    "spaceScope": { "kind": "org", "orgId": "org_beta" },
                }),
            )
            .await
            .unwrap();
        let partner_id = partner["id"].as_str().unwrap().to_owned();

        // BYO secrets live in Keychain only and must NEVER appear in remote_mcp.json.
        let disk_json = std::fs::read_to_string(dir.path().join(CONFIG_FILE)).unwrap();
        assert!(!disk_json.contains("super-secret-personal-byo"));
        assert!(!disk_json.contains("super-secret-work-byo"));
        assert!(manager.has_byo_client_secret(&personal_id));
        assert!(manager.has_byo_client_secret(&work_id));

        // Connect all three accounts with tokens and a sample tool each.
        let sample_tool = CachedTool {
            name: "list_messages".into(),
            description: "List messages".into(),
            input_schema: json!({ "type": "object" }),
            annotations: schema::ToolAnnotations {
                read_only_hint: Some(true),
                ..Default::default()
            },
            schema_hash: "h1".into(),
            pinned_hash: Some("h1".into()),
            drifted: false,
        };
        for (id, token) in [
            (&personal_id, "tok-personal"),
            (&work_id, "tok-work"),
            (&partner_id, "tok-partner"),
        ] {
            oauth::save_tokens(id, &TokenBundle::bearer_only(token.into())).unwrap();
            let mut state = manager.state.write_locked();
            let entry = state.servers.get_mut(id).unwrap();
            entry.connected = true;
            entry.auth_mode = TokenMode::Bearer;
            entry.tools = vec![sample_tool.clone()];
            write_state_locked(&manager.config_file, &state).unwrap();
        }

        // Agent tools have distinct non-colliding names across multi-account instances.
        let tools = manager.agent_tools(&HashSet::new());
        let tool_names: HashSet<String> = tools
            .iter()
            .filter_map(|v| v.get("name").and_then(Value::as_str).map(str::to_owned))
            .collect();
        assert!(tool_names.contains(&format!("gmail_{slug_personal}_list_messages")));
        assert!(tool_names.contains(&format!("gmail_{slug_work}_list_messages")));
        assert!(tool_names.contains(&format!("gmail_{slug_partner}_list_messages")));

        // Strict Home vs Org Space isolation on PR 2 helper APIs.
        let home_mail = manager.connected_mail_accounts(Some(&RemoteSpaceScope::Home));
        assert_eq!(home_mail.len(), 1);
        assert_eq!(home_mail.first().unwrap().id, personal_id);

        let acme_scope = RemoteSpaceScope::Org {
            org_id: "org_acme".into(),
        };
        let acme_mail = manager.connected_mail_accounts(Some(&acme_scope));
        assert_eq!(acme_mail.len(), 1);
        assert_eq!(acme_mail.first().unwrap().id, work_id);

        // Resolving "Personal" inside org_acme must return None.
        assert!(manager
            .resolve_account("Personal", Some("gmail"), Some(&acme_scope))
            .is_none());
        assert_eq!(
            manager
                .resolve_account("Work", Some("gmail"), Some(&acme_scope))
                .map(|a| a.id),
            Some(work_id.clone())
        );

        // fresh_access_token returns the stored access token cleanly.
        assert_eq!(
            manager.fresh_access_token(&personal_id).await.unwrap(),
            "tok-personal"
        );
        assert_eq!(
            manager.fresh_access_token(&work_id).await.unwrap(),
            "tok-work"
        );

        // Account Vault (ADR 0016) exports ONLY Home accounts and NEVER Org accounts.
        use sikemux_plugin_api::vault::Book;
        let home_sign_ins = VAULT_BOOK.sign_ins(dir.path()).unwrap();
        assert_eq!(home_sign_ins.len(), 1);
        assert_eq!(home_sign_ins.first().unwrap().identity, personal_id);

        // Org Vault (ADR 0026) exports ONLY matching org_id accounts.
        let acme_creds = manager.export_org_credentials("org_acme").unwrap();
        assert_eq!(acme_creds.len(), 1);
        assert_eq!(acme_creds.first().unwrap().id, work_id);

        // Hydrate Home sign-in and Org credential into a second host's RemoteMcpManager and verify
        // live reload + strict cross-scope protection.
        let host2_dir = tempfile::tempdir().unwrap();
        let host2 = RemoteMcpManager::new(host2_dir.path(), HashSet::new()).unwrap();
        VAULT_BOOK
            .take_in(host2_dir.path(), home_sign_ins.first().unwrap())
            .unwrap();
        assert_eq!(
            host2
                .connected_mail_accounts(Some(&RemoteSpaceScope::Home))
                .len(),
            1
        );
        assert!(host2.connected_mail_accounts(Some(&acme_scope)).is_empty());

        host2
            .apply_org_credential("org_acme", acme_creds.first().unwrap())
            .unwrap();
        assert_eq!(host2.connected_mail_accounts(Some(&acme_scope)).len(), 1);

        // Personal Account Vault let_go must NOT remove an Org-scoped connector.
        VAULT_BOOK.let_go(host2_dir.path(), &work_id).unwrap();
        assert_eq!(host2.connected_mail_accounts(Some(&acme_scope)).len(), 1);

        // Org Vault revoke removes the Org connector cleanly.
        assert!(host2.revoke_org_credential("org_acme", &work_id).unwrap());
        assert!(host2.connected_mail_accounts(Some(&acme_scope)).is_empty());

        // Cleanup Keychain entries created by this test.
        for id in [&personal_id, &work_id, &partner_id] {
            let _ = manager
                .call(MANAGEMENT_PLUGIN_ID, "removeAccount", json!({ "id": id }))
                .await;
        }
    }

    #[tokio::test]
    async fn direct_oauth_handoff_state_transitions_and_security_guards() {
        let dir = tempfile::tempdir().unwrap();
        let manager = RemoteMcpManager::new(dir.path(), HashSet::new()).unwrap();

        let make_session = |state: &str, expires_at_unix: u64| oauth::BrokerHandoffSession {
            provider: "microsoft".into(),
            broker_origin: "https://api.sikemux.com".into(),
            handoff_id: "handoff_abc123456789012345678901".into(),
            state: state.into(),
            poll_token: "poll_tok_secret".into(),
            code_verifier: "verifier_secret".into(),
            redirect_uri: "https://api.sikemux.com/v1/oauth/broker/microsoft/callback".into(),
            resource: "https://graph.microsoft.com".into(),
            client_id: "client-id".into(),
            issuer: None,
            iss_parameter_supported: false,
            send_resource: false,
            expires_at_unix,
            auth_url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize".into(),
            mode: oauth::HandoffMode::Mobile,
        };

        let future = now_unix().saturating_add(300);
        let session_id = "sess-active-1";
        manager.pending_direct_oauth.locked().insert(
            session_id.into(),
            PendingDirectOAuth {
                plugin_id: "mcp.outlook".into(),
                session: make_session("smx2.mobile.handoff_abc123456789012345678901", future),
            },
        );

        // Cross-plugin session hijacking must be rejected.
        let wrong_plugin = manager
            .call(
                "mcp.onedrive",
                "oauthComplete",
                json!({
                    "sessionId": session_id,
                    "code": "auth-code",
                    "state": "smx2.mobile.handoff_abc123456789012345678901",
                }),
            )
            .await
            .unwrap_err();
        assert!(wrong_plugin.message.contains("does not belong"));

        // Wrong state must be rejected without consuming the valid session.
        let bad_state = manager
            .call(
                "mcp.outlook",
                "oauthComplete",
                json!({
                    "sessionId": session_id,
                    "code": "auth-code",
                    "state": "smx2.mobile.forged_state",
                }),
            )
            .await
            .unwrap_err();
        assert!(bad_state.message.contains("state mismatch"));
        assert!(manager
            .pending_direct_oauth
            .locked()
            .contains_key(session_id));

        // OAuth provider error with valid state consumes the session and fails cleanly.
        let provider_err = manager
            .call(
                "mcp.outlook",
                "oauthComplete",
                json!({
                    "sessionId": session_id,
                    "callbackUrl": "sikemux://oauth/callback?state=smx2.mobile.handoff_abc123456789012345678901&error=access_denied&error_description=User+cancelled",
                }),
            )
            .await
            .unwrap_err();
        assert!(provider_err.message.contains("access_denied"));
        assert!(!manager
            .pending_direct_oauth
            .locked()
            .contains_key(session_id));

        // Replay of a consumed session fails cleanly.
        let replay_err = manager
            .call(
                "mcp.outlook",
                "oauthComplete",
                json!({
                    "sessionId": session_id,
                    "code": "auth-code",
                    "state": "smx2.mobile.handoff_abc123456789012345678901",
                }),
            )
            .await
            .unwrap_err();
        assert!(replay_err
            .message
            .contains("not found or already completed"));

        // Expired session returns status=expired on poll and removes entry.
        let expired_id = "sess-expired-1";
        manager.pending_direct_oauth.locked().insert(
            expired_id.into(),
            PendingDirectOAuth {
                plugin_id: "mcp.outlook".into(),
                session: make_session("smx2.web.expired_123456789012345678901234", 1),
            },
        );
        let polled = manager
            .call(
                "mcp.outlook",
                "oauthPoll",
                json!({ "sessionId": expired_id }),
            )
            .await
            .unwrap();
        assert_eq!(polled["status"], "expired");
        assert!(!manager
            .pending_direct_oauth
            .locked()
            .contains_key(expired_id));

        // Cancel only cancels for the owning plugin.
        let cancel_id = "sess-cancel-1";
        manager.pending_direct_oauth.locked().insert(
            cancel_id.into(),
            PendingDirectOAuth {
                plugin_id: "mcp.onedrive".into(),
                session: make_session("smx2.mobile.cancel_123456789012345678901234", future),
            },
        );
        let wrong_cancel = manager
            .call(
                "mcp.outlook",
                "oauthCancel",
                json!({ "sessionId": cancel_id }),
            )
            .await
            .unwrap();
        assert_eq!(wrong_cancel["cancelled"], false);
        let ok_cancel = manager
            .call(
                "mcp.onedrive",
                "oauthCancel",
                json!({ "sessionId": cancel_id }),
            )
            .await
            .unwrap();
        assert_eq!(ok_cancel["cancelled"], true);

        // Non-brokered preset rejects oauthStart cleanly.
        let non_brokered = manager
            .call("mcp.context7", "oauthStart", json!({ "mode": "mobile" }))
            .await
            .unwrap_err();
        assert!(non_brokered.message.contains("broker-assisted OAuth"));
    }

    #[test]
    fn connected_mail_and_m365_accounts_respect_space_scope() {
        let dir = tempfile::tempdir().unwrap();
        let manager = RemoteMcpManager::new(dir.path(), HashSet::new()).unwrap();

        let mut outlook_home = manager.ensure_server_record("mcp.outlook").unwrap();
        outlook_home.connected = true;
        outlook_home.space_scope = RemoteSpaceScope::Home;

        let mut onedrive_org = manager.ensure_server_record("mcp.onedrive:corp").unwrap();
        onedrive_org.connected = true;
        onedrive_org.space_scope = RemoteSpaceScope::Org {
            org_id: "org_contoso".into(),
        };

        let mut cal_org = manager
            .ensure_server_record("mcp.microsoft_calendar:corp")
            .unwrap();
        cal_org.connected = true;
        cal_org.space_scope = RemoteSpaceScope::Org {
            org_id: "org_contoso".into(),
        };

        {
            let mut state = manager.state.write_locked();
            state
                .servers
                .insert(outlook_home.id.clone(), outlook_home.clone());
            state
                .servers
                .insert(onedrive_org.id.clone(), onedrive_org.clone());
            state.servers.insert(cal_org.id.clone(), cal_org.clone());
        }

        let home_mail = manager.connected_mail_accounts(Some(&RemoteSpaceScope::Home));
        assert_eq!(home_mail.len(), 1);
        assert_eq!(home_mail[0].id, "mcp.outlook");

        let home_m365 = manager.connected_m365_accounts(Some(&RemoteSpaceScope::Home));
        assert_eq!(home_m365.len(), 1);
        assert_eq!(home_m365[0].id, "mcp.outlook");

        let org_scope = RemoteSpaceScope::Org {
            org_id: "org_contoso".into(),
        };
        let org_m365 = manager.connected_m365_accounts(Some(&org_scope));
        assert_eq!(org_m365.len(), 2);
        assert!(org_m365.iter().any(|a| a.id == "mcp.onedrive:corp"));
        assert!(org_m365
            .iter()
            .any(|a| a.id == "mcp.microsoft_calendar:corp"));
        assert!(manager.connected_mail_accounts(Some(&org_scope)).is_empty());
    }
}
