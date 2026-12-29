//! Lightweight Gmail REST API v1 client over already-linked `reqwest`.
//!
//! Uses `users.history.list` (2 quota units/call) for zero-LLM delta sync and exposes compact
//! read/draft/label/send operations for the `mail` family tool.

use std::time::Duration;

use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::mime::{
    build_rfc5322_message, extract_filename_param, normalize_message_id, AttachmentMeta,
    OutboundMessage, ParsedAttachment, ParsedHeaders,
};
use super::sanitize::{sanitize_html_to_text, sanitize_plain_text, strip_invisible_unicode};

const GMAIL_API_BASE: &str = "https://gmail.googleapis.com/gmail/v1/users/me";
const GMAIL_UPLOAD_BASE: &str = "https://gmail.googleapis.com/upload/gmail/v1/users/me";
const GMAIL_SIMPLE_RAW_LIMIT_BYTES: usize = 4 * 1024 * 1024;
const GMAIL_UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);
const GMAIL_ATTACHMENT_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_GMAIL_JSON_BYTES: usize = 4 * 1024 * 1024;
const MAX_GMAIL_MESSAGE_JSON_BYTES: usize = 30 * 1024 * 1024;
const MAX_GMAIL_ERROR_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct GmailProfile {
    pub(crate) email_address: String,
    pub(crate) history_id: String,
}

#[derive(Clone, Debug)]
pub(crate) struct GmailMessage {
    pub(crate) id: String,
    pub(crate) thread_id: String,
    pub(crate) message_id: Option<String>,
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) cc: String,
    pub(crate) bcc: String,
    pub(crate) subject: String,
    pub(crate) date: Option<String>,
    pub(crate) snippet: String,
    pub(crate) body_text: String,
    pub(crate) labels: Vec<String>,
    pub(crate) headers: ParsedHeaders,
    pub(crate) attachments: Vec<AttachmentMeta>,
    pub(crate) inline_attachments: Vec<ParsedAttachment>,
}

