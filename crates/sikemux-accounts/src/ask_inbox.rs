//! Wire types, canonical AAD builders, envelope format validators, and live sync receipt
//! parsers for E2EE person-scoped asks (`/v1/ask-inbox`), matching `server/protocol/schema/ask-inbox.json`
//! and `server/protocol/src/ask-inbox.ts` 1:1.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sikemux_wire::accounts::protocol::DeviceKey;

use super::protocol::{AccountEvent, AccountEventType, DeviceRole, ErrorDetail};

pub const ASK_INBOX_EVENT_TYPE: &str = "ask_inbox.changed";

pub const ASK_INBOX_AES_GCM_NONCE_BYTES: usize = 12;
pub const ASK_INBOX_AES_GCM_TAG_BYTES: usize = 16;

/// Exact decoded byte lengths for `sikemux-crypto` 32-byte DEK wrap envelopes.
pub const ASK_INBOX_WRAP_V1_BYTES: usize = 32 + 12 + 32 + 16; // 92 B
pub const ASK_INBOX_WRAP_V2_BYTES: usize = 32 + 32 + 12 + 32 + 16; // 124 B
pub const ASK_INBOX_WRAP_V3_VERSION_BYTE: u8 = 0x03;
pub const ASK_INBOX_WRAP_V3_BYTES: usize = 1 + 32 + 32 + 1088 + 12 + 32 + 16; // 1213 B

/// Default hard TTL for a new ask when `expiresAt` is omitted (7 days).
pub const ASK_INBOX_DEFAULT_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// Maximum hard TTL allowed for any ask (30 days).
pub const ASK_INBOX_MAX_TTL_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// Default Tier 2 stale-host grace window (24 hours without heartbeat).
pub const ASK_INBOX_STALE_HOST_MS: u64 = 24 * 60 * 60 * 1000;
/// Default Tier 3 terminal retention / abandoned-host retirement window (30 days).
pub const ASK_INBOX_RETENTION_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// Maximum wrapped DEK slots accepted in a single create or keys-upsert request.
pub const ASK_INBOX_MAX_SLOTS_PER_REQUEST: usize = 64;
/// Maximum wrapped DEK slots stored for one ask on the server.
pub const ASK_INBOX_MAX_SLOTS_PER_ASK: usize = 128;
/// Maximum base64url ciphertext length accepted by `server/protocol/schema/ask-inbox.json`.
pub const ASK_INBOX_MAX_CIPHERTEXT_CHARS: usize = 262_144;

pub const ASK_INBOX_FORBIDDEN_PLAINTEXT_FIELDS: [&str; 12] = [
    "question",
    "prompt",
    "body",
    "choices",
    "options",
    "answer",
    "reply",
    "title",
    "summary",
    "text",
    "markdown",
    "plaintext",
];

/// Lifecycle state of a person-scoped E2EE ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AskInboxStatus {
    #[serde(rename = "open")]
    Open,
    #[serde(rename = "answered")]
    Answered,
    #[serde(rename = "withdrawn")]
    Withdrawn,
    #[serde(rename = "snoozed")]
    Snoozed,
    #[serde(rename = "expired")]
    Expired,
    /// A value added after this build, which it cannot act on.
    #[serde(other)]
    Unknown,
}

impl AskInboxStatus {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Open | Self::Snoozed)
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Answered | Self::Withdrawn | Self::Expired)
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "open" => Some(Self::Open),
            "answered" => Some(Self::Answered),
            "withdrawn" => Some(Self::Withdrawn),
            "snoozed" => Some(Self::Snoozed),
            "expired" => Some(Self::Expired),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Answered => "answered",
            Self::Withdrawn => "withdrawn",
            Self::Snoozed => "snoozed",
            Self::Expired => "expired",
            Self::Unknown => "unknown",
        }
    }
}

/// Non-PII reason a person-scoped ask transitioned to a terminal state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AskInboxCloseReason {
    #[serde(rename = "user_answered")]
    UserAnswered,
    #[serde(rename = "user_withdrawn")]
    UserWithdrawn,
    #[serde(rename = "host_revoked")]
    HostRevoked,
    #[serde(rename = "host_stale")]
    HostStale,
    #[serde(rename = "ttl_expired")]
    TtlExpired,
    /// A value added after this build, which it cannot act on.
    #[serde(other)]
    Unknown,
}

