//! E2EE payload encryption and per-device DEK slot wrapping for person-scoped asks.
//!
//! Uses only existing `sikemux-crypto` primitives (AES-256-GCM + X25519 / hybrid ML-KEM-768
//! key wrapping): zero plaintext leaves the host, and both the AEAD AAD and wrapped DEK
//! contexts bind server, account, org, ask, origin host, and recipient identity so
//! cross-server, cross-account, cross-org, or cross-ask substitution fails closed.

use std::collections::HashSet;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sikemux_accounts::ask_inbox::{
    build_ask_inbox_aad, build_ask_inbox_answer_aad, find_forbidden_plaintext_fields,
    is_ask_inbox_id, is_device_key, is_valid_ask_inbox_answer_aad,
    is_valid_ask_inbox_envelope_format, is_valid_ask_inbox_item_aad, AskInboxCreateRequest,
    AskInboxItem, AskInboxKeySlotInput, ASK_INBOX_AES_GCM_NONCE_BYTES, ASK_INBOX_AES_GCM_TAG_BYTES,
    ASK_INBOX_MAX_CIPHERTEXT_CHARS, ASK_INBOX_MAX_SLOTS_PER_REQUEST,
};
use sikemux_crypto::object::ObjectDek;
use sikemux_crypto::pq::{PqKeyPair, PqPublicKey};
use sikemux_crypto::wrap::{
    is_v3_envelope, unwrap_from_holder, unwrap_from_holder_v3, wrap_from, wrap_from_v3,
    x25519_public,
};
use sikemux_crypto::{open_bytes, random_key, seal_bytes, Key};

use crate::server::vault::seal::host_secret;

pub const ASK_INBOX_PAYLOAD_VERSION: u8 = 1;

/// Zeroizing 32-byte ask DEK wrapper (scrubbed on drop via `sikemux-crypto`'s `Zeroizing<Key>`).
#[derive(Clone)]
pub struct AskDek(ObjectDek);

impl AskDek {
    pub fn from_bytes(bytes: Key) -> Self {
        Self(ObjectDek::from_bytes(bytes))
    }

    pub fn as_bytes(&self) -> &Key {
        self.0.as_bytes()
    }
}

impl std::fmt::Debug for AskDek {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AskDek([REDACTED])")
    }
}

/// Cryptographic scope for a person-scoped ask on a single `ServerContext`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskInboxScope {
    pub server_id: String,
    pub user_id: String,
    pub org_id: Option<String>,
    pub ask_id: String,
    pub origin_host_id: String,
}

impl AskInboxScope {
    pub fn validate(&self) -> Result<(), String> {
        if self.server_id.is_empty()
            || self
                .server_id
                .bytes()
                .any(|b| b == b'|' || b <= 0x1f || b == 0x7f)
        {
            return Err("invalid ask scope server_id".to_owned());
        }
        if self.user_id.is_empty()
            || self
                .user_id
                .bytes()
                .any(|b| b == b'|' || b <= 0x1f || b == 0x7f)
        {
            return Err("invalid ask scope user_id".to_owned());
        }
        if let Some(org) = self.org_id.as_deref() {
            if !is_ask_inbox_id(org) {
                return Err("invalid ask scope org_id".to_owned());
            }
        }
        if !is_ask_inbox_id(&self.ask_id) {
            return Err("invalid ask scope ask_id".to_owned());
        }
        if !is_device_key(&self.origin_host_id) {
            return Err("invalid ask scope origin_host_id".to_owned());
        }
        Ok(())
    }
}

/// Optional clickable link attached inside an encrypted ask payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskInboxLink {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub url: String,
}

/// One structured choice offered inside an encrypted ask payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskInboxChoice {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// E2EE plaintext payload for an ask card (never sent unencrypted to the server).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskInboxBodyPayload {
    pub v: u8,
    pub ask_id: String,
    pub server_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    pub origin_host_id: String,
    pub origin_agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub question: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<AskInboxChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<AskInboxLink>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

/// E2EE plaintext payload for an ask answer (never sent unencrypted to the server).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskInboxAnswerPayload {
    pub v: u8,
    pub ask_id: String,
    pub server_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by_device_id: Option<String>,
    pub answered_at_ms: u64,
}