#[derive(Clone, Debug)]
pub(crate) struct GmailHistoryDelta {
    pub(crate) history_id: String,
    pub(crate) added_message_ids: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) enum HistoryError {
    Expired,
    Other(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProfileResponse {
    email_address: String,
    history_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryResponse {
    #[serde(default)]
    history: Vec<HistoryRecord>,
    #[serde(default)]
    history_id: Option<String>,
    #[serde(default)]
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryRecord {
    #[serde(default)]
    messages_added: Vec<HistoryMessageAdded>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryMessageAdded {
    message: MessageRef,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessageListResponse {
    #[serde(default)]
    messages: Vec<MessageRef>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessageRef {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawGmailMessage {
    id: String,
    #[serde(default)]
    thread_id: String,
    #[serde(default)]
    label_ids: Vec<String>,
    #[serde(default)]
    snippet: String,
    #[serde(default)]
    payload: Option<RawGmailPart>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawGmailPart {
    #[serde(default)]
    part_id: String,
    #[serde(default)]
    mime_type: String,
    #[serde(default)]
    filename: String,
    #[serde(default)]
    headers: Vec<RawGmailHeader>,
    #[serde(default)]
    body: Option<RawGmailBody>,
    #[serde(default)]
    parts: Vec<RawGmailPart>,
}

#[derive(Deserialize)]
struct RawGmailHeader {
    name: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawGmailBody {
    #[serde(default)]
    attachment_id: Option<String>,
    #[serde(default)]
    size: usize,
    #[serde(default)]
    data: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawGmailThread {
    #[serde(default)]
    messages: Vec<RawGmailMessage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DraftResponse {
    id: String,
    #[serde(default)]
    message: Option<SentMessageRef>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawGmailDraft {
    #[allow(dead_code)]
    id: String,
    #[serde(default)]
    message: Option<RawGmailMessage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SentMessageRef {
    id: String,
    #[serde(default)]
    thread_id: String,
}

pub(crate) async fn get_profile(
    client: &reqwest::Client,
    token: &str,
) -> Result<GmailProfile, String> {
    let resp = client
        .get(format!("{GMAIL_API_BASE}/profile"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|error| format!("Gmail profile request failed: {error}"))?;
    let resp = check_status(resp, "Gmail profile").await?;
    let body: ProfileResponse = read_json(resp, "Gmail profile", MAX_GMAIL_JSON_BYTES).await?;
    Ok(GmailProfile {
        email_address: body.email_address,
        history_id: body.history_id,
    })
}

/// Fetches messages added since `start_history_id` (2 Gmail API quota units per page).
pub(crate) async fn history_list_added(
    client: &reqwest::Client,
    token: &str,
    start_history_id: &str,
) -> Result<GmailHistoryDelta, HistoryError> {
    let mut page_token: Option<String> = None;
    let mut latest_history_id = start_history_id.to_owned();
    let mut added_ids: Vec<String> = Vec::new();

    for _ in 0..10 {
        let mut req = client
            .get(format!("{GMAIL_API_BASE}/history"))
            .bearer_auth(token)
            .query(&[
                ("startHistoryId", start_history_id),
                ("historyTypes", "messageAdded"),
                ("maxResults", "100"),
            ]);
        if let Some(ref pt) = page_token {
            req = req.query(&[("pageToken", pt.as_str())]);
        }
        let resp = req
            .send()
            .await
            .map_err(|error| HistoryError::Other(format!("Gmail history.list failed: {error}")))?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Err(HistoryError::Expired);
        }
        let resp = check_status(resp, "Gmail history.list")
            .await
            .map_err(HistoryError::Other)?;
        let page: HistoryResponse = read_json(resp, "Gmail history", MAX_GMAIL_JSON_BYTES)
            .await
            .map_err(HistoryError::Other)?;
        if let Some(hid) = page.history_id {
            latest_history_id = hid;
        }
        for record in page.history {
            for added in record.messages_added {
                if !added_ids.contains(&added.message.id) {
                    added_ids.push(added.message.id);
                }
            }
        }
        match page.next_page_token {
            Some(next) if !next.is_empty() => page_token = Some(next),
            _ => break,
        }
    }

    Ok(GmailHistoryDelta {
        history_id: latest_history_id,
        added_message_ids: added_ids,
    })
}

pub(crate) async fn search_messages(
    client: &reqwest::Client,
    token: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<GmailMessage>, String> {
    let max_results = limit.clamp(1, 50).to_string();
    let resp = client
        .get(format!("{GMAIL_API_BASE}/messages"))
        .bearer_auth(token)
        .query(&[("q", query), ("maxResults", max_results.as_str())])
        .send()
        .await
        .map_err(|error| format!("Gmail search failed: {error}"))?;
    let resp = check_status(resp, "Gmail search").await?;
    let list: MessageListResponse = read_json(resp, "Gmail search", MAX_GMAIL_JSON_BYTES).await?;

    let mut results = Vec::with_capacity(list.messages.len());
    for item in list.messages {
        if let Ok(msg) = get_message(client, token, &item.id, "metadata").await {
            results.push(msg);
        }
    }
    Ok(results)
}

pub(crate) async fn get_message(
    client: &reqwest::Client,
    token: &str,
    message_id: &str,
    format: &str,
) -> Result<GmailMessage, String> {
    let message_id = validate_gmail_path_segment("messageId", message_id)?;
    let resp = client
        .get(format!("{GMAIL_API_BASE}/messages/{message_id}"))
        .bearer_auth(token)
        .query(&[("format", format)])
        .send()
        .await
        .map_err(|error| format!("Gmail messages.get failed: {error}"))?;
    let resp = check_status(resp, "Gmail messages.get").await?;
    let raw: RawGmailMessage =
        read_json(resp, "Gmail message", MAX_GMAIL_MESSAGE_JSON_BYTES).await?;
    Ok(convert_gmail_message(raw))
}

pub(crate) async fn get_attachment(
    client: &reqwest::Client,
    token: &str,
    message_id: &str,
    attachment_id: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let message_id = validate_gmail_path_segment("messageId", message_id)?;
    let attachment_id = validate_gmail_path_segment("attachmentId", attachment_id)?;
    let resp = client
        .get(format!(
            "{GMAIL_API_BASE}/messages/{message_id}/attachments/{attachment_id}"
        ))
        .bearer_auth(token)
        .timeout(GMAIL_ATTACHMENT_DOWNLOAD_TIMEOUT)
        .send()
        .await
        .map_err(|error| format!("Gmail messages.attachments.get failed: {error}"))?;
    let resp = check_status(resp, "Gmail messages.attachments.get").await?;
    let max_json_bytes = (max_bytes / 3 + 2).saturating_mul(4).saturating_add(4096);
    let body: RawGmailBody = read_json(resp, "Gmail attachment", max_json_bytes).await?;
    if body.size > max_bytes {
        return Err(format!(
            "attachment exceeds maximum allowed download size ({} > {max_bytes} bytes)",
            body.size
        ));
    }
    let raw_data = body
        .data
        .as_deref()
        .ok_or_else(|| "Gmail attachment response contained no data".to_owned())?;
    let decoded = decode_gmail_base64_bytes(raw_data)
        .ok_or_else(|| "Gmail attachment base64 decode failed".to_owned())?;
    if decoded.len() > max_bytes {
        return Err(format!(
            "attachment exceeds maximum allowed download size ({} > {max_bytes} bytes)",
            decoded.len()
        ));
    }
    Ok(decoded)
}

pub(crate) fn validate_gmail_path_segment<'a>(
    field: &str,
    segment: &'a str,
) -> Result<&'a str, String> {
    let trimmed = segment.trim();
    if trimmed.is_empty()
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(format!("invalid `{field}` value"));
    }
    Ok(trimmed)
}

pub(crate) async fn delete_draft(
    client: &reqwest::Client,
    token: &str,
    draft_id: &str,
) -> Result<(), String> {
    let draft_id = validate_gmail_path_segment("draftId", draft_id)?;
    let resp = client
        .delete(format!("{GMAIL_API_BASE}/drafts/{draft_id}"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|error| format!("Gmail drafts.delete failed: {error}"))?;
    let _ = check_status(resp, "Gmail drafts.delete").await?;
    Ok(())
}

pub(crate) async fn get_draft(
    client: &reqwest::Client,
    token: &str,
    draft_id: &str,
) -> Result<GmailMessage, String> {
    let draft_id = validate_gmail_path_segment("draftId", draft_id)?;
    let resp = client
        .get(format!("{GMAIL_API_BASE}/drafts/{draft_id}"))
        .bearer_auth(token)
        .query(&[("format", "full")])
        .send()
        .await
        .map_err(|error| format!("Gmail drafts.get failed: {error}"))?;
    let resp = check_status(resp, "Gmail drafts.get").await?;
    let raw: RawGmailDraft = read_json(resp, "Gmail draft", MAX_GMAIL_MESSAGE_JSON_BYTES).await?;
    let message = raw
        .message
        .ok_or_else(|| format!("Gmail draft `{draft_id}` has no message payload"))?;
    Ok(convert_gmail_message(message))
}

pub(crate) async fn get_thread(
    client: &reqwest::Client,
    token: &str,
    thread_id: &str,
) -> Result<Vec<GmailMessage>, String> {
    let thread_id = validate_gmail_path_segment("threadId", thread_id)?;
    let resp = client
        .get(format!("{GMAIL_API_BASE}/threads/{thread_id}"))
        .bearer_auth(token)
        .query(&[("format", "full")])
        .send()
        .await
        .map_err(|error| format!("Gmail threads.get failed: {error}"))?;
    let resp = check_status(resp, "Gmail threads.get").await?;
    let raw: RawGmailThread = read_json(resp, "Gmail thread", MAX_GMAIL_MESSAGE_JSON_BYTES).await?;
    Ok(raw
        .messages
        .into_iter()
        .map(convert_gmail_message)
        .collect())
}

pub(crate) fn build_gmail_multipart_upload(
    metadata: &Value,
    raw_rfc5322: &str,
) -> (String, Vec<u8>) {
    let mut boundary = format!("smx-gmail-up-{}", Uuid::new_v4().simple());
    while raw_rfc5322.contains(&boundary) {
        boundary = format!("smx-gmail-up-{}", Uuid::new_v4().simple());
    }
    let meta_json = serde_json::to_string(metadata).unwrap_or_else(|_| "{}".to_owned());
    let mut body = Vec::with_capacity(meta_json.len() + raw_rfc5322.len() + 256);
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(b"Content-Type: application/json; charset=UTF-8\r\n\r\n");
    body.extend_from_slice(meta_json.as_bytes());
    body.extend_from_slice(format!("\r\n--{boundary}\r\n").as_bytes());
    body.extend_from_slice(b"Content-Type: message/rfc822\r\n\r\n");
    body.extend_from_slice(raw_rfc5322.as_bytes());
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/related; boundary=\"{boundary}\""), body)
}

pub(crate) async fn create_or_update_draft(
    client: &reqwest::Client,
    token: &str,
    draft_id: Option<&str>,
    thread_id: Option<&str>,
    outbound: &OutboundMessage<'_>,
) -> Result<Value, String> {
    let validated_draft_id = match draft_id.map(str::trim).filter(|d| !d.is_empty()) {
        Some(existing) => Some(validate_gmail_path_segment("draftId", existing)?),
        None => None,
    };
    let validated_thread_id = match thread_id.map(str::trim).filter(|t| !t.is_empty()) {
        Some(tid) => Some(validate_gmail_path_segment("threadId", tid)?),
        None => None,
    };
    let raw_rfc5322 = build_rfc5322_message(outbound)?;

    let resp = if raw_rfc5322.len() > GMAIL_SIMPLE_RAW_LIMIT_BYTES {
        let mut msg_meta = serde_json::Map::new();
        if let Some(tid) = validated_thread_id {
            msg_meta.insert("threadId".to_owned(), Value::String(tid.to_owned()));
        }
        let metadata = json!({ "message": Value::Object(msg_meta) });
        let (content_type, body) = build_gmail_multipart_upload(&metadata, &raw_rfc5322);
        match validated_draft_id {
            Some(existing) => client
                .put(format!(
                    "{GMAIL_UPLOAD_BASE}/drafts/{existing}?uploadType=multipart"
                ))
                .bearer_auth(token)
                .timeout(GMAIL_UPLOAD_TIMEOUT)
                .header(reqwest::header::CONTENT_TYPE, content_type)
                .body(body)
                .send()
                .await
                .map_err(|error| format!("Gmail drafts.update upload failed: {error}"))?,
            None => client
                .post(format!("{GMAIL_UPLOAD_BASE}/drafts?uploadType=multipart"))
                .bearer_auth(token)
                .timeout(GMAIL_UPLOAD_TIMEOUT)
                .header(reqwest::header::CONTENT_TYPE, content_type)
                .body(body)
                .send()
                .await
                .map_err(|error| format!("Gmail drafts.create upload failed: {error}"))?,
        }
    } else {
        let encoded = URL_SAFE_NO_PAD.encode(raw_rfc5322.as_bytes());
        let mut msg_obj = serde_json::Map::new();
        msg_obj.insert("raw".to_owned(), Value::String(encoded));
        if let Some(tid) = validated_thread_id {
            msg_obj.insert("threadId".to_owned(), Value::String(tid.to_owned()));
        }
        let payload = json!({ "message": Value::Object(msg_obj) });

        match validated_draft_id {
            Some(existing) => client
                .put(format!("{GMAIL_API_BASE}/drafts/{existing}"))
                .bearer_auth(token)
                .json(&payload)
                .send()
                .await
                .map_err(|error| format!("Gmail drafts.update failed: {error}"))?,
            None => client
                .post(format!("{GMAIL_API_BASE}/drafts"))
                .bearer_auth(token)
                .json(&payload)
                .send()
                .await
                .map_err(|error| format!("Gmail drafts.create failed: {error}"))?,
        }
    };
    let resp = check_status(resp, "Gmail draft").await?;
    let created: DraftResponse = read_json(resp, "Gmail draft", MAX_GMAIL_JSON_BYTES).await?;
    Ok(json!({
        "draftId": created.id,
        "messageId": created.message.as_ref().map(|m| m.id.as_str()),
        "threadId": created.message.as_ref().map(|m| m.thread_id.as_str()),
    }))
}

pub(crate) async fn modify_labels(
    client: &reqwest::Client,
    token: &str,
    message_id: &str,
    add_labels: &[String],
    remove_labels: &[String],
) -> Result<Value, String> {
    let message_id = validate_gmail_path_segment("messageId", message_id)?;
    let resp = client
        .post(format!("{GMAIL_API_BASE}/messages/{message_id}/modify"))
        .bearer_auth(token)
        .json(&json!({
            "addLabelIds": add_labels,
            "removeLabelIds": remove_labels,
        }))
        .send()
        .await
        .map_err(|error| format!("Gmail messages.modify failed: {error}"))?;
    let resp = check_status(resp, "Gmail messages.modify").await?;
    let updated: Value = read_json(resp, "Gmail modify", MAX_GMAIL_JSON_BYTES).await?;
    Ok(json!({
        "id": updated.get("id").and_then(Value::as_str).unwrap_or(message_id),
        "labels": updated.get("labelIds").cloned().unwrap_or_else(|| json!([])),
    }))
}

pub(crate) async fn send_message(
    client: &reqwest::Client,
    token: &str,
    draft_id: Option<&str>,
    thread_id: Option<&str>,
    outbound: Option<&OutboundMessage<'_>>,
) -> Result<Value, String> {
    let validated_draft_id = match draft_id.map(str::trim).filter(|d| !d.is_empty()) {
        Some(did) => Some(validate_gmail_path_segment("draftId", did)?),
        None => None,
    };
    let validated_thread_id = match thread_id.map(str::trim).filter(|t| !t.is_empty()) {
        Some(tid) => Some(validate_gmail_path_segment("threadId", tid)?),
        None => None,
    };
    let resp = if let Some(did) = validated_draft_id {
        client
            .post(format!("{GMAIL_API_BASE}/drafts/send"))
            .bearer_auth(token)
            .json(&json!({ "id": did }))
            .send()
            .await
            .map_err(|error| format!("Gmail drafts.send failed: {error}"))?
    } else if let Some(msg) = outbound {
        let raw_rfc5322 = build_rfc5322_message(msg)?;
        if raw_rfc5322.len() > GMAIL_SIMPLE_RAW_LIMIT_BYTES {
            let mut meta_obj = serde_json::Map::new();
            if let Some(tid) = validated_thread_id {
                meta_obj.insert("threadId".to_owned(), Value::String(tid.to_owned()));
            }
            let metadata = Value::Object(meta_obj);
            let (content_type, body) = build_gmail_multipart_upload(&metadata, &raw_rfc5322);
            client
                .post(format!(
                    "{GMAIL_UPLOAD_BASE}/messages/send?uploadType=multipart"
                ))
                .bearer_auth(token)
                .timeout(GMAIL_UPLOAD_TIMEOUT)
                .header(reqwest::header::CONTENT_TYPE, content_type)
                .body(body)
                .send()
                .await
                .map_err(|error| format!("Gmail messages.send upload failed: {error}"))?
        } else {
            let encoded = URL_SAFE_NO_PAD.encode(raw_rfc5322.as_bytes());
            let mut payload = serde_json::Map::new();
            payload.insert("raw".to_owned(), Value::String(encoded));
            if let Some(tid) = validated_thread_id {
                payload.insert("threadId".to_owned(), Value::String(tid.to_owned()));
            }
            client
                .post(format!("{GMAIL_API_BASE}/messages/send"))
                .bearer_auth(token)
                .json(&Value::Object(payload))
                .send()
                .await
                .map_err(|error| format!("Gmail messages.send failed: {error}"))?
        }
    } else {
        return Err("mail_send needs either draftId or to/subject/body".to_owned());
    };
    let resp = check_status(resp, "Gmail send").await?;
    let sent: SentMessageRef = read_json(resp, "Gmail send", MAX_GMAIL_JSON_BYTES).await?;
    Ok(json!({
        "sent": true,
        "id": sent.id,
        "threadId": sent.thread_id,
    }))
}

async fn read_body_capped(
    mut resp: reqwest::Response,
    label: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(format!(
                "{label} response exceeded maximum allowed size ({len} > {max_bytes} bytes)"
            ));
        }
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|error| format!("{label} stream read failed: {error}"))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!(
                "{label} response exceeded maximum allowed size ({max_bytes} bytes)"
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

async fn read_json<T: serde::de::DeserializeOwned>(
    resp: reqwest::Response,
    label: &str,
    max_bytes: usize,
) -> Result<T, String> {
    let bytes = read_body_capped(resp, label, max_bytes).await?;
    sikemux_base::json::from_slice(&bytes)
        .map_err(|error| format!("{label} decode failed: {error}"))
}

async fn check_status(
    mut resp: reqwest::Response,
    label: &str,
) -> Result<reqwest::Response, String> {
    if resp.status().is_success() {
        return Ok(resp);
    }
    let status = resp.status();
    let mut err_bytes = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        let remaining = MAX_GMAIL_ERROR_BYTES.saturating_sub(err_bytes.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        if let Some(slice) = chunk.get(..take) {
            err_bytes.extend_from_slice(slice);
        }
    }
    let text = String::from_utf8_lossy(&err_bytes);
    let snippet = crate::text::clipped(&crate::text::one_line(&text), 200);
    Err(format!("{label} returned HTTP {status}: {snippet}"))
}

fn convert_gmail_message(raw: RawGmailMessage) -> GmailMessage {
    let mut header_pairs = Vec::new();
    let mut plain_parts = Vec::new();
    let mut html_parts = Vec::new();
    let mut attachments = Vec::new();
    let mut inline_attachments = Vec::new();

    if let Some(payload) = raw.payload {
        for h in &payload.headers {
            header_pairs.push((h.name.clone(), h.value.clone()));
        }
        collect_gmail_parts(
            &payload,
            &mut plain_parts,
            &mut html_parts,
            &mut attachments,
            &mut inline_attachments,
            0,
        );
    }

    let headers = ParsedHeaders { raw: header_pairs };
    let body_text = if !plain_parts.is_empty() {
        sanitize_plain_text(&plain_parts.join("\n\n"))
    } else if !html_parts.is_empty() {
        sanitize_html_to_text(&html_parts.join("\n"))
    } else {
        sanitize_plain_text(&raw.snippet)
    };

    GmailMessage {
        id: raw.id,
        thread_id: raw.thread_id,
        message_id: headers.first("Message-ID").map(normalize_message_id),
        from: strip_invisible_unicode(headers.first("From").unwrap_or("")),
        to: strip_invisible_unicode(headers.first("To").unwrap_or("")),
        cc: strip_invisible_unicode(headers.first("Cc").unwrap_or("")),
        bcc: strip_invisible_unicode(headers.first("Bcc").unwrap_or("")),
        subject: strip_invisible_unicode(headers.first("Subject").unwrap_or("")),
        date: headers.first("Date").map(str::to_owned),
        snippet: strip_invisible_unicode(&raw.snippet),
        body_text,
        labels: raw.label_ids,
        headers,
        attachments,
        inline_attachments,
    }
}

#[cfg(test)]
pub(crate) fn parse_gmail_message_json(value: Value) -> Result<GmailMessage, String> {
    let raw: RawGmailMessage =
        serde_json::from_value(value).map_err(|e| format!("decode raw gmail message: {e}"))?;
    Ok(convert_gmail_message(raw))
}

fn collect_gmail_parts(
    part: &RawGmailPart,
    plain_parts: &mut Vec<String>,
    html_parts: &mut Vec<String>,
    attachments: &mut Vec<AttachmentMeta>,
    inline_attachments: &mut Vec<ParsedAttachment>,
    depth: usize,
) {
    if depth > 8 {
        return;
    }
    let mime = part.mime_type.to_ascii_lowercase();
    let attachment_id = part
        .body
        .as_ref()
        .and_then(|b| b.attachment_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let disp_header = part
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("Content-Disposition"))
        .map(|h| h.value.as_str())
        .unwrap_or("");
    let is_attachment_disp = disp_header
        .trim()
        .to_ascii_lowercase()
        .starts_with("attachment");
    let has_filename =
        !part.filename.trim().is_empty() || extract_filename_param(disp_header).is_some();

    let has_inline_data = part
        .body
        .as_ref()
        .and_then(|b| b.data.as_deref())
        .is_some_and(|d| !d.trim().is_empty());
    let is_attachment_leaf = attachment_id.is_some() || has_inline_data;

    let is_attachment = is_attachment_leaf
        && (attachment_id.is_some()
            || is_attachment_disp
            || (has_filename && mime != "text/plain" && mime != "text/html"));

    if is_attachment {
        let raw_name = if !part.filename.trim().is_empty() {
            part.filename.clone()
        } else {
            extract_filename_param(disp_header).unwrap_or_else(|| "attachment".to_owned())
        };
        let filename = strip_invisible_unicode(&raw_name);
        let id = match attachment_id {
            Some(aid) => aid.to_owned(),
            None if !part.part_id.trim().is_empty() => format!("part-{}", part.part_id.trim()),
            None => format!("att-{}", attachments.len() + 1),
        };
        let inline_bytes = part
            .body
            .as_ref()
            .and_then(|b| b.data.as_deref())
            .and_then(decode_gmail_base64_bytes);
        let size = inline_bytes
            .as_ref()
            .map_or_else(|| part.body.as_ref().map_or(0, |b| b.size), Vec::len);
        let meta = AttachmentMeta {
            id,
            filename,
            mime_type: if mime.is_empty() {
                "application/octet-stream".to_owned()
            } else {
                mime
            },
            size,
        };
        attachments.push(meta.clone());
        if let Some(data) = inline_bytes {
            inline_attachments.push(ParsedAttachment {
                meta,
                data,
                decode_error: None,
            });
        }
        return;
    }

    if let Some(data) = part.body.as_ref().and_then(|b| b.data.as_deref()) {
        if let Some(decoded) = decode_gmail_base64(data) {
            if mime == "text/html" {
                html_parts.push(decoded);
            } else if mime.starts_with("text/") || mime.is_empty() {
                plain_parts.push(decoded);
            }
        }
    }
    for child in &part.parts {
        collect_gmail_parts(
            child,
            plain_parts,
            html_parts,
            attachments,
            inline_attachments,
            depth + 1,
        );
    }
}

fn decode_gmail_base64_bytes(raw: &str) -> Option<Vec<u8>> {
    let compact: String = raw.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    URL_SAFE_NO_PAD
        .decode(compact.as_bytes())
        .or_else(|_| BASE64_STANDARD.decode(compact.as_bytes()))
        .ok()
}

fn decode_gmail_base64(raw: &str) -> Option<String> {
    let bytes = decode_gmail_base64_bytes(raw)?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}
