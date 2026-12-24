//! Provider-agnostic `mail` family subsystem (`accounts`, `search`, `thread`, `message`,
//! `draft`, `label`, `send`), backed by Gmail REST API or pure-Rust IMAP/SMTP.
//!
//! Security invariants enforced in core:
//! - Every inbound message body is sanitized (HTML/CSS/invisible-Unicode stripped) and wrapped in
//!   a per-call nonce-delimited `<untrusted_mail>` envelope.
//! - Every inbound read marks the calling agent tainted (`taint.mark_untrusted`).
//! - `mail.draft` is always safe without blocking.
//! - `mail.send` ALWAYS checks Lethal-Trifecta egress taint, Home/Work Space boundary isolation,
//!   OutboundBudget, and requires non-bypassable person confirmation (`propose_mail_send`) even
//!   in YOLO permission mode.

pub(crate) mod auth;
pub(crate) mod gmail;
pub(crate) mod imap;
pub(crate) mod mime;
pub(crate) mod sanitize;
pub(crate) mod smtp;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use serde_json::{json, Value};

use crate::cli::protocol::HarnessRequest;
use crate::server::changed::{ChangedCore, What};
use crate::server::parts::Parts;
use crate::server::space::taint::WriteTarget;
use crate::server::Core;
use sikemux_repo::server::repo_state::RepoParts;

pub use auth::{MailAccount, MailAccountSummary, MailBackend, MailSpaceScope, MailTokenProvider};

use auth::{
    account_summary, force_refresh_gmail_token, is_gmail_unauthorized, load_accounts,
    resolve_account, resolve_auth, ResolvedAuth,
};
use imap::ImapAuth;
use mime::{build_rfc5322_message, extract_email_address, parse_raw_message, OutboundMessage};
use sanitize::{wrap_untrusted_mail, EnvelopeMeta};
use smtp::SmtpAuth;

pub(crate) struct Mail {
    data_dir: Option<PathBuf>,
    token_provider: RwLock<Option<Arc<dyn MailTokenProvider>>>,
    http: OnceLock<reqwest::Client>,
}

impl Mail {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self {
            data_dir: data_dir.map(Path::to_path_buf),
            token_provider: RwLock::new(None),
            http: OnceLock::new(),
        }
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
    match request.method.as_str() {
        "mail.accounts" => tool_accounts(core),
        "mail.search" => tool_search(core, request).await,
        "mail.thread" => tool_thread(core, request).await,
        "mail.message" => tool_message(core, request).await,
        "mail.draft" => tool_draft(core, request).await,
        "mail.label" => tool_label(core, request).await,
        "mail.send" => tool_send(core, request).await,
        other => Err(format!("unknown mail tool method `{other}`")),
    }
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

async fn tool_search(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let account = resolve_account(core, str_param(&request.params, "account"))?;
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
    let id = required_str_param(&request.params, "id")?;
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

async fn tool_thread(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let account = resolve_account(core, str_param(&request.params, "account"))?;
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
    check_account_space_boundary(core, request.agent_id.as_deref(), &account)?;
    let to = string_list_param(&request.params, "to")?;
    let cc = string_list_param(&request.params, "cc")?;
    let subject = required_str_param(&request.params, "subject")?;
    let body = required_str_param(&request.params, "body")?;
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
                subject,
                body,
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
                "note": "Draft saved safely (not sent). Use mail_send to request person approval when ready to send.",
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
                subject,
                body,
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
                "note": "Draft appended to IMAP Drafts safely (not sent). Use mail_send to request person approval when ready to send.",
            }))
        }
        _ => Err("mail backend and credential type mismatch".to_owned()),
    }
}