/// Per-device wrapped 32-byte AES-256-GCM DEK slot sealed with `sikemux-crypto` envelope format.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskInboxKeySlotInput {
    pub recipient_device_id: DeviceKey,
    pub envelope_version: u8,
    pub wrapped_dek: String,
}

/// Stored wrapped DEK slot for a single device or host on the account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskInboxKeySlot {
    pub recipient_device_id: DeviceKey,
    pub recipient_role: DeviceRole,
    pub envelope_version: u8,
    pub wrapped_dek: String,
    pub created_at: String,
    pub updated_at: String,
}

/// E2EE person-scoped ask envelope stored by the server with zero plaintext ask body or answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskInboxItem {
    pub ask_id: String,
    pub user_id: String,
    pub origin_host_id: DeviceKey,
    pub origin_agent_id: String,
    pub org_id: Option<String>,
    pub version: i64,
    pub status: AskInboxStatus,
    pub close_reason: Option<AskInboxCloseReason>,
    pub snoozed_until: Option<String>,
    pub expires_at: String,
    pub ciphertext: String,
    pub nonce: String,
    pub aad: String,
    pub answer_ciphertext: Option<String>,
    pub answer_nonce: Option<String>,
    pub answer_aad: Option<String>,
    pub key_slots: Vec<AskInboxKeySlot>,
    pub answered_by_device_id: Option<DeviceKey>,
    pub answered_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Create or CAS-upsert an E2EE person-scoped ask envelope from an owning host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskInboxCreateRequest {
    pub ask_id: String,
    pub origin_host_id: DeviceKey,
    pub origin_agent_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<AskInboxStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snoozed_until: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    pub ciphertext: String,
    pub nonce: String,
    pub aad: String,
    pub key_slots: Vec<AskInboxKeySlotInput>,
}

/// Paginated list of E2EE person-scoped asks for the authenticated account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskInboxListResponse {
    pub items: Vec<AskInboxItem>,
    pub next_cursor: Option<String>,
    pub server_time: String,
}

/// Add or rotate wrapped DEK slots for newly paired or online devices on an existing ask.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskInboxKeysUpsertRequest {
    pub key_slots: Vec<AskInboxKeySlotInput>,
}

/// Result of adding or rotating wrapped DEK slots on an ask.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskInboxKeysUpsertResponse {
    pub ask_id: String,
    pub version: i64,
    pub added_device_ids: Vec<DeviceKey>,
    pub updated_device_ids: Vec<DeviceKey>,
    pub key_slots: Vec<AskInboxKeySlot>,
}

/// Atomic CAS state transition (answer, snooze, unsnooze, withdraw, expire, or edit).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskInboxTransitionRequest {
    pub expected_version: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<AskInboxStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close_reason: Option<AskInboxCloseReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snoozed_until: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ciphertext: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aad: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer_ciphertext: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer_nonce: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer_aad: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered_by_device_id: Option<DeviceKey>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_slots: Option<Vec<AskInboxKeySlotInput>>,
}

/// Authoritative server state returned on HTTP 409 CAS mismatch so losing devices converge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskInboxConflictDetail {
    pub ask_id: String,
    pub expected_version: i64,
    pub current_version: i64,
    pub current_status: AskInboxStatus,
    pub close_reason: Option<AskInboxCloseReason>,
    pub answered_by_device_id: Option<DeviceKey>,
    pub answered_at: Option<String>,
    pub updated_at: String,
}

/// HTTP 409 Conflict body for atomic CAS races on person-scoped asks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskInboxConflictError {
    pub error: ErrorDetail,
    pub conflict: AskInboxConflictDetail,
}

/// Query parameters for `GET /v1/ask-inbox`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AskInboxListQuery {
    pub status: Option<String>,
    pub since: Option<String>,
    pub cursor: Option<String>,
    pub origin_host_id: Option<DeviceKey>,
    pub org_id: Option<String>,
    pub limit: Option<u32>,
    /// Optional explicit device key filter (`deviceId` query parameter).
    pub requested_device_id: Option<DeviceKey>,
}