/// Standing recipient device eligible to receive a wrapped DEK slot.
#[derive(Clone, Debug)]
pub struct AskInboxRecipient {
    pub device_id: String,
    pub pq_public_key: Option<PqPublicKey>,
}

impl AskInboxRecipient {
    pub fn ed25519(device_id: impl Into<String>) -> Self {
        Self {
            device_id: device_id.into(),
            pq_public_key: None,
        }
    }

    pub fn hybrid(device_id: impl Into<String>, pq_public_key: PqPublicKey) -> Self {
        Self {
            device_id: device_id.into(),
            pq_public_key: Some(pq_public_key),
        }
    }
}

/// Separated wire ciphertext, nonce, and canonical AAD matching `/v1/ask-inbox`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedAskBlob {
    pub ciphertext: String,
    pub nonce: String,
    pub aad: String,
}

/// Canonical HKDF/AEAD context for wrapping a 32-byte ask DEK to a specific recipient device
/// on a specific server, account, org, and ask.
pub fn ask_dek_wrap_context(
    envelope_version: u8,
    scope: &AskInboxScope,
    recipient_device_id: &str,
) -> Result<String, String> {
    scope.validate()?;
    if !matches!(envelope_version, 1..=3) {
        return Err(format!(
            "unsupported ask DEK wrap envelope version {envelope_version}"
        ));
    }
    if !is_device_key(recipient_device_id) {
        return Err("invalid recipient_device_id for DEK wrap context".to_owned());
    }
    let org = scope.org_id.as_deref().unwrap_or("");
    Ok(format!(
        "sikemux-ask-dek|v{envelope_version}|{}|{}|{org}|{}|{recipient_device_id}",
        scope.server_id, scope.user_id, scope.ask_id
    ))
}

fn encode_sealed_bytes(sealed: &[u8], aad: String) -> Result<SealedAskBlob, String> {
    if sealed.len() < ASK_INBOX_AES_GCM_NONCE_BYTES + ASK_INBOX_AES_GCM_TAG_BYTES {
        return Err("sealed ask payload shorter than AES-GCM nonce + tag".to_owned());
    }
    let (nonce_bytes, ct_and_tag) = sealed.split_at(ASK_INBOX_AES_GCM_NONCE_BYTES);
    let nonce = URL_SAFE_NO_PAD.encode(nonce_bytes);
    let ciphertext = URL_SAFE_NO_PAD.encode(ct_and_tag);
    if ciphertext.len() > ASK_INBOX_MAX_CIPHERTEXT_CHARS {
        return Err(format!(
            "encrypted ask payload ({} chars) exceeds the {} char limit",
            ciphertext.len(),
            ASK_INBOX_MAX_CIPHERTEXT_CHARS
        ));
    }
    Ok(SealedAskBlob {
        ciphertext,
        nonce,
        aad,
    })
}

fn decode_and_open_bytes(
    dek: &Key,
    aad: &str,
    nonce: &str,
    ciphertext: &str,
) -> Result<Vec<u8>, String> {
    if ciphertext.len() > ASK_INBOX_MAX_CIPHERTEXT_CHARS {
        return Err("encrypted ask payload exceeds maximum allowed size".to_owned());
    }
    let nonce_bytes = URL_SAFE_NO_PAD
        .decode(nonce)
        .map_err(|_| "invalid base64url ask nonce".to_owned())?;
    if nonce_bytes.len() != ASK_INBOX_AES_GCM_NONCE_BYTES {
        return Err("ask nonce must be 12 bytes".to_owned());
    }
    let ct_bytes = URL_SAFE_NO_PAD
        .decode(ciphertext)
        .map_err(|_| "invalid base64url ask ciphertext".to_owned())?;
    if ct_bytes.len() < ASK_INBOX_AES_GCM_TAG_BYTES {
        return Err("ask ciphertext shorter than 16-byte GCM tag".to_owned());
    }
    let mut joined = Vec::with_capacity(nonce_bytes.len() + ct_bytes.len());
    joined.extend_from_slice(&nonce_bytes);
    joined.extend_from_slice(&ct_bytes);
    open_bytes(dek, aad, &joined)
        .ok_or_else(|| "failed to decrypt or authenticate ask ciphertext".to_owned())
}

