//! Gmail passive cited ingestion adapter (threads, invoices, confirmations, renewals).
//!
//! Security & ACL invariant:
//! - Strictly mailbox-owner `AclScope::Personal` (`org_id = None`, `store_key = "personal"`,
//!   `principals = [owner_principal]`) by default.
//! - ONLY maps to `AclScope::Project` when `ctx.allow_project_binding == true` and an explicit
//!   `default_project_store_key` is configured — NEVER auto-promotes personal email into org scope!
//! - Reuses `crate::server::mail::sanitize` to strip HTML/CSS/invisible prompt-smuggling Unicode.

use std::future::Future;
use std::pin::Pin;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{check_http_status, read_bounded_json, slug_token, MAX_API_JSON_BYTES};
use crate::server::mail::sanitize::{sanitize_html_to_text, sanitize_plain_text};
use crate::server::saas_ingest::types::{
    AclPolicy, AclScope, AdapterError, NormalizedSaasRecord, SaasCitation, SaasConnectorKind,
    SaasIngestionAdapter, SyncBatch, SyncContext,
};

const GMAIL_API_BASE: &str = "https://gmail.googleapis.com/gmail/v1/users/me";
const DEFAULT_SEED_QUERY: &str =
    "-in:spam -in:trash (invoice OR receipt OR confirmation OR renewal OR subscription OR contract OR order)";

