//! Mail account registry, Space-scope boundaries, and pluggable OAuth / Vault token resolution.
//!
//! Designed so `crates/sikemux-host/src/remote_mcp/` (PR 1) can plug in its multi-account Gmail
//! OAuth bearer token resolver in ~5 lines via `core.mail().set_token_provider(...)` without this
//! PR touching `remote_mcp/`.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sikemux_calls::vault::VaultEntryDetail;
use sikemux_process::sync::Locked;

use crate::server::parts::Parts;
use crate::server::Core;

const ACCOUNTS_FILE: &str = "mail-accounts.json";

/// Pluggable OAuth bearer token resolver installed by the host (e.g., from `remote_mcp` / OS
/// keychain) for connected Gmail or OAuth-backed mail accounts.
pub trait MailTokenProvider: Send + Sync {
    fn resolve_bearer_token(
        &self,
        account_id: &str,
        remote_mcp_server_id: Option<&str>,
    ) -> Option<String>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MailSpaceScope {
    #[default]
    Home,
    Org {
        org_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MailBackend {
    Gmail {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote_mcp_server_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vault_entry_id: Option<String>,
    },
    ImapSmtp {
        imap_host: String,
        #[serde(default = "default_imap_port")]
        imap_port: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        smtp_host: Option<String>,
        #[serde(default = "default_smtp_port")]
        smtp_port: u16,
        #[serde(default = "default_true")]
        smtp_starttls: bool,
        #[serde(default = "default_mailbox")]
        mailbox: String,
        #[serde(default = "default_drafts_mailbox")]
        drafts_mailbox: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vault_entry_id: Option<String>,
        #[serde(default)]
        use_xoauth2: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote_mcp_server_id: Option<String>,
    },
}

fn default_imap_port() -> u16 {
    993
}

fn default_smtp_port() -> u16 {
    465
}

fn default_true() -> bool {
    true
}

fn default_mailbox() -> String {
    "INBOX".to_owned()
}

fn default_drafts_mailbox() -> String {
    "Drafts".to_owned()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailAccount {
    /// Opaque stable identifier (never a raw PII email address).
    pub id: String,
    /// Human-friendly opaque label such as `"personal"`, `"work"`, or `"support"`.
    pub alias: String,
    pub backend: MailBackend,
    #[serde(default)]
    pub space_scope: MailSpaceScope,
    /// Internal self-addresses used strictly for self-send filtering (never exposed in UI chrome).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub self_addresses: Vec<String>,
}

/// Safe public summary returned by `mail_accounts` and UI surfaces (zero PII email addresses).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailAccountSummary {
    pub id: String,
    pub alias: String,
    pub backend: String,
    pub space_scope: MailSpaceScope,
    pub supports_idle: bool,
    pub supports_send: bool,
    pub connected: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum ResolvedAuth {
    GmailBearer {
        access_token: String,
    },
    ImapSmtpPassword {
        username: String,
        password: String,
    },
    ImapSmtpXOAuth2 {
        username: String,
        access_token: String,
    },
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccountsFile {
    #[serde(default)]
    accounts: Vec<MailAccount>,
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
    name: String,
    #[serde(default)]
    connected: bool,
}

pub(crate) fn load_accounts(data_dir: Option<&Path>) -> Vec<MailAccount> {
    let mut accounts = load_configured_accounts(data_dir);
    let mut seen_ids: HashSet<String> = accounts.iter().map(|a| a.id.clone()).collect();
    let mut seen_servers: HashSet<String> = accounts
        .iter()
        .filter_map(|a| match &a.backend {
            MailBackend::Gmail {
                remote_mcp_server_id,
                ..
            }
            | MailBackend::ImapSmtp {
                remote_mcp_server_id,
                ..
            } => remote_mcp_server_id.clone(),
        })
        .collect();

    if let Some(dir) = data_dir {
        for discovered in discover_remote_mcp_gmail_accounts(dir) {
            let server_id = match &discovered.backend {
                MailBackend::Gmail {
                    remote_mcp_server_id,
                    ..
                } => remote_mcp_server_id.clone(),
                _ => None,
            };
            if seen_ids.contains(&discovered.id)
                || server_id.as_ref().is_some_and(|s| seen_servers.contains(s))
            {
                continue;
            }
            seen_ids.insert(discovered.id.clone());
            if let Some(sid) = server_id {
                seen_servers.insert(sid);
            }
            accounts.push(discovered);
        }
    }
    accounts
}

fn load_configured_accounts(data_dir: Option<&Path>) -> Vec<MailAccount> {
    let Some(dir) = data_dir else {
        return Vec::new();
    };
    let path = accounts_path(dir);
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    serde_json::from_slice::<AccountsFile>(&bytes)
        .map(|file| file.accounts)
        .unwrap_or_default()
}

fn accounts_path(data_dir: &Path) -> PathBuf {
    data_dir.join(ACCOUNTS_FILE)
}

fn discover_remote_mcp_gmail_accounts(data_dir: &Path) -> Vec<MailAccount> {
    let path = data_dir.join("plugins").join("remote_mcp.json");
    let Ok(bytes) = std::fs::read(&path) else {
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
        let slug = server.slug.to_ascii_lowercase();
        let name = server.name.to_ascii_lowercase();
        let is_gmail = slug == "gmail"
            || slug.starts_with("gmail_")
            || slug.starts_with("gmail-")
            || name.contains("gmail");
        if !is_gmail {
            continue;
        }
        let alias = sanitize_alias(if !server.name.is_empty() && !server.name.contains('@') {
            &server.name
        } else {
            &server.slug
        });
        out.push(MailAccount {
            id: format!("gmail:{}", server.id),
            alias,
            backend: MailBackend::Gmail {
                remote_mcp_server_id: Some(server.id.clone()),
                vault_entry_id: None,
            },
            space_scope: MailSpaceScope::Home,
            self_addresses: Vec::new(),
        });
    }
    out
}

/// Ensures an account alias never leaks raw email PII into UI chrome or summaries.
pub(crate) fn sanitize_alias(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "mail".to_owned();
    }
    if trimmed.contains('@') {
        return "mail-account".to_owned();
    }
    let cleaned: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' '))
        .take(32)
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "mail".to_owned()
    } else {
        cleaned.to_owned()
    }
}

pub(crate) fn resolve_account(core: &Core, selector: Option<&str>) -> Result<MailAccount, String> {
    let accounts = core.mail().list_accounts_internal(core);
    if accounts.is_empty() {
        return Err(
            "No mail account is configured yet. Connect Gmail in Settings -> Connectors or add an IMAP/SMTP account backed by Vault."
                .to_owned(),
        );
    }
    let Some(selector) = selector.map(str::trim).filter(|s| !s.is_empty()) else {
        if accounts.len() == 1 {
            return accounts
                .into_iter()
                .next()
                .ok_or_else(|| "no mail account found".to_owned());
        }
        let aliases: Vec<String> = accounts.iter().map(|a| a.alias.clone()).collect();
        return Err(format!(
            "Multiple mail accounts are configured ({}). Pass `account` with one of those aliases or ids.",
            aliases.join(", ")
        ));
    };
    if let Some(found) = accounts
        .iter()
        .find(|a| a.id == selector || a.alias.eq_ignore_ascii_case(selector))
    {
        return Ok(found.clone());
    }
    let aliases: Vec<String> = accounts.iter().map(|a| a.alias.clone()).collect();
    Err(format!(
        "Mail account `{selector}` was not found. Available accounts: {}",
        aliases.join(", ")
    ))
}

pub(crate) fn resolve_auth(core: &Core, account: &MailAccount) -> Result<ResolvedAuth, String> {
    match &account.backend {
        MailBackend::Gmail {
            remote_mcp_server_id,
            vault_entry_id,
        } => {
            if let Some(token) = core
                .mail()
                .resolve_provider_token(&account.id, remote_mcp_server_id.as_deref())
            {
                return Ok(ResolvedAuth::GmailBearer {
                    access_token: token,
                });
            }
            if let Some(entry_id) = vault_entry_id.as_deref() {
                let entry = read_vault_entry(core, entry_id)?;
                if let Some(token) = field_value(
                    &entry,
                    &["access_token", "oauth_token", "bearer_token", "token"],
                ) {
                    return Ok(ResolvedAuth::GmailBearer {
                        access_token: token,
                    });
                }
            }
            Err(format!(
                "No OAuth access token is available for Gmail account `{}`. Sign in to Gmail in Settings -> Connectors or configure a Vault token.",
                account.alias
            ))
        }
        MailBackend::ImapSmtp {
            vault_entry_id,
            use_xoauth2,
            remote_mcp_server_id,
            ..
        } => {
            let entry = vault_entry_id
                .as_deref()
                .map(|id| read_vault_entry(core, id))
                .transpose()?;
            let username = entry
                .as_ref()
                .and_then(|e| field_value(e, &["username", "email", "user", "login"]))
                .or_else(|| account.self_addresses.first().cloned())
                .ok_or_else(|| {
                    format!(
                        "Mail account `{}` is missing a username/email in its Vault entry.",
                        account.alias
                    )
                })?;
            if *use_xoauth2 {
                if let Some(token) = core
                    .mail()
                    .resolve_provider_token(&account.id, remote_mcp_server_id.as_deref())
                    .or_else(|| {
                        entry.as_ref().and_then(|e| {
                            field_value(e, &["access_token", "oauth_token", "bearer_token"])
                        })
                    })
                {
                    return Ok(ResolvedAuth::ImapSmtpXOAuth2 {
                        username,
                        access_token: token,
                    });
                }
                return Err(format!(
                    "Mail account `{}` requires XOAUTH2, but no OAuth bearer token is available.",
                    account.alias
                ));
            }
            let password = entry
                .as_ref()
                .and_then(|e| field_value(e, &["app_password", "password", "secret", "pass"]))
                .ok_or_else(|| {
                    format!(
                        "Mail account `{}` requires an app password in its Vault entry.",
                        account.alias
                    )
                })?;
            Ok(ResolvedAuth::ImapSmtpPassword { username, password })
        }
    }
}

pub(crate) fn account_summary(core: &Core, account: &MailAccount) -> MailAccountSummary {
    let (backend, supports_idle, supports_send) = match &account.backend {
        MailBackend::Gmail { .. } => ("gmail".to_owned(), false, true),
        MailBackend::ImapSmtp { smtp_host, .. } => {
            ("imap_smtp".to_owned(), true, smtp_host.is_some())
        }
    };
    let connected = resolve_auth(core, account).is_ok();
    MailAccountSummary {
        id: account.id.clone(),
        alias: sanitize_alias(&account.alias),
        backend,
        space_scope: account.space_scope.clone(),
        supports_idle,
        supports_send,
        connected,
    }
}

fn read_vault_entry(core: &Core, entry_id: &str) -> Result<VaultEntryDetail, String> {
    let mut store = core.agent_vault().store.locked();
    store.get(entry_id, true)
}

fn field_value(entry: &VaultEntryDetail, keys: &[&str]) -> Option<String> {
    for want in keys {
        if let Some(val) = entry
            .fields
            .iter()
            .find(|f| f.key.eq_ignore_ascii_case(want))
            .and_then(|f| f.value.as_deref())
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            return Some(val.to_owned());
        }
    }
    None
}