/// Encrypts an ask body payload under `dek` and canonical body AAD for `version`.
pub fn seal_ask_body(
    dek: &Key,
    scope: &AskInboxScope,
    version: i64,
    payload: &AskInboxBodyPayload,
) -> Result<SealedAskBlob, String> {
    scope.validate()?;
    if payload.v != ASK_INBOX_PAYLOAD_VERSION {
        return Err(format!("unsupported ask payload version {}", payload.v));
    }
    if payload.ask_id != scope.ask_id
        || payload.origin_host_id != scope.origin_host_id
        || payload.server_id != scope.server_id
        || payload.org_id != scope.org_id
    {
        return Err("ask body payload headers do not match scope".to_owned());
    }
    let aad = build_ask_inbox_aad(
        &scope.user_id,
        scope.org_id.as_deref(),
        &scope.ask_id,
        &scope.origin_host_id,
        version,
    )?;
    let plain = serde_json::to_vec(payload)
        .map_err(|error| format!("failed to serialize ask body payload: {error}"))?;
    let sealed = seal_bytes(dek, &aad, &plain)
        .ok_or_else(|| "AES-256-GCM encryption failed for ask body".to_owned())?;
    encode_sealed_bytes(&sealed, aad)
}

/// Decrypts and authenticates an ask body payload from `item`, validating canonical AAD
/// and inner/outer scope headers to prevent cross-server, cross-account, or cross-ask replay.
pub fn open_ask_body(
    dek: &Key,
    server_id: &str,
    item: &AskInboxItem,
) -> Result<AskInboxBodyPayload, String> {
    if !is_valid_ask_inbox_item_aad(item) {
        return Err("ask body AAD does not match item metadata".to_owned());
    }
    let plain = decode_and_open_bytes(dek, &item.aad, &item.nonce, &item.ciphertext)?;
    let payload: AskInboxBodyPayload = sikemux_base::json::from_slice(&plain)
        .map_err(|error| format!("corrupt ask body plaintext: {error}"))?;
    if payload.v != ASK_INBOX_PAYLOAD_VERSION {
        return Err(format!("unsupported ask payload version {}", payload.v));
    }
    if payload.ask_id != item.ask_id
        || payload.origin_host_id != item.origin_host_id
        || payload.origin_agent_id != item.origin_agent_id
        || payload.server_id != server_id
        || payload.org_id != item.org_id
    {
        return Err("decrypted ask body headers do not match item envelope".to_owned());
    }
    Ok(payload)
}

/// Encrypts an ask answer payload under `dek` and canonical answer AAD for `next_version`.
pub fn seal_ask_answer(
    dek: &Key,
    scope: &AskInboxScope,
    next_version: i64,
    answered_by_device_id: Option<&str>,
    payload: &AskInboxAnswerPayload,
) -> Result<SealedAskBlob, String> {
    scope.validate()?;
    if payload.v != ASK_INBOX_PAYLOAD_VERSION {
        return Err(format!("unsupported ask answer version {}", payload.v));
    }
    if payload.ask_id != scope.ask_id
        || payload.server_id != scope.server_id
        || payload.org_id != scope.org_id
    {
        return Err("ask answer payload headers do not match scope".to_owned());
    }
    let aad = build_ask_inbox_answer_aad(
        &scope.user_id,
        scope.org_id.as_deref(),
        &scope.ask_id,
        &scope.origin_host_id,
        next_version,
        answered_by_device_id,
    )?;
    let plain = serde_json::to_vec(payload)
        .map_err(|error| format!("failed to serialize ask answer payload: {error}"))?;
    let sealed = seal_bytes(dek, &aad, &plain)
        .ok_or_else(|| "AES-256-GCM encryption failed for ask answer".to_owned())?;
    encode_sealed_bytes(&sealed, aad)
}