pub(crate) struct GmailAdapter;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum GmailCursorMode {
    #[default]
    Seed,
    History,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GmailCursor {
    #[serde(default)]
    mode: GmailCursorMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    history_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    page_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_history_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending_msg_ids: Vec<String>,
}

fn parse_gmail_cursor(raw: Option<&str>) -> GmailCursor {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return GmailCursor::default();
    };
    if let Ok(cur) = sikemux_base::json::from_str::<GmailCursor>(text) {
        return cur;
    }
    GmailCursor {
        mode: GmailCursorMode::History,
        history_id: Some(text.to_owned()),
        page_token: None,
        pending_history_id: None,
        pending_msg_ids: Vec::new(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProfileResp {
    history_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryResp {
    #[serde(default)]
    history: Vec<HistoryEntry>,
    #[serde(default)]
    history_id: Option<String>,
    #[serde(default)]
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryEntry {
    #[serde(default)]
    messages_added: Vec<HistoryAdded>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryAdded {
    message: MsgRef,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessageListResp {
    #[serde(default)]
    messages: Vec<MsgRef>,
    #[serde(default)]
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct MsgRef {
    id: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawGmailMsg {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) thread_id: String,
    #[serde(default)]
    pub(crate) internal_date: Option<String>,
    #[serde(default)]
    pub(crate) label_ids: Vec<String>,
    #[serde(default)]
    pub(crate) snippet: String,
    #[serde(default)]
    pub(crate) payload: Option<RawGmailPayload>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawGmailPayload {
    #[serde(default)]
    pub(crate) mime_type: String,
    #[serde(default)]
    pub(crate) headers: Vec<RawGmailHeader>,
    #[serde(default)]
    pub(crate) body: Option<RawGmailBody>,
    #[serde(default)]
    pub(crate) parts: Vec<RawGmailPayload>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct RawGmailHeader {
    pub(crate) name: String,
    pub(crate) value: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct RawGmailBody {
    #[serde(default)]
    pub(crate) data: Option<String>,
}

fn header_value<'a>(payload: &'a RawGmailPayload, name: &str) -> Option<&'a str> {
    payload
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case(name))
        .map(|h| h.value.trim())
        .filter(|s| !s.is_empty())
}

fn decode_b64url(data: &str) -> String {
    let cleaned = data.trim().trim_end_matches('=');
    URL_SAFE_NO_PAD
        .decode(cleaned)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}

fn extract_gmail_body(payload: &RawGmailPayload) -> String {
    let mut plain = String::new();
    let mut html = String::new();
    collect_parts(payload, &mut plain, &mut html);
    if !plain.trim().is_empty() {
        sanitize_plain_text(&plain)
    } else if !html.trim().is_empty() {
        sanitize_html_to_text(&html)
    } else {
        String::new()
    }
}

fn collect_parts(part: &RawGmailPayload, plain: &mut String, html: &mut String) {
    let mime = part.mime_type.to_ascii_lowercase();
    if let Some(data) = part.body.as_ref().and_then(|b| b.data.as_deref()) {
        if mime == "text/plain" && plain.is_empty() {
            plain.push_str(&decode_b64url(data));
        } else if mime == "text/html" && html.is_empty() {
            html.push_str(&decode_b64url(data));
        }
    }
    for child in &part.parts {
        collect_parts(child, plain, html);
    }
}

fn classify_mail_signal(subject: &str, labels: &[String]) -> &'static str {
    let lower = subject.to_ascii_lowercase();
    if lower.contains("invoice") || lower.contains("receipt") || lower.contains("billing") {
        "invoice"
    } else if lower.contains("renewal") || lower.contains("subscription") {
        "renewal"
    } else if lower.contains("confirmation")
        || lower.contains("confirmed")
        || lower.contains("order")
    {
        "confirmation"
    } else if labels.iter().any(|l| l.eq_ignore_ascii_case("IMPORTANT")) {
        "important"
    } else {
        "thread"
    }
}

pub(crate) fn normalize_gmail_message(
    ctx: &SyncContext,
    msg: &RawGmailMsg,
) -> Option<NormalizedSaasRecord> {
    if msg
        .label_ids
        .iter()
        .any(|l| l.eq_ignore_ascii_case("SPAM") || l.eq_ignore_ascii_case("TRASH"))
    {
        return None;
    }

    let subject = msg
        .payload
        .as_ref()
        .and_then(|p| header_value(p, "Subject"))
        .unwrap_or("(no subject)")
        .to_owned();
    let from_raw = msg
        .payload
        .as_ref()
        .and_then(|p| header_value(p, "From"))
        .unwrap_or("");
    let date_header = msg
        .payload
        .as_ref()
        .and_then(|p| header_value(p, "Date"))
        .map(str::to_owned);

    // Strip raw email address from author/title metadata to respect Rule #15.
    let sender_label = from_raw
        .split('<')
        .next()
        .map(|s| s.trim().trim_matches('"'))
        .filter(|s| !s.is_empty() && !s.contains('@'))
        .map(str::to_owned);

    let extracted_body = msg
        .payload
        .as_ref()
        .map(extract_gmail_body)
        .unwrap_or_default();
    let body_content = if extracted_body.trim().is_empty() {
        sanitize_plain_text(&msg.snippet)
    } else {
        extracted_body
    };
    if body_content.trim().is_empty() {
        return None;
    }

    // Strict ACL invariant: Gmail stays mailbox-owner `personal` unless explicitly project-bound.
    let (acl, org_id, target_store_key) = if ctx.allow_project_binding {
        if let Some(project_key) = ctx
            .default_project_store_key
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "personal" && !s.starts_with("org:"))
        {
            (
                AclPolicy::new(AclScope::Project, [ctx.owner_principal.clone()]),
                ctx.default_org_id.clone(),
                Some(project_key.to_owned()),
            )
        } else {
            (
                AclPolicy::personal(ctx.owner_principal.clone()),
                None,
                Some("personal".to_owned()),
            )
        }
    } else {
        (
            AclPolicy::personal(ctx.owner_principal.clone()),
            None,
            Some("personal".to_owned()),
        )
    };

    let thread_id = if msg.thread_id.trim().is_empty() {
        msg.id.clone()
    } else {
        msg.thread_id.clone()
    };
    let canonical_url = format!("https://mail.google.com/mail/u/0/#all/{thread_id}");
    let updated_at_ms = msg
        .internal_date
        .as_deref()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let signal = classify_mail_signal(&subject, &msg.label_ids);
    let title = format!("Gmail ({signal}): {subject}");

    let mut lines = vec![
        format!("Subject: {subject}"),
        format!("Category: {signal}"),
        format!("URL: {canonical_url}"),
    ];
    if let Some(ref d) = date_header {
        lines.push(format!("Date: {d}"));
    }
    lines.push(String::new());
    lines.push(body_content);

    let topic_slug = slug_token(signal);
    Some(NormalizedSaasRecord {
        citation: SaasCitation {
            connector: SaasConnectorKind::Gmail,
            account_id: ctx.account_id.clone(),
            external_id: format!("{thread_id}:{}", msg.id),
            canonical_url,
            title: title.clone(),
            author: sender_label,
            updated_at_ms,
        },
        kind: "gmail_thread".to_owned(),
        body_text: lines.join("\n"),
        acl,
        target_store_key,
        org_id,
        topic_key: format!("gmail-{topic_slug}"),
        topic_title: format!("Gmail {signal} threads"),
        triggers: vec!["gmail".to_owned(), signal.to_owned()],
        summary_claim: Some(title),
        extra_metadata: json!({
            "messageId": msg.id,
            "threadId": thread_id,
            "signal": signal,
            "labels": msg.label_ids,
        }),
    })
}

impl SaasIngestionAdapter for GmailAdapter {
    fn connector(&self) -> SaasConnectorKind {
        SaasConnectorKind::Gmail
    }

    fn fetch_incremental<'a>(
        &'a self,
        http: &'a reqwest::Client,
        ctx: &'a SyncContext,
    ) -> Pin<Box<dyn Future<Output = Result<SyncBatch, AdapterError>> + Send + 'a>> {
        Box::pin(async move {
            let base = ctx.api_base(GMAIL_API_BASE);
            let token = ctx.credential.expose();
            let max_items = ctx.max_items.clamp(1, 50);
            let mut state = parse_gmail_cursor(ctx.cursor.as_deref());

            let mut msg_ids: Vec<String> = Vec::new();
            let mut has_more = false;

            if !state.pending_msg_ids.is_empty() {
                // Drain persisted overflow IDs from a previous oversized history/seed page
                // before issuing the next page fetch or promoting `pending_history_id`.
                let take_n = max_items.min(state.pending_msg_ids.len());
                msg_ids = state.pending_msg_ids.drain(..take_n).collect();
                if !state.pending_msg_ids.is_empty() || state.page_token.is_some() {
                    has_more = true;
                } else {
                    state.mode = GmailCursorMode::History;
                    if let Some(hid) = state.pending_history_id.take() {
                        state.history_id = Some(hid);
                    }
                    has_more = false;
                }
            } else {
                let mut need_seed_list =
                    state.mode == GmailCursorMode::Seed || state.history_id.is_none();

                if !need_seed_list {
                    if let Some(start_hid) = state
                        .history_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                    {
                        let max_res = max_items.to_string();
                        let mut req = http
                            .get(format!("{base}/history"))
                            .bearer_auth(token)
                            .query(&[
                                ("startHistoryId", start_hid.as_str()),
                                ("historyTypes", "messageAdded"),
                                ("maxResults", max_res.as_str()),
                            ]);
                        if let Some(ref pt) = state.page_token {
                            req = req.query(&[("pageToken", pt.as_str())]);
                        }
                        let resp = req.send().await.map_err(|e| {
                            AdapterError::Transient(format!("Gmail history failed: {e}"))
                        })?;
                        if resp.status() == StatusCode::NOT_FOUND {
                            // History ID expired: reset cleanly into Seed mode.
                            state = GmailCursor::default();
                            need_seed_list = true;
                        } else {
                            let resp = check_http_status(resp, "Gmail history").await?;
                            let parsed: HistoryResp =
                                read_bounded_json(resp, "Gmail history", MAX_API_JSON_BYTES)
                                    .await?;
                            for entry in parsed.history {
                                for added in entry.messages_added {
                                    if !msg_ids.contains(&added.message.id) {
                                        msg_ids.push(added.message.id);
                                    }
                                }
                            }
                            let next_pt = parsed
                                .next_page_token
                                .map(|s| s.trim().to_owned())
                                .filter(|s| !s.is_empty());
                            let candidate_hid = parsed
                                .history_id
                                .or_else(|| state.pending_history_id.clone());
                            // `history.list` `maxResults` caps history entries, not added
                            // messages, so persist any overflow IDs in the cursor and drain them
                            // on subsequent syncs before advancing `page_token` or `history_id`.
                            let overflow = if msg_ids.len() > max_items {
                                msg_ids.split_off(max_items)
                            } else {
                                Vec::new()
                            };
                            if !overflow.is_empty() || next_pt.is_some() {
                                has_more = true;
                                state.mode = GmailCursorMode::History;
                                state.pending_msg_ids = overflow;
                                state.page_token = next_pt;
                                state.pending_history_id = candidate_hid;
                            } else {
                                state.mode = GmailCursorMode::History;
                                if let Some(hid) = candidate_hid {
                                    state.history_id = Some(hid);
                                }
                                state.page_token = None;
                                state.pending_history_id = None;
                                state.pending_msg_ids.clear();
                            }
                        }
                    }
                }

                if need_seed_list {
                    if state.pending_history_id.is_none() {
                        let profile_resp = http
                            .get(format!("{base}/profile"))
                            .bearer_auth(token)
                            .send()
                            .await
                            .map_err(|e| {
                                AdapterError::Transient(format!("Gmail profile failed: {e}"))
                            })?;
                        let profile_resp = check_http_status(profile_resp, "Gmail profile").await?;
                        let profile: ProfileResp =
                            read_bounded_json(profile_resp, "Gmail profile", MAX_API_JSON_BYTES)
                                .await?;
                        state.pending_history_id = Some(profile.history_id);
                    }

                    let max_res = max_items.to_string();
                    let mut list_req = http
                        .get(format!("{base}/messages"))
                        .bearer_auth(token)
                        .query(&[("q", DEFAULT_SEED_QUERY), ("maxResults", max_res.as_str())]);
                    if let Some(ref pt) = state.page_token {
                        list_req = list_req.query(&[("pageToken", pt.as_str())]);
                    }
                    let list_resp = list_req.send().await.map_err(|e| {
                        AdapterError::Transient(format!("Gmail messages.list failed: {e}"))
                    })?;
                    let list_resp = check_http_status(list_resp, "Gmail messages.list").await?;
                    let listed: MessageListResp =
                        read_bounded_json(list_resp, "Gmail messages.list", MAX_API_JSON_BYTES)
                            .await?;
                    for m in listed.messages {
                        if !msg_ids.contains(&m.id) {
                            msg_ids.push(m.id);
                        }
                    }
                    let next_pt = listed
                        .next_page_token
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty());
                    let overflow = if msg_ids.len() > max_items {
                        msg_ids.split_off(max_items)
                    } else {
                        Vec::new()
                    };
                    if next_pt.is_some() || !overflow.is_empty() {
                        has_more = true;
                        state.mode = GmailCursorMode::Seed;
                        state.pending_msg_ids = overflow;
                        state.page_token = next_pt;
                    } else {
                        state.mode = GmailCursorMode::History;
                        state.history_id = state.pending_history_id.take();
                        state.page_token = None;
                        state.pending_msg_ids.clear();
                    }
                }
            }

            let mut records = Vec::new();
            for id in msg_ids {
                let resp = http
                    .get(format!("{base}/messages/{id}"))
                    .bearer_auth(token)
                    .query(&[("format", "full")])
                    .send()
                    .await
                    .map_err(|e| {
                        AdapterError::Transient(format!("Gmail messages.get failed: {e}"))
                    })?;
                // Skip deleted messages (HTTP 404) cleanly instead of aborting the batch.
                if resp.status() == StatusCode::NOT_FOUND {
                    continue;
                }
                let resp = check_http_status(resp, "Gmail messages.get").await?;
                let raw: RawGmailMsg =
                    read_bounded_json(resp, "Gmail messages.get", MAX_API_JSON_BYTES).await?;
                if let Some(rec) = normalize_gmail_message(ctx, &raw) {
                    records.push(rec);
                }
            }

            let next_cursor = if state.history_id.is_some()
                || state.page_token.is_some()
                || state.pending_history_id.is_some()
                || !state.pending_msg_ids.is_empty()
            {
                serde_json::to_string(&state).ok()
            } else {
                ctx.cursor.clone()
            };

            Ok(SyncBatch {
                records,
                next_cursor,
                has_more,
            })
        })
    }
}
