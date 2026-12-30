//! The plugins the binary that runs the core provides, as what stands under them calls them:
//! the registry they are reached through, their manifests, and a call to one of them.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_calls::plugins::PluginFailure;
use sikemux_plugin_api::codehost::asks::Merge;
use sikemux_plugin_api::credential::{Acting, Ask, Credential};
use sikemux_plugin_api::FailureCategory;

pub mod manifest;
use manifest::Manifest;

use super::repo_state::RepoParts;
use super::Core;

/// One line of a plugin stream on the tool endpoint.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum StreamEvent {
    Item { value: Value },
    End,
    Error { error: PluginFailure },
}

pub type Answer<'a, T> = Pin<Box<dyn Future<Output = Result<T, PluginFailure>> + Send + 'a>>;
pub type Listing<'a> = Pin<Box<dyn Future<Output = Vec<Value>> + Send + 'a>>;
/// Takes a stream's next item; false once nobody reads them, which ends it.
pub type Sink = Box<dyn Fn(Value) -> bool + Send + Sync>;

/// A plugin tool whose every call the person approves first: `check` answers
/// what they are asked, and `method` runs once they approve.
pub struct Gated {
    pub plugin: String,
    pub method: String,
    pub check: String,
    pub bypass_in_yolo: bool,
}

/// Summary of a connected Remote MCP mail account (opaque, non-PII).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectedMailAccount {
    pub plugin_id: String,
    pub slug: String,
    pub label: String,
    pub space_scope: sikemux_view::plugins::RemoteSpaceScope,
}

/// Summary of a connected Remote MCP / Microsoft Graph account (opaque, non-PII).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectedM365Account {
    pub plugin_id: String,
    pub preset: String,
    pub slug: String,
    pub label: String,
    pub space_scope: sikemux_view::plugins::RemoteSpaceScope,
}

