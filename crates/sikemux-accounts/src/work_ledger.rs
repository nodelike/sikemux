//! Wire types, path builders, zero-plaintext guards, and `/v1/live` sync receipt parsers
//! for the Canonical E2EE Work Ledger (`/v1/work-ledger`), matching
//! `server/protocol/schema/work-ledger.json` and `server/protocol/src/work-ledger.ts` 1:1.

use serde::{Deserialize, Serialize};
use sikemux_wire::accounts::protocol::DeviceKey;

use super::protocol::{AccountEvent, AccountEventType, ErrorDetail};

pub const WORK_LEDGER_EVENT_TYPE: &str = "work_ledger.changed";

/// Defense-in-depth denylist ensuring outbound JSON requests to `/v1/work-ledger`
/// never carry plaintext content fields outside E2EE ciphertexts.
pub const WORK_LEDGER_FORBIDDEN_PLAINTEXT_FIELDS: [&str; 12] = [
    "title",
    "summary",
    "body",
    "description",
    "question",
    "prompt",
    "answer",
    "reply",
    "comment",
    "text",
    "markdown",
    "plaintext",
];

/// Coarse non-PII lifecycle status of a canonical E2EE Work item (org-agnostic).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WorkLedgerStatus {
    #[serde(rename = "open")]
    Open,
    #[serde(rename = "in_progress")]
    InProgress,
    #[serde(rename = "needs_you")]
    NeedsYou,
    #[serde(rename = "waiting")]
    Waiting,
    #[serde(rename = "done")]
    Done,
    #[serde(rename = "cancelled")]
    Cancelled,
    #[serde(other)]
    Unknown,
}

impl WorkLedgerStatus {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Open | Self::InProgress | Self::NeedsYou | Self::Waiting
        )
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "open" => Some(Self::Open),
            "in_progress" => Some(Self::InProgress),
            "needs_you" => Some(Self::NeedsYou),
            "waiting" => Some(Self::Waiting),
            "done" => Some(Self::Done),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::InProgress => "in_progress",
            Self::NeedsYou => "needs_you",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
        }
    }
}

/// Coarse non-PII kind for an append-only Work Ledger event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WorkLedgerEventKind {
    #[serde(rename = "created")]
    Created,
    #[serde(rename = "updated")]
    Updated,
    #[serde(rename = "comment")]
    Comment,
    #[serde(rename = "decision_opened")]
    DecisionOpened,
    #[serde(rename = "decision_answered")]
    DecisionAnswered,
    #[serde(rename = "artifact_attached")]
    ArtifactAttached,
    #[serde(rename = "status_changed")]
    StatusChanged,
    #[serde(rename = "assigned")]
    Assigned,
    #[serde(other)]
    Unknown,
}

impl WorkLedgerEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Updated => "updated",
            Self::Comment => "comment",
            Self::DecisionOpened => "decision_opened",
            Self::DecisionAnswered => "decision_answered",
            Self::ArtifactAttached => "artifact_attached",
            Self::StatusChanged => "status_changed",
            Self::Assigned => "assigned",
            Self::Unknown => "unknown",
        }
    }
}

/// Canonical E2EE Work item stored by the server with zero plaintext payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkLedgerItem {
    pub work_id: String,
    pub scope_id: String,
    pub epoch: u32,
    pub version: u64,
    pub status: WorkLedgerStatus,
    pub creator_user_id: String,
    pub owner_user_id: Option<String>,
    pub requester_user_id: Option<String>,
    pub updated_by_user_id: String,
    pub updated_by_device_id: Option<DeviceKey>,
    pub ciphertext: String,
    pub nonce: String,
    pub aad: String,
    pub latest_event_seq: u64,
    pub created_at: String,
    pub updated_at: String,
}

/// Append-only E2EE event attached to a canonical Work item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkLedgerEvent {
    pub work_id: String,
    pub seq: u64,
    pub event_id: String,
    pub scope_id: String,
    pub epoch: u32,
    pub kind: WorkLedgerEventKind,
    pub actor_user_id: String,
    pub actor_device_id: Option<DeviceKey>,
    pub ciphertext: String,
    pub nonce: String,
    pub aad: String,
    pub created_at: String,
}

/// Optional initial E2EE event appended atomically when creating a Work item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkLedgerInitialEventInput {
    pub event_id: String,
    pub kind: WorkLedgerEventKind,
    pub ciphertext: String,
    pub nonce: String,
    pub aad: String,
}

/// Create a new canonical E2EE Work item sealed under an active ScopeEpoch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkLedgerItemCreateRequest {
    pub work_id: String,
    pub scope_id: String,
    pub epoch: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<WorkLedgerStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requester_user_id: Option<String>,
    pub ciphertext: String,
    pub nonce: String,
    pub aad: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_event: Option<WorkLedgerInitialEventInput>,
}