async fn tool_label(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let account = resolve_account(core, str_param(&request.params, "account"))?;
    check_account_space_boundary(core, request.agent_id.as_deref(), &account)?;
    let id = required_str_param(&request.params, "id")?;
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

/// Validates egress taint, Space boundaries, OutboundBudget, and ALWAYS holds `mail_send` behind
/// non-bypassable person confirmation (even in YOLO mode).
async fn tool_send(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent_id = crate::server::caller::agent_of(request, "mail_send")?;
    let account = resolve_account(core, str_param(&request.params, "account"))?;

    // 1. Lethal-Trifecta egress taint gate (cannot be bypassed).
    core.space()
        .taint()
        .check_egress(&agent_id, &format!("mail_send ({})", account.alias))?;

    // 2. Home/Work and cross-Org Space boundary guard.
    check_account_space_boundary(core, Some(&agent_id), &account)?;

    // 3. Validate payload before creating the approval card.
    let draft_id = str_param(&request.params, "draftId");
    let to = string_list_param(&request.params, "to")?;
    let cc = string_list_param(&request.params, "cc")?;
    let subject = str_param(&request.params, "subject").unwrap_or("");
    let body = str_param(&request.params, "body").unwrap_or("");
    if draft_id.is_none() && (to.is_empty() || subject.trim().is_empty() || body.trim().is_empty())
    {
        return Err(
            "mail_send needs either `draftId` or `to`, `subject`, and `body` (recommended: create a draft first with mail_draft)"
                .to_owned(),
        );
    }
    if !to.is_empty() {
        let preview_msg = OutboundMessage {
            from: account.self_addresses.first().map(String::as_str),
            to: &to,
            cc: &cc,
            subject,
            body,
            in_reply_to: str_param(&request.params, "inReplyTo"),
            references: str_param(&request.params, "references"),
        };
        let _ = build_rfc5322_message(&preview_msg)?;
    }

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
            sikemux_repo::server::attention::OutboundDecision::Bundle { release_at, reason } => {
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
            | sikemux_repo::server::attention::OutboundDecision::Hold { .. } => {}
        }
    }

    // 5. Non-bypassable draft-first person approval (even in YOLO permission mode).
    let mut normalized_args = request.params.clone();
    if let Some(map) = normalized_args.as_object_mut() {
        map.insert("account".to_owned(), Value::String(account.id.clone()));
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
    )
}

/// Executes a `mail_send` call strictly after the person clicks **Approve** on the approval card.
pub(crate) async fn execute_approved_send(
    core: &Arc<Core>,
    arguments: &Value,
) -> Result<Value, String> {
    let account = resolve_account(core, str_param(arguments, "account"))?;
    let auth = resolve_auth(core, &account).await?;
    let draft_id = str_param(arguments, "draftId");
    let thread_id = str_param(arguments, "threadId");
    let to = string_list_param(arguments, "to")?;
    let cc = string_list_param(arguments, "cc")?;
    let subject = str_param(arguments, "subject").unwrap_or("");
    let body = str_param(arguments, "body").unwrap_or("");
    let in_reply_to = str_param(arguments, "inReplyTo");
    let references = str_param(arguments, "references");

    match (&account.backend, auth) {
        (MailBackend::Gmail { .. }, ResolvedAuth::GmailBearer { access_token }) => {
            let outbound = (!to.is_empty()).then_some(OutboundMessage {
                from: account.self_addresses.first().map(String::as_str),
                to: &to,
                cc: &cc,
                subject,
                body,
                in_reply_to,
                references,
            });
            match gmail::send_message(
                core.mail().http(),
                &access_token,
                draft_id,
                thread_id,
                outbound.as_ref(),
            )
            .await
            {
                Ok(res) => Ok(res),
                Err(err) if is_gmail_unauthorized(&err) => {
                    if let Some(refreshed) =
                        force_refresh_gmail_token(core, &account, &access_token).await
                    {
                        gmail::send_message(
                            core.mail().http(),
                            &refreshed,
                            draft_id,
                            thread_id,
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
            let outbound = OutboundMessage {
                from: Some(&envelope_from),
                to: &to,
                cc: &cc,
                subject,
                body,
                in_reply_to,
                references,
            };
            let raw = build_rfc5322_message(&outbound)?;
            let mut recipients = Vec::with_capacity(to.len() + cc.len());
            for raw_addr in to.iter().chain(cc.iter()) {
                let addr = extract_email_address(raw_addr).unwrap_or_else(|| raw_addr.clone());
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
            }))
        }
        _ => Err("mail backend and credential type mismatch".to_owned()),
    }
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

fn string_list_param(params: &Value, key: &str) -> Result<Vec<String>, String> {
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
