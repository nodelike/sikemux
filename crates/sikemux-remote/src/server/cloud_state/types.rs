//! Wire types for `/v1/cloud-state/*`, matching `server/protocol/schema/cloud-state.json`.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

fn default_key_version() -> u32 {
    1
}

mod kt_id_serde {
    use super::*;
    use serde::de::Error;

    pub fn serialize<S: Serializer>(val: &i64, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&val.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum IdRepr {
            Int(i64),
            Str(String),
        }
        match IdRepr::deserialize(deserializer)? {
            IdRepr::Int(n) => Ok(n),
            IdRepr::Str(s) => s
                .parse::<i64>()
                .map_err(|err| D::Error::custom(format!("invalid KT entry id '{s}': {err}"))),
        }
    }
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeMemberRole {
    Owner,
    Member,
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
    pub slot_ref: Option<String>,
    pub wrapped_ark: String,
    pub kdf_params: CloudStateKdfParams,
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
    #[serde(default)]
    pub created_by: String,
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub revoked_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountKeybag {
    pub user_id: String,
    pub version: u32,
    pub ark_fingerprint: String,
    #[serde(default)]
    pub created_at: String,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u32>,
    pub ed25519_pub: String,
    pub x25519_pub: String,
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
    pub recipient_key_version: u32,
    pub wrapped_epoch_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeEpochWrap {
    pub member_user_id: String,
    #[serde(default = "default_key_version")]
    pub recipient_key_version: u32,
    pub wrapped_epoch_key: String,
    #[serde(alias = "wrappedByUserId")]
    pub wrapped_by: String,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeEpochCreate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<u32>,
    pub share_history: bool,
    pub org_recovery_slot: Option<String>,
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
    #[serde(default)]
    pub owner_user_id: String,
    #[serde(default)]
    pub share_history: bool,
    pub created_by: String,
    pub created_at: String,
    #[serde(default)]
    pub rotated_at: Option<String>,
    pub rotate_required: bool,
    #[serde(default)]
    pub org_recovery_slot: Option<String>,
    #[serde(default)]
    pub epoch_history_blob: Option<String>,
    #[serde(default)]
    pub my_wrap: Option<ScopeEpochWrap>,
    #[serde(default)]
    pub member_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeMember {
    pub user_id: String,
    pub role: ScopeMemberRole,
    #[serde(default)]
    pub key_version: Option<u32>,
    #[serde(default)]
    pub ed25519_pub: Option<String>,
    #[serde(default)]
    pub x25519_pub: Option<String>,
    #[serde(default)]
    pub pq_pub: Option<String>,
    #[serde(default)]
    pub binding_signature: Option<String>,
    pub has_current_epoch_wrap: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeMemberList {
    pub scope_id: String,
    #[serde(default)]
    pub latest_epoch: Option<u32>,
    pub members: Vec<ScopeMember>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeMemberRevoke {
    pub member_user_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeMemberRevokeResult {
    pub scope_id: String,
    pub member_user_id: String,
    pub epoch: u32,
    pub rotate_required: bool,
    pub revoked_at: String,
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
    #[serde(with = "kt_id_serde")]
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
    pub plan: String,
    pub brain_unlimited: bool,
    pub brain_bytes: u64,
    pub archive_bytes: u64,
    pub media_bytes: u64,
    pub tier2_used_bytes: u64,
    pub tier2_limit_bytes: u64,
    #[serde(default)]
    pub tier2_default_ttl_days: Option<u32>,
}

fn default_object_version() -> u32 {
    1
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateObjectUploadStart {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_id: Option<String>,
    pub scope_id: String,
    pub tier: CloudStateTier,
    pub epoch: u32,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateObjectUploadTicket {
    pub upload_id: String,
    pub object_id: String,
    pub scope_id: String,
    pub tier: CloudStateTier,
    pub epoch: u32,
    pub r2_key: String,
    pub upload_url: String,
    pub expires_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateObjectUploadCommit {
    pub upload_id: String,
    pub wrapped_dek: String,
    pub content_hmac: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_expiry: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateObjectMeta {
    pub object_id: String,
    pub scope_id: String,
    pub tier: CloudStateTier,
    pub epoch: u32,
    #[serde(default = "default_object_version")]
    pub version: u32,
    #[serde(default)]
    pub wrapped_dek: Option<String>,
    pub r2_key: String,
    pub size_bytes: u64,
    pub content_hmac: String,
    #[serde(default)]
    pub ttl_expires_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateObjectConflictDetail {
    pub object_id: String,
    pub scope_id: String,
    pub expected_version: u32,
    pub current_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object: Option<CloudStateObjectMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_expires_at: Option<String>,
    #[serde(default)]
    pub uncompacted_delta_count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateObjectConflictError {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<CloudStateObjectConflictDetail>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateObjectGet {
    pub object: CloudStateObjectMeta,
    pub download_url: String,
    pub download_expires_at: String,
    #[serde(default)]
    pub uncompacted_delta_count: u32,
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
    pub shredded_at: String,
    pub r2_deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateDeltaAppend {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    pub epoch: u32,
    pub sealed_delta: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateDelta {
    pub seq: u64,
    pub epoch: u32,
    pub sealed_delta: String,
    pub size_bytes: u64,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateDeltaList {
    pub object_id: String,
    pub scope_id: String,
    pub deltas: Vec<CloudStateDelta>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateCompactRequest {
    pub upload_id: String,
    pub epoch: u32,
    pub wrapped_dek: String,
    pub content_hmac: String,
    pub up_to_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStateCompactResult {
    pub object: CloudStateObjectMeta,
    pub compacted_deltas: u64,
    pub previous_r2_deleted: bool,
}