impl AskInboxListQuery {
    /// Builds the signed API path `/v1/ask-inbox` (plus query parameters if set).
    pub fn to_path(&self) -> Result<String, String> {
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        if let Some(status) = self.status.as_deref() {
            if status.is_empty() || status.len() > 64 {
                return Err("Invalid status filter.".to_owned());
            }
            ser.append_pair("status", status);
        }
        if let Some(since) = self.since.as_deref() {
            if since.is_empty() || since.len() > 64 {
                return Err("Invalid since timestamp.".to_owned());
            }
            ser.append_pair("since", since);
        }
        if let Some(cursor) = self.cursor.as_deref() {
            if cursor.is_empty() || cursor.len() > 512 {
                return Err("Invalid pagination cursor.".to_owned());
            }
            ser.append_pair("cursor", cursor);
        }
        if let Some(origin_host_id) = self.origin_host_id.as_deref() {
            if !is_device_key(origin_host_id) {
                return Err("Invalid originHostId device key.".to_owned());
            }
            ser.append_pair("originHostId", origin_host_id);
        }
        if let Some(org_id) = self.org_id.as_deref() {
            if !is_ask_inbox_id(org_id) {
                return Err("Invalid orgId format.".to_owned());
            }
            ser.append_pair("orgId", org_id);
        }
        if let Some(limit) = self.limit {
            if !(1..=100).contains(&limit) {
                return Err("limit must be between 1 and 100.".to_owned());
            }
            ser.append_pair("limit", &limit.to_string());
        }
        if let Some(device_id) = self.requested_device_id.as_deref() {
            if !is_device_key(device_id) {
                return Err("Invalid requestedDeviceId device key.".to_owned());
            }
            ser.append_pair("deviceId", device_id);
        }
        let query = ser.finish();
        if query.is_empty() {
            Ok("/v1/ask-inbox".to_owned())
        } else {
            Ok(format!("/v1/ask-inbox?{query}"))
        }
    }
}

/// Builds `/v1/ask-inbox/<askId>` (optionally appending `?deviceId=<key>`).
pub fn ask_inbox_item_path(
    ask_id: &str,
    requested_device_id: Option<&str>,
) -> Result<String, String> {
    if !is_ask_inbox_id(ask_id) {
        return Err("Invalid askId format.".to_owned());
    }
    if let Some(device_id) = requested_device_id {
        if !is_device_key(device_id) {
            return Err("Invalid requestedDeviceId device key.".to_owned());
        }
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        ser.append_pair("deviceId", device_id);
        return Ok(format!("/v1/ask-inbox/{ask_id}?{}", ser.finish()));
    }
    Ok(format!("/v1/ask-inbox/{ask_id}"))
}

/// Builds `/v1/ask-inbox/<askId>/keys`.
pub fn ask_inbox_keys_path(ask_id: &str) -> Result<String, String> {
    if !is_ask_inbox_id(ask_id) {
        return Err("Invalid askId format.".to_owned());
    }
    Ok(format!("/v1/ask-inbox/{ask_id}/keys"))
}

/// Live sync receipt emitted on `/v1/live` whenever an ask changes on a server plane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskInboxSyncReceipt {
    pub event_id: i64,
    pub ask_id: String,
    pub version: i64,
    pub status: AskInboxStatus,
    pub at: String,
}

/// Extracts a strongly typed `AskInboxSyncReceipt` from a `/v1/live` `AccountEvent`.
pub fn parse_ask_inbox_sync_receipt(event: &AccountEvent) -> Option<AskInboxSyncReceipt> {
    if event.r#type != AccountEventType::AskInboxChanged {
        return None;
    }
    let ask_id = event.ask_id.as_deref()?;
    if !is_ask_inbox_id(ask_id) {
        return None;
    }
    let version = event.ask_version?;
    if version < 1 {
        return None;
    }
    let status = AskInboxStatus::parse(event.ask_status.as_deref()?)?;
    Some(AskInboxSyncReceipt {
        event_id: event.id,
        ask_id: ask_id.to_owned(),
        version,
        status,
        at: event.at.clone(),
    })
}

pub fn is_ask_inbox_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