/// Signs requests to the Sikemux accounts API as the signed-in host.
pub trait HostApiSigner: Send + Sync {
    /// Base origin of the accounts API this host is signed in to, if any.
    fn api_origin(&self) -> Option<String>;
    /// Signs `(method, path_and_query, body)` and returns `(authorization_header, body_sha256_hex)`.
    fn sign(&self, method: &str, path: &str, body: &[u8]) -> Result<(String, String), String>;
    /// Signs `(method, path_and_query, body)` specifically for `origin`, using the connected
    /// server matching `origin`. Never silently falls back to a different server's credentials.
    fn sign_for_origin(
        &self,
        origin: &str,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> Result<(String, String), String> {
        let Some(signed_origin) = self.api_origin() else {
            return Err(
                "Sign in to your Sikemux account to use this OAuth integration.".to_owned(),
            );
        };
        let requested = origin.trim_end_matches('/');
        let signed = signed_origin.trim_end_matches('/');
        if requested != signed {
            return Err(format!(
                "Refusing to send Sikemux host credentials to OAuth broker origin {requested} (signed in to {signed})"
            ));
        }
        self.sign(method, path, body)
    }
}

pub trait Plugins: Send + Sync {
    fn manifests(&self) -> Vec<&Manifest>;
    fn set_disabled(&self, ids: Vec<String>);
    fn disabled(&self) -> Vec<String>;
    /// Hands a waiting browser sign-in the address the browser came back to on
    /// another machine.
    fn relay_sign_in(&self, landed: &str) -> Result<(), String>;
    fn offers_agent_tools(&self, plugin: &str) -> bool;
    /// What the plugins set for an agent or terminal started in `project`.
    fn agent_environment(&self, project: &Path) -> BTreeMap<String, String>;
    fn call<'a>(&'a self, plugin: &'a str, method: &'a str, params: Value) -> Answer<'a, Value>;
    /// Runs until the stream ends. Dropping the answer stops it.
    fn stream<'a>(
        &'a self,
        plugin: &'a str,
        method: &'a str,
        params: Value,
        sink: Sink,
    ) -> Answer<'a, ()>;
    /// The tools an agent in a repository with these git remotes is offered.
    fn agent_tools<'a>(&'a self, remotes: &'a [String]) -> Listing<'a>;
    /// The tool an agent knows by `name`, when the person approves each call to it.
    fn gated(&self, name: &str) -> Option<Gated>;
    fn call_agent_tool<'a>(&'a self, name: &'a str, arguments: Value) -> Answer<'a, Value>;
    /// The first plugin's credential for one command against `ask.remote`, made for the caller
    /// `vault::as_caller` set, so the vault logs the use with the agent's name.
    fn credential<'a>(&'a self, _ask: Ask) -> Answer<'a, Option<Credential>> {
        Box::pin(async { Ok(None) })
    }
    fn revoke<'a>(&'a self, _remote: &'a str, _secret: String) -> Answer<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    /// Merges as the agents' own identity on `remote`; false when they have none there.
    fn merge_as_agents<'a>(&'a self, _remote: &'a str, _merge: Merge) -> Answer<'a, bool> {
        Box::pin(async { Ok(false) })
    }
    /// Who the core pushes to `remote` as, when a plugin can push there. Answers at once.
    fn acts_as(&self, _remote: &str) -> Option<Acting> {
        None
    }
    /// Each plugin's sign-ins, for the account vault, with the folder the plugin keeps them in.
    fn vault_books(
        &self,
    ) -> Vec<(
        String,
        PathBuf,
        &'static dyn sikemux_plugin_api::vault::Book,
    )> {
        Vec::new()
    }
    /// Remote MCP connectors (curated presets and user-added Streamable HTTP servers).
    fn remote_listed<'a>(
        &'a self,
        _setting_up: bool,
    ) -> Pin<Box<dyn Future<Output = Vec<sikemux_view::plugins::Listed>> + Send + 'a>> {
        Box::pin(async { Vec::new() })
    }
    /// Resolves a Remote MCP connector by id, slug, or display name to `(id, name)`.
    fn remote_lookup(&self, _named: &str) -> Option<(String, String)> {
        None
    }
    /// Display names of known Remote MCP connectors.
    fn remote_names(&self) -> Vec<String> {
        Vec::new()
    }
    /// Configured Remote MCP connectors as `(plugin_id, display_name)` pairs
    /// (excludes unconfigured curated presets).
    fn configured_remotes(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    /// Whether `plugin` is handled by the Remote MCP connector engine.
    fn is_remote_mcp(&self, _plugin: &str) -> bool {
        false
    }
    /// Provides the signed-in host signer for authenticated calls to the Sikemux API.
    fn set_host_api_signer(&self, _signer: Arc<dyn HostApiSigner>) {}
    /// Connected Remote MCP mail accounts (`mcp.gmail`, `mcp.outlook`, and `:*`) with Space scope.
    fn remote_mail_accounts(
        &self,
        _space_scope: Option<&sikemux_view::plugins::RemoteSpaceScope>,
    ) -> Vec<ConnectedMailAccount> {
        Vec::new()
    }
    /// Connected Microsoft 365 accounts (`mcp.outlook`, `mcp.microsoft_calendar`, `mcp.onedrive`).
    fn remote_m365_accounts(
        &self,
        _space_scope: Option<&sikemux_view::plugins::RemoteSpaceScope>,
    ) -> Vec<ConnectedM365Account> {
        Vec::new()
    }
    /// Returns a fresh OAuth/Bearer access token for a connected Remote MCP account.
    fn remote_fresh_access_token<'a>(&'a self, _plugin_id: &'a str) -> Answer<'a, String> {
        Box::pin(async {
            Err(PluginFailure::new(
                "remote_mcp",
                FailureCategory::Unconfigured,
                "Remote MCP token provider is not available",
            ))
        })
    }
    /// Forces a coalesced OAuth refresh for a connected Remote MCP account after an upstream 401.
    fn remote_force_refresh_access_token<'a>(
        &'a self,
        _plugin_id: &'a str,
        _failed_token: Option<&'a str>,
    ) -> Answer<'a, String> {
        Box::pin(async {
            Err(PluginFailure::new(
                "remote_mcp",
                FailureCategory::Unconfigured,
                "Remote MCP token provider is not available",
            ))
        })
    }
}