/// Decrypts and authenticates an ask answer payload from `item`, validating canonical answer AAD
/// and inner/outer scope headers.
pub fn open_ask_answer(
    dek: &Key,
    server_id: &str,
    item: &AskInboxItem,
) -> Result<AskInboxAnswerPayload, String> {
    let (Some(ct), Some(nonce), Some(aad)) = (
        item.answer_ciphertext.as_deref(),
        item.answer_nonce.as_deref(),
        item.answer_aad.as_deref(),
    ) else {
        return Err("ask item has no encrypted answer".to_owned());
    };
    if !is_valid_ask_inbox_answer_aad(item) {
        return Err("ask answer AAD does not match item metadata".to_owned());
    }
    let plain = decode_and_open_bytes(dek, aad, nonce, ct)?;
    let payload: AskInboxAnswerPayload = sikemux_base::json::from_slice(&plain)
        .map_err(|error| format!("corrupt ask answer plaintext: {error}"))?;
    if payload.v != ASK_INBOX_PAYLOAD_VERSION {
        return Err(format!("unsupported ask answer version {}", payload.v));
    }
    if payload.ask_id != item.ask_id
        || payload.server_id != server_id
        || payload.org_id != item.org_id
        || payload.answered_by_device_id != item.answered_by_device_id
    {
        return Err("decrypted ask answer headers do not match item envelope".to_owned());
    }
    Ok(payload)
}

/// Wraps a 32-byte ask DEK for each standing recipient device (deduplicated, capped at 64).
/// Uses v3 hybrid ML-KEM-768 + X25519 when a recipient advertises a verified `PqPublicKey`,
/// otherwise v2 sender-authenticated X25519 (`wrap_from`).
pub fn wrap_dek_for_recipients(
    dek: &Key,
    sender_host: &iroh::SecretKey,
    scope: &AskInboxScope,
    recipients: &[AskInboxRecipient],
) -> Result<Vec<AskInboxKeySlotInput>, String> {
    scope.validate()?;
    let sender_secret = host_secret(sender_host);
    let mut seen = HashSet::new();
    let mut slots = Vec::with_capacity(recipients.len().min(ASK_INBOX_MAX_SLOTS_PER_REQUEST));

    for recipient in recipients {
        if slots.len() >= ASK_INBOX_MAX_SLOTS_PER_REQUEST {
            break;
        }
        if !is_device_key(&recipient.device_id) || !seen.insert(recipient.device_id.clone()) {
            continue;
        }
        let Some(to_point) = x25519_public(&recipient.device_id) else {
            continue;
        };
        let (envelope_version, wrapped_dek) = if let Some(pq_pub) = recipient.pq_public_key.as_ref()
        {
            let ctx = ask_dek_wrap_context(3, scope, &recipient.device_id)?;
            let wrapped = wrap_from_v3(dek, &sender_secret, &to_point, pq_pub, &ctx)
                .ok_or_else(|| "failed to hybrid-wrap ask DEK".to_owned())?;
            (3u8, wrapped)
        } else {
            let ctx = ask_dek_wrap_context(2, scope, &recipient.device_id)?;
            let wrapped = wrap_from(dek, &sender_secret, &to_point, &ctx)
                .ok_or_else(|| "failed to wrap ask DEK".to_owned())?;
            (2u8, wrapped)
        };
        if !is_valid_ask_inbox_envelope_format(&wrapped_dek, envelope_version) {
            return Err(format!(
                "generated wrapped DEK failed v{envelope_version} envelope format validation"
            ));
        }
        slots.push(AskInboxKeySlotInput {
            recipient_device_id: recipient.device_id.clone(),
            envelope_version,
            wrapped_dek,
        });
    }

    if slots.is_empty() {
        return Err(
            "no valid standing recipient devices available for ask DEK wrapping".to_owned(),
        );
    }
    Ok(slots)
}