pub fn is_device_key(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn check_aad_segment(value: &str, label: &str) -> Result<(), String> {
    if value.bytes().any(|b| b == b'|' || b <= 0x1f || b == 0x7f) {
        return Err(format!(
            "AAD {label} cannot contain '|' or control characters."
        ));
    }
    Ok(())
}

/// Canonical AAD binding for the ask body ciphertext, matching `buildAskInboxAad` in
/// `server/protocol/src/ask-inbox.ts` 1:1.
pub fn build_ask_inbox_aad(
    user_id: &str,
    org_id: Option<&str>,
    ask_id: &str,
    origin_host_id: &str,
    version: i64,
) -> Result<String, String> {
    let org = org_id.unwrap_or("");
    if user_id.is_empty() {
        return Err("AAD userId cannot be empty.".to_owned());
    }
    check_aad_segment(user_id, "userId")?;
    check_aad_segment(org, "orgId")?;
    check_aad_segment(ask_id, "askId")?;
    check_aad_segment(origin_host_id, "originHostId")?;
    if version < 1 {
        return Err("AAD version must be a positive integer.".to_owned());
    }
    Ok(format!(
        "sikemux-ask-inbox-v1|{user_id}|{org}|{ask_id}|{origin_host_id}|{version}"
    ))
}

/// Canonical AAD binding for an encrypted answer payload sealed under the ask DEK,
/// matching `buildAskInboxAnswerAad` in `server/protocol/src/ask-inbox.ts` 1:1.
pub fn build_ask_inbox_answer_aad(
    user_id: &str,
    org_id: Option<&str>,
    ask_id: &str,
    origin_host_id: &str,
    version: i64,
    answered_by_device_id: Option<&str>,
) -> Result<String, String> {
    let org = org_id.unwrap_or("");
    let responder = answered_by_device_id.unwrap_or("session");
    if user_id.is_empty() {
        return Err("AAD userId cannot be empty.".to_owned());
    }
    check_aad_segment(user_id, "userId")?;
    check_aad_segment(org, "orgId")?;
    check_aad_segment(ask_id, "askId")?;
    check_aad_segment(origin_host_id, "originHostId")?;
    check_aad_segment(responder, "answeredByDeviceId")?;
    if version < 1 {
        return Err("AAD version must be a positive integer.".to_owned());
    }
    Ok(format!(
        "sikemux-ask-answer-v1|{user_id}|{org}|{ask_id}|{origin_host_id}|{version}|{responder}"
    ))
}

/// Verifies an `AskInboxItem`'s body AAD against its metadata. Lifecycle transitions that do not
/// re-encrypt the body (such as snooze/unsnooze) bump `item.version` without changing `item.aad`,
/// so the embedded body version must fall in `1..=item.version`.
pub fn is_valid_ask_inbox_item_aad(item: &AskInboxItem) -> bool {
    let mut parts = item.aad.split('|');
    let raw_version = match (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) {
        (Some(_), Some(_), Some(_), Some(_), Some(_), Some(ver), None) => ver,
        _ => return false,
    };
    if raw_version.is_empty()
        || raw_version.starts_with('0')
        || !raw_version.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let Ok(body_version) = raw_version.parse::<i64>() else {
        return false;
    };
    if body_version < 1 || body_version > item.version {
        return false;
    }
    build_ask_inbox_aad(
        &item.user_id,
        item.org_id.as_deref(),
        &item.ask_id,
        &item.origin_host_id,
        body_version,
    )
    .is_ok_and(|expected| expected == item.aad)
}

/// Verifies an answered `AskInboxItem`'s `answerAad` against its authoritative metadata.
pub fn is_valid_ask_inbox_answer_aad(item: &AskInboxItem) -> bool {
    let Some(answer_aad) = item.answer_aad.as_deref() else {
        return false;
    };
    build_ask_inbox_answer_aad(
        &item.user_id,
        item.org_id.as_deref(),
        &item.ask_id,
        &item.origin_host_id,
        item.version,
        item.answered_by_device_id.as_deref(),
    )
    .is_ok_and(|expected| expected == answer_aad)
}

/// Validates canonical unpadded base64url (no padding, zeroed trailing bits) and decodes it.
pub fn decode_canonical_base64url(encoded: &str) -> Option<Vec<u8>> {
    if encoded.is_empty()
        || !encoded
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    (URL_SAFE_NO_PAD.encode(&decoded) == encoded).then_some(decoded)
}

/// Validates that a wrapped 32-byte DEK slot conforms to the exact `sikemux-crypto` canonical
/// unpadded base64url envelope length for versions 1 (92 B), 2 (124 B), or 3 (1213 B hybrid
/// X25519 + ML-KEM-768 with leading `0x03` version byte).
pub fn is_valid_ask_inbox_envelope_format(wrapped_dek: &str, envelope_version: u8) -> bool {
    let Some(bytes) = decode_canonical_base64url(wrapped_dek) else {
        return false;
    };
    match envelope_version {
        1 => bytes.len() == ASK_INBOX_WRAP_V1_BYTES,
        2 => bytes.len() == ASK_INBOX_WRAP_V2_BYTES,
        3 => {
            bytes.len() == ASK_INBOX_WRAP_V3_BYTES
                && bytes.first() == Some(&ASK_INBOX_WRAP_V3_VERSION_BYTE)
        }
        _ => false,
    }
}

/// Defense-in-depth guard confirming a JSON object carries no forbidden plaintext ask fields.
pub fn find_forbidden_plaintext_fields(payload: &serde_json::Value) -> Vec<String> {
    let Some(map) = payload.as_object() else {
        return Vec::new();
    };
    map.keys()
        .filter(|key| {
            let lower = key.to_ascii_lowercase();
            ASK_INBOX_FORBIDDEN_PLAINTEXT_FIELDS.contains(&lower.as_str())
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::through;

    #[test]
    fn canonical_aad_builders_match_protocol_spec_and_reject_separators() {
        let host_key = "a".repeat(64);
        let device_key = "b".repeat(64);

        assert_eq!(
            build_ask_inbox_aad("user_1", None, "question-1", &host_key, 1).unwrap(),
            format!("sikemux-ask-inbox-v1|user_1||question-1|{host_key}|1")
        );
        assert_eq!(
            build_ask_inbox_aad("user_1", Some("org_abc"), "question-1", &host_key, 2).unwrap(),
            format!("sikemux-ask-inbox-v1|user_1|org_abc|question-1|{host_key}|2")
        );
        assert_eq!(
            build_ask_inbox_answer_aad(
                "user_1",
                Some("org_abc"),
                "question-1",
                &host_key,
                3,
                Some(&device_key)
            )
            .unwrap(),
            format!("sikemux-ask-answer-v1|user_1|org_abc|question-1|{host_key}|3|{device_key}")
        );
        assert_eq!(
            build_ask_inbox_answer_aad("user_1", None, "question-1", &host_key, 2, None).unwrap(),
            format!("sikemux-ask-answer-v1|user_1||question-1|{host_key}|2|session")
        );

        assert!(build_ask_inbox_aad("user|bad", None, "q1", &host_key, 1).is_err());
        assert!(build_ask_inbox_aad("user_1", Some("org|bad"), "q1", &host_key, 1).is_err());
        assert!(build_ask_inbox_aad("user_1", None, "q1", &host_key, 0).is_err());
        assert!(build_ask_inbox_aad("", None, "q1", &host_key, 1).is_err());
    }

    #[test]
    fn envelope_format_validation_enforces_exact_lengths_and_canonical_base64url() {
        let v1 = URL_SAFE_NO_PAD.encode(vec![0u8; ASK_INBOX_WRAP_V1_BYTES]);
        assert!(is_valid_ask_inbox_envelope_format(&v1, 1));
        assert!(!is_valid_ask_inbox_envelope_format(
            &URL_SAFE_NO_PAD.encode(vec![0u8; ASK_INBOX_WRAP_V1_BYTES - 1]),
            1
        ));
        let mut v1_non_canonical = v1.clone();
        v1_non_canonical.pop();
        v1_non_canonical.push('B');
        assert!(!is_valid_ask_inbox_envelope_format(&v1_non_canonical, 1));

        let v2 = URL_SAFE_NO_PAD.encode(vec![0u8; ASK_INBOX_WRAP_V2_BYTES]);
        assert!(is_valid_ask_inbox_envelope_format(&v2, 2));
        assert!(!is_valid_ask_inbox_envelope_format(&v2, 1));

        let mut v3_bytes = vec![0u8; ASK_INBOX_WRAP_V3_BYTES];
        if let Some(first) = v3_bytes.first_mut() {
            *first = ASK_INBOX_WRAP_V3_VERSION_BYTE;
        }
        let v3 = URL_SAFE_NO_PAD.encode(&v3_bytes);
        assert!(is_valid_ask_inbox_envelope_format(&v3, 3));
        if let Some(first) = v3_bytes.first_mut() {
            *first = 0x02;
        }
        assert!(!is_valid_ask_inbox_envelope_format(
            &URL_SAFE_NO_PAD.encode(&v3_bytes),
            3
        ));
        assert!(!is_valid_ask_inbox_envelope_format(&v1, 4));
    }

    #[test]
    fn list_query_and_item_paths_encode_requested_device_id() {
        let device = "c".repeat(64);
        let query = AskInboxListQuery {
            status: Some("active".into()),
            since: Some("2026-12-31T04:00:00.000Z".into()),
            org_id: Some("org_acme".into()),
            limit: Some(25),
            requested_device_id: Some(device.clone()),
            ..AskInboxListQuery::default()
        };
        let path = query.to_path().expect("valid list query");
        assert!(path.starts_with("/v1/ask-inbox?"));
        assert!(path.contains("status=active"));
        assert!(path.contains("orgId=org_acme"));
        assert!(path.contains("limit=25"));
        assert!(path.contains(&format!("deviceId={device}")));

        let item_path = ask_inbox_item_path("question-1", Some(&device)).expect("item path");
        assert_eq!(
            item_path,
            format!("/v1/ask-inbox/question-1?deviceId={device}")
        );
        assert!(ask_inbox_item_path("../etc/passwd", None).is_err());
        assert!(ask_inbox_item_path("question-1", Some("not-a-key")).is_err());
    }

    #[test]
    fn parses_live_ask_inbox_sync_receipts() {
        let event = AccountEvent {
            id: 42,
            r#type: AccountEventType::AskInboxChanged,
            at: "2026-12-31T04:00:00.000Z".into(),
            key: None,
            role: None,
            reason: None,
            stash_id: None,
            fold_id: None,
            ask_id: Some("question-42".into()),
            ask_version: Some(3),
            ask_status: Some("answered".into()),
            work_id: None,
            work_scope_id: None,
            work_version: None,
            work_event_seq: None,
            work_status: None,
        };
        let receipt = parse_ask_inbox_sync_receipt(&event).expect("valid sync receipt");
        assert_eq!(receipt.event_id, 42);
        assert_eq!(receipt.ask_id, "question-42");
        assert_eq!(receipt.version, 3);
        assert_eq!(receipt.status, AskInboxStatus::Answered);

        let unrelated = AccountEvent {
            r#type: AccountEventType::VaultChanged,
            ..event
        };
        assert!(parse_ask_inbox_sync_receipt(&unrelated).is_none());
    }

    #[test]
    fn server_protocol_ask_inbox_fixtures_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../server/protocol/fixtures-server");
        type FixtureRoundTrip = fn(&str) -> crate::RoundTrip;
        let cases: &[(&str, FixtureRoundTrip)] = &[
            ("AskInboxCloseReason", through::<AskInboxCloseReason>),
            ("AskInboxConflictDetail", through::<AskInboxConflictDetail>),
            ("AskInboxConflictError", through::<AskInboxConflictError>),
            ("AskInboxCreateRequest", through::<AskInboxCreateRequest>),
            ("AskInboxItem", through::<AskInboxItem>),
            ("AskInboxKeySlot", through::<AskInboxKeySlot>),
            ("AskInboxKeySlotInput", through::<AskInboxKeySlotInput>),
            (
                "AskInboxKeysUpsertRequest",
                through::<AskInboxKeysUpsertRequest>,
            ),
            (
                "AskInboxKeysUpsertResponse",
                through::<AskInboxKeysUpsertResponse>,
            ),
            ("AskInboxListResponse", through::<AskInboxListResponse>),
            ("AskInboxStatus", through::<AskInboxStatus>),
            (
                "AskInboxTransitionRequest",
                through::<AskInboxTransitionRequest>,
            ),
        ];

        let mut checked = 0usize;
        for (name, check) in cases {
            let dir = fixtures.join(name);
            for entry in std::fs::read_dir(&dir)? {
                let path = entry?.path();
                let json = std::fs::read_to_string(&path)?;
                let written = check(&json)?;
                let read: serde_json::Value = serde_json::from_str(&json)?;
                assert_eq!(
                    written,
                    read,
                    "{} changed on round-trip through Rust",
                    path.display()
                );
                checked += 1;
            }
        }
        assert!(
            checked >= cases.len(),
            "expected all AskInbox fixtures checked"
        );
        Ok(())
    }
}
