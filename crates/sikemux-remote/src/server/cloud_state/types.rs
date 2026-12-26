//! Wire types for `/v1/cloud-state/*`, matching `server/protocol/schema/cloud-state.json`.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudStateSlotType {
    Device,
    Prf,
    Recovery,
    Passphrase,
    WebSession,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudStateTier {
    Brain,
    Archive,
    Media,
}

impl CloudStateTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Brain => "brain",
            Self::Archive => "archive",
            Self::Media => "media",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateKdfParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub algorithm: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub salt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_kib: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iterations: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallelism: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prf_credential_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountKeySlotInput {
    pub id: String,
    pub slot_type: CloudStateSlotType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_ref: Option<String>,
    pub wrapped_ark: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kdf_params: Option<CloudStateKdfParams>,
    pub aad_context: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountKeySlot {
    pub id: String,
    pub slot_type: CloudStateSlotType,
    #[serde(default)]
    pub slot_ref: Option<String>,
    pub wrapped_ark: String,
    #[serde(default)]
    pub kdf_params: CloudStateKdfParams,
    pub aad_context: String,
    pub created_at: String,
    #[serde(default)]
    pub revoked_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountKeybag {
    pub user_id: String,
    pub version: u32,
    pub ark_fingerprint: String,
    pub updated_at: String,
    pub updated_by: String,
    pub slots: Vec<AccountKeySlot>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountKeybagPut {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u32>,
    pub ark_fingerprint: String,
    pub slots: Vec<AccountKeySlotInput>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserIdentityKeyPut {
    pub ed25519_pub: String,
    pub x25519_pub: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_pub: Option<String>,
    pub binding_signature: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserIdentityKey {
    pub user_id: String,
    pub key_version: u32,
    pub ed25519_pub: String,
    pub x25519_pub: String,
    #[serde(default)]
    pub pq_pub: Option<String>,
    pub binding_signature: String,
    pub created_at: String,
    #[serde(default)]
    pub rotated_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeEpochWrapInput {
    pub member_user_id: String,
    pub wrapped_epoch_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeEpochWrap {
    pub member_user_id: String,
    pub wrapped_epoch_key: String,
    pub wrapped_by_user_id: String,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeEpochCreate {
    pub epoch: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_recovery_slot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch_history_blob: Option<String>,
    pub wraps: Vec<ScopeEpochWrapInput>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeEpochWrapsPut {
    pub wraps: Vec<ScopeEpochWrapInput>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeEpoch {
    pub scope_id: String,
    pub epoch: u32,
    pub created_by: String,
    pub created_at: String,
    pub rotate_required: bool,
    #[serde(default)]
    pub org_recovery_slot: Option<String>,
    #[serde(default)]
    pub epoch_history_blob: Option<String>,
    #[serde(default)]
    pub my_wrap: Option<ScopeEpochWrap>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeMemberRevoke {
    pub member_user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeMemberRevokeResult {
    pub scope_id: String,
    pub revoked_user_id: String,
    pub wraps_deleted: u32,
    pub rotate_required: bool,
    pub latest_epoch: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyTransparencyEventType {
    Bind,
    Rotate,
    Revoke,
}

impl KeyTransparencyEventType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bind => "bind",
            Self::Rotate => "rotate",
            Self::Revoke => "revoke",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyTransparencyEntry {
    pub id: i64,
    #[serde(default)]
    pub scope_id: Option<String>,
    pub user_id: String,
    pub event_type: KeyTransparencyEventType,
    pub key_version: u32,
    pub ed25519_pub: String,
    pub x25519_pub: String,
    #[serde(default)]
    pub pq_pub: Option<String>,
    pub binding_signature: String,
    pub actor_user_id: String,
    pub prev_hash: String,
    pub entry_hash: String,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyTransparencyLog {
    pub scope_id: String,
    pub entries: Vec<KeyTransparencyEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateQuota {
    pub owner_type: String,
    pub owner_id: String,
    pub used_bytes: u64,
    pub limit_bytes: u64,
    pub object_count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateObjectUploadStart {
    pub object_id: String,
    pub scope_id: String,
    pub tier: CloudStateTier,
    pub epoch: u32,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateObjectUploadTicket {
    pub object_id: String,
    pub r2_key: String,
    pub upload_url: String,
    pub expires_in_seconds: u32,
    pub max_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateObjectUploadCommit {
    pub scope_id: String,
    pub tier: CloudStateTier,
    pub epoch: u32,
    pub wrapped_dek: String,
    pub r2_key: String,
    pub size_bytes: u64,
    pub content_hmac: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_expiry: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateObjectMeta {
    pub object_id: String,
    pub scope_id: String,
    pub tier: CloudStateTier,
    pub epoch: u32,
    #[serde(default)]
    pub wrapped_dek: Option<String>,
    pub r2_key: String,
    pub size_bytes: u64,
    pub content_hmac: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub deleted_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateObjectGet {
    pub object: CloudStateObjectMeta,
    pub download_url: String,
    pub expires_in_seconds: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateObjectList {
    pub scope_id: String,
    pub objects: Vec<CloudStateObjectMeta>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateObjectDeleteResult {
    pub object_id: String,
    pub shredded: bool,
    pub deleted_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateDeltaAppend {
    pub scope_id: String,
    pub seq: u64,
    pub ciphertext_b64: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateDelta {
    pub object_id: String,
    pub scope_id: String,
    pub seq: u64,
    pub ciphertext_b64: String,
    pub size_bytes: u64,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateDeltaList {
    pub object_id: String,
    pub deltas: Vec<CloudStateDelta>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateCompactRequest {
    pub scope_id: String,
    pub epoch: u32,
    pub wrapped_dek: String,
    pub r2_key: String,
    pub size_bytes: u64,
    pub content_hmac: String,
    pub compacted_up_to_seq: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateCompactResult {
    pub object: CloudStateObjectMeta,
    pub deltas_pruned: u64,
}