/// Optimistic-concurrency CAS update to a canonical E2EE Work item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkLedgerItemUpdateRequest {
    pub expected_version: u64,
    pub epoch: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<WorkLedgerStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clear_owner: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requester_user_id: Option<String>,
    pub ciphertext: String,
    pub nonce: String,
    pub aad: String,
}

/// Append an idempotent E2EE event to a canonical Work item, optionally updating
/// the item snapshot via CAS in the same transaction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkLedgerEventAppendRequest {
    pub event_id: String,
    pub epoch: u32,
    pub kind: WorkLedgerEventKind,
    pub ciphertext: String,
    pub nonce: String,
    pub aad: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_update: Option<WorkLedgerItemUpdateRequest>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkLedgerEventAppendResponse {
    pub event: WorkLedgerEvent,
    pub item: WorkLedgerItem,
    pub deduplicated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkLedgerItemListResponse {
    pub scope_id: String,
    pub items: Vec<WorkLedgerItem>,
    pub next_cursor: Option<String>,
    pub server_time: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkLedgerEventListResponse {
    pub work_id: String,
    pub events: Vec<WorkLedgerEvent>,
    pub latest_seq: u64,
    pub has_more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkLedgerConflictDetail {
    pub work_id: String,
    pub expected_version: u64,
    pub current_version: u64,
    pub current_status: WorkLedgerStatus,
    pub latest_event_seq: u64,
    pub updated_at: String,
    pub item: WorkLedgerItem,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkLedgerConflictError {
    pub error: ErrorDetail,
    pub conflict: WorkLedgerConflictDetail,
}

/// Real-time `/v1/live` sync receipt emitted on every Work Ledger mutation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkLedgerSyncReceipt {
    pub event_id: i64,
    pub at: String,
    pub work_id: String,
    pub scope_id: String,
    pub version: u64,
    pub event_seq: u64,
    pub status: WorkLedgerStatus,
}

pub fn parse_work_ledger_sync_receipt(event: &AccountEvent) -> Option<WorkLedgerSyncReceipt> {
    if event.r#type != AccountEventType::WorkLedgerChanged {
        return None;
    }
    let work_id = event.work_id.as_ref()?.trim();
    let scope_id = event.work_scope_id.as_ref()?.trim();
    if work_id.is_empty() || scope_id.is_empty() {
        return None;
    }
    let version = u64::try_from(event.work_version?).ok()?;
    if version < 1 {
        return None;
    }
    let event_seq = u64::try_from(event.work_event_seq?).ok()?;
    let status = WorkLedgerStatus::parse(event.work_status.as_deref()?)?;
    Some(WorkLedgerSyncReceipt {
        event_id: event.id,
        at: event.at.clone(),
        work_id: work_id.to_owned(),
        scope_id: scope_id.to_owned(),
        version,
        event_seq,
        status,
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkLedgerListQuery {
    pub status: Option<String>,
    pub owner_user_id: Option<String>,
    pub requester_user_id: Option<String>,
    pub since: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

impl WorkLedgerListQuery {
    pub fn to_query_string(&self) -> String {
        let mut params: Vec<String> = Vec::new();
        if let Some(status) = self.status.as_deref().filter(|s| !s.is_empty()) {
            params.push(format!("status={}", encode_uri_component(status)));
        }
        if let Some(owner) = self.owner_user_id.as_deref().filter(|s| !s.is_empty()) {
            params.push(format!("ownerUserId={}", encode_uri_component(owner)));
        }
        if let Some(req) = self.requester_user_id.as_deref().filter(|s| !s.is_empty()) {
            params.push(format!("requesterUserId={}", encode_uri_component(req)));
        }
        if let Some(since) = self.since.as_deref().filter(|s| !s.is_empty()) {
            params.push(format!("since={}", encode_uri_component(since)));
        }
        if let Some(cursor) = self.cursor.as_deref().filter(|s| !s.is_empty()) {
            params.push(format!("cursor={}", encode_uri_component(cursor)));
        }
        if let Some(limit) = self.limit {
            params.push(format!("limit={}", limit.clamp(1, 100)));
        }
        if params.is_empty() {
            String::new()
        } else {
            format!("?{}", params.join("&"))
        }
    }
}

pub fn work_ledger_items_path() -> &'static str {
    "/v1/work-ledger/items"
}

pub fn work_ledger_scope_items_path(scope_id: &str, query: &WorkLedgerListQuery) -> String {
    format!(
        "/v1/work-ledger/scopes/{}/items{}",
        encode_uri_component(scope_id),
        query.to_query_string()
    )
}

pub fn work_ledger_item_path(work_id: &str) -> String {
    format!("/v1/work-ledger/items/{}", encode_uri_component(work_id))
}

pub fn work_ledger_item_events_path(
    work_id: &str,
    after_seq: Option<u64>,
    limit: Option<u32>,
) -> String {
    let mut params = Vec::new();
    if let Some(seq) = after_seq {
        params.push(format!("afterSeq={seq}"));
    }
    if let Some(lim) = limit {
        params.push(format!("limit={}", lim.clamp(1, 100)));
    }
    let suffix = if params.is_empty() {
        String::new()
    } else {
        format!("?{}", params.join("&"))
    };
    format!(
        "/v1/work-ledger/items/{}/events{suffix}",
        encode_uri_component(work_id)
    )
}

pub fn format_work_item_etag(work_id: &str, version: u64) -> String {
    format!("\"wl:{work_id}:{version}\"")
}

/// Recursively checks an outbound JSON value for forbidden plaintext keys.
pub fn find_forbidden_plaintext_fields(value: &serde_json::Value) -> Vec<String> {
    let mut found = Vec::new();
    collect_forbidden_fields(value, "", &mut found);
    found
}

fn collect_forbidden_fields(value: &serde_json::Value, prefix: &str, out: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, val) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                if WORK_LEDGER_FORBIDDEN_PLAINTEXT_FIELDS
                    .iter()
                    .any(|forbidden| key.eq_ignore_ascii_case(forbidden))
                {
                    out.push(path.clone());
                }
                collect_forbidden_fields(val, &path, out);
            }
        }
        serde_json::Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                let path = format!("{prefix}[{idx}]");
                collect_forbidden_fields(item, &path, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
pub(crate) fn round_trip(name: &str, json: &str) -> Option<super::RoundTrip> {
    use super::through;
    Some(match name {
        "WorkLedgerStatus" => through::<WorkLedgerStatus>(json),
        "WorkLedgerEventKind" => through::<WorkLedgerEventKind>(json),
        "WorkLedgerItem" => through::<WorkLedgerItem>(json),
        "WorkLedgerEvent" => through::<WorkLedgerEvent>(json),
        "WorkLedgerInitialEventInput" => through::<WorkLedgerInitialEventInput>(json),
        "WorkLedgerItemCreateRequest" => through::<WorkLedgerItemCreateRequest>(json),
        "WorkLedgerItemUpdateRequest" => through::<WorkLedgerItemUpdateRequest>(json),
        "WorkLedgerEventAppendRequest" => through::<WorkLedgerEventAppendRequest>(json),
        "WorkLedgerEventAppendResponse" => through::<WorkLedgerEventAppendResponse>(json),
        "WorkLedgerItemListResponse" => through::<WorkLedgerItemListResponse>(json),
        "WorkLedgerEventListResponse" => through::<WorkLedgerEventListResponse>(json),
        "WorkLedgerConflictDetail" => through::<WorkLedgerConflictDetail>(json),
        "WorkLedgerConflictError" => through::<WorkLedgerConflictError>(json),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_live_sync_receipt() {
        let ev = AccountEvent {
            id: 42,
            r#type: AccountEventType::WorkLedgerChanged,
            at: "2027-01-01T00:00:00.000Z".into(),
            key: None,
            role: None,
            reason: None,
            stash_id: None,
            fold_id: None,
            ask_id: None,
            ask_version: None,
            ask_status: None,
            work_id: Some("wk_01".into()),
            work_scope_id: Some("org:acme".into()),
            work_version: Some(3),
            work_event_seq: Some(5),
            work_status: Some("in_progress".into()),
        };
        let receipt = parse_work_ledger_sync_receipt(&ev).expect("receipt");
        assert_eq!(receipt.work_id, "wk_01");
        assert_eq!(receipt.scope_id, "org:acme");
        assert_eq!(receipt.version, 3);
        assert_eq!(receipt.event_seq, 5);
        assert_eq!(receipt.status, WorkLedgerStatus::InProgress);
    }

    #[test]
    fn detects_forbidden_plaintext_keys() {
        let bad = serde_json::json!({
            "workId": "wk_1",
            "title": "Oops plaintext"
        });
        assert_eq!(find_forbidden_plaintext_fields(&bad), vec!["title"]);

        let clean = serde_json::json!({
            "workId": "wk_1",
            "scopeId": "org:acme",
            "ciphertext": "abc",
            "nonce": "1234567890123456",
            "aad": "sikemux-work-item|v1|org:acme|1|wk_1|1"
        });
        assert!(find_forbidden_plaintext_fields(&clean).is_empty());
    }
}
