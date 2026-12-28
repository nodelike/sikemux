//! Microsoft 365 account discovery, Space-scope boundaries, and OAuth token resolution.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sikemux_view::plugins::RemoteSpaceScope;

use crate::server::mail::auth::sanitize_alias;
use crate::server::parts::Parts;
use crate::server::plugins::Provided;
use crate::server::Core;

const ACCOUNTS_FILE: &str = "m365-accounts.json";

/// Pluggable bearer token resolver (used by tests or custom host adapters).
pub trait M365TokenProvider: Send + Sync {
    fn resolve_bearer_token(
        &self,
        account_id: &str,
        remote_mcp_server_id: Option<&str>,
    ) -> Option<String>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum M365Service {
    Outlook,
    Calendar,
    Files,
}

impl M365Service {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Outlook => "outlook",
            Self::Calendar => "microsoft_calendar",
            Self::Files => "onedrive",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum M365SpaceScope {
    #[default]
    Home,
    Org {
        org_id: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct M365Account {
    pub id: String,
    pub alias: String,
    pub service: M365Service,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_mcp_server_id: Option<String>,
    #[serde(default)]
    pub space_scope: M365SpaceScope,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
}

/// Safe public summary returned by `m365_accounts` (zero PII email addresses).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct M365AccountSummary {
    pub id: String,
    pub alias: String,
    pub service: String,
    pub space_scope: M365SpaceScope,
    pub connected: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccountsFile {
    #[serde(default)]
    accounts: Vec<M365Account>,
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
    name: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    oauth_broker: Option<String>,
    #[serde(default)]
    account_slug: Option<String>,
    #[serde(default)]
    account_label: Option<String>,
    #[serde(default)]
    space_scope: RemoteSpaceScope,
    #[serde(default)]
    connected: bool,
}

fn map_space_scope(scope: &RemoteSpaceScope) -> M365SpaceScope {
    match scope {
        RemoteSpaceScope::Home => M365SpaceScope::Home,
        RemoteSpaceScope::Org { org_id } => M365SpaceScope::Org {
            org_id: org_id.clone(),
        },
    }
}

fn infer_service(
    plugin_id: &str,
    preset: Option<&str>,
    slug: &str,
    url: &str,
) -> Option<M365Service> {
    let p = preset.unwrap_or("").to_ascii_lowercase();
    let s = slug.to_ascii_lowercase();
    if plugin_id == "mcp.microsoft_calendar"
        || plugin_id.starts_with("mcp.microsoft_calendar:")
        || p == "microsoft_calendar"
        || s.starts_with("microsoft_calendar")
        || url.contains("/calendar")
    {
        return Some(M365Service::Calendar);
    }
    if plugin_id == "mcp.onedrive"
        || plugin_id.starts_with("mcp.onedrive:")
        || p == "onedrive"
        || s.starts_with("onedrive")
        || url.contains("/drive")
    {
        return Some(M365Service::Files);
    }
    if plugin_id == "mcp.outlook"
        || plugin_id.starts_with("mcp.outlook:")
        || p == "outlook"
        || s.starts_with("outlook")
        || url.contains("/messages")
    {
        return Some(M365Service::Outlook);
    }
    None
}

pub(crate) fn load_accounts(core: &Core, data_dir: Option<&Path>) -> Vec<M365Account> {
    let mut accounts = load_configured_accounts(data_dir);
    let mut seen_ids: HashSet<String> = accounts.iter().map(|a| a.id.clone()).collect();
    let mut seen_servers: HashSet<String> = accounts
        .iter()
        .filter_map(|a| a.remote_mcp_server_id.clone())
        .collect();

    let mut discovered = Vec::new();
    if let Some(Provided(plugins)) = core.config().plugins {
        for connected in plugins.remote_m365_accounts(None) {
            let service = infer_service(
                &connected.plugin_id,
                Some(&connected.preset),
                &connected.slug,
                "",
            )
            .unwrap_or(M365Service::Files);
            let alias = sanitize_alias(
                if !connected.label.is_empty() && !connected.label.contains('@') {
                    &connected.label
                } else {
                    &connected.slug
                },
            );
            discovered.push(M365Account {
                id: format!("m365:{}", connected.plugin_id),
                alias,
                service,
                remote_mcp_server_id: Some(connected.plugin_id),
                space_scope: map_space_scope(&connected.space_scope),
                scopes: Vec::new(),
            });
        }
    }
    if discovered.is_empty() {
        if let Some(dir) = data_dir {
            discovered = discover_from_disk(dir);
        }
    }

    for item in discovered {
        if seen_ids.contains(&item.id)
            || item
                .remote_mcp_server_id
                .as_ref()
                .is_some_and(|sid| seen_servers.contains(sid))
        {
            continue;
        }
        seen_ids.insert(item.id.clone());
        if let Some(sid) = item.remote_mcp_server_id.clone() {
            seen_servers.insert(sid);
        }
        accounts.push(item);
    }
    accounts
}

fn load_configured_accounts(data_dir: Option<&Path>) -> Vec<M365Account> {
    let Some(dir) = data_dir else {
        return Vec::new();
    };
    let Ok(bytes) = std::fs::read(dir.join(ACCOUNTS_FILE)) else {
        return Vec::new();
    };
    serde_json::from_slice::<AccountsFile>(&bytes)
        .map(|f| f.accounts)
        .unwrap_or_default()
}

fn discover_from_disk(data_dir: &Path) -> Vec<M365Account> {
    let Ok(bytes) = std::fs::read(data_dir.join("plugins").join("remote_mcp.json")) else {
        return Vec::new();
    };
    let Ok(parsed) = serde_json::from_slice::<RemoteMcpFile>(&bytes) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for server in parsed.servers.values() {
        if !server.connected {
            continue;
        }
        let is_ms_broker = server
            .oauth_broker
            .as_deref()
            .is_some_and(|b| b.eq_ignore_ascii_case("microsoft"));
        let Some(service) = infer_service(
            &server.id,
            server.preset.as_deref(),
            &server.slug,
            &server.url,
        )
        .or_else(|| {
            (is_ms_broker || server.url.contains("graph.microsoft.com"))
                .then_some(M365Service::Files)
        }) else {
            continue;
        };
        let raw_label = server
            .account_label
            .as_deref()
            .filter(|s| !s.trim().is_empty() && !s.contains('@'))
            .or_else(|| {
                server
                    .account_slug
                    .as_deref()
                    .filter(|s| !s.trim().is_empty() && !s.contains('@'))
            })
            .or_else(|| {
                (!server.name.is_empty() && !server.name.contains('@'))
                    .then_some(server.name.as_str())
            })
            .unwrap_or(&server.slug);
        out.push(M365Account {
            id: format!("m365:{}", server.id),
            alias: sanitize_alias(raw_label),
            service,
            remote_mcp_server_id: Some(server.id.clone()),
            space_scope: map_space_scope(&server.space_scope),
            scopes: Vec::new(),
        });
    }
    out
}

fn account_supports_service(account: &M365Account, wanted: M365Service) -> bool {
    if account.service == wanted {
        return true;
    }
    let scope_matches = |prefix: &str| {
        account
            .scopes
            .iter()
            .any(|s| s.to_ascii_lowercase().contains(prefix))
    };
    match wanted {
        M365Service::Outlook => scope_matches("mail."),
        M365Service::Calendar => scope_matches("calendars."),
        M365Service::Files => scope_matches("files.") || scope_matches("sites."),
    }
}

pub(crate) fn resolve_account(
    core: &Core,
    service: M365Service,
    selector: Option<&str>,
) -> Result<M365Account, String> {
    let all = core.m365().list_accounts_internal(core);
    if all.is_empty() {
        return Err(
            "No Microsoft 365 account is connected yet. Connect Outlook Mail, Microsoft Calendar, or OneDrive & SharePoint in Settings -> Connectors."
                .to_owned(),
        );
    }

    if let Some(sel) = selector.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(found) = all.iter().find(|a| {
            a.id == sel
                || a.alias.eq_ignore_ascii_case(sel)
                || a.remote_mcp_server_id
                    .as_deref()
                    .is_some_and(|sid| sid.eq_ignore_ascii_case(sel))
        }) {
            return Ok(found.clone());
        }
        let aliases: Vec<String> = all.iter().map(|a| a.alias.clone()).collect();
        return Err(format!(
            "Microsoft 365 account `{sel}` was not found. Available accounts: {}",
            aliases.join(", ")
        ));
    }

    let mut matching: Vec<M365Account> = all
        .into_iter()
        .filter(|a| account_supports_service(a, service))
        .collect();
    match matching.len() {
        0 => Err(format!(
            "No connected Microsoft 365 account with `{}` access. Connect `{}` in Settings -> Connectors.",
            service.as_str(),
            service.as_str()
        )),
        1 => matching.pop().ok_or_else(|| "missing Microsoft 365 account".to_owned()),
        _ => {
            let aliases: Vec<String> = matching.iter().map(|a| a.alias.clone()).collect();
            Err(format!(
                "Multiple Microsoft 365 accounts support `{}` ({}). Pass `account` with one of those aliases or ids.",
                service.as_str(),
                aliases.join(", ")
            ))
        }
    }
}

pub(crate) async fn resolve_bearer_token(
    core: &Core,
    account: &M365Account,
) -> Result<String, String> {
    if let Some(token) = core
        .m365()
        .resolve_provider_token(&account.id, account.remote_mcp_server_id.as_deref())
    {
        if !token.trim().is_empty() {
            return Ok(token);
        }
    }
    if let (Some(server_id), Some(Provided(plugins))) = (
        account.remote_mcp_server_id.as_deref(),
        core.config().plugins,
    ) {
        match plugins.remote_fresh_access_token(server_id).await {
            Ok(token) if !token.trim().is_empty() => return Ok(token),
            Ok(_) => {}
            Err(err) => {
                return Err(format!(
                    "Could not obtain OAuth access token for Microsoft 365 account `{}`: {}",
                    account.alias, err.message
                ));
            }
        }
    }
    Err(format!(
        "No OAuth access token is available for Microsoft 365 account `{}`. Sign in via Settings -> Connectors.",
        account.alias
    ))
}

pub(crate) async fn force_refresh_token(
    core: &Core,
    account: &M365Account,
    failed_token: &str,
) -> Option<String> {
    let server_id = account.remote_mcp_server_id.as_deref()?;
    let Provided(plugins) = core.config().plugins?;
    plugins
        .remote_force_refresh_access_token(server_id, Some(failed_token))
        .await
        .ok()
        .filter(|t| !t.trim().is_empty())
}

pub(crate) fn is_unauthorized(err: &str) -> bool {
    err.contains("returned HTTP 401")
}

pub(crate) fn account_summary(core: &Core, account: &M365Account) -> M365AccountSummary {
    let has_override = core
        .m365()
        .resolve_provider_token(&account.id, account.remote_mcp_server_id.as_deref())
        .is_some();
    let has_remote = account.remote_mcp_server_id.as_deref().is_some_and(|sid| {
        core.config().plugins.is_some_and(|Provided(plugins)| {
            plugins
                .remote_m365_accounts(None)
                .iter()
                .any(|a| a.plugin_id == sid)
        })
    });
    M365AccountSummary {
        id: account.id.clone(),
        alias: account.alias.clone(),
        service: account.service.as_str().to_owned(),
        space_scope: account.space_scope.clone(),
        connected: has_override || has_remote,
    }
}
