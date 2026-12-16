pub mod client;
pub mod http;
pub mod icons;
pub mod oauth;
pub mod presets;
pub mod schema;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_core::server::plugins::{Gated, PluginFailure};
use sikemux_plugin_api::{FailureCategory, StreamSink};
use sikemux_process::sync::{Locked, Shared};
use sikemux_view::plugins::{FormField, Listed, RemoteConnectorInfo, RemoteTrustLevel, TokenForm};

use client::{McpCallError, ServerIcon};
use http::{origin_label, validate_endpoint_url};
use oauth::{ByoClient, TokenBundle, TokenMode};
use presets::Preset;
use schema::{
    apply_schema_pinning, classify_gate, diff_tool_manifest, extract_properties_and_required,
    hash_tool_manifest, CachedTool, GateDecision, GateReason,
};

pub const MANAGEMENT_PLUGIN_ID: &str = "sikemux.remote_mcp";
const CONFIG_FILE: &str = "remote_mcp.json";
const MAX_PREVIEW_CHARS: usize = 600;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedState {
    #[serde(default)]
    servers: BTreeMap<String, StoredServer>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredServer {
    id: String,
    slug: String,
    name: String,
    url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preset: Option<String>,
    #[serde(default)]
    category: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    custom: bool,
    #[serde(default)]
    trust: RemoteTrustLevel,
    #[serde(default)]
    connected: bool,
    #[serde(default)]
    auth_mode: TokenMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    icon_path: Option<String>,
    #[serde(default)]
    icon_needs_plate: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    byo_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oauth_broker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_error: Option<String>,
    #[serde(default)]
    tools: Vec<CachedTool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pinned_manifest_hash: Option<String>,
    #[serde(default)]
    manifest_drifted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manifest_drift_diff: Option<String>,
}

pub struct RemoteMcpManager {
    config_file: PathBuf,
    cache_dir: PathBuf,
    http: OnceLock<Client>,
    state: RwLock<PersistedState>,
    sessions: Mutex<HashMap<String, String>>,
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
            "events_wait",
            "who_wrote",
            "why",
            "app_console",
            "desktop_drive",
            "sikemux_drive",
            "workspace_inspect",
            "setup_check",
        ] {
            reserved_families.insert(builtin.to_owned());
        }
        let config_file = plugins_data_root.join(CONFIG_FILE);
        let cache_dir = default_cache_dir(plugins_data_root);
        let state = read_state(&config_file);
        Ok(Self {
            config_file,
            cache_dir,
            http: OnceLock::new(),
            state: RwLock::new(state),
            sessions: Mutex::default(),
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
            || presets::by_id(id).is_some()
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
        presets::lookup(trimmed).map(|p| (p.id.to_owned(), p.name.to_owned()))
    }

    pub fn known_names(&self) -> Vec<String> {
        let mut names: Vec<String> = presets::PRESETS
            .iter()
            .map(|preset| preset.name.to_owned())
            .collect();
        let state = self.state.read_locked();
        for server in state.servers.values() {
            if server.custom && !names.iter().any(|n| n.eq_ignore_ascii_case(&server.name)) {
                names.push(server.name.clone());
            }
        }
        names
    }

    pub fn listed(&self, disabled: &HashSet<String>) -> Vec<Listed> {
        let state = self.state.read_locked();
        let mut out = Vec::with_capacity(presets::PRESETS.len() + state.servers.len());

        for preset in presets::PRESETS {
            let stored = state.servers.get(preset.id);
            out.push(self.preset_listed(preset, stored, disabled));
        }
        for server in state.servers.values() {
            if server.custom {
                out.push(self.custom_listed(server, disabled));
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
        let signed_in_as = if connected {
            Some(scope_text(preset.url, tool_count))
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
            }),
        }
    }

    fn custom_listed(&self, server: &StoredServer, disabled: &HashSet<String>) -> Listed {
        let enabled = !disabled.contains(&server.id);
        let auth_ok = server.connected && server.last_error.is_none();
        let drifted: Vec<String> = server
            .tools
            .iter()
            .filter(|t| t.drifted)
            .map(|t| t.name.clone())
            .collect();
        let signed_in_as = if server.connected {
            Some(scope_text(&server.url, server.tools.len()))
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
                custom: true,
                trust: server.trust,
                tool_count: server.tools.len(),
                drift_count: drifted.len(),
                drifted_tools: drifted,
                icon_path: server.icon_path.clone(),
                icon_needs_plate: server.icon_needs_plate,
                auth_mode: auth_mode_label(server.auth_mode).to_owned(),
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
            "signOut" => self.sign_out(plugin_id).await,
            "setTrust" => self.set_trust(plugin_id, params),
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
            "removeServer" => self.remove_custom_server(params).await,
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
        let oauth_broker = params
            .get("oauthBroker")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());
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
            last_error: None,
            tools: Vec::new(),
            pinned_manifest_hash: None,
            manifest_drifted: false,
            manifest_drift_diff: None,
        };
        state.servers.insert(id.clone(), server);
        write_state(&self.config_file, &state).map_err(|msg| {
            PluginFailure::new(MANAGEMENT_PLUGIN_ID, FailureCategory::own("io"), msg)
        })?;
        Ok(json!({ "id": id }))
    }

    async fn remove_custom_server(&self, params: Value) -> Result<Value, PluginFailure> {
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
        let _ = self.sign_out(id).await;
        let mut state = self.state.write_locked();
        let Some(existing) = state.servers.get(id) else {
            return Ok(json!({ "removed": false }));
        };
        if !existing.custom {
            return Err(PluginFailure::new(
                MANAGEMENT_PLUGIN_ID,
                FailureCategory::own("invalid_input"),
                "built-in presets cannot be removed; sign out instead",
            ));
        }
        state.servers.remove(id);
        write_state(&self.config_file, &state).map_err(|msg| {
            PluginFailure::new(MANAGEMENT_PLUGIN_ID, FailureCategory::own("io"), msg)
        })?;
        Ok(json!({ "removed": true }))
    }

    fn ensure_server_record(&self, plugin_id: &str) -> Result<StoredServer, PluginFailure> {
        if let Some(mut existing) = self.state.read_locked().servers.get(plugin_id).cloned() {
            if let Some(preset) = presets::by_id(plugin_id) {
                existing.url = preset.url.to_owned();
                existing.oauth_broker = preset.oauth_broker.map(str::to_owned);
            }
            return Ok(existing);
        }
        if let Some(preset) = presets::by_id(plugin_id) {
            return Ok(StoredServer {
                id: preset.id.to_owned(),
                slug: preset.slug.to_owned(),
                name: preset.name.to_owned(),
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
            let signed_in_as = server
                .connected
                .then(|| scope_text(&server.url, server.tools.len()));
            return json!({
                "configured": server.connected,
                "ok": server.connected && server.last_error.is_none(),
                "authFailed": server.last_error.is_some(),
                "signedInAs": signed_in_as,
                "message": server.last_error,
                "browserSignIn": true,
            });
        }
        json!({
            "configured": false,
            "ok": false,
            "authFailed": false,
            "signedInAs": null,
            "message": null,
            "browserSignIn": true,
        })
    }

    async fn sign_in_with_browser(
        &self,
        plugin_id: &str,
        params: Value,
        sink: StreamSink,
    ) -> Result<(), PluginFailure> {
        let server = self.ensure_server_record(plugin_id)?;
        let url = validate_endpoint_url(&server.url).map_err(|msg| {
            PluginFailure::new(plugin_id, FailureCategory::own("invalid_input"), msg)
        })?;
        let preset = presets::by_id(plugin_id);
        let request_offline = preset.is_none_or(|p| p.request_offline_access);
        let extra_scopes = params
            .get("scope")
            .and_then(Value::as_str)
            .map(str::to_owned);

        let http = self.client(plugin_id)?;
        let byo = server.byo_client_id.as_ref().map(|cid| ByoClient {
            client_id: cid.clone(),
            client_secret: None,
        });
        let broker_provider = if byo.is_some() {
            None
        } else {
            preset
                .and_then(|p| p.oauth_broker)
                .map(str::to_owned)
                .or_else(|| server.oauth_broker.clone())
                .or_else(|| presets::inferred_broker_for_url(&url).map(str::to_owned))
        };

        let (bundle, landed) = if let Some(provider) = broker_provider.as_deref() {
            let preset_scopes = preset.map_or(&[][..], |p| p.default_scopes);
            let signer = self.host_api_signer();
            oauth::run_brokered_oauth(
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
            .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::Auth, msg))?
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

            let discovery = oauth::discover(http, &url, challenge.as_ref())
                .await
                .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::Auth, msg))?;

            oauth::run_browser_oauth(
                http,
                &server.name,
                &discovery,
                byo.as_ref(),
                request_offline,
                extra_scopes.as_deref(),
                &sink,
            )
            .await
            .map_err(|msg| PluginFailure::new(plugin_id, FailureCategory::Auth, msg))?
        };

        // Atomic probe-with-rollback: verify initialize + tools/list before saving credentials.
        let probe = async {
            let init = client::initialize(http, &url, Some(&bundle.access_token))
                .await
                .map_err(McpCallError::into_message)?;
            let tools = client::list_tools(
                http,
                &url,
                Some(&bundle.access_token),
                init.session_id.as_deref(),
            )
            .await
            .map_err(McpCallError::into_message)?;
            Ok::<_, String>((init, tools))
        }
        .await;

        let (init, tools) = match probe {
            Ok(ok) => ok,
            Err(reason) => {
                let msg = format!(
                    "{} OAuth succeeded, but MCP verification failed (rolled back): {reason}",
                    server.name
                );
                landed.answer(Err(msg.clone())).await;
                return Err(PluginFailure::new(plugin_id, FailureCategory::Auth, msg));
            }
        };

        let cached_icon = self.maybe_fetch_icon(http, &server, &init.icons).await;
        if let Err(failure) = self.commit_connected(server, bundle, init, tools, cached_icon) {
            landed.answer(Err(failure.message.clone())).await;
            return Err(failure);
        }

        landed.answer(Ok(())).await;
        Ok(())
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
        let init = client::initialize(http, &url, Some(token))
            .await
            .map_err(|err| mcp_failure(plugin_id, err))?;
        let tools = client::list_tools(http, &url, Some(token), init.session_id.as_deref())
            .await
            .map_err(|err| mcp_failure(plugin_id, err))?;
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
        write_state(&self.config_file, &state)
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
        let _ = write_state(&self.config_file, &state);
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
        write_state(&self.config_file, &state)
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
        write_state(&self.config_file, &state)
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
        write_state(&self.config_file, &state)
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

    async fn valid_access_token(
        &self,
        plugin_id: &str,
        mode: TokenMode,
    ) -> Result<Option<String>, PluginFailure> {
        if mode == TokenMode::Open {
            return Ok(None);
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

        let http = self.client(plugin_id)?;
        let signer = self.host_api_signer();
        let refreshed = oauth::refresh_tokens(http, &current, signer.as_deref())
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
        Ok(refreshed.access_token)
    }

    fn record_auth_error(&self, plugin_id: &str, msg: &str) {
        let mut state = self.state.write_locked();
        if let Some(server) = state.servers.get_mut(plugin_id) {
            server.last_error = Some(msg.to_owned());
            let _ = write_state(&self.config_file, &state);
        }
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

fn read_state(path: &Path) -> PersistedState {
    sikemux_process::files::read_or_set_aside(path, |bytes| {
        serde_json::from_slice::<PersistedState>(bytes)
    })
    .unwrap_or_default()
}

fn write_state(path: &Path, state: &PersistedState) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("failed to create {}: {error}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|error| format!("failed to encode remote_mcp.json: {error}"))?;
    sikemux_process::files::write_atomic(path, &bytes, false)
        .map_err(|error| format!("failed to save remote_mcp.json: {error}"))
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
    let text = serde_json::to_string_pretty(arguments).unwrap_or_else(|_| "{}".into());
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
}
