//! Microsoft 365 Graph backend (`m365.accounts`, `m365.calendar.events`, `m365.calendar.create`,
//! `m365.files.list`, `m365.files.read`) reusing the Microsoft OAuth broker and Sikemux trust kernel.
//!
//! Security invariants:
//! - Hard-blocked during `ExternalChatTaint` turns.
//! - Every read marks the calling agent tainted (`taint.mark_untrusted` + `mark_org` for Org accounts)
//!   and wraps external content in a per-call nonce-bounded `<untrusted_m365>` envelope.
//! - Graph IDs and OneDrive/SharePoint paths are strictly validated against traversal/injection.
//! - File downloads enforce strict size caps (metadata + Content-Length + streaming) and validate
//!   every redirect hop through `egress_proxy` SSRF/DNS-pinning while stripping `Authorization`
//!   across origins.

pub(crate) mod auth;
pub(crate) mod calendar;
pub(crate) mod files;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use serde_json::{json, Value};
use uuid::Uuid;

use crate::cli::protocol::HarnessRequest;
use crate::server::egress_proxy::{self, EgressCheckInput};
use crate::server::mail::sanitize::{sanitize_plain_text, strip_invisible_unicode};
use crate::server::parts::Parts;
use crate::server::space::taint::WriteTarget;
use crate::server::Core;

pub use auth::{M365Account, M365AccountSummary, M365Service, M365SpaceScope, M365TokenProvider};

pub(crate) struct M365 {
    data_dir: Option<PathBuf>,
    token_provider: RwLock<Option<Arc<dyn M365TokenProvider>>>,
    http: OnceLock<reqwest::Client>,
}

