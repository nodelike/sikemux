//! Provider-agnostic `mail` family subsystem (`accounts`, `search`, `thread`, `message`,
//! `draft`, `label`, `send`), backed by Gmail REST API or pure-Rust IMAP/SMTP.
//!
//! Security invariants enforced in core:
//! - Every inbound message body is sanitized (HTML/CSS/invisible-Unicode stripped) and wrapped in
//!   a per-call nonce-delimited `<untrusted_mail>` envelope.
//! - Every inbound read marks the calling agent tainted (`taint.mark_untrusted`).
//! - `mail.draft` checks Space boundary and Lethal-Trifecta egress taint (including attachments).
//! - `mail.send` ALWAYS checks Lethal-Trifecta egress taint, Home/Work Space boundary isolation,
//!   OutboundBudget, attachment SHA-256 integrity, and requires non-bypassable person confirmation
//!   (`propose_mail_send`) even in YOLO permission mode.

pub(crate) mod auth;
pub(crate) mod gmail;
pub(crate) mod imap;
pub(crate) mod mime;
pub(crate) mod outlook;
pub(crate) mod sanitize;
pub(crate) mod smtp;

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::cli::protocol::HarnessRequest;
use crate::server::changed::{ChangedCore, What};
use crate::server::parts::Parts;
use crate::server::space::taint::{canonical_org_key, WriteTarget};
use crate::server::Core;
use sikemux_process::files::{private_folder, private_options, real_path, write_atomic};
use sikemux_remote::server::workspace_state::WorkspaceParts;
use sikemux_repo::server::repo_state::RepoParts;

pub use auth::{MailAccount, MailAccountSummary, MailBackend, MailSpaceScope, MailTokenProvider};

use auth::{
    account_summary, force_refresh_gmail_token, is_gmail_unauthorized, load_accounts,
    resolve_account, resolve_auth, ResolvedAuth,
};
use imap::ImapAuth;
use mime::{
    build_rfc5322_message, build_rfc5322_message_for_smtp, extract_email_address, guess_mime_type,
    parse_raw_message, sanitize_attachment_filename, validate_mime_type, OutboundAttachment,
    OutboundMessage,
};
use sanitize::{wrap_untrusted_mail, EnvelopeMeta};
use smtp::SmtpAuth;