/// The plugins the binary that runs the core provides. They live as long as
/// the process does.
#[derive(Clone, Copy)]
pub struct Provided(pub &'static dyn Plugins);

impl std::fmt::Debug for Provided {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Provided")
    }
}

/// The plugins this core was started with, none in tests.
pub fn provided(core: &Core) -> Option<Provided> {
    core.plugins()
}

pub fn plugins(core: &Core, plugin: &str) -> Result<&'static dyn Plugins, PluginFailure> {
    present(provided(core), plugin)
}

pub fn present(
    plugins: Option<Provided>,
    plugin: &str,
) -> Result<&'static dyn Plugins, PluginFailure> {
    plugins.map(|provided| provided.0).ok_or_else(|| {
        PluginFailure::new(
            plugin,
            FailureCategory::NotInstalled,
            format!("Sikemux's {plugin} plugin is not available to its background process"),
        )
    })
}

pub async fn call(
    core: &Core,
    plugin: &str,
    method: &str,
    params: Value,
) -> Result<Value, PluginFailure> {
    call_on(provided(core), plugin, method, params).await
}

/// Calls `method` of `plugin` among `plugins`, for what holds them without the core.
pub async fn call_on(
    plugins: Option<Provided>,
    plugin: &str,
    method: &str,
    params: Value,
) -> Result<Value, PluginFailure> {
    present(plugins, plugin)?.call(plugin, method, params).await
}

/// A credential for one command against `ask.remote`, for the caller `vault::as_caller` set.
pub async fn credential(core: &Core, ask: Ask) -> Result<Option<Credential>, PluginFailure> {
    match provided(core) {
        Some(Provided(plugins)) => plugins.credential(ask).await,
        None => Ok(None),
    }
}

/// Merges a pull request as the agents' own identity, for the caller `vault::as_caller` set.
/// False when they have none on `remote`.
pub async fn merge_as_agents(
    core: &Core,
    remote: &str,
    merge: Merge,
) -> Result<bool, PluginFailure> {
    match provided(core) {
        Some(Provided(plugins)) => plugins.merge_as_agents(remote, merge).await,
        None => Ok(false),
    }
}

pub fn acts_as(core: &Core, remote: &str) -> Option<Acting> {
    provided(core)?.0.acts_as(remote)
}

pub fn manifests(core: &Core) -> Vec<&'static Manifest> {
    provided(core)
        .map(|Provided(plugins)| plugins.manifests())
        .unwrap_or_default()
}

pub fn manifest(core: &Core, plugin: &str) -> Option<&'static Manifest> {
    manifests(core)
        .into_iter()
        .find(|manifest| manifest.id == plugin)
}

/// Whether `failure` means the connector is signed out or its credentials expired
/// (strictly excluding 403 Forbidden / ACL errors).
pub fn is_signed_out(failure: &PluginFailure) -> bool {
    matches!(
        failure.category,
        FailureCategory::Unconfigured | FailureCategory::Auth
    ) || matches!(failure.status, Some(401))
}

/// An agent cannot sign in on the person's behalf, so a signed-out plugin says
/// who can fix it and where.
pub fn explain(failure: &PluginFailure) -> String {
    if is_signed_out(failure) {
        format!(
            "{} is not signed in ({}). Call sign_in with it and why you need it, then end your turn: Sikemux tells you once the person signed in. Do not switch to another tool or MCP server for it.",
            failure.plugin, failure.message
        )
    } else {
        format!("{}: {}", failure.plugin, failure.message)
    }
}