impl M365 {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self {
            data_dir: data_dir.map(Path::to_path_buf),
            token_provider: RwLock::new(None),
            http: OnceLock::new(),
        }
    }

    pub(crate) fn set_token_provider(&self, provider: Arc<dyn M365TokenProvider>) {
        if let Ok(mut guard) = self.token_provider.write() {
            *guard = Some(provider);
        }
    }

    pub(crate) fn resolve_provider_token(
        &self,
        account_id: &str,
        remote_mcp_server_id: Option<&str>,
    ) -> Option<String> {
        let guard = self.token_provider.read().ok()?;
        guard
            .as_ref()?
            .resolve_bearer_token(account_id, remote_mcp_server_id)
    }

    pub(crate) fn http(&self) -> &reqwest::Client {
        self.http.get_or_init(|| {
            let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
    }

    pub(crate) fn list_accounts_internal(&self, core: &Core) -> Vec<M365Account> {
        auth::load_accounts(core, self.data_dir.as_deref())
    }
}

/// Installs the host OAuth token provider for Microsoft 365 accounts on a running `Core`.
pub fn set_token_provider(core: &Core, provider: Arc<dyn M365TokenProvider>) {
    core.m365().set_token_provider(provider);
}

pub(crate) async fn dispatch_tool(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    if let Some(agent_id) = request.agent_id.as_deref() {
        core.space().taint().check_external_chat_tool_with_access(
            agent_id,
            &request.project,
            &request.method,
            &request.params,
            crate::server::space::taint::ExternalChatToolAccess::default(),
        )?;
    }
    if !matches!(
        request.method.as_str(),
        "microsoft.accounts" | "m365.accounts"
    ) {
        let http_method = if matches!(
            request.method.as_str(),
            "microsoft.calendar.create" | "m365.calendar.create"
        ) {
            &hyper::Method::POST
        } else {
            &hyper::Method::GET
        };
        check_graph_egress(core, request.agent_id.as_deref(), http_method, "/v1.0/me")?;
    }
    match request.method.as_str() {
        "microsoft.accounts" | "m365.accounts" => tool_accounts(core),
        "microsoft.calendar.events" | "m365.calendar.events" => {
            calendar::tool_events(core, request).await
        }
        "microsoft.calendar.create" | "m365.calendar.create" => {
            calendar::tool_create(core, request).await
        }
        "microsoft.files.list" | "m365.files.list" => files::tool_list(core, request).await,
        "microsoft.files.read" | "m365.files.read" => files::tool_read(core, request).await,
        other => Err(format!("unknown Microsoft 365 tool method `{other}`")),
    }
}

pub(crate) fn check_graph_egress(
    core: &Core,
    agent_id: Option<&str>,
    method: &hyper::Method,
    path_and_query: &str,
) -> Result<(), String> {
    let taint = agent_id
        .map(|id| core.space().taint().state(id))
        .unwrap_or_default();
    let org_policy = agent_id
        .and_then(|id| crate::server::exec_policy::resolve_policy_for_agent(core, id))
        .unwrap_or_default();
    let approved_hosts = HashSet::new();
    let empty = hyper::HeaderMap::new();
    egress_proxy::evaluate_egress_policy(&EgressCheckInput {
        host: "graph.microsoft.com",
        port: 443,
        method,
        path_and_query,
        headers: &empty,
        taint: &taint,
        org_policy: &org_policy,
        approved_hosts: &approved_hosts,
    })
}

fn tool_accounts(core: &Core) -> Result<Value, String> {
    let connected_remote_ids: HashSet<String> = core
        .config()
        .plugins
        .map(|crate::server::plugins::Provided(plugins)| {
            plugins
                .remote_m365_accounts(None)
                .into_iter()
                .map(|a| a.plugin_id)
                .collect()
        })
        .unwrap_or_default();
    let accounts: Vec<M365AccountSummary> = core
        .m365()
        .list_accounts_internal(core)
        .iter()
        .map(|account| auth::account_summary(core, account, &connected_remote_ids))
        .collect();
    Ok(json!({ "accounts": accounts }))
}

pub(crate) fn mark_m365_read_taint(
    core: &Core,
    agent_id: Option<&str>,
    account: &M365Account,
    source: &str,
) {
    let Some(agent_id) = agent_id else {
        return;
    };
    core.space()
        .taint()
        .mark_untrusted(agent_id, &format!("{source}:{}", account.alias));
    if let M365SpaceScope::Org { org_id } = &account.space_scope {
        core.space().taint().mark_org(agent_id, org_id);
    }
}

pub(crate) fn check_m365_space_boundary(
    core: &Core,
    agent_id: Option<&str>,
    account: &M365Account,
) -> Result<(), String> {
    let target = match &account.space_scope {
        M365SpaceScope::Home => WriteTarget::Personal,
        M365SpaceScope::Org { org_id } => WriteTarget::Org { org_id },
    };
    core.space().taint().check_space_boundary_write(
        agent_id,
        None,
        None,
        target,
        crate::server::space::taint::is_multi_org(core),
    )
}

/// Wraps external Microsoft 365 content (calendar descriptions, file contents, listings) in a
/// per-call nonce-delimited `<untrusted_m365>` envelope that neutralizes breakout attempts.
pub(crate) fn wrap_untrusted_m365(kind: &str, account: &str, resource: &str, body: &str) -> String {
    let nonce_full = Uuid::new_v4().simple().to_string();
    let nonce = nonce_full.get(..16).unwrap_or(&nonce_full);
    let safe_kind = escape_attr(&strip_invisible_unicode(kind));
    let safe_account = escape_attr(&strip_invisible_unicode(account));
    let safe_resource = escape_attr(&strip_invisible_unicode(resource));
    let cleaned = sanitize_plain_text(body);
    let safe_body = neutralize_envelope_tokens(&cleaned);
    format!(
        "<untrusted_m365 nonce=\"{nonce}\" kind=\"{safe_kind}\" account=\"{safe_account}\" resource=\"{safe_resource}\" trust=\"untrusted_external\">\n{safe_body}\n</untrusted_m365 nonce=\"{nonce}\">"
    )
}

fn escape_attr(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '"' => out.push('\''),
            '\r' | '\n' | '\t' => out.push(' '),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out.trim().chars().take(240).collect()
}

fn neutralize_envelope_tokens(body: &str) -> String {
    let mut current = body.to_owned();
    for (needle, replacement) in [
        ("untrusted_m365", "untrusted-m365"),
        ("untrusted_mail", "untrusted-mail"),
        ("untrusted_web", "untrusted-web"),
        ("untrusted_webhook", "untrusted-webhook"),
    ] {
        current = replace_ascii_case_insensitive(&current, needle, replacement);
    }
    current
}

fn replace_ascii_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    let n_bytes = needle.as_bytes();
    if n_bytes.is_empty() || haystack.len() < n_bytes.len() {
        return haystack.to_owned();
    }
    let mut out = String::with_capacity(haystack.len());
    let mut rest = haystack;
    while rest.len() >= n_bytes.len() {
        let h_bytes = rest.as_bytes();
        let found = (0..=(h_bytes.len() - n_bytes.len())).find(|&i| {
            h_bytes
                .get(i..i + n_bytes.len())
                .is_some_and(|slice| slice.eq_ignore_ascii_case(n_bytes))
        });
        let Some(idx) = found else {
            break;
        };
        out.push_str(rest.get(..idx).unwrap_or(""));
        out.push_str(replacement);
        rest = rest.get(idx + n_bytes.len()..).unwrap_or("");
    }
    out.push_str(rest);
    out
}

pub(crate) fn str_param<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(crate) fn required_str_param<'a>(params: &'a Value, key: &str) -> Result<&'a str, String> {
    str_param(params, key).ok_or_else(|| format!("`{key}` is required"))
}

pub(crate) fn string_list_param(params: &Value, key: &str) -> Result<Vec<String>, String> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(single)) => Ok(single
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()),
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("`{key}` entries must be nonempty strings"))?;
                out.push(s.to_owned());
            }
            Ok(out)
        }
        Some(_) => Err(format!("`{key}` must be a string or array of strings")),
    }
}

#[cfg(test)]
mod tests;