/// Unwraps a 32-byte ask DEK from the matching slot in `item.key_slots` for `recipient_host`.
///
/// For v2 and v3 sender-authenticated slots, verifies that the envelope was sealed by one of
/// `allowed_senders` (typically `[item.origin_host_id]` or active standing hosts on the account)
/// so a malicious server cannot substitute a DEK wrapped with a rogue key.
pub fn unwrap_dek_for_device<'a>(
    recipient_host: &iroh::SecretKey,
    recipient_pq: Option<&PqKeyPair>,
    server_id: &str,
    item: &AskInboxItem,
    allowed_senders: impl IntoIterator<Item = &'a str>,
) -> Result<Key, String> {
    let my_device_id = recipient_host.public().to_string();
    let slot = item
        .key_slots
        .iter()
        .find(|slot| slot.recipient_device_id == my_device_id)
        .ok_or_else(|| "no wrapped DEK slot for this device".to_owned())?;

    if !is_valid_ask_inbox_envelope_format(&slot.wrapped_dek, slot.envelope_version) {
        return Err(format!(
            "ask DEK slot failed v{} envelope format validation",
            slot.envelope_version
        ));
    }

    let scope = AskInboxScope {
        server_id: server_id.to_owned(),
        user_id: item.user_id.clone(),
        org_id: item.org_id.clone(),
        ask_id: item.ask_id.clone(),
        origin_host_id: item.origin_host_id.clone(),
    };
    let ctx = ask_dek_wrap_context(slot.envelope_version, &scope, &my_device_id)?;
    let my_secret = host_secret(recipient_host);
    let senders: Vec<&str> = allowed_senders.into_iter().collect();
    if senders.is_empty() {
        return Err("no allowed sender keys supplied for ask DEK authentication".to_owned());
    }

    match slot.envelope_version {
        1 => Err(
            "unauthenticated v1 ask DEK slots are rejected; sender-authenticated v2 or v3 required"
                .to_owned(),
        ),
        2 => unwrap_from_holder(&slot.wrapped_dek, &my_secret, &ctx, senders)
            .ok_or_else(|| "failed to authenticate or unwrap v2 ask DEK".to_owned()),
        3 => {
            if !is_v3_envelope(&slot.wrapped_dek) {
                return Err("ask DEK slot claims v3 but is not a v3 envelope".to_owned());
            }
            let pq = recipient_pq.ok_or_else(|| {
                "ask DEK slot uses v3 hybrid envelope but device has no PQ keypair".to_owned()
            })?;
            unwrap_from_holder_v3(&slot.wrapped_dek, &my_secret, pq, &ctx, senders)
                .ok_or_else(|| "failed to authenticate or unwrap v3 ask DEK".to_owned())
        }
        other => Err(format!("unsupported ask DEK envelope version {other}")),
    }
}

/// Generates a fresh 32-byte DEK, seals `payload`, wraps the DEK for `recipients`, and builds
/// a verified `AskInboxCreateRequest` guaranteed to contain zero plaintext fields.
pub fn seal_create_request(
    sender_host: &iroh::SecretKey,
    scope: &AskInboxScope,
    payload: &AskInboxBodyPayload,
    recipients: &[AskInboxRecipient],
    expected_version: Option<i64>,
    expires_at: Option<String>,
) -> Result<(Key, AskInboxCreateRequest), String> {
    let dek = random_key().ok_or_else(|| "CSPRNG failed generating ask DEK".to_owned())?;
    let next_version = expected_version.map_or(1, |v| v + 1);
    let sealed = seal_ask_body(&dek, scope, next_version, payload)?;
    let key_slots = wrap_dek_for_recipients(&dek, sender_host, scope, recipients)?;

    let request = AskInboxCreateRequest {
        ask_id: scope.ask_id.clone(),
        origin_host_id: scope.origin_host_id.clone(),
        origin_agent_id: payload.origin_agent_id.clone(),
        org_id: scope.org_id.clone(),
        expected_version,
        status: None,
        snoozed_until: None,
        expires_at,
        ciphertext: sealed.ciphertext,
        nonce: sealed.nonce,
        aad: sealed.aad,
        key_slots,
    };

    let serialized = serde_json::to_value(&request)
        .map_err(|error| format!("failed to serialize create request: {error}"))?;
    let forbidden = find_forbidden_plaintext_fields(&serialized);
    if !forbidden.is_empty() {
        return Err(format!(
            "refused ask create request containing plaintext fields: {}",
            forbidden.join(", ")
        ));
    }

    Ok((dek, request))
}