pub(crate) const MAX_INBOUND_ATTACHMENT_BYTES: usize = 15 * 1024 * 1024;
pub(crate) const MAX_OUTBOUND_ATTACHMENTS: usize = 10;
pub(crate) const MAX_OUTBOUND_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;
pub(crate) const MAX_OUTBOUND_TOTAL_ATTACHMENT_BYTES: usize = 18 * 1024 * 1024;
const TAINTED_ATTACHMENTS_FILE: &str = "mail-tainted-attachments.json";
const MAX_TAINTED_ATTACHMENT_RECORDS: usize = 5_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaintedAttachmentRecord {
    pub(crate) path: String,
    pub(crate) sha256: String,
    pub(crate) space_scope: MailSpaceScope,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaintedAttachmentStoreFile {
    #[serde(default)]
    records: Vec<TaintedAttachmentRecord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TaintedAttachmentMatch {
    pub(crate) is_tainted: bool,
    pub(crate) org_ids: Vec<String>,
}

pub(crate) struct Mail {
    data_dir: Option<PathBuf>,
    token_provider: RwLock<Option<Arc<dyn MailTokenProvider>>>,
    http: OnceLock<reqwest::Client>,
    tainted_attachments: RwLock<Vec<TaintedAttachmentRecord>>,
}

impl Mail {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let loaded = data_dir
            .and_then(|dir| std::fs::read(dir.join(TAINTED_ATTACHMENTS_FILE)).ok())
            .and_then(|bytes| {
                sikemux_base::json::from_slice::<TaintedAttachmentStoreFile>(&bytes).ok()
            })
            .map(|store| store.records)
            .unwrap_or_default();
        Self {
            data_dir: data_dir.map(Path::to_path_buf),
            token_provider: RwLock::new(None),
            http: OnceLock::new(),
            tainted_attachments: RwLock::new(loaded),
        }
    }

    pub(crate) fn record_tainted_attachment(
        &self,
        path: PathBuf,
        sha256: String,
        space_scope: MailSpaceScope,
    ) {
        let path_str = path.to_string_lossy().into_owned();
        let snapshot = if let Ok(mut guard) = self.tainted_attachments.write() {
            let record = TaintedAttachmentRecord {
                path: path_str,
                sha256,
                space_scope,
            };
            if !guard.contains(&record) {
                guard.push(record);
                if guard.len() > MAX_TAINTED_ATTACHMENT_RECORDS {
                    let excess = guard.len() - MAX_TAINTED_ATTACHMENT_RECORDS;
                    guard.drain(..excess);
                }
            }
            Some(guard.clone())
        } else {
            None
        };
        if let (Some(dir), Some(records)) = (self.data_dir.as_ref(), snapshot) {
            if let Ok(bytes) = serde_json::to_vec(&TaintedAttachmentStoreFile { records }) {
                let _ = write_atomic(&dir.join(TAINTED_ATTACHMENTS_FILE), &bytes, true);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn is_tainted_attachment_path(&self, core: &Core, canon_path: &Path) -> bool {
        let path_str = canon_path.to_string_lossy();
        if let Ok(guard) = self.tainted_attachments.read() {
            if guard.iter().any(|rec| rec.path == path_str.as_ref()) {
                return true;
            }
        }
        let sandbox = sandbox_attachments_root(core);
        if let Ok(canon_sandbox) = real_path(&sandbox) {
            if canon_path.starts_with(&canon_sandbox) {
                return true;
            }
        }
        false
    }

    pub(crate) fn tainted_attachment_match(
        &self,
        core: &Core,
        canon_path: &Path,
        sha256: &str,
    ) -> TaintedAttachmentMatch {
        let mut matched = TaintedAttachmentMatch::default();
        let path_str = canon_path.to_string_lossy();
        if let Ok(guard) = self.tainted_attachments.read() {
            for rec in guard.iter() {
                if rec.path == path_str.as_ref() || (!sha256.is_empty() && rec.sha256 == sha256) {
                    matched.is_tainted = true;
                    if let MailSpaceScope::Org { org_id } = &rec.space_scope {
                        let canonical = canonical_org_key(org_id);
                        if !canonical.is_empty() && !matched.org_ids.contains(&canonical) {
                            matched.org_ids.push(canonical);
                        }
                    }
                }
            }
        }
        let sandbox = sandbox_attachments_root(core);
        if let Ok(canon_sandbox) = real_path(&sandbox) {
            if canon_path.starts_with(&canon_sandbox) {
                matched.is_tainted = true;
            }
        }
        matched
    }

    /// Installs the host OAuth token provider (e.g. PR 1's multi-account `remote_mcp` token
    /// resolver).
    pub fn set_token_provider(&self, provider: Arc<dyn MailTokenProvider>) {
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
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
    }

    pub(crate) fn list_accounts_internal(&self, core: &Core) -> Vec<MailAccount> {
        load_accounts(core, self.data_dir.as_deref())
    }
}

/// Installs the host OAuth token provider (e.g. PR 1's multi-account `remote_mcp` token resolver)
/// on a running `Core`.
pub fn set_token_provider(core: &Core, provider: Arc<dyn MailTokenProvider>) {
    core.mail().set_token_provider(provider);
}

/// Marks `agent_id` untrusted if an incoming trigger/board/task letter carries an
/// `<untrusted_mail` or `<untrusted_webhook` envelope, closing board & Standing Work taint gaps.
pub(crate) fn taint_for_untrusted_envelope(core: &Core, agent_id: &str, text: &str) {
    if text.contains("<untrusted_mail") {
        core.space()
            .taint()
            .mark_untrusted(agent_id, "untrusted_mail_envelope");
        if let Some(account_alias) = extract_envelope_attr(text, "account") {
            let accounts = core.mail().list_accounts_internal(core);
            if let Some(account) = accounts
                .iter()
                .find(|a| a.alias.eq_ignore_ascii_case(account_alias) || a.id == account_alias)
            {
                if let MailSpaceScope::Org { org_id } = &account.space_scope {
                    core.space().taint().mark_org(agent_id, org_id);
                }
            }
        }
    }
    if text.contains("<untrusted_webhook") {
        core.space()
            .taint()
            .mark_untrusted(agent_id, "untrusted_webhook_envelope");
    }
    if text.contains("<untrusted_m365") {
        core.space()
            .taint()
            .mark_untrusted(agent_id, "untrusted_m365_envelope");
    }
    if text.contains("<untrusted_web") {
        core.space()
            .taint()
            .mark_untrusted(agent_id, "untrusted_web_envelope");
    }
}

fn extract_envelope_attr<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let start_tag = text.find("<untrusted_mail")?;
    let tail = text.get(start_tag..)?;
    let end_tag = tail.find('>')?;
    let header = tail.get(..end_tag)?;
    let needle = format!("{key}=\"");
    let pos = header.find(&needle)?;
    let after = header.get(pos + needle.len()..)?;
    let close = after.find('"')?;
    after.get(..close)
}

pub(crate) async fn dispatch_tool(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let fut: std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Value, String>> + Send + '_>,
    > = match request.method.as_str() {
        "mail.accounts" => return tool_accounts(core),
        "mail.search" => Box::pin(tool_search(core, request)),
        "mail.thread" => Box::pin(tool_thread(core, request)),
        "mail.message" => Box::pin(tool_message(core, request)),
        "mail.attachment" => Box::pin(tool_attachment(core, request)),
        "mail.draft" => Box::pin(tool_draft(core, request)),
        "mail.label" => Box::pin(tool_label(core, request)),
        "mail.send" => Box::pin(tool_send(core, request)),
        other => return Err(format!("unknown mail tool method `{other}`")),
    };
    fut.await
}

fn tool_accounts(core: &Core) -> Result<Value, String> {
    let accounts: Vec<MailAccountSummary> = core
        .mail()
        .list_accounts_internal(core)
        .iter()
        .map(|account| account_summary(core, account))
        .collect();
    Ok(json!({ "accounts": accounts }))
}

fn check_mail_egress(
    core: &Core,
    agent_id: Option<&str>,
    backend: &MailBackend,
    is_smtp_send: bool,
    method: &hyper::Method,
    path_and_query: &str,
) -> Result<(), String> {
    let taint = agent_id
        .map(|id| core.space().taint().state(id))
        .unwrap_or_default();
    let org_policy = agent_id
        .and_then(|id| crate::server::exec_policy::resolve_policy_for_agent(core, id))
        .unwrap_or_default();
    check_mail_egress_with_policy(
        backend,
        is_smtp_send,
        method,
        path_and_query,
        &taint,
        &org_policy,
    )
}

fn check_mail_egress_with_policy(
    backend: &MailBackend,
    is_smtp_send: bool,
    method: &hyper::Method,
    path_and_query: &str,
    taint: &crate::server::space::taint::TaintState,
    org_policy: &sikemux_drivers::policy::OrgAutonomyPolicy,
) -> Result<(), String> {
    let (host, port) = match backend {
        MailBackend::Gmail { .. } => ("gmail.googleapis.com", 443u16),
        MailBackend::MicrosoftGraph { .. } => ("graph.microsoft.com", 443u16),
        MailBackend::ImapSmtp {
            imap_host,
            imap_port,
            smtp_host,
            smtp_port,
            ..
        } => {
            if is_smtp_send {
                (smtp_host.as_deref().unwrap_or(imap_host), *smtp_port)
            } else {
                (imap_host.as_str(), *imap_port)
            }
        }
    };
    let approved_hosts = std::collections::HashSet::new();
    let empty = hyper::HeaderMap::new();
    crate::server::egress_proxy::evaluate_egress_policy(
        &crate::server::egress_proxy::EgressCheckInput {
            host,
            port,
            method,
            path_and_query,
            headers: &empty,
            taint,
            org_policy,
            approved_hosts: &approved_hosts,
        },
    )
}

async fn tool_search(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let account = resolve_account(core, str_param(&request.params, "account"))?;
    check_mail_egress(
        core,
        request.agent_id.as_deref(),
        &account.backend,
        false,
        &hyper::Method::GET,
        "/messages",
    )?;
    let query = str_param(&request.params, "query").unwrap_or("in:inbox");
    let limit = request
        .params
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(20)
        .clamp(1, 50) as usize;
    let auth = resolve_auth(core, &account).await?;

    let items: Vec<Value> = match (&account.backend, auth) {
        (MailBackend::Gmail { .. }, ResolvedAuth::GmailBearer { access_token }) => {
            let msgs = match gmail::search_messages(core.mail().http(), &access_token, query, limit)
                .await
            {
                Ok(msgs) => msgs,
                Err(err) if is_gmail_unauthorized(&err) => {
                    if let Some(refreshed) =
                        force_refresh_gmail_token(core, &account, &access_token).await
                    {
                        gmail::search_messages(core.mail().http(), &refreshed, query, limit).await?
                    } else {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            };
            msgs.into_iter()
                .map(|m| {
                    json!({
                        "id": m.id,
                        "threadId": m.thread_id,
                        "messageId": m.message_id,
                        "from": m.from,
                        "subject": m.subject,
                        "date": m.date,
                        "snippet": m.snippet,
                        "labels": m.labels,
                    })
                })
                .collect()
        }
        (
            MailBackend::MicrosoftGraph { .. },
            ResolvedAuth::MicrosoftGraphBearer { access_token },
        ) => {
            let msgs =
                match outlook::search_messages(core.mail().http(), &access_token, query, limit)
                    .await
                {
                    Ok(msgs) => msgs,
                    Err(err) if is_gmail_unauthorized(&err) => {
                        if let Some(refreshed) =
                            force_refresh_gmail_token(core, &account, &access_token).await
                        {
                            outlook::search_messages(core.mail().http(), &refreshed, query, limit)
                                .await?
                        } else {
                            return Err(err);
                        }
                    }
                    Err(err) => return Err(err),
                };
            msgs.into_iter()
                .map(|m| {
                    json!({
                        "id": m.id,
                        "threadId": m.thread_id,
                        "messageId": m.message_id,
                        "from": m.from,
                        "subject": m.subject,
                        "date": m.date,
                        "snippet": m.snippet,
                        "labels": m.labels,
                    })
                })
                .collect()
        }
        (
            MailBackend::ImapSmtp {
                imap_host,
                imap_port,
                mailbox,
                ..
            },
            ResolvedAuth::ImapSmtpPassword { username, password },
        ) => {
            imap_search_items(
                imap_host,
                *imap_port,
                mailbox,
                &ImapAuth::Login { username, password },
                query,
                limit,
            )
            .await?
        }
        (
            MailBackend::ImapSmtp {
                imap_host,
                imap_port,
                mailbox,
                ..
            },
            ResolvedAuth::ImapSmtpXOAuth2 {
                username,
                access_token,
            },
        ) => {
            imap_search_items(
                imap_host,
                *imap_port,
                mailbox,
                &ImapAuth::XOAuth2 {
                    username,
                    access_token,
                },
                query,
                limit,
            )
            .await?
        }
        _ => return Err("mail backend and credential type mismatch".to_owned()),
    };

    mark_mail_read_taint(core, request.agent_id.as_deref(), &account, "mail.search");
    Ok(json!({
        "account": account.alias,
        "count": items.len(),
        "messages": items,
    }))
}

async fn tool_message(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let account = resolve_account(core, str_param(&request.params, "account"))?;
    check_mail_egress(
        core,
        request.agent_id.as_deref(),
        &account.backend,
        false,
        &hyper::Method::GET,
        "/messages/get",
    )?;
    let id = required_message_id_param(&request.params)?;
    let auth = resolve_auth(core, &account).await?;

    let response = match (&account.backend, auth) {
        (MailBackend::Gmail { .. }, ResolvedAuth::GmailBearer { access_token }) => {
            let msg = match gmail::get_message(core.mail().http(), &access_token, id, "full").await
            {
                Ok(msg) => msg,
                Err(err) if is_gmail_unauthorized(&err) => {
                    if let Some(refreshed) =
                        force_refresh_gmail_token(core, &account, &access_token).await
                    {
                        gmail::get_message(core.mail().http(), &refreshed, id, "full").await?
                    } else {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            };
            let envelope = wrap_untrusted_mail(
                &EnvelopeMeta {
                    account: &account.alias,
                    message_id: msg.message_id.as_deref(),
                    from: &msg.from,
                    to: &msg.to,
                    subject: &msg.subject,
                    date: msg.date.as_deref(),
                },
                &msg.body_text,
            );
            json!({
                "account": account.alias,
                "id": msg.id,
                "threadId": msg.thread_id,
                "messageId": msg.message_id,
                "labels": msg.labels,
                "attachments": msg.attachments,
                "envelope": envelope,
            })
        }
        (
            MailBackend::MicrosoftGraph { .. },
            ResolvedAuth::MicrosoftGraphBearer { access_token },
        ) => {
            let msg = match outlook::get_message(core.mail().http(), &access_token, id).await {
                Ok(msg) => msg,
                Err(err) if is_gmail_unauthorized(&err) => {
                    if let Some(refreshed) =
                        force_refresh_gmail_token(core, &account, &access_token).await
                    {
                        outlook::get_message(core.mail().http(), &refreshed, id).await?
                    } else {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            };
            let envelope = wrap_untrusted_mail(
                &EnvelopeMeta {
                    account: &account.alias,
                    message_id: msg.message_id.as_deref(),
                    from: &msg.from,
                    to: &msg.to,
                    subject: &msg.subject,
                    date: msg.date.as_deref(),
                },
                &msg.body_text,
            );
            json!({
                "account": account.alias,
                "id": msg.id,
                "threadId": msg.thread_id,
                "messageId": msg.message_id,
                "labels": msg.labels,
                "attachments": msg.attachments,
                "envelope": envelope,
            })
        }
        (
            MailBackend::ImapSmtp {
                imap_host,
                imap_port,
                mailbox,
                ..
            },
            auth_kind,
        ) => {
            let uid: u32 = id
                .parse()
                .map_err(|_| format!("IMAP message id `{id}` must be a numeric UID"))?;
            let imap_auth = to_imap_auth(auth_kind)?;
            let mut session = imap::ImapSession::connect(imap_host, *imap_port, &imap_auth).await?;
            let _ = session.select(mailbox).await?;
            let fetched = session
                .uid_fetch_raw(uid)
                .await?
                .ok_or_else(|| format!("IMAP message UID {uid} not found"))?;
            session.logout().await;
            let parsed = parse_raw_message(&fetched.raw);
            let envelope = wrap_untrusted_mail(
                &EnvelopeMeta {
                    account: &account.alias,
                    message_id: parsed.message_id.as_deref(),
                    from: &parsed.from,
                    to: &parsed.to,
                    subject: &parsed.subject,
                    date: parsed.date.as_deref(),
                },
                &parsed.body_text,
            );
            json!({
                "account": account.alias,
                "id": uid.to_string(),
                "messageId": parsed.message_id,
                "flags": fetched.flags,
                "attachments": parsed.attachments,
                "envelope": envelope,
            })
        }
        _ => return Err("mail backend and credential type mismatch".to_owned()),
    };

    mark_mail_read_taint(core, request.agent_id.as_deref(), &account, "mail.message");
    Ok(response)
}

async fn tool_attachment(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let account = resolve_account(core, str_param(&request.params, "account"))?;
    check_mail_egress(
        core,
        request.agent_id.as_deref(),
        &account.backend,
        false,
        &hyper::Method::GET,
        "/messages/attachments",
    )?;
    let message_id = required_message_id_param(&request.params)?;
    let attachment_id = required_str_param(&request.params, "attachmentId")?;
    let filename_override = str_param(&request.params, "filename");
    let dest_dir_param = str_param(&request.params, "destDir");
    let auth = resolve_auth(core, &account).await?;

    let (meta, bytes) = match (&account.backend, auth) {
        (MailBackend::Gmail { .. }, ResolvedAuth::GmailBearer { access_token }) => {
            let mut active_token = access_token;
            let msg =
                match gmail::get_message(core.mail().http(), &active_token, message_id, "full")
                    .await
                {
                    Ok(msg) => msg,
                    Err(err) if is_gmail_unauthorized(&err) => {
                        if let Some(refreshed) =
                            force_refresh_gmail_token(core, &account, &active_token).await
                        {
                            active_token = refreshed;
                            gmail::get_message(
                                core.mail().http(),
                                &active_token,
                                message_id,
                                "full",
                            )
                            .await?
                        } else {
                            return Err(err);
                        }
                    }
                    Err(err) => return Err(err),
                };
            let meta = msg
                .attachments
                .iter()
                .find(|a| a.id == attachment_id)
                .cloned()
                .ok_or_else(|| {
                    format!("attachment `{attachment_id}` not found on message `{message_id}`")
                })?;
            if meta.size > MAX_INBOUND_ATTACHMENT_BYTES {
                return Err(format!(
                    "attachment `{}` exceeds maximum download size ({} > {} bytes)",
                    meta.filename, meta.size, MAX_INBOUND_ATTACHMENT_BYTES
                ));
            }
            let bytes = if let Some(inline) = msg
                .inline_attachments
                .into_iter()
                .find(|p| p.meta.id == attachment_id)
            {
                if inline.data.len() > MAX_INBOUND_ATTACHMENT_BYTES {
                    return Err(format!(
                        "attachment `{}` exceeds maximum download size ({} > {} bytes)",
                        meta.filename,
                        inline.data.len(),
                        MAX_INBOUND_ATTACHMENT_BYTES
                    ));
                }
                inline.data
            } else {
                match gmail::get_attachment(
                    core.mail().http(),
                    &active_token,
                    message_id,
                    attachment_id,
                    MAX_INBOUND_ATTACHMENT_BYTES,
                )
                .await
                {
                    Ok(bytes) => bytes,
                    Err(err) if is_gmail_unauthorized(&err) => {
                        if let Some(refreshed) =
                            force_refresh_gmail_token(core, &account, &active_token).await
                        {
                            gmail::get_attachment(
                                core.mail().http(),
                                &refreshed,
                                message_id,
                                attachment_id,
                                MAX_INBOUND_ATTACHMENT_BYTES,
                            )
                            .await?
                        } else {
                            return Err(err);
                        }
                    }
                    Err(err) => return Err(err),
                }
            };
            (meta, bytes)
        }
        (
            MailBackend::MicrosoftGraph { .. },
            ResolvedAuth::MicrosoftGraphBearer { access_token },
        ) => {
            match outlook::get_attachment(
                core.mail().http(),
                &access_token,
                message_id,
                attachment_id,
                MAX_INBOUND_ATTACHMENT_BYTES,
            )
            .await
            {
                Ok(pair) => pair,
                Err(err) if is_gmail_unauthorized(&err) => {
                    if let Some(refreshed) =
                        force_refresh_gmail_token(core, &account, &access_token).await
                    {
                        outlook::get_attachment(
                            core.mail().http(),
                            &refreshed,
                            message_id,
                            attachment_id,
                            MAX_INBOUND_ATTACHMENT_BYTES,
                        )
                        .await?
                    } else {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            }
        }
        (
            MailBackend::ImapSmtp {
                imap_host,
                imap_port,
                mailbox,
                ..
            },
            auth_kind,
        ) => {
            let uid: u32 = message_id
                .parse()
                .map_err(|_| format!("IMAP message id `{message_id}` must be a numeric UID"))?;
            let imap_auth = to_imap_auth(auth_kind)?;
            let mut session = imap::ImapSession::connect(imap_host, *imap_port, &imap_auth).await?;
            let _ = session.select(mailbox).await?;
            let fetched = session
                .uid_fetch_raw(uid)
                .await?
                .ok_or_else(|| format!("IMAP message UID {uid} not found"))?;
            session.logout().await;
            let parsed = parse_raw_message(&fetched.raw);
            let found = parsed
                .attachment_parts
                .into_iter()
                .find(|p| p.meta.id == attachment_id)
                .ok_or_else(|| {
                    format!("attachment `{attachment_id}` not found on IMAP message UID {uid}")
                })?;
            if let Some(decode_err) = found.decode_error {
                return Err(format!(
                    "attachment `{}` could not be decoded: {decode_err}",
                    found.meta.filename
                ));
            }
            if found.data.len() > MAX_INBOUND_ATTACHMENT_BYTES {
                return Err(format!(
                    "attachment `{}` exceeds maximum download size ({} > {} bytes)",
                    found.meta.filename,
                    found.data.len(),
                    MAX_INBOUND_ATTACHMENT_BYTES
                ));
            }
            (found.meta, found.data)
        }
        _ => return Err("mail backend and credential type mismatch".to_owned()),
    };

    let saved = save_inbound_attachment(
        core,
        request.agent_id.as_deref(),
        &request.project,
        &account,
        message_id,
        filename_override.unwrap_or(&meta.filename),
        dest_dir_param,
        &bytes,
    )?;

    Ok(json!({
        "account": account.alias,
        "messageId": message_id,
        "attachmentId": meta.id,
        "filename": saved.filename,
        "mimeType": meta.mime_type,
        "size": saved.size,
        "sha256": saved.sha256,
        "path": saved.path.to_string_lossy(),
        "tainted": true,
        "trust": "untrusted_external",
    }))
}

async fn tool_thread(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let account = resolve_account(core, str_param(&request.params, "account"))?;
    check_mail_egress(
        core,
        request.agent_id.as_deref(),
        &account.backend,
        false,
        &hyper::Method::GET,
        "/threads/get",
    )?;
    let thread_id = required_str_param(&request.params, "threadId")?;
    let auth = resolve_auth(core, &account).await?;

    let messages: Vec<Value> = match (&account.backend, auth) {
        (MailBackend::Gmail { .. }, ResolvedAuth::GmailBearer { access_token }) => {
            let msgs = match gmail::get_thread(core.mail().http(), &access_token, thread_id).await {
                Ok(msgs) => msgs,
                Err(err) if is_gmail_unauthorized(&err) => {
                    if let Some(refreshed) =
                        force_refresh_gmail_token(core, &account, &access_token).await
                    {
                        gmail::get_thread(core.mail().http(), &refreshed, thread_id).await?
                    } else {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            };
            msgs.into_iter()
                .map(|msg| {
                    let envelope = wrap_untrusted_mail(
                        &EnvelopeMeta {
                            account: &account.alias,
                            message_id: msg.message_id.as_deref(),
                            from: &msg.from,
                            to: &msg.to,
                            subject: &msg.subject,
                            date: msg.date.as_deref(),
                        },
                        &msg.body_text,
                    );
                    json!({
                        "id": msg.id,
                        "messageId": msg.message_id,
                        "labels": msg.labels,
                        "attachments": msg.attachments,
                        "envelope": envelope,
                    })
                })
                .collect()
        }
        (
            MailBackend::MicrosoftGraph { .. },
            ResolvedAuth::MicrosoftGraphBearer { access_token },
        ) => {
            let msgs = match outlook::get_thread(core.mail().http(), &access_token, thread_id).await
            {
                Ok(msgs) => msgs,
                Err(err) if is_gmail_unauthorized(&err) => {
                    if let Some(refreshed) =
                        force_refresh_gmail_token(core, &account, &access_token).await
                    {
                        outlook::get_thread(core.mail().http(), &refreshed, thread_id).await?
                    } else {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            };
            msgs.into_iter()
                .map(|msg| {
                    let envelope = wrap_untrusted_mail(
                        &EnvelopeMeta {
                            account: &account.alias,
                            message_id: msg.message_id.as_deref(),
                            from: &msg.from,
                            to: &msg.to,
                            subject: &msg.subject,
                            date: msg.date.as_deref(),
                        },
                        &msg.body_text,
                    );
                    json!({
                        "id": msg.id,
                        "messageId": msg.message_id,
                        "labels": msg.labels,
                        "attachments": msg.attachments,
                        "envelope": envelope,
                    })
                })
                .collect()
        }
        (
            MailBackend::ImapSmtp {
                imap_host,
                imap_port,
                mailbox,
                ..
            },
            auth_kind,
        ) => {
            let imap_auth = to_imap_auth(auth_kind)?;
            let mut session = imap::ImapSession::connect(imap_host, *imap_port, &imap_auth).await?;
            let _ = session.select(mailbox).await?;
            let uids = if let Ok(uid) = thread_id.parse::<u32>() {
                vec![uid]
            } else {
                let q = imap::quote_imap_string(thread_id)?;
                let mut found = session
                    .uid_search(&format!("OR HEADER References {q} HEADER Message-ID {q}"))
                    .await
                    .unwrap_or_default();
                found.truncate(20);
                found
            };
            let mut out = Vec::with_capacity(uids.len());
            for uid in uids {
                if let Ok(Some(fetched)) = session.uid_fetch_raw(uid).await {
                    let parsed = parse_raw_message(&fetched.raw);
                    let envelope = wrap_untrusted_mail(
                        &EnvelopeMeta {
                            account: &account.alias,
                            message_id: parsed.message_id.as_deref(),
                            from: &parsed.from,
                            to: &parsed.to,
                            subject: &parsed.subject,
                            date: parsed.date.as_deref(),
                        },
                        &parsed.body_text,
                    );
                    out.push(json!({
                        "id": uid.to_string(),
                        "messageId": parsed.message_id,
                        "flags": fetched.flags,
                        "attachments": parsed.attachments,
                        "envelope": envelope,
                    }));
                }
            }
            session.logout().await;
            out
        }
        _ => return Err("mail backend and credential type mismatch".to_owned()),
    };

    mark_mail_read_taint(core, request.agent_id.as_deref(), &account, "mail.thread");
    Ok(json!({
        "account": account.alias,
        "threadId": thread_id,
        "count": messages.len(),
        "messages": messages,
    }))
}

async fn tool_draft(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let account = resolve_account(core, str_param(&request.params, "account"))?;
    if let Some(agent_id) = request.agent_id.as_deref() {
        let vault_secrets = core.agent_vault().sensitive_secret_tokens();
        core.space().taint().check_mail_egress(
            agent_id,
            &format!("mail_draft ({})", account.alias),
            &request.params,
            &vault_secrets,
            false,
        )?;
    }
    check_account_space_boundary(core, request.agent_id.as_deref(), &account)?;
    if let Some(agent_id) = request.agent_id.as_deref() {
        core.space()
            .taint()
            .check_egress(agent_id, &format!("mail_draft ({})", account.alias))?;
    }
    check_mail_egress(
        core,
        request.agent_id.as_deref(),
        &account.backend,
        false,
        &hyper::Method::POST,
        "/drafts",
    )?;
    let to = string_list_param(&request.params, "to")?;
    let cc = string_list_param(&request.params, "cc")?;
    let bcc = string_list_param(&request.params, "bcc")?;
    let subject = required_str_param(&request.params, "subject")?;
    let body = str_param(&request.params, "body").unwrap_or("");
    let html = str_param(&request.params, "html");
    if body.is_empty() && html.is_none() {
        return Err("mail_draft requires `body` or `html`".to_owned());
    }
    let loaded_attachments = load_outbound_attachments(
        core,
        request.agent_id.as_deref(),
        &request.project,
        &request.params,
    )?;
    enforce_outbound_attachment_taint(
        core,
        request.agent_id.as_deref(),
        &account,
        &loaded_attachments,
        "mail_draft",
    )?;
    {
        let agent_str = request.agent_id.as_deref().unwrap_or("");
        let account_org = match &account.space_scope {
            MailSpaceScope::Org { org_id } => Some(org_id.as_str()),
            MailSpaceScope::Home => None,
        };
        crate::server::space::summary_egress::check_tainted_external_egress_with_org(
            core,
            agent_str,
            &request.project,
            account_org,
            "mail_draft",
            &[subject, body],
        )?;
        if let Some(html_body) = html {
            crate::server::space::summary_egress::check_html_external_egress_with_org(
                core,
                agent_str,
                &request.project,
                account_org,
                "mail_draft",
                html_body,
            )?;
        }
        if !loaded_attachments.items.is_empty()
            && crate::server::space::summary_egress::is_summary_only_active(
                core,
                request.agent_id.as_deref(),
                &request.project,
                account_org,
            )
            .map_err(|reason| format!("mail_draft blocked by SummaryOnlyEgressGate: {reason}"))?
        {
            return Err(
                "mail_draft blocked by SummaryOnlyEgressGate: attaching files is disallowed while a summary-only policy is active."
                    .to_owned(),
            );
        }
    }
    let draft_id = str_param(&request.params, "draftId");
    let thread_id = str_param(&request.params, "threadId");
    let in_reply_to = str_param(&request.params, "inReplyTo");
    let references = str_param(&request.params, "references");
    let auth = resolve_auth(core, &account).await?;

    match (&account.backend, auth) {
        (MailBackend::Gmail { .. }, ResolvedAuth::GmailBearer { access_token }) => {
            let outbound = OutboundMessage {
                from: account.self_addresses.first().map(String::as_str),
                to: &to,
                cc: &cc,
                bcc: &bcc,
                subject,
                body,
                html,
                attachments: &loaded_attachments.items,
                in_reply_to,
                references,
            };
            let result = match gmail::create_or_update_draft(
                core.mail().http(),
                &access_token,
                draft_id,
                thread_id,
                &outbound,
            )
            .await
            {
                Ok(result) => result,
                Err(err) if is_gmail_unauthorized(&err) => {
                    if let Some(refreshed) =
                        force_refresh_gmail_token(core, &account, &access_token).await
                    {
                        gmail::create_or_update_draft(
                            core.mail().http(),
                            &refreshed,
                            draft_id,
                            thread_id,
                            &outbound,
                        )
                        .await?
                    } else {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            };
            Ok(json!({
                "account": account.alias,
                "draft": result,
                "attachments": loaded_attachments.items.len(),
                "note": "Draft saved safely (not sent). Use mail_send to request person approval when ready to send.",
            }))
        }
        (
            MailBackend::MicrosoftGraph { .. },
            ResolvedAuth::MicrosoftGraphBearer { access_token },
        ) => {
            let outbound = OutboundMessage {
                from: account.self_addresses.first().map(String::as_str),
                to: &to,
                cc: &cc,
                bcc: &bcc,
                subject,
                body,
                html,
                attachments: &loaded_attachments.items,
                in_reply_to,
                references,
            };
            let result = match outlook::create_or_update_draft(
                core.mail().http(),
                &access_token,
                draft_id,
                &outbound,
            )
            .await
            {
                Ok(result) => result,
                Err(err) if is_gmail_unauthorized(&err) => {
                    if let Some(refreshed) =
                        force_refresh_gmail_token(core, &account, &access_token).await
                    {
                        outlook::create_or_update_draft(
                            core.mail().http(),
                            &refreshed,
                            draft_id,
                            &outbound,
                        )
                        .await?
                    } else {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            };
            Ok(json!({
                "account": account.alias,
                "draft": result,
                "attachments": loaded_attachments.items.len(),
                "note": "Draft saved safely in Outlook (not sent). Use mail_send to request person approval when ready to send.",
            }))
        }
        (
            MailBackend::ImapSmtp {
                imap_host,
                imap_port,
                drafts_mailbox,
                ..
            },
            auth_kind,
        ) => {
            let from_addr = match &auth_kind {
                ResolvedAuth::ImapSmtpPassword { username, .. }
                | ResolvedAuth::ImapSmtpXOAuth2 { username, .. } => username.clone(),
                _ => String::new(),
            };
            let outbound = OutboundMessage {
                from: (!from_addr.is_empty()).then_some(from_addr.as_str()),
                to: &to,
                cc: &cc,
                bcc: &bcc,
                subject,
                body,
                html,
                attachments: &loaded_attachments.items,
                in_reply_to,
                references,
            };
            let raw = build_rfc5322_message(&outbound)?;
            let imap_auth = to_imap_auth(auth_kind)?;
            let mut session = imap::ImapSession::connect(imap_host, *imap_port, &imap_auth).await?;
            session.append_draft(drafts_mailbox, &raw).await?;
            session.logout().await;
            Ok(json!({
                "account": account.alias,
                "draft": { "mailbox": drafts_mailbox },
                "attachments": loaded_attachments.items.len(),
                "note": "Draft appended to IMAP Drafts safely (not sent). Use mail_send to request person approval when ready to send.",
            }))
        }
        _ => Err("mail backend and credential type mismatch".to_owned()),
    }
}

async fn tool_label(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let account = resolve_account(core, str_param(&request.params, "account"))?;
    check_account_space_boundary(core, request.agent_id.as_deref(), &account)?;
    check_mail_egress(
        core,
        request.agent_id.as_deref(),
        &account.backend,
        false,
        &hyper::Method::POST,
        "/messages/modify",
    )?;
    let id = required_message_id_param(&request.params)?;
    let add = string_list_param(&request.params, "add")?;
    let remove = string_list_param(&request.params, "remove")?;
    if add.is_empty() && remove.is_empty() {
        return Err("mail_label needs at least one label/flag in `add` or `remove`".to_owned());
    }
    let auth = resolve_auth(core, &account).await?;

    match (&account.backend, auth) {
        (MailBackend::Gmail { .. }, ResolvedAuth::GmailBearer { access_token }) => {
            let result =
                match gmail::modify_labels(core.mail().http(), &access_token, id, &add, &remove)
                    .await
                {
                    Ok(result) => result,
                    Err(err) if is_gmail_unauthorized(&err) => {
                        if let Some(refreshed) =
                            force_refresh_gmail_token(core, &account, &access_token).await
                        {
                            gmail::modify_labels(core.mail().http(), &refreshed, id, &add, &remove)
                                .await?
                        } else {
                            return Err(err);
                        }
                    }
                    Err(err) => return Err(err),
                };
            Ok(json!({
                "account": account.alias,
                "result": result,
            }))
        }
        (
            MailBackend::MicrosoftGraph { .. },
            ResolvedAuth::MicrosoftGraphBearer { access_token },
        ) => {
            let result =
                match outlook::modify_labels(core.mail().http(), &access_token, id, &add, &remove)
                    .await
                {
                    Ok(result) => result,
                    Err(err) if is_gmail_unauthorized(&err) => {
                        if let Some(refreshed) =
                            force_refresh_gmail_token(core, &account, &access_token).await
                        {
                            outlook::modify_labels(
                                core.mail().http(),
                                &refreshed,
                                id,
                                &add,
                                &remove,
                            )
                            .await?
                        } else {
                            return Err(err);
                        }
                    }
                    Err(err) => return Err(err),
                };
            Ok(json!({
                "account": account.alias,
                "result": result,
            }))
        }
        (
            MailBackend::ImapSmtp {
                imap_host,
                imap_port,
                mailbox,
                ..
            },
            auth_kind,
        ) => {
            let uid: u32 = id
                .parse()
                .map_err(|_| format!("IMAP message id `{id}` must be a numeric UID"))?;
            let imap_auth = to_imap_auth(auth_kind)?;
            let mut session = imap::ImapSession::connect(imap_host, *imap_port, &imap_auth).await?;
            let _ = session.select(mailbox).await?;
            session.uid_store_flags(uid, &add, &remove).await?;
            session.logout().await;
            Ok(json!({
                "account": account.alias,
                "id": uid.to_string(),
                "added": add,
                "removed": remove,
            }))
        }
        _ => Err("mail backend and credential type mismatch".to_owned()),
    }
}

/// Resolved contents of a server-side draft fetched before building a rich approval card.
#[derive(Clone, Debug, Default)]
pub(crate) struct ResolvedMailDraft {
    pub(crate) to: Vec<String>,
    pub(crate) cc: Vec<String>,
    pub(crate) bcc: Vec<String>,
    pub(crate) subject: String,
    pub(crate) body: String,
    pub(crate) attachments: Vec<mime::AttachmentMeta>,
    pub(crate) thread_id: Option<String>,
    pub(crate) in_reply_to: Option<String>,
    pub(crate) references: Option<String>,
}

/// Fetches a draft's full recipients, subject, body, and attachment metadata so approval cards
/// show the real message rather than an opaque `Draft ID`.
pub(crate) async fn resolve_draft_for_approval(
    core: &Arc<Core>,
    account: &MailAccount,
    draft_id: &str,
) -> Result<ResolvedMailDraft, String> {
    let auth = resolve_auth(core, account).await?;
    match (&account.backend, auth) {
        (MailBackend::Gmail { .. }, ResolvedAuth::GmailBearer { access_token }) => {
            let msg = match gmail::get_draft(core.mail().http(), &access_token, draft_id).await {
                Ok(msg) => msg,
                Err(err) if is_gmail_unauthorized(&err) => {
                    if let Some(refreshed) =
                        force_refresh_gmail_token(core, account, &access_token).await
                    {
                        gmail::get_draft(core.mail().http(), &refreshed, draft_id).await?
                    } else {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            };
            Ok(ResolvedMailDraft {
                to: mime::split_address_list(&msg.to),
                cc: mime::split_address_list(&msg.cc),
                bcc: mime::split_address_list(&msg.bcc),
                subject: msg.subject,
                body: msg.body_text,
                attachments: msg.attachments,
                thread_id: (!msg.thread_id.trim().is_empty()).then_some(msg.thread_id),
                in_reply_to: msg.headers.first("In-Reply-To").map(str::to_owned),
                references: msg.headers.first("References").map(str::to_owned),
            })
        }
        (
            MailBackend::ImapSmtp {
                imap_host,
                imap_port,
                drafts_mailbox,
                ..
            },
            auth_kind,
        ) => {
            let uid: u32 = draft_id
                .parse()
                .map_err(|_| format!("IMAP draft id `{draft_id}` must be a numeric UID"))?;
            let imap_auth = to_imap_auth(auth_kind)?;
            let mut session = imap::ImapSession::connect(imap_host, *imap_port, &imap_auth).await?;
            let _ = session.select(drafts_mailbox).await?;
            let fetched = session
                .uid_fetch_raw(uid)
                .await?
                .ok_or_else(|| format!("IMAP draft `{draft_id}` not found"))?;
            session.logout().await;
            let parsed = parse_raw_message(&fetched.raw);
            Ok(ResolvedMailDraft {
                to: mime::split_address_list(&parsed.to),
                cc: mime::split_address_list(&parsed.cc),
                bcc: mime::split_address_list(&parsed.bcc),
                subject: parsed.subject,
                body: parsed.body_text,
                attachments: parsed.attachments,
                thread_id: None,
                in_reply_to: parsed.headers.first("In-Reply-To").map(str::to_owned),
                references: parsed.headers.first("References").map(str::to_owned),
            })
        }
        _ => Err("mail backend and credential type mismatch".to_owned()),
    }
}

/// Validates egress taint, Space boundaries, OutboundBudget, and ALWAYS holds `mail_send` behind
/// non-bypassable person confirmation (even in YOLO mode).
async fn tool_send(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent_id = crate::server::caller::agent_of(request, "mail_send")?;
    let account = resolve_account(core, str_param(&request.params, "account"))?;

    // 1. Hard-block ExternalChatTaint and Vault/secret leaks; route ordinary untrusted/tainted
    //    sends through the mandatory human approval card tagged with taint provenance.
    let vault_secrets = core.agent_vault().sensitive_secret_tokens();
    core.space().taint().check_mail_egress(
        &agent_id,
        &format!("mail_send ({})", account.alias),
        &request.params,
        &vault_secrets,
        true,
    )?;

    // 2. Home/Work and cross-Org Space boundary guard.
    check_account_space_boundary(core, Some(&agent_id), &account)?;

    // 3. Validate payload before creating the approval card.
    let draft_id = str_param(&request.params, "draftId");
    let thread_id = str_param(&request.params, "threadId");
    let to = string_list_param(&request.params, "to")?;
    let cc = string_list_param(&request.params, "cc")?;
    let bcc = string_list_param(&request.params, "bcc")?;
    let subject = str_param(&request.params, "subject").unwrap_or("");
    let body = str_param(&request.params, "body").unwrap_or("");
    let html = str_param(&request.params, "html");
    let account_org = match &account.space_scope {
        MailSpaceScope::Org { org_id } => Some(org_id.as_str()),
        MailSpaceScope::Home => None,
    };
    let summary_only_active = crate::server::space::summary_egress::is_summary_only_active(
        core,
        Some(&agent_id),
        &request.project,
        account_org,
    )
    .map_err(|reason| format!("mail_send blocked by SummaryOnlyEgressGate: {reason}"))?;
    if draft_id.is_some() && summary_only_active {
        return Err(
            "mail_send blocked by SummaryOnlyEgressGate: sending by opaque `draftId` is disallowed while a summary-only policy is active because remote draft contents and attachments cannot be verified locally; pass explicit `to`, `subject`, and `body` instead."
                .to_owned(),
        );
    }
    crate::server::space::summary_egress::check_tainted_external_egress_with_org(
        core,
        &agent_id,
        &request.project,
        account_org,
        "mail_send",
        &[subject, body],
    )?;
    if let Some(html_body) = html {
        crate::server::space::summary_egress::check_html_external_egress_with_org(
            core,
            &agent_id,
            &request.project,
            account_org,
            "mail_send",
            html_body,
        )?;
    }
    let has_content = !body.trim().is_empty() || html.is_some();
    if draft_id.is_some()
        && matches!(
            &account.backend,
            MailBackend::Gmail { .. } | MailBackend::MicrosoftGraph { .. }
        )
        && (!to.is_empty()
            || !cc.is_empty()
            || !bcc.is_empty()
            || !subject.trim().is_empty()
            || !body.trim().is_empty()
            || html.is_some())
    {
        return Err(
            "mail_send cannot combine `draftId` with inline `to`/`cc`/`bcc`/`subject`/`body`/`html`; update the draft with `mail_draft` first or omit `draftId`"
                .to_owned(),
        );
    }
    if draft_id.is_none() && (to.is_empty() || subject.trim().is_empty() || !has_content) {
        return Err(
            "mail_send needs either `draftId` or `to`, `subject`, and `body`/`html` (recommended: create a draft first with mail_draft)"
                .to_owned(),
        );
    }
    let loaded_attachments =
        load_outbound_attachments(core, Some(&agent_id), &request.project, &request.params)?;
    if let Some(did) = draft_id {
        match &account.backend {
            MailBackend::Gmail { .. } => {
                let _ = gmail::validate_gmail_path_segment("draftId", did)?;
                if html.is_some() || !loaded_attachments.items.is_empty() {
                    return Err(
                        "mail_send cannot combine `draftId` with `html` or `attachments`; update the draft with `mail_draft` first or omit `draftId`"
                            .to_owned(),
                    );
                }
            }
            MailBackend::MicrosoftGraph { .. } => {
                let _ = outlook::validate_graph_id(did, "draftId")?;
                if html.is_some() || !loaded_attachments.items.is_empty() {
                    return Err(
                        "mail_send cannot combine `draftId` with `html` or `attachments`; update the draft with `mail_draft` first or omit `draftId`"
                            .to_owned(),
                    );
                }
            }
            MailBackend::ImapSmtp { .. } => {
                if to.is_empty() || subject.trim().is_empty() || !has_content {
                    return Err(
                        "IMAP/SMTP mail_send cannot send by `draftId` alone; provide `to`, `subject`, and `body`/`html`"
                            .to_owned(),
                    );
                }
            }
        }
    }
    if matches!(&account.backend, MailBackend::Gmail { .. }) {
        if let Some(tid) = thread_id {
            let _ = gmail::validate_gmail_path_segment("threadId", tid)?;
        }
    }
    enforce_outbound_attachment_taint(
        core,
        Some(&agent_id),
        &account,
        &loaded_attachments,
        "mail_send",
    )?;
    if !loaded_attachments.items.is_empty() && summary_only_active {
        return Err(
            "mail_send blocked by SummaryOnlyEgressGate: attaching files is disallowed while a summary-only policy is active."
                .to_owned(),
        );
    }
    if !to.is_empty() {
        let preview_msg = OutboundMessage {
            from: account.self_addresses.first().map(String::as_str),
            to: &to,
            cc: &cc,
            bcc: &bcc,
            subject,
            body,
            html,
            attachments: &loaded_attachments.items,
            in_reply_to: str_param(&request.params, "inReplyTo"),
            references: str_param(&request.params, "references"),
        };
        let _ = build_rfc5322_message(&preview_msg)?;
    }

    // Resolve draft details (subject, full recipients, body, attachments) for rich approval cards.
    let resolved_draft = match draft_id {
        Some(id) => match resolve_draft_for_approval(core, &account, id).await {
            Ok(draft) => Some(draft),
            Err(error) => {
                eprintln!(
                    "sikemux core: mail_send could not resolve draft `{id}` for approval preview: {error}"
                );
                None
            }
        },
        None => None,
    };

    // 4. OutboundBudget rate/digest check.
    let caller = super::plugins::caller_of(core, request);
    let candidate = super::outbound_budget::classify_tool_call(
        core,
        "mail_send",
        &request.params,
        &agent_id,
        &request.project,
    );
    if let Some(cand) = &candidate {
        match core
            .attention()
            .check_outbound(cand, sikemux_process::clock::epoch_ms())
        {
            sikemux_repo::server::attention::OutboundDecision::Reject {
                reason,
                retry_after_secs,
            } => {
                core.attention().note_outbound_rejected();
                return Err(format!(
                    "{reason}. Retry after {retry_after_secs}s or ask the person to adjust OutboundBudget."
                ));
            }
            sikemux_repo::server::attention::OutboundDecision::Bundle { release_at, reason }
                if !core.space().taint().state(&agent_id).read_untrusted =>
            {
                let bundle =
                    core.attention()
                        .queue_bundle(sikemux_repo::server::attention::StoredBundle {
                            shown: sikemux_view::attention::BundledOutbound {
                                id: uuid::Uuid::new_v4().simple().to_string(),
                                plugin: cand.plugin.clone(),
                                tool: cand.tool.clone(),
                                scope: cand.scope,
                                target: cand.target.clone(),
                                summary: cand.summary.clone(),
                                agent_id: cand.agent_id.clone(),
                                project: cand.project.clone(),
                                at: sikemux_process::clock::epoch_ms(),
                                release_at,
                            },
                            arguments: request.params.clone(),
                            caller_agent: caller.agent.clone(),
                        });
                super::attention_calls::schedule_bundle_flush(core, release_at);
                core.changed(What::View);
                return Ok(json!({
                    "bundled": true,
                    "bundleId": bundle.id,
                    "releaseAt": bundle.release_at,
                    "note": format!("{reason}. Queued in digest bundle until released."),
                }));
            }
            sikemux_repo::server::attention::OutboundDecision::Allow
            | sikemux_repo::server::attention::OutboundDecision::Hold { .. }
            | sikemux_repo::server::attention::OutboundDecision::Bundle { .. } => {}
        }
    }

    // 5. Non-bypassable draft-first person approval (even in YOLO permission mode).
    let mut normalized_args = request.params.clone();
    if let Some(map) = normalized_args.as_object_mut() {
        map.insert("account".to_owned(), Value::String(account.id.clone()));
        if !request.project.trim().is_empty() {
            map.insert(
                "_project".to_owned(),
                Value::String(request.project.clone()),
            );
        }
        if !loaded_attachments.bound.is_empty() {
            map.insert(
                "attachments".to_owned(),
                Value::Array(
                    loaded_attachments
                        .bound
                        .iter()
                        .map(|att| {
                            json!({
                                "path": att.path.to_string_lossy(),
                                "sha256": att.sha256,
                                "size": att.size,
                                "filename": att.filename,
                                "mimeType": att.mime_type,
                            })
                        })
                        .collect(),
                ),
            );
        }
    }
    let space_badge = match &account.space_scope {
        MailSpaceScope::Home => "Home".to_owned(),
        MailSpaceScope::Org { org_id } => format!("Org:{org_id}"),
    };
    super::approvals::propose_mail_send(
        core,
        request,
        &account.alias,
        &space_badge,
        normalized_args,
        caller,
        candidate.as_ref(),
        Some(&account),
        resolved_draft.as_ref(),
    )
}

/// Executes an approved `mail_send` strictly after the person clicks **Approve** on the approval
/// card.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) async fn execute_approved_send(
    core: &Arc<Core>,
    agent_id: Option<&str>,
    arguments: &Value,
) -> Result<Value, String> {
    execute_approved_send_with_edit(core, agent_id, arguments, false).await
}

/// Executes an approved `mail_send` strictly after the person clicks **Approve** on the approval
/// card. When `edited` is true and a Gmail `draftId` is present, sends the exact edited payload
/// directly via `messages.send` (without mutating the remote draft pre-send) and then best-effort
/// deletes the superseded draft.
pub(crate) async fn execute_approved_send_with_edit(
    core: &Arc<Core>,
    agent_id: Option<&str>,
    arguments: &Value,
    edited: bool,
) -> Result<Value, String> {
    let account = resolve_account(core, str_param(arguments, "account"))?;

    // Re-check Space boundary and hard mail egress blocks at execution time (post-approval).
    check_account_space_boundary(core, agent_id, &account)?;
    if let Some(aid) = agent_id {
        let vault_secrets = core.agent_vault().sensitive_secret_tokens();
        core.space().taint().check_mail_egress(
            aid,
            &format!("mail_send ({})", account.alias),
            arguments,
            &vault_secrets,
            true,
        )?;
    }
    check_mail_egress(
        core,
        agent_id,
        &account.backend,
        true,
        &hyper::Method::POST,
        "/messages/send",
    )?;

    let draft_id = str_param(arguments, "draftId");
    let thread_id = str_param(arguments, "threadId");
    let to = string_list_param(arguments, "to")?;
    let cc = string_list_param(arguments, "cc")?;
    let bcc = string_list_param(arguments, "bcc")?;
    let subject = str_param(arguments, "subject").unwrap_or("");
    let body = str_param(arguments, "body").unwrap_or("");
    let html = str_param(arguments, "html");
    let in_reply_to = str_param(arguments, "inReplyTo");
    let references = str_param(arguments, "references");
    if edited && to.is_empty() {
        return Err(
            "refusing to send edited email without a resolved recipient payload".to_owned(),
        );
    }
    if edited && draft_id.is_some() && matches!(account.backend, MailBackend::MicrosoftGraph { .. })
    {
        return Err(
            "refusing to send edited Outlook draft: inline edits on Microsoft Graph drafts are not supported"
                .to_owned(),
        );
    }
    let project = str_param(arguments, "_project").unwrap_or("");
    let loaded_attachments = load_outbound_attachments(core, agent_id, project, arguments)?;

    // Fail closed if any attachment changed on disk between approval and send (TOCTOU guard).
    verify_approved_attachment_bindings(arguments, &loaded_attachments)?;

    // Re-check taint & org boundaries after inspecting live attachments.
    enforce_outbound_attachment_taint(core, agent_id, &account, &loaded_attachments, "mail_send")?;
    if agent_id.is_none() && loaded_attachments.touched_tainted {
        return Err(
            "refusing to send tainted mail attachment without a verified calling agent".to_owned(),
        );
    }

    // Re-check SummaryOnlyEgressGate at approval settlement time (TOCTOU guard if `summary_only`
    // was enabled or the agent became summary-only tainted between proposal and human approval).
    let effective_project = if !project.trim().is_empty() {
        project.to_owned()
    } else {
        agent_id
            .and_then(|aid| core.names().get(aid))
            .map(|named| named.project)
            .unwrap_or_default()
    };
    let account_org = match &account.space_scope {
        MailSpaceScope::Org { org_id } => Some(org_id.as_str()),
        MailSpaceScope::Home => None,
    };
    let summary_only_active = crate::server::space::summary_egress::is_summary_only_active(
        core,
        agent_id,
        &effective_project,
        account_org,
    )
    .map_err(|reason| format!("mail_send blocked by SummaryOnlyEgressGate: {reason}"))?;
    if draft_id.is_some() && summary_only_active {
        return Err(
            "mail_send blocked by SummaryOnlyEgressGate: sending by opaque `draftId` is disallowed while a summary-only policy is active because remote draft contents and attachments cannot be verified locally; pass explicit `to`, `subject`, and `body` instead."
                .to_owned(),
        );
    }
    if !loaded_attachments.items.is_empty() && summary_only_active {
        return Err(
            "mail_send blocked by SummaryOnlyEgressGate: attaching files is disallowed while a summary-only policy is active."
                .to_owned(),
        );
    }
    crate::server::space::summary_egress::check_tainted_external_egress_with_org(
        core,
        agent_id.unwrap_or(""),
        &effective_project,
        account_org,
        "mail_send",
        &[subject, body],
    )?;
    if let Some(html_body) = html {
        crate::server::space::summary_egress::check_html_external_egress_with_org(
            core,
            agent_id.unwrap_or(""),
            &effective_project,
            account_org,
            "mail_send",
            html_body,
        )?;
    }

    let auth = resolve_auth(core, &account).await?;

    match (&account.backend, auth) {
        (MailBackend::Gmail { .. }, ResolvedAuth::GmailBearer { access_token }) => {
            let outbound = (!to.is_empty()).then_some(OutboundMessage {
                from: account.self_addresses.first().map(String::as_str),
                to: &to,
                cc: &cc,
                bcc: &bcc,
                subject,
                body,
                html,
                attachments: &loaded_attachments.items,
                in_reply_to,
                references,
            });
            if edited && outbound.is_none() {
                return Err(
                    "refusing to send edited email without a resolved message payload".to_owned(),
                );
            }
            // When edited, send the exact edited payload directly via messages.send so we never
            // mutate or wipe a remote draft on send failure, then best-effort delete the old draft.
            let send_draft_id = if edited { None } else { draft_id };
            let mut active_token = access_token;
            let sent = match gmail::send_message(
                core.mail().http(),
                &active_token,
                send_draft_id,
                thread_id,
                outbound.as_ref(),
            )
            .await
            {
                Ok(res) => res,
                Err(err) if is_gmail_unauthorized(&err) => {
                    if let Some(refreshed) =
                        force_refresh_gmail_token(core, &account, &active_token).await
                    {
                        active_token = refreshed;
                        gmail::send_message(
                            core.mail().http(),
                            &active_token,
                            send_draft_id,
                            thread_id,
                            outbound.as_ref(),
                        )
                        .await?
                    } else {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            };
            if edited {
                if let Some(did) = draft_id {
                    let _ = gmail::delete_draft(core.mail().http(), &active_token, did).await;
                }
            }
            Ok(sent)
        }
        (
            MailBackend::MicrosoftGraph { .. },
            ResolvedAuth::MicrosoftGraphBearer { access_token },
        ) => {
            if edited && draft_id.is_some() {
                return Err(
                    "refusing to send edited Outlook draft: inline edits on Microsoft Graph drafts are not supported"
                        .to_owned(),
                );
            }
            let outbound = (!to.is_empty()).then_some(OutboundMessage {
                from: account.self_addresses.first().map(String::as_str),
                to: &to,
                cc: &cc,
                bcc: &bcc,
                subject,
                body,
                html,
                attachments: &loaded_attachments.items,
                in_reply_to,
                references,
            });
            match outlook::send_message(
                core.mail().http(),
                &access_token,
                draft_id,
                outbound.as_ref(),
            )
            .await
            {
                Ok(res) => Ok(res),
                Err(err) if is_gmail_unauthorized(&err) => {
                    if let Some(refreshed) =
                        force_refresh_gmail_token(core, &account, &access_token).await
                    {
                        outlook::send_message(
                            core.mail().http(),
                            &refreshed,
                            draft_id,
                            outbound.as_ref(),
                        )
                        .await
                    } else {
                        Err(err)
                    }
                }
                Err(err) => Err(err),
            }
        }
        (
            MailBackend::ImapSmtp {
                smtp_host,
                smtp_port,
                smtp_starttls,
                ..
            },
            auth_kind,
        ) => {
            let host = smtp_host.as_deref().ok_or_else(|| {
                format!(
                    "Mail account `{}` has no SMTP host configured for sending",
                    account.alias
                )
            })?;
            let (envelope_from, smtp_auth) = match auth_kind {
                ResolvedAuth::ImapSmtpPassword { username, password } => {
                    (username.clone(), SmtpAuth::Plain { username, password })
                }
                ResolvedAuth::ImapSmtpXOAuth2 {
                    username,
                    access_token,
                } => (
                    username.clone(),
                    SmtpAuth::XOAuth2 {
                        username,
                        access_token,
                    },
                ),
                _ => return Err("IMAP/SMTP credential mismatch".to_owned()),
            };
            // On SMTP, keep Bcc out of RFC 5322 message headers and deliver via SMTP envelope RCPT TO.
            let outbound = OutboundMessage {
                from: Some(&envelope_from),
                to: &to,
                cc: &cc,
                bcc: &bcc,
                subject,
                body,
                html,
                attachments: &loaded_attachments.items,
                in_reply_to,
                references,
            };
            let raw = build_rfc5322_message_for_smtp(&outbound)?;
            let mut recipients = Vec::with_capacity(to.len() + cc.len() + bcc.len());
            for raw_addr in to.iter().chain(cc.iter()).chain(bcc.iter()) {
                let addr = extract_email_address(raw_addr)
                    .ok_or_else(|| format!("invalid email recipient: `{raw_addr}`"))?;
                recipients.push(addr);
            }
            smtp::send_message(
                host,
                *smtp_port,
                *smtp_starttls,
                &smtp_auth,
                &envelope_from,
                &recipients,
                &raw,
            )
            .await?;
            Ok(json!({
                "sent": true,
                "account": account.alias,
                "recipients": recipients.len(),
                "attachments": loaded_attachments.items.len(),
            }))
        }
        _ => Err("mail backend and credential type mismatch".to_owned()),
    }
}

#[derive(Debug)]
pub(crate) struct SavedInboundAttachment {
    pub(crate) path: PathBuf,
    pub(crate) filename: String,
    pub(crate) size: usize,
    pub(crate) sha256: String,
}

#[derive(Clone, Debug)]
pub(crate) struct BoundOutboundAttachment {
    pub(crate) path: PathBuf,
    pub(crate) sha256: String,
    pub(crate) size: usize,
    pub(crate) filename: String,
    pub(crate) mime_type: String,
}

#[derive(Debug)]
pub(crate) struct LoadedOutboundAttachments {
    pub(crate) items: Vec<OutboundAttachment>,
    pub(crate) bound: Vec<BoundOutboundAttachment>,
    pub(crate) touched_tainted: bool,
    pub(crate) touched_tainted_orgs: Vec<String>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(digest)
}

fn verify_approved_attachment_bindings(
    arguments: &Value,
    loaded: &LoadedOutboundAttachments,
) -> Result<(), String> {
    let Some(raw_list) = arguments.get("attachments") else {
        return Ok(());
    };
    if raw_list.is_null() {
        return Ok(());
    }
    let arr = raw_list
        .as_array()
        .ok_or_else(|| "`attachments` must be an array".to_owned())?;
    if arr.len() != loaded.bound.len() {
        return Err(
            "approved attachment list count mismatch; refusing to send modified attachments"
                .to_owned(),
        );
    }
    for (entry, live) in arr.iter().zip(loaded.bound.iter()) {
        let Some(obj) = entry.as_object() else {
            return Err(format!(
                "approved attachment `{}` is missing integrity binding (sha256/size); re-propose mail_send",
                live.filename
            ));
        };
        let expected_sha = obj
            .get("sha256")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                format!(
                    "approved attachment `{}` is missing expected `sha256`",
                    live.filename
                )
            })?;
        let expected_size = obj
            .get("size")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| {
                format!(
                    "approved attachment `{}` is missing expected `size`",
                    live.filename
                )
            })?;
        if live.sha256 != expected_sha || live.size != expected_size {
            return Err(format!(
                "attachment `{}` changed after approval (expected size {expected_size}, sha256 {}; got size {}, sha256 {}); refusing to send",
                live.filename,
                expected_sha.get(..12).unwrap_or(expected_sha),
                live.size,
                live.sha256.get(..12).unwrap_or(&live.sha256),
            ));
        }
    }
    Ok(())
}

fn enforce_outbound_attachment_taint(
    core: &Core,
    agent_id: Option<&str>,
    account: &MailAccount,
    loaded: &LoadedOutboundAttachments,
    tool_name: &str,
) -> Result<(), String> {
    if !loaded.touched_tainted && loaded.touched_tainted_orgs.is_empty() {
        return Ok(());
    }
    if let Some(aid) = agent_id {
        if loaded.touched_tainted {
            core.space()
                .taint()
                .mark_untrusted(aid, "mail.attachment_file");
        }
        for org_id in &loaded.touched_tainted_orgs {
            core.space().taint().mark_org(aid, org_id);
        }
        check_account_space_boundary(core, Some(aid), account)?;
        if tool_name == "mail_send" {
            let vault_secrets = core.agent_vault().sensitive_secret_tokens();
            core.space().taint().check_mail_egress(
                aid,
                &format!("{tool_name} ({})", account.alias),
                &json!({}),
                &vault_secrets,
                true,
            )?;
        } else {
            core.space()
                .taint()
                .check_egress(aid, &format!("{tool_name} ({})", account.alias))?;
        }
    } else if !loaded.touched_tainted_orgs.is_empty() {
        match &account.space_scope {
            MailSpaceScope::Home => {
                return Err(format!(
                    "Home/Work boundary guard refused attaching org mail content ({}) to Home mail account `{}`",
                    loaded.touched_tainted_orgs.join(", "),
                    account.alias
                ));
            }
            MailSpaceScope::Org { org_id } => {
                let target_org = canonical_org_key(org_id);
                if let Some(other) = loaded
                    .touched_tainted_orgs
                    .iter()
                    .find(|org| org.as_str() != target_org.as_str())
                {
                    return Err(format!(
                        "Org boundary guard refused attaching org `{other}` mail content to org `{target_org}` account `{}`",
                        account.alias
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn sandbox_attachments_root(core: &Core) -> PathBuf {
    if let Some(dir) = core.config().attachment_dir.as_ref() {
        return dir.join("mail");
    }
    if let Some(dir) = core.mail().data_dir.as_ref() {
        return dir.join("mail-attachments");
    }
    #[cfg(unix)]
    let fallback_name = {
        // SAFETY: `geteuid` takes no arguments and cannot fail.
        let uid = unsafe { libc::geteuid() };
        format!("sikemux-mail-attachments-{uid}")
    };
    #[cfg(not(unix))]
    let fallback_name = "sikemux-mail-attachments".to_owned();
    std::env::temp_dir().join(fallback_name)
}

fn allowed_attachment_roots(core: &Core, agent_id: Option<&str>, project: &str) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let sandbox = sandbox_attachments_root(core);
    let _ = private_folder(&sandbox);
    candidates.push(sandbox);
    if !project.trim().is_empty() {
        let project_path = PathBuf::from(project);
        if project_path.is_absolute() {
            candidates.push(project_path);
        }
    }
    if let Some(agent) = agent_id.and_then(|id| core.workspaces().agent(id)) {
        if !agent.project.trim().is_empty() {
            let agent_project = PathBuf::from(&agent.project);
            if agent_project.is_absolute() {
                candidates.push(agent_project);
            }
        }
        if agent.cwd.is_absolute() {
            candidates.push(agent.cwd.clone());
        }
    }
    let mut roots = Vec::new();
    for cand in candidates {
        if let Ok(canon) = real_path(&cand) {
            if canon.is_dir() && !roots.contains(&canon) {
                roots.push(canon);
            }
        }
    }
    roots
}

fn path_boundary_org_id(core: &Core, path: &Path) -> Option<String> {
    let folder = core.workspaces().project_of(path);
    let lookup = if folder.is_empty() {
        path.to_string_lossy().into_owned()
    } else {
        folder
    };
    crate::server::shares::boundary_org_id(core, &lookup)
        .map(|org| canonical_org_key(&org))
        .filter(|org| !org.is_empty())
}

fn enforce_inbound_dest_space_scope(
    core: &Core,
    account: &MailAccount,
    canon_sandbox: &Path,
    dest_dir: &Path,
) -> Result<(), String> {
    if dest_dir.starts_with(canon_sandbox) {
        return Ok(());
    }
    let dest_org = path_boundary_org_id(core, dest_dir);
    match &account.space_scope {
        MailSpaceScope::Org { org_id } => {
            let acct_org = canonical_org_key(org_id);
            if dest_org.as_deref() != Some(acct_org.as_str()) {
                return Err(format!(
                    "Home/Work boundary guard refused downloading attachment from org `{acct_org}` mail account `{}` into a non-matching workspace directory; omit `destDir` to save inside the mail sandbox",
                    account.alias
                ));
            }
        }
        MailSpaceScope::Home => {
            if let Some(target_org) = dest_org {
                return Err(format!(
                    "Home/Work boundary guard refused downloading attachment from Home mail account `{}` into org `{target_org}` workspace; omit `destDir` to save inside the mail sandbox",
                    account.alias
                ));
            }
        }
    }
    Ok(())
}

fn reject_sensitive_secret_path(path: &Path) -> Result<(), String> {
    for comp in path.components() {
        if let Component::Normal(seg) = comp {
            let lower = seg.to_string_lossy().to_ascii_lowercase();
            if matches!(lower.as_str(), ".git" | ".ssh" | ".aws") {
                return Err(format!(
                    "refusing to attach sensitive path containing `{}`",
                    seg.to_string_lossy()
                ));
            }
        }
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let lower = name.to_ascii_lowercase();
        let blocked = lower == ".env"
            || lower.starts_with(".env.")
            || lower.ends_with(".pem")
            || lower.ends_with(".key")
            || lower.starts_with("id_rsa")
            || lower.starts_with("id_ed25519")
            || lower.starts_with("id_ecdsa")
            || lower.starts_with("id_dsa")
            || lower == ".npmrc"
            || lower == ".netrc";
        if blocked {
            return Err(format!("refusing to attach sensitive secret file `{name}`"));
        }
    }
    Ok(())
}

fn sanitize_path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(64));
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            out.push(ch);
        } else {
            out.push('_');
        }
        if out.len() >= 64 {
            break;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "item".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn reject_parent_dir_components(path: &Path, label: &str) -> Result<(), String> {
    for comp in path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(format!("{label} must not contain `..` path traversal"));
        }
    }
    Ok(())
}

fn ensure_no_symlink_components(root: &Path, target: &Path) -> Result<(), String> {
    let rel = target
        .strip_prefix(root)
        .map_err(|_| "path escapes allowed root directory".to_owned())?;
    let mut cursor = root.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                cursor.push(seg);
                if let Ok(meta) = std::fs::symlink_metadata(&cursor) {
                    if meta.file_type().is_symlink() {
                        return Err(format!(
                            "refusing to traverse symlink inside attachment path: {}",
                            cursor.display()
                        ));
                    }
                }
            }
            Component::CurDir => {}
            _ => return Err("invalid path component in attachment destination".to_owned()),
        }
    }
    Ok(())
}

fn resolve_inbound_dest_dir(
    core: &Core,
    agent_id: Option<&str>,
    project: &str,
    account: &MailAccount,
    message_id: &str,
    dest_dir_param: Option<&str>,
) -> Result<PathBuf, String> {
    let allowed = allowed_attachment_roots(core, agent_id, project);
    let sandbox_raw = sandbox_attachments_root(core);
    private_folder(&sandbox_raw)
        .map_err(|e| format!("failed to create mail attachments directory: {e}"))?;
    let canon_sandbox = real_path(&sandbox_raw)
        .map_err(|e| format!("failed to resolve mail attachments directory: {e}"))?;

    let (root, candidate) = match dest_dir_param {
        None => {
            let sub = canon_sandbox
                .join(sanitize_path_segment(&account.alias))
                .join(sanitize_path_segment(message_id));
            (canon_sandbox.clone(), sub)
        }
        Some(raw_dest) => {
            if raw_dest.contains('\0') || raw_dest.chars().any(char::is_control) {
                return Err("`destDir` contains invalid control characters".to_owned());
            }
            let raw_path = Path::new(raw_dest);
            reject_parent_dir_components(raw_path, "`destDir`")?;

            let joined = if raw_path.is_absolute() {
                raw_path.to_path_buf()
            } else {
                let base = agent_id
                    .and_then(|id| core.workspaces().agent(id))
                    .map(|a| a.cwd)
                    .filter(|p| p.is_absolute())
                    .or_else(|| {
                        let p = PathBuf::from(project);
                        p.is_absolute().then_some(p)
                    })
                    .unwrap_or_else(|| canon_sandbox.clone());
                let canon_base = real_path(&base)
                    .map_err(|e| format!("failed to resolve workspace directory: {e}"))?;
                canon_base.join(raw_path)
            };

            let mut existing = joined.as_path();
            while !existing.exists() {
                existing = existing.parent().ok_or_else(|| {
                    "`destDir` is outside allowed workspace and mail attachment directories"
                        .to_owned()
                })?;
            }
            let canon_existing =
                real_path(existing).map_err(|e| format!("failed to resolve `destDir`: {e}"))?;
            let matched_root = allowed
                .iter()
                .find(|r| canon_existing.starts_with(r))
                .cloned()
                .ok_or_else(|| {
                    "`destDir` must stay inside the workspace or mail attachments sandbox"
                        .to_owned()
                })?;
            let tail = joined
                .strip_prefix(existing)
                .map_err(|_| "`destDir` path resolution failed".to_owned())?;
            let final_candidate = canon_existing.join(tail);
            (matched_root, final_candidate)
        }
    };

    ensure_no_symlink_components(&root, &candidate)?;
    enforce_inbound_dest_space_scope(core, account, &canon_sandbox, &candidate)?;
    private_folder(&candidate)
        .map_err(|e| format!("failed to create attachment destination directory: {e}"))?;
    let canon_dest = real_path(&candidate)
        .map_err(|e| format!("failed to canonicalize attachment destination: {e}"))?;
    if !canon_dest.starts_with(&root) {
        return Err("attachment destination escaped allowed root directory".to_owned());
    }
    enforce_inbound_dest_space_scope(core, account, &canon_sandbox, &canon_dest)?;
    Ok(canon_dest)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn save_inbound_attachment(
    core: &Core,
    agent_id: Option<&str>,
    project: &str,
    account: &MailAccount,
    message_id: &str,
    raw_filename: &str,
    dest_dir_param: Option<&str>,
    bytes: &[u8],
) -> Result<SavedInboundAttachment, String> {
    if bytes.len() > MAX_INBOUND_ATTACHMENT_BYTES {
        return Err(format!(
            "attachment exceeds maximum download size ({} > {MAX_INBOUND_ATTACHMENT_BYTES} bytes)",
            bytes.len()
        ));
    }
    let dest_dir =
        resolve_inbound_dest_dir(core, agent_id, project, account, message_id, dest_dir_param)?;
    let safe_name = sanitize_attachment_filename(raw_filename);
    let (file_path, final_name) = write_attachment_file_atomic(&dest_dir, &safe_name, bytes)?;
    let canon_path = real_path(&file_path)
        .map_err(|e| format!("failed to canonicalize saved attachment: {e}"))?;
    if !canon_path.starts_with(&dest_dir) {
        let _ = std::fs::remove_file(&file_path);
        return Err("saved attachment escaped destination directory".to_owned());
    }

    let sha256 = sha256_hex(bytes);
    core.mail().record_tainted_attachment(
        canon_path.clone(),
        sha256.clone(),
        account.space_scope.clone(),
    );
    mark_mail_read_taint(core, agent_id, account, "mail.attachment");
    if let Some(aid) = agent_id {
        core.space().taint().mark_untrusted(
            aid,
            &format!("mail.attachment:{}:{final_name}", account.alias),
        );
    }

    Ok(SavedInboundAttachment {
        path: canon_path,
        filename: final_name,
        size: bytes.len(),
        sha256,
    })
}

fn write_attachment_file_atomic(
    dest_dir: &Path,
    safe_name: &str,
    bytes: &[u8],
) -> Result<(PathBuf, String), String> {
    let (stem, ext) = match safe_name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, Some(e)),
        _ => (safe_name, None),
    };
    for attempt in 0u32..1000 {
        let candidate_name = if attempt == 0 {
            safe_name.to_owned()
        } else if let Some(ext) = ext {
            format!("{stem}-{attempt}.{ext}")
        } else {
            format!("{stem}-{attempt}")
        };
        let candidate_path = dest_dir.join(&candidate_name);
        if std::fs::symlink_metadata(&candidate_path).is_ok() {
            continue;
        }
        match private_options()
            .write(true)
            .create_new(true)
            .open(&candidate_path)
        {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes) {
                    let _ = std::fs::remove_file(&candidate_path);
                    return Err(format!("failed to write attachment file: {err}"));
                }
                return Ok((candidate_path, candidate_name));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(format!("failed to create attachment file: {err}")),
        }
    }
    Err("could not allocate unique filename for mail attachment".to_owned())
}

fn open_regular_file_bounded(path: &Path, raw_label: &str) -> Result<Vec<u8>, String> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = opts
        .open(path)
        .map_err(|e| format!("attachment `{raw_label}` could not be opened: {e}"))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("attachment `{raw_label}` could not be inspected: {e}"))?;
    if !meta.is_file() {
        return Err(format!("attachment `{raw_label}` is not a regular file"));
    }
    let file_len = usize::try_from(meta.len()).unwrap_or(usize::MAX);
    if file_len > MAX_OUTBOUND_ATTACHMENT_BYTES {
        return Err(format!(
            "attachment `{raw_label}` exceeds maximum file size ({file_len} > {MAX_OUTBOUND_ATTACHMENT_BYTES} bytes)"
        ));
    }
    let mut data = Vec::with_capacity(file_len.min(MAX_OUTBOUND_ATTACHMENT_BYTES));
    file.take((MAX_OUTBOUND_ATTACHMENT_BYTES as u64).saturating_add(1))
        .read_to_end(&mut data)
        .map_err(|e| format!("attachment `{raw_label}` could not be read: {e}"))?;
    if data.len() > MAX_OUTBOUND_ATTACHMENT_BYTES {
        return Err(format!(
            "attachment `{raw_label}` exceeds maximum file size ({} > {MAX_OUTBOUND_ATTACHMENT_BYTES} bytes)",
            data.len()
        ));
    }
    Ok(data)
}

pub(crate) fn load_outbound_attachments(
    core: &Core,
    agent_id: Option<&str>,
    project: &str,
    params: &Value,
) -> Result<LoadedOutboundAttachments, String> {
    let Some(raw_list) = params.get("attachments") else {
        return Ok(LoadedOutboundAttachments {
            items: Vec::new(),
            bound: Vec::new(),
            touched_tainted: false,
            touched_tainted_orgs: Vec::new(),
        });
    };
    if raw_list.is_null() {
        return Ok(LoadedOutboundAttachments {
            items: Vec::new(),
            bound: Vec::new(),
            touched_tainted: false,
            touched_tainted_orgs: Vec::new(),
        });
    }
    let arr = raw_list
        .as_array()
        .ok_or_else(|| "`attachments` must be an array of file paths".to_owned())?;
    if arr.is_empty() {
        return Ok(LoadedOutboundAttachments {
            items: Vec::new(),
            bound: Vec::new(),
            touched_tainted: false,
            touched_tainted_orgs: Vec::new(),
        });
    }
    if arr.len() > MAX_OUTBOUND_ATTACHMENTS {
        return Err(format!(
            "too many attachments ({} > max {MAX_OUTBOUND_ATTACHMENTS})",
            arr.len()
        ));
    }

    let allowed = allowed_attachment_roots(core, agent_id, project);
    if allowed.is_empty() {
        return Err("no allowed workspace directories available for mail attachments".to_owned());
    }
    let relative_base = agent_id
        .and_then(|id| core.workspaces().agent(id))
        .map(|a| a.cwd)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            let p = PathBuf::from(project);
            p.is_absolute().then_some(p)
        })
        .unwrap_or_else(|| allowed.first().cloned().unwrap_or_default());

    let mut items = Vec::with_capacity(arr.len());
    let mut bound = Vec::with_capacity(arr.len());
    let mut total_bytes = 0usize;
    let mut touched_tainted = false;
    let mut touched_tainted_orgs: Vec<String> = Vec::new();

    for entry in arr {
        let (raw_path, filename_override, mime_override) = match entry {
            Value::String(s) => (s.trim(), None, None),
            Value::Object(obj) => {
                let p = obj
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "attachment object must include nonempty `path`".to_owned())?;
                let fname = obj
                    .get("filename")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let mime = obj
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                (p, fname, mime)
            }
            _ => {
                return Err(
                    "`attachments` entries must be file path strings or `{path}` objects"
                        .to_owned(),
                )
            }
        };

        if raw_path.is_empty() || raw_path.contains('\0') || raw_path.chars().any(char::is_control)
        {
            return Err("attachment path is empty or contains invalid characters".to_owned());
        }
        let path_obj = Path::new(raw_path);
        reject_parent_dir_components(path_obj, "attachment path")?;

        let resolved = if path_obj.is_absolute() {
            path_obj.to_path_buf()
        } else {
            relative_base.join(path_obj)
        };
        reject_sensitive_secret_path(&resolved)?;
        let canon = real_path(&resolved)
            .map_err(|e| format!("attachment `{raw_path}` could not be resolved: {e}"))?;
        reject_sensitive_secret_path(&canon)?;
        if !allowed.iter().any(|root| canon.starts_with(root)) {
            return Err(format!(
                "attachment `{raw_path}` is outside allowed workspace directories"
            ));
        }

        let data = open_regular_file_bounded(&canon, raw_path)?;
        total_bytes = total_bytes.saturating_add(data.len());
        if total_bytes > MAX_OUTBOUND_TOTAL_ATTACHMENT_BYTES {
            return Err(format!(
                "total attachment size exceeds maximum ({MAX_OUTBOUND_TOTAL_ATTACHMENT_BYTES} bytes)"
            ));
        }

        let sha256 = sha256_hex(&data);
        let taint_match = core.mail().tainted_attachment_match(core, &canon, &sha256);
        if taint_match.is_tainted {
            touched_tainted = true;
            for org_id in taint_match.org_ids {
                if !touched_tainted_orgs.contains(&org_id) {
                    touched_tainted_orgs.push(org_id);
                }
            }
        }

        let default_name = canon
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("attachment.bin");
        let filename = sanitize_attachment_filename(filename_override.unwrap_or(default_name));
        let mime_type = mime_override
            .unwrap_or_else(|| guess_mime_type(&canon))
            .to_owned();
        validate_mime_type(&mime_type)?;

        let size = data.len();
        bound.push(BoundOutboundAttachment {
            path: canon,
            sha256,
            size,
            filename: filename.clone(),
            mime_type: mime_type.clone(),
        });
        items.push(OutboundAttachment {
            filename,
            mime_type,
            data,
        });
    }

    Ok(LoadedOutboundAttachments {
        items,
        bound,
        touched_tainted,
        touched_tainted_orgs,
    })
}

fn mark_mail_read_taint(core: &Core, agent_id: Option<&str>, account: &MailAccount, source: &str) {
    let Some(agent_id) = agent_id else {
        return;
    };
    core.space()
        .taint()
        .mark_untrusted(agent_id, &format!("{source}:{}", account.alias));
    if let MailSpaceScope::Org { org_id } = &account.space_scope {
        core.space().taint().mark_org(agent_id, org_id);
    }
}

fn check_account_space_boundary(
    core: &Core,
    agent_id: Option<&str>,
    account: &MailAccount,
) -> Result<(), String> {
    let target = match &account.space_scope {
        MailSpaceScope::Home => WriteTarget::Personal,
        MailSpaceScope::Org { org_id } => WriteTarget::Org { org_id },
    };
    core.space()
        .taint()
        .check_space_boundary_write(agent_id, None, None, target)
}

async fn imap_search_items(
    host: &str,
    port: u16,
    mailbox: &str,
    auth: &ImapAuth,
    query: &str,
    limit: usize,
) -> Result<Vec<Value>, String> {
    let mut session = imap::ImapSession::connect(host, port, auth).await?;
    let _ = session.select(mailbox).await?;
    let criteria = build_imap_search_criteria(query)?;
    let mut uids = session.uid_search(&criteria).await?;
    uids.sort_unstable();
    uids.reverse();
    uids.truncate(limit);
    let mut items = Vec::with_capacity(uids.len());
    if !uids.is_empty() {
        let range = uids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let fetched = session.uid_fetch_headers(&range).await?;
        for msg in fetched {
            let parsed = parse_raw_message(&msg.raw);
            items.push(json!({
                "id": msg.uid.to_string(),
                "messageId": parsed.message_id,
                "from": parsed.from,
                "subject": parsed.subject,
                "date": parsed.date,
                "flags": msg.flags,
            }));
        }
    }
    session.logout().await;
    Ok(items)
}

fn build_imap_search_criteria(query: &str) -> Result<String, String> {
    let trimmed = query.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("in:inbox") || trimmed == "*" {
        return Ok("ALL".to_owned());
    }
    let mut clauses: Vec<String> = Vec::new();
    for token in trimmed.split_whitespace() {
        if token.eq_ignore_ascii_case("is:unread") {
            clauses.push("UNSEEN".to_owned());
        } else if token.eq_ignore_ascii_case("is:read") {
            clauses.push("SEEN".to_owned());
        } else if let Some(from) = token.strip_prefix("from:") {
            clauses.push(format!("FROM {}", imap::quote_imap_string(from)?));
        } else if let Some(to) = token.strip_prefix("to:") {
            clauses.push(format!("TO {}", imap::quote_imap_string(to)?));
        } else if let Some(subject) = token.strip_prefix("subject:") {
            clauses.push(format!("SUBJECT {}", imap::quote_imap_string(subject)?));
        } else if !token.starts_with("in:") {
            clauses.push(format!("TEXT {}", imap::quote_imap_string(token)?));
        }
    }
    if clauses.is_empty() {
        Ok("ALL".to_owned())
    } else {
        Ok(clauses.join(" "))
    }
}

fn to_imap_auth(auth: ResolvedAuth) -> Result<ImapAuth, String> {
    match auth {
        ResolvedAuth::ImapSmtpPassword { username, password } => {
            Ok(ImapAuth::Login { username, password })
        }
        ResolvedAuth::ImapSmtpXOAuth2 {
            username,
            access_token,
        } => Ok(ImapAuth::XOAuth2 {
            username,
            access_token,
        }),
        _ => Err("account credentials are not IMAP-compatible".to_owned()),
    }
}

fn str_param<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn required_str_param<'a>(params: &'a Value, key: &str) -> Result<&'a str, String> {
    str_param(params, key).ok_or_else(|| format!("`{key}` is required"))
}

pub(crate) fn required_message_id_param(params: &Value) -> Result<&str, String> {
    str_param(params, "messageId")
        .or_else(|| str_param(params, "id"))
        .ok_or_else(|| "`messageId` is required".to_owned())
}

fn string_list_param(params: &Value, key: &str) -> Result<Vec<String>, String> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(single)) => Ok(mime::split_address_list(single)),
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
