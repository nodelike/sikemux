//! HTTP client for `/v1/cloud-state/*` signed with the host's per-server Ed25519 key, plus
//! presigned R2 blob upload/download and a faithful in-memory stand-in for testing.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::server::account::api::{host_send_any_on, Upload};
use crate::server::registry::ServerContext;

use super::super::{CoreError, CoreResult};
use super::types::*;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

const BLOB_TIMEOUT: Duration = Duration::from_secs(120);

/// Transport interface for `/v1/cloud-state/*` and presigned R2 object storage.
pub trait CloudStateApi: Send + Sync {
    fn get_keybag(&self) -> BoxFuture<'_, CoreResult<Option<AccountKeybag>>>;
    fn put_keybag(&self, body: &AccountKeybagPut) -> BoxFuture<'_, CoreResult<AccountKeybag>>;
    fn add_keybag_slot(
        &self,
        body: &AccountKeySlotInput,
    ) -> BoxFuture<'_, CoreResult<AccountKeybag>>;
    fn delete_keybag_slot(&self, slot_id: &str) -> BoxFuture<'_, CoreResult<()>>;

    fn put_identity_key(
        &self,
        body: &UserIdentityKeyPut,
    ) -> BoxFuture<'_, CoreResult<UserIdentityKey>>;
    fn get_identity_key(&self, user_id: &str)
        -> BoxFuture<'_, CoreResult<Option<UserIdentityKey>>>;

    fn create_scope_epoch(
        &self,
        scope_id: &str,
        body: &ScopeEpochCreate,
    ) -> BoxFuture<'_, CoreResult<ScopeEpoch>>;
    fn list_scope_epochs(&self, scope_id: &str) -> BoxFuture<'_, CoreResult<Vec<ScopeEpoch>>>;
    fn list_scope_members(&self, scope_id: &str) -> BoxFuture<'_, CoreResult<ScopeMemberList>>;
    fn get_scope_epoch(
        &self,
        scope_id: &str,
        epoch: u32,
    ) -> BoxFuture<'_, CoreResult<Option<ScopeEpoch>>>;
    fn put_scope_epoch_wraps(
        &self,
        scope_id: &str,
        epoch: u32,
        body: &ScopeEpochWrapsPut,
    ) -> BoxFuture<'_, CoreResult<()>>;
    fn revoke_scope_member(
        &self,
        scope_id: &str,
        body: &ScopeMemberRevoke,
    ) -> BoxFuture<'_, CoreResult<ScopeMemberRevokeResult>>;

    fn get_transparency_log(
        &self,
        scope_id: &str,
        after_id: Option<i64>,
    ) -> BoxFuture<'_, CoreResult<KeyTransparencyLog>>;

    fn get_quota(&self) -> BoxFuture<'_, CoreResult<CloudStateQuota>>;

    fn upload_start(
        &self,
        body: &CloudStateObjectUploadStart,
    ) -> BoxFuture<'_, CoreResult<CloudStateObjectUploadTicket>>;
    fn upload_blob(&self, upload_url: &str, bytes: Vec<u8>) -> BoxFuture<'_, CoreResult<()>>;
    fn upload_commit(
        &self,
        object_id: &str,
        body: &CloudStateObjectUploadCommit,
    ) -> BoxFuture<'_, CoreResult<CloudStateObjectMeta>>;
    fn list_objects(
        &self,
        scope_id: &str,
        tier: Option<CloudStateTier>,
    ) -> BoxFuture<'_, CoreResult<CloudStateObjectList>>;
    fn get_object(&self, object_id: &str)
        -> BoxFuture<'_, CoreResult<Option<CloudStateObjectGet>>>;
    fn download_blob(&self, download_url: &str) -> BoxFuture<'_, CoreResult<Vec<u8>>>;
    fn download_blob_range(
        &self,
        download_url: &str,
        start: u64,
        end_inclusive: u64,
    ) -> BoxFuture<'_, CoreResult<Vec<u8>>>;
    fn delete_object(
        &self,
        object_id: &str,
    ) -> BoxFuture<'_, CoreResult<CloudStateObjectDeleteResult>>;

    fn append_delta(
        &self,
        object_id: &str,
        body: &CloudStateDeltaAppend,
    ) -> BoxFuture<'_, CoreResult<CloudStateDelta>>;
    fn list_deltas(
        &self,
        object_id: &str,
        after_seq: Option<u64>,
    ) -> BoxFuture<'_, CoreResult<CloudStateDeltaList>>;
    fn compact_object(
        &self,
        object_id: &str,
        body: &CloudStateCompactRequest,
    ) -> BoxFuture<'_, CoreResult<CloudStateCompactResult>>;
}

/// Live client backed by a `ServerContext`'s signed `SikemuxHost` requests and HTTP client.
#[derive(Clone)]
pub struct HttpCloudStateClient {
    server: Arc<ServerContext>,
}

impl HttpCloudStateClient {
    pub fn new(server: Arc<ServerContext>) -> Self {
        Self { server }
    }

    async fn send_value(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> CoreResult<serde_json::Value> {
        let upload = body.map(|bytes| Upload {
            bytes,
            content_type: "application/json".into(),
            headers: Vec::new(),
        });
        let response = host_send_any_on(&self.server, method, path, upload).await?;
        let status = response.status();
        let bytes = response.bytes().await.map_err(|error| {
            CoreError::unreachable(
                &format!("cloud state response for {path} broke off"),
                &error,
            )
        })?;
        if !status.is_success() {
            return Err(http_error(status, &bytes));
        }
        sikemux_base::json::from_slice(&bytes).map_err(|error| {
            CoreError::from(format!(
                "cloud state response for {path} could not be parsed: {error}"
            ))
        })
    }

    async fn send_value_optional(
        &self,
        method: Method,
        path: &str,
    ) -> CoreResult<Option<serde_json::Value>> {
        let response = host_send_any_on(&self.server, method, path, None).await?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let bytes = response.bytes().await.map_err(|error| {
            CoreError::unreachable(
                &format!("cloud state response for {path} broke off"),
                &error,
            )
        })?;
        if !status.is_success() {
            return Err(http_error(status, &bytes));
        }
        let parsed = sikemux_base::json::from_slice(&bytes).map_err(|error| {
            CoreError::from(format!(
                "cloud state response for {path} could not be parsed: {error}"
            ))
        })?;
        Ok(Some(parsed))
    }

    async fn send_empty_bytes(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> CoreResult<()> {
        let upload = body.map(|bytes| Upload {
            bytes,
            content_type: "application/json".into(),
            headers: Vec::new(),
        });
        let response = host_send_any_on(&self.server, method, path, upload).await?;
        let status = response.status();
        if !status.is_success() {
            let bytes = response.bytes().await.unwrap_or_default();
            return Err(http_error(status, &bytes));
        }
        Ok(())
    }

    async fn send_json<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Req>,
    ) -> CoreResult<Resp> {
        let body = body.map(serde_json::to_vec).transpose()?;
        let value = self.send_value(method, path, body).await?;
        serde_json::from_value(value).map_err(|error| {
            CoreError::from(format!(
                "cloud state response for {path} could not be parsed: {error}"
            ))
        })
    }

    async fn send_json_optional<Resp: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
    ) -> CoreResult<Option<Resp>> {
        let Some(value) = self.send_value_optional(method, path).await? else {
            return Ok(None);
        };
        let parsed = serde_json::from_value(value).map_err(|error| {
            CoreError::from(format!(
                "cloud state response for {path} could not be parsed: {error}"
            ))
        })?;
        Ok(Some(parsed))
    }

    async fn send_empty<Req: Serialize>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Req>,
    ) -> CoreResult<()> {
        let body = body.map(serde_json::to_vec).transpose()?;
        self.send_empty_bytes(method, path, body).await
    }
}

fn encode_segment(raw: &str) -> String {
    url::form_urlencoded::byte_serialize(raw.as_bytes()).collect()
}

/// Extracts the HTTP status code recorded on a Cloud State client error, if any.
pub fn cloud_state_http_status(error: &CoreError) -> Option<u16> {
    if let Some(status) = error
        .detail
        .as_ref()
        .and_then(|detail| detail.get("httpStatus"))
        .and_then(|val| val.as_u64())
        .and_then(|code| u16::try_from(code).ok())
    {
        return Some(status);
    }
    let msg = error.message.as_str();
    for code in [401u16, 403, 404, 409, 412, 429, 500, 502, 503] {
        let needle = code.to_string();
        if msg.contains(&format!(" {needle} "))
            || msg.contains(&format!("({needle} "))
            || msg.contains(&format!(" {needle}:"))
            || msg.ends_with(&format!(" {needle}"))
        {
            return Some(code);
        }
    }
    None
}

/// Extracts the structured CAS `409 Conflict` payload returned by `/v1/cloud-state/objects/*`.
pub fn cloud_state_conflict(error: &CoreError) -> Option<CloudStateObjectConflictDetail> {
    let conflict = error
        .detail
        .as_ref()
        .and_then(|detail| detail.get("conflict"))?;
    serde_json::from_value(conflict.clone()).ok()
}

/// Returns `true` when `error` is an HTTP `403 Forbidden` / scope access denial from Cloud State.
pub fn is_cloud_state_forbidden(error: &CoreError) -> bool {
    if cloud_state_http_status(error) == Some(403) {
        return true;
    }
    let lower = error.message.to_ascii_lowercase();
    lower.contains("403")
        || lower.contains("forbidden")
        || lower.contains("not allowed")
        || lower.contains("revoked")
}

/// Returns `true` when `error` is an HTTP `404 Not Found` from Cloud State.
pub fn is_cloud_state_not_found(error: &CoreError) -> bool {
    cloud_state_http_status(error) == Some(404)
        || error.message.to_ascii_lowercase().contains("not found")
}

fn http_error(status: StatusCode, body: &[u8]) -> CoreError {
    let text = String::from_utf8_lossy(body);
    let mut detail = serde_json::Map::new();
    detail.insert(
        "httpStatus".to_owned(),
        serde_json::Value::from(status.as_u16()),
    );
    if status == StatusCode::CONFLICT {
        if let Ok(parsed) = sikemux_base::json::from_str::<CloudStateObjectConflictError>(&text) {
            if let Some(conflict) = parsed.conflict {
                if let Ok(val) = serde_json::to_value(conflict) {
                    detail.insert("conflict".to_owned(), val);
                }
            }
        }
    }
    let detail_val = serde_json::Value::Object(detail);
    if let Ok(parsed) = sikemux_base::json::from_str::<crate::accounts::protocol::ApiError>(&text) {
        let msg = parsed.error.message.trim();
        if !msg.is_empty() {
            return CoreError::from(format!("cloud state {status}: {msg}")).with_detail(detail_val);
        }
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        CoreError::from(format!("cloud state server answered {status}")).with_detail(detail_val)
    } else {
        CoreError::from(format!("cloud state server answered {status}: {trimmed}"))
            .with_detail(detail_val)
    }
}

impl CloudStateApi for HttpCloudStateClient {
    fn get_keybag(&self) -> BoxFuture<'_, CoreResult<Option<AccountKeybag>>> {
        Box::pin(self.send_json_optional(Method::GET, "/v1/cloud-state/keybag"))
    }

    fn put_keybag(&self, body: &AccountKeybagPut) -> BoxFuture<'_, CoreResult<AccountKeybag>> {
        let body = body.clone();
        Box::pin(async move {
            self.send_json(Method::PUT, "/v1/cloud-state/keybag", Some(&body))
                .await
        })
    }

    fn add_keybag_slot(
        &self,
        body: &AccountKeySlotInput,
    ) -> BoxFuture<'_, CoreResult<AccountKeybag>> {
        let body = body.clone();
        Box::pin(async move {
            self.send_json(Method::POST, "/v1/cloud-state/keybag/slots", Some(&body))
                .await
        })
    }

    fn delete_keybag_slot(&self, slot_id: &str) -> BoxFuture<'_, CoreResult<()>> {
        let path = format!("/v1/cloud-state/keybag/slots/{}", encode_segment(slot_id));
        Box::pin(async move { self.send_empty::<()>(Method::DELETE, &path, None).await })
    }

    fn put_identity_key(
        &self,
        body: &UserIdentityKeyPut,
    ) -> BoxFuture<'_, CoreResult<UserIdentityKey>> {
        let body = body.clone();
        Box::pin(async move {
            self.send_json(Method::PUT, "/v1/cloud-state/identity-key", Some(&body))
                .await
        })
    }

    fn get_identity_key(
        &self,
        user_id: &str,
    ) -> BoxFuture<'_, CoreResult<Option<UserIdentityKey>>> {
        let path = format!("/v1/cloud-state/identity-keys/{}", encode_segment(user_id));
        Box::pin(async move { self.send_json_optional(Method::GET, &path).await })
    }

    fn create_scope_epoch(
        &self,
        scope_id: &str,
        body: &ScopeEpochCreate,
    ) -> BoxFuture<'_, CoreResult<ScopeEpoch>> {
        let path = format!("/v1/cloud-state/scopes/{}/epochs", encode_segment(scope_id));
        let body = body.clone();
        Box::pin(async move { self.send_json(Method::POST, &path, Some(&body)).await })
    }

    fn list_scope_epochs(&self, scope_id: &str) -> BoxFuture<'_, CoreResult<Vec<ScopeEpoch>>> {
        let path = format!("/v1/cloud-state/scopes/{}/epochs", encode_segment(scope_id));
        Box::pin(async move {
            // Server `GET /v1/cloud-state/scopes/:scopeId/epochs` returns the latest `ScopeEpoch`
            // (or 404 when no epoch has been created yet).
            let latest: Option<ScopeEpoch> = self.send_json_optional(Method::GET, &path).await?;
            Ok(latest.into_iter().collect())
        })
    }

    fn list_scope_members(&self, scope_id: &str) -> BoxFuture<'_, CoreResult<ScopeMemberList>> {
        let path = format!(
            "/v1/cloud-state/scopes/{}/members",
            encode_segment(scope_id)
        );
        Box::pin(async move { self.send_json::<(), _>(Method::GET, &path, None).await })
    }

    fn get_scope_epoch(
        &self,
        scope_id: &str,
        epoch: u32,
    ) -> BoxFuture<'_, CoreResult<Option<ScopeEpoch>>> {
        let path = format!(
            "/v1/cloud-state/scopes/{}/epochs/{epoch}",
            encode_segment(scope_id)
        );
        Box::pin(async move { self.send_json_optional(Method::GET, &path).await })
    }

    fn put_scope_epoch_wraps(
        &self,
        scope_id: &str,
        epoch: u32,
        body: &ScopeEpochWrapsPut,
    ) -> BoxFuture<'_, CoreResult<()>> {
        let path = format!(
            "/v1/cloud-state/scopes/{}/epochs/{epoch}/wraps",
            encode_segment(scope_id)
        );
        let body = body.clone();
        Box::pin(async move { self.send_empty(Method::PUT, &path, Some(&body)).await })
    }

    fn revoke_scope_member(
        &self,
        scope_id: &str,
        body: &ScopeMemberRevoke,
    ) -> BoxFuture<'_, CoreResult<ScopeMemberRevokeResult>> {
        let path = format!("/v1/cloud-state/scopes/{}/revoke", encode_segment(scope_id));
        let body = body.clone();
        Box::pin(async move { self.send_json(Method::POST, &path, Some(&body)).await })
    }

    fn get_transparency_log(
        &self,
        scope_id: &str,
        after_id: Option<i64>,
    ) -> BoxFuture<'_, CoreResult<KeyTransparencyLog>> {
        let mut path = format!(
            "/v1/cloud-state/scopes/{}/transparency-log",
            encode_segment(scope_id)
        );
        if let Some(after) = after_id {
            path.push_str(&format!("?afterId={after}"));
        }
        Box::pin(async move { self.send_json::<(), _>(Method::GET, &path, None).await })
    }

    fn get_quota(&self) -> BoxFuture<'_, CoreResult<CloudStateQuota>> {
        Box::pin(self.send_json::<(), _>(Method::GET, "/v1/cloud-state/quota", None))
    }

    fn upload_start(
        &self,
        body: &CloudStateObjectUploadStart,
    ) -> BoxFuture<'_, CoreResult<CloudStateObjectUploadTicket>> {
        let body = body.clone();
        Box::pin(async move {
            self.send_json(
                Method::POST,
                "/v1/cloud-state/objects/upload-start",
                Some(&body),
            )
            .await
        })
    }

    fn upload_blob(&self, upload_url: &str, bytes: Vec<u8>) -> BoxFuture<'_, CoreResult<()>> {
        let url = upload_url.to_owned();
        Box::pin(async move {
            let response = self
                .server
                .http_client()?
                .put(&url)
                .header("content-type", "application/octet-stream")
                .timeout(BLOB_TIMEOUT)
                .body(bytes)
                .send()
                .await
                .map_err(|error| CoreError::unreachable("cloud state R2 upload failed", &error))?;
            if !response.status().is_success() {
                let status = response.status();
                let body = response.bytes().await.unwrap_or_default();
                return Err(http_error(status, &body));
            }
            Ok(())
        })
    }

    fn upload_commit(
        &self,
        object_id: &str,
        body: &CloudStateObjectUploadCommit,
    ) -> BoxFuture<'_, CoreResult<CloudStateObjectMeta>> {
        let path = format!(
            "/v1/cloud-state/objects/{}/upload-commit",
            encode_segment(object_id)
        );
        let body = body.clone();
        Box::pin(async move { self.send_json(Method::POST, &path, Some(&body)).await })
    }

    fn list_objects(
        &self,
        scope_id: &str,
        tier: Option<CloudStateTier>,
    ) -> BoxFuture<'_, CoreResult<CloudStateObjectList>> {
        let mut path = format!(
            "/v1/cloud-state/scopes/{}/objects",
            encode_segment(scope_id)
        );
        if let Some(tier) = tier {
            path.push_str(&format!("?tier={}", tier.as_str()));
        }
        Box::pin(async move { self.send_json::<(), _>(Method::GET, &path, None).await })
    }

    fn get_object(
        &self,
        object_id: &str,
    ) -> BoxFuture<'_, CoreResult<Option<CloudStateObjectGet>>> {
        let path = format!("/v1/cloud-state/objects/{}", encode_segment(object_id));
        Box::pin(async move { self.send_json_optional(Method::GET, &path).await })
    }

    fn download_blob(&self, download_url: &str) -> BoxFuture<'_, CoreResult<Vec<u8>>> {
        let url = download_url.to_owned();
        Box::pin(async move {
            let response = self
                .server
                .http_client()?
                .get(&url)
                .timeout(BLOB_TIMEOUT)
                .send()
                .await
                .map_err(|error| {
                    CoreError::unreachable("cloud state R2 download failed", &error)
                })?;
            if !response.status().is_success() {
                let status = response.status();
                let body = response.bytes().await.unwrap_or_default();
                return Err(http_error(status, &body));
            }
            let bytes = response.bytes().await.map_err(|error| {
                CoreError::unreachable("cloud state R2 download broke off", &error)
            })?;
            Ok(bytes.to_vec())
        })
    }

    fn download_blob_range(
        &self,
        download_url: &str,
        start: u64,
        end_inclusive: u64,
    ) -> BoxFuture<'_, CoreResult<Vec<u8>>> {
        let url = download_url.to_owned();
        Box::pin(async move {
            let range_header = format!("bytes={start}-{end_inclusive}");
            let response = self
                .server
                .http_client()?
                .get(&url)
                .header(reqwest::header::RANGE, range_header)
                .timeout(BLOB_TIMEOUT)
                .send()
                .await
                .map_err(|error| {
                    CoreError::unreachable("cloud state R2 range download failed", &error)
                })?;
            let status = response.status();
            if status != StatusCode::PARTIAL_CONTENT && !status.is_success() {
                let body = response.bytes().await.unwrap_or_default();
                return Err(http_error(status, &body));
            }
            let bytes = response.bytes().await.map_err(|error| {
                CoreError::unreachable("cloud state R2 range download broke off", &error)
            })?;
            if status == StatusCode::OK {
                let s = start as usize;
                let e = (end_inclusive as usize).min(bytes.len().saturating_sub(1));
                let slice = if s >= bytes.len() || start > end_inclusive {
                    Vec::new()
                } else {
                    bytes.get(s..=e).map(<[u8]>::to_vec).unwrap_or_default()
                };
                return Ok(slice);
            }
            Ok(bytes.to_vec())
        })
    }

    fn delete_object(
        &self,
        object_id: &str,
    ) -> BoxFuture<'_, CoreResult<CloudStateObjectDeleteResult>> {
        let path = format!("/v1/cloud-state/objects/{}", encode_segment(object_id));
        Box::pin(async move { self.send_json::<(), _>(Method::DELETE, &path, None).await })
    }

    fn append_delta(
        &self,
        object_id: &str,
        body: &CloudStateDeltaAppend,
    ) -> BoxFuture<'_, CoreResult<CloudStateDelta>> {
        let path = format!(
            "/v1/cloud-state/objects/{}/deltas",
            encode_segment(object_id)
        );
        let body = body.clone();
        Box::pin(async move { self.send_json(Method::POST, &path, Some(&body)).await })
    }

    fn list_deltas(
        &self,
        object_id: &str,
        after_seq: Option<u64>,
    ) -> BoxFuture<'_, CoreResult<CloudStateDeltaList>> {
        let mut path = format!(
            "/v1/cloud-state/objects/{}/deltas",
            encode_segment(object_id)
        );
        if let Some(after) = after_seq {
            path.push_str(&format!("?afterSeq={after}"));
        }
        Box::pin(async move { self.send_json::<(), _>(Method::GET, &path, None).await })
    }

    fn compact_object(
        &self,
        object_id: &str,
        body: &CloudStateCompactRequest,
    ) -> BoxFuture<'_, CoreResult<CloudStateCompactResult>> {
        let path = format!(
            "/v1/cloud-state/objects/{}/compact",
            encode_segment(object_id)
        );
        let body = body.clone();
        Box::pin(async move { self.send_json(Method::POST, &path, Some(&body)).await })
    }
}

/// Faithful in-memory implementation of `/v1/cloud-state/*` + R2 for cross-host & reinstall tests.
#[cfg(any(test, feature = "testing"))]
pub mod mock {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::{Arc, Mutex};

    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use sikemux_process::sync::Locked;
    use uuid::Uuid;

    use super::*;
    use crate::server::cloud_state::kt::{compute_kt_entry_hash, GENESIS_HASH};

    #[derive(Clone, Default)]
    pub struct MockCloudStateServer {
        state: Arc<Mutex<MockState>>,
    }

    #[derive(Clone)]
    struct PendingUpload {
        object_id: String,
        scope_id: String,
        tier: CloudStateTier,
        epoch: u32,
        r2_key: String,
        size_bytes: u64,
        expected_version: Option<u32>,
    }

    #[derive(Default)]
    struct MockState {
        keybags: BTreeMap<String, AccountKeybag>,
        identities: BTreeMap<String, UserIdentityKey>,
        epochs: BTreeMap<(String, u32), StoredEpoch>,
        /// Optional strict per-scope ACL (`scope_id -> (user_id -> role)`), mirroring EE
        /// `ee_org_project_grants` enforcement via `cloudStateScope`.
        scope_acls: BTreeMap<String, BTreeMap<String, ScopeMemberRole>>,
        kt_entries: Vec<KeyTransparencyEntry>,
        next_kt_id: i64,
        objects: BTreeMap<String, CloudStateObjectMeta>,
        object_no_expiry: BTreeMap<String, bool>,
        blobs: BTreeMap<String, Vec<u8>>,
        pending_uploads: BTreeMap<String, PendingUpload>,
        deltas: BTreeMap<String, Vec<CloudStateDelta>>,
        revoked_members: std::collections::BTreeSet<(String, String)>,
        read_only_members: std::collections::BTreeSet<(String, String)>,
        next_upload_seq: u64,
        range_download_calls: usize,
        range_download_bytes: u64,
        commit_expected_versions: Vec<(String, Option<u32>)>,
        conflict_409_count: usize,
    }

    #[derive(Clone)]
    struct StoredEpoch {
        scope_id: String,
        epoch: u32,
        owner_user_id: String,
        share_history: bool,
        created_by: String,
        created_at: String,
        rotated_at: Option<String>,
        rotate_required: bool,
        org_recovery_slot: Option<String>,
        epoch_history_blob: Option<String>,
        wraps: BTreeMap<String, ScopeEpochWrap>,
    }

    impl StoredEpoch {
        fn to_view(&self, caller_user_id: &str) -> ScopeEpoch {
            ScopeEpoch {
                scope_id: self.scope_id.clone(),
                epoch: self.epoch,
                owner_user_id: self.owner_user_id.clone(),
                share_history: self.share_history,
                created_by: self.created_by.clone(),
                created_at: self.created_at.clone(),
                rotated_at: self.rotated_at.clone(),
                rotate_required: self.rotate_required,
                org_recovery_slot: self.org_recovery_slot.clone(),
                epoch_history_blob: self.epoch_history_blob.clone(),
                my_wrap: self.wraps.get(caller_user_id).cloned(),
                member_count: self.wraps.len() as u32,
            }
        }
    }

    impl MockCloudStateServer {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn client_for(&self, user_id: impl Into<String>) -> MockCloudStateClient {
            MockCloudStateClient {
                user_id: user_id.into(),
                server: self.clone(),
            }
        }

        /// Returns raw R2 blob bytes stored on the server (for zero-knowledge ciphertext assertions).
        pub fn raw_blobs(&self) -> Vec<(String, Vec<u8>)> {
            self.state
                .locked()
                .blobs
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        }

        /// Returns all stored object metadata including shredded tombstones.
        pub fn raw_object_meta(&self, object_id: &str) -> Option<CloudStateObjectMeta> {
            self.state.locked().objects.get(object_id).cloned()
        }

        /// Returns the current server CAS version for `object_id`, if active.
        pub fn raw_object_version(&self, object_id: &str) -> Option<u32> {
            self.state
                .locked()
                .objects
                .get(object_id)
                .filter(|obj| obj.deleted_at.is_none())
                .map(|obj| obj.version)
        }

        /// Returns the sequence of `(object_id, expected_version)` pairs observed on commit/compact.
        pub fn commit_expected_versions(&self) -> Vec<(String, Option<u32>)> {
            self.state.locked().commit_expected_versions.clone()
        }

        /// Returns the number of HTTP 409 CAS conflicts returned by this mock server.
        pub fn conflict_409_count(&self) -> usize {
            self.state.locked().conflict_409_count
        }

        /// Returns whether `noExpiry` was explicitly requested on commit for `object_id`.
        pub fn object_no_expiry(&self, object_id: &str) -> Option<bool> {
            self.state.locked().object_no_expiry.get(object_id).copied()
        }

        /// Returns `(range_download_calls, range_download_bytes)` recorded by the mock server.
        pub fn range_download_stats(&self) -> (usize, u64) {
            let st = self.state.locked();
            (st.range_download_calls, st.range_download_bytes)
        }

        /// Marks `user_id` as a read-only viewer on `scope_id` (reads succeed; writes return 403).
        pub fn set_scope_read_only(&self, scope_id: &str, user_id: &str) {
            self.state
                .locked()
                .read_only_members
                .insert((scope_id.to_owned(), user_id.to_owned()));
        }

        /// Sets the exact authorized member set for `scope_id`, mirroring EE's
        /// `syncScopeMembership` against `ee_org_project_grants`:
        /// - Any newly authorized member with a published identity key gets a KT `bind` entry.
        /// - Any previously authorized member removed from the set has their epoch wraps deleted,
        ///   gets a KT `revoke` entry, and marks the latest epoch `rotate_required = true`.
        pub fn set_scope_members(
            &self,
            scope_id: &str,
            members: Vec<(String, ScopeMemberRole)>,
            actor_user_id: &str,
        ) {
            let mut st = self.state.locked();
            let prev: BTreeSet<String> = st
                .scope_acls
                .get(scope_id)
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            let next_map: BTreeMap<String, ScopeMemberRole> = members.into_iter().collect();
            let next_set: BTreeSet<String> = next_map.keys().cloned().collect();

            let removed: Vec<String> = prev.difference(&next_set).cloned().collect();
            let added: Vec<String> = next_set.difference(&prev).cloned().collect();

            for user_id in &next_set {
                st.revoked_members
                    .remove(&(scope_id.to_owned(), user_id.clone()));
            }
            st.scope_acls.insert(scope_id.to_owned(), next_map);

            for user_id in added {
                if let Some(id_key) = st.identities.get(&user_id).cloned() {
                    append_kt_entry(
                        &mut st,
                        Some(scope_id.to_owned()),
                        user_id,
                        KeyTransparencyEventType::Bind,
                        id_key.key_version,
                        id_key.ed25519_pub,
                        id_key.x25519_pub,
                        id_key.pq_pub,
                        id_key.binding_signature,
                        actor_user_id.to_owned(),
                    );
                }
            }

            if !removed.is_empty() {
                let mut latest_epoch = 0u32;
                for ((sid, ep_num), ep) in &mut st.epochs {
                    if sid == scope_id {
                        latest_epoch = latest_epoch.max(*ep_num);
                        for user_id in &removed {
                            ep.wraps.remove(user_id);
                        }
                    }
                }
                if latest_epoch > 0 {
                    if let Some(ep) = st.epochs.get_mut(&(scope_id.to_owned(), latest_epoch)) {
                        ep.rotate_required = true;
                    }
                }
                for user_id in removed {
                    st.revoked_members
                        .insert((scope_id.to_owned(), user_id.clone()));
                    if let Some(id_key) = st.identities.get(&user_id).cloned() {
                        append_kt_entry(
                            &mut st,
                            Some(scope_id.to_owned()),
                            user_id,
                            KeyTransparencyEventType::Revoke,
                            id_key.key_version,
                            id_key.ed25519_pub,
                            id_key.x25519_pub,
                            id_key.pq_pub,
                            id_key.binding_signature,
                            actor_user_id.to_owned(),
                        );
                    }
                }
            }
        }

        /// Tampers with an entry's `ed25519_pub` without updating hashes (for KT verification tests).
        pub fn tamper_kt_entry_key(&self, entry_id: i64, forged_ed25519_pub: &str) {
            let mut st = self.state.locked();
            if let Some(entry) = st.kt_entries.iter_mut().find(|e| e.id == entry_id) {
                entry.ed25519_pub = forged_ed25519_pub.to_owned();
            }
        }

        /// Appends a bind/rotate entry for `user_id` into `scope_id`'s KT log (matching server
        /// behavior when a user's identity key is bound to a shared scope).
        pub fn record_scope_kt_bind(&self, scope_id: &str, user_id: &str, actor_user_id: &str) {
            let mut st = self.state.locked();
            let Some(id_key) = st.identities.get(user_id).cloned() else {
                return;
            };
            append_kt_entry(
                &mut st,
                Some(scope_id.to_owned()),
                user_id.to_owned(),
                KeyTransparencyEventType::Bind,
                id_key.key_version,
                id_key.ed25519_pub,
                id_key.x25519_pub,
                id_key.pq_pub,
                id_key.binding_signature,
                actor_user_id.to_owned(),
            );
        }
    }

    fn now_iso() -> String {
        "2026-12-26T00:00:00Z".into()
    }

    fn forbidden_error(msg: String) -> CoreError {
        CoreError::from(msg).with_detail(serde_json::json!({ "httpStatus": 403 }))
    }

    fn build_conflict_error(
        st: &mut MockState,
        object_id: &str,
        scope_id: &str,
        expected_version: u32,
    ) -> CoreError {
        st.conflict_409_count += 1;
        let existing = st
            .objects
            .get(object_id)
            .filter(|obj| obj.deleted_at.is_none())
            .cloned();
        let current_version = existing.as_ref().map(|obj| obj.version).unwrap_or(0);
        let download_url = existing
            .as_ref()
            .map(|obj| format!("mock-r2://{}", obj.r2_key));
        let download_expires_at = download_url.as_ref().map(|_| now_iso());
        let uncompacted_delta_count = st
            .deltas
            .get(object_id)
            .map(|list| list.len() as u64)
            .unwrap_or(0);
        let detail = CloudStateObjectConflictDetail {
            object_id: object_id.to_owned(),
            scope_id: scope_id.to_owned(),
            expected_version,
            current_version,
            object: existing,
            download_url,
            download_expires_at,
            uncompacted_delta_count,
        };
        CoreError::from(format!(
            "cloud state 409 Conflict: object {object_id} expected version {expected_version}, current version {current_version}"
        ))
        .with_detail(serde_json::json!({
            "httpStatus": 409,
            "conflict": detail,
        }))
    }

    fn check_acl(st: &MockState, scope_id: &str, user_id: &str) -> CoreResult<()> {
        if st
            .revoked_members
            .contains(&(scope_id.to_owned(), user_id.to_owned()))
        {
            return Err(forbidden_error(format!(
                "cloud state error (403 Forbidden): member {user_id} revoked from {scope_id}"
            )));
        }
        if let Some(acl) = st.scope_acls.get(scope_id) {
            if !acl.contains_key(user_id) {
                return Err(forbidden_error(format!(
                    "cloud state 403 Forbidden: user {user_id} is not an active member of scope {scope_id}"
                )));
            }
        }
        Ok(())
    }

    fn check_write_acl(st: &MockState, scope_id: &str, user_id: &str) -> CoreResult<()> {
        check_acl(st, scope_id, user_id)?;
        if st
            .read_only_members
            .contains(&(scope_id.to_owned(), user_id.to_owned()))
        {
            return Err(forbidden_error(format!(
                "cloud state 403 Forbidden: read-only viewer {user_id} cannot write to scope {scope_id}"
            )));
        }
        Ok(())
    }

    fn check_wrap_targets(
        st: &MockState,
        scope_id: &str,
        wraps: &[ScopeEpochWrapInput],
    ) -> CoreResult<()> {
        if let Some(acl) = st.scope_acls.get(scope_id) {
            for wrap in wraps {
                if !acl.contains_key(&wrap.member_user_id) {
                    return Err(forbidden_error(format!(
                        "cloud state 403 Forbidden: user {} is not authorized for scope {scope_id}",
                        wrap.member_user_id
                    )));
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn append_kt_entry(
        st: &mut MockState,
        scope_id: Option<String>,
        user_id: String,
        event_type: KeyTransparencyEventType,
        key_version: u32,
        ed25519_pub: String,
        x25519_pub: String,
        pq_pub: Option<String>,
        binding_signature: String,
        actor_user_id: String,
    ) {
        let prev_hash = st
            .kt_entries
            .iter()
            .rev()
            .find(|e| e.scope_id == scope_id)
            .map(|e| e.entry_hash.clone())
            .unwrap_or_else(|| GENESIS_HASH.to_owned());
        st.next_kt_id += 1;
        let mut entry = KeyTransparencyEntry {
            id: st.next_kt_id,
            scope_id,
            user_id,
            event_type,
            key_version,
            ed25519_pub,
            x25519_pub,
            pq_pub,
            binding_signature,
            actor_user_id,
            prev_hash,
            entry_hash: String::new(),
            created_at: now_iso(),
        };
        entry.entry_hash = compute_kt_entry_hash(&entry);
        st.kt_entries.push(entry);
    }

    #[derive(Clone)]
    pub struct MockCloudStateClient {
        user_id: String,
        server: MockCloudStateServer,
    }

    impl CloudStateApi for MockCloudStateClient {
        fn get_keybag(&self) -> BoxFuture<'_, CoreResult<Option<AccountKeybag>>> {
            let user_id = self.user_id.clone();
            Box::pin(async move {
                let st = self.server.state.locked();
                Ok(st.keybags.get(&user_id).cloned())
            })
        }

        fn put_keybag(&self, body: &AccountKeybagPut) -> BoxFuture<'_, CoreResult<AccountKeybag>> {
            let user_id = self.user_id.clone();
            let body = body.clone();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                let next_version = match st.keybags.get(&user_id) {
                    Some(existing) => {
                        if let Some(expected) = body.expected_version {
                            if existing.version != expected {
                                return Err(CoreError::from("keybag version conflict"));
                            }
                        }
                        existing.version + 1
                    }
                    None => 1,
                };
                let slots = body
                    .slots
                    .into_iter()
                    .map(|s| AccountKeySlot {
                        id: s.id,
                        slot_type: s.slot_type,
                        slot_ref: s.slot_ref,
                        wrapped_ark: s.wrapped_ark,
                        kdf_params: s.kdf_params,
                        aad_context: s.aad_context,
                        created_by: user_id.clone(),
                        created_at: now_iso(),
                        updated_at: now_iso(),
                        revoked_at: None,
                    })
                    .collect();
                let bag = AccountKeybag {
                    user_id: user_id.clone(),
                    version: next_version,
                    ark_fingerprint: body.ark_fingerprint,
                    created_at: now_iso(),
                    updated_at: now_iso(),
                    updated_by: user_id.clone(),
                    slots,
                };
                st.keybags.insert(user_id, bag.clone());
                Ok(bag)
            })
        }

        fn add_keybag_slot(
            &self,
            body: &AccountKeySlotInput,
        ) -> BoxFuture<'_, CoreResult<AccountKeybag>> {
            let user_id = self.user_id.clone();
            let body = body.clone();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                let bag = st
                    .keybags
                    .get_mut(&user_id)
                    .ok_or_else(|| CoreError::from("keybag not found"))?;
                bag.slots.retain(|s| {
                    !(s.slot_type == body.slot_type
                        && s.slot_ref == body.slot_ref
                        && s.revoked_at.is_none())
                });
                bag.slots.push(AccountKeySlot {
                    id: body.id,
                    slot_type: body.slot_type,
                    slot_ref: body.slot_ref,
                    wrapped_ark: body.wrapped_ark,
                    kdf_params: body.kdf_params,
                    aad_context: body.aad_context,
                    created_by: user_id.clone(),
                    created_at: now_iso(),
                    updated_at: now_iso(),
                    revoked_at: None,
                });
                bag.version += 1;
                bag.updated_at = now_iso();
                Ok(bag.clone())
            })
        }

        fn delete_keybag_slot(&self, slot_id: &str) -> BoxFuture<'_, CoreResult<()>> {
            let user_id = self.user_id.clone();
            let slot_id = slot_id.to_owned();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                let bag = st
                    .keybags
                    .get_mut(&user_id)
                    .ok_or_else(|| CoreError::from("keybag not found"))?;
                for slot in &mut bag.slots {
                    if slot.id == slot_id {
                        slot.revoked_at = Some(now_iso());
                    }
                }
                bag.version += 1;
                Ok(())
            })
        }

        fn put_identity_key(
            &self,
            body: &UserIdentityKeyPut,
        ) -> BoxFuture<'_, CoreResult<UserIdentityKey>> {
            let user_id = self.user_id.clone();
            let body = body.clone();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                let (key_version, event_type, rotated_at) = match st.identities.get(&user_id) {
                    Some(existing) => (
                        existing.key_version + 1,
                        KeyTransparencyEventType::Rotate,
                        Some(now_iso()),
                    ),
                    None => (1, KeyTransparencyEventType::Bind, None),
                };
                let key = UserIdentityKey {
                    user_id: user_id.clone(),
                    key_version,
                    ed25519_pub: body.ed25519_pub.clone(),
                    x25519_pub: body.x25519_pub.clone(),
                    pq_pub: body.pq_pub.clone(),
                    binding_signature: body.binding_signature.clone(),
                    created_at: now_iso(),
                    rotated_at,
                };
                st.identities.insert(user_id.clone(), key.clone());
                let personal_scope = format!("personal:{user_id}");
                append_kt_entry(
                    &mut st,
                    Some(personal_scope),
                    user_id.clone(),
                    event_type,
                    key_version,
                    body.ed25519_pub,
                    body.x25519_pub,
                    body.pq_pub,
                    body.binding_signature,
                    user_id,
                );
                Ok(key)
            })
        }

        fn get_identity_key(
            &self,
            user_id: &str,
        ) -> BoxFuture<'_, CoreResult<Option<UserIdentityKey>>> {
            let user_id = user_id.to_owned();
            Box::pin(
                async move { Ok(self.server.state.locked().identities.get(&user_id).cloned()) },
            )
        }

        fn create_scope_epoch(
            &self,
            scope_id: &str,
            body: &ScopeEpochCreate,
        ) -> BoxFuture<'_, CoreResult<ScopeEpoch>> {
            let user_id = self.user_id.clone();
            let scope_id = scope_id.to_owned();
            let body = body.clone();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                check_acl(&st, &scope_id, &user_id)?;
                check_wrap_targets(&st, &scope_id, &body.wraps)?;

                let prev_max = st
                    .epochs
                    .keys()
                    .filter(|(sid, _)| sid == &scope_id)
                    .map(|(_, ep)| *ep)
                    .max()
                    .unwrap_or(0);
                let target_epoch = body.epoch.unwrap_or(prev_max + 1);
                let key = (scope_id.clone(), target_epoch);
                if st.epochs.contains_key(&key) {
                    return Err(CoreError::from("409 Conflict: scope epoch already exists"));
                }
                let mut wraps = BTreeMap::new();
                for w in body.wraps {
                    wraps.insert(
                        w.member_user_id.clone(),
                        ScopeEpochWrap {
                            member_user_id: w.member_user_id,
                            recipient_key_version: w.recipient_key_version,
                            wrapped_epoch_key: w.wrapped_epoch_key,
                            wrapped_by: user_id.clone(),
                            created_at: now_iso(),
                        },
                    );
                }
                // Clear rotate_required on earlier epochs once a new epoch lands.
                for ((sid, _), ep) in &mut st.epochs {
                    if sid == &scope_id {
                        ep.rotate_required = false;
                        ep.rotated_at = Some(now_iso());
                    }
                }
                let stored = StoredEpoch {
                    scope_id: scope_id.clone(),
                    epoch: target_epoch,
                    owner_user_id: user_id.clone(),
                    share_history: body.share_history,
                    created_by: user_id.clone(),
                    created_at: now_iso(),
                    rotated_at: None,
                    rotate_required: false,
                    org_recovery_slot: body.org_recovery_slot,
                    epoch_history_blob: body.epoch_history_blob,
                    wraps,
                };
                let view = stored.to_view(&user_id);
                st.epochs.insert(key, stored);
                Ok(view)
            })
        }

        fn list_scope_epochs(&self, scope_id: &str) -> BoxFuture<'_, CoreResult<Vec<ScopeEpoch>>> {
            let user_id = self.user_id.clone();
            let scope_id = scope_id.to_owned();
            Box::pin(async move {
                let st = self.server.state.locked();
                check_acl(&st, &scope_id, &user_id)?;
                let epochs = st
                    .epochs
                    .iter()
                    .filter(|((sid, _), _)| sid == &scope_id)
                    .map(|(_, stored)| stored.to_view(&user_id))
                    .collect();
                Ok(epochs)
            })
        }

        fn list_scope_members(&self, scope_id: &str) -> BoxFuture<'_, CoreResult<ScopeMemberList>> {
            let user_id = self.user_id.clone();
            let scope_id = scope_id.to_owned();
            Box::pin(async move {
                let st = self.server.state.locked();
                check_acl(&st, &scope_id, &user_id)?;
                let latest = st
                    .epochs
                    .iter()
                    .filter(|((sid, _), _)| sid == &scope_id)
                    .max_by_key(|((_, ep), _)| *ep)
                    .map(|(_, stored)| stored);
                let latest_epoch = latest.map(|ep| ep.epoch);
                let wrapped_users: BTreeSet<&str> = latest
                    .map(|ep| ep.wraps.keys().map(String::as_str).collect())
                    .unwrap_or_default();

                let member_roles: BTreeMap<String, ScopeMemberRole> =
                    if let Some(acl) = st.scope_acls.get(&scope_id) {
                        acl.clone()
                    } else {
                        // Fall back to active KT members + existing wraps for tests without ACLs.
                        let mut active = BTreeMap::new();
                        for entry in &st.kt_entries {
                            if entry.scope_id.as_deref() == Some(scope_id.as_str()) {
                                match entry.event_type {
                                    KeyTransparencyEventType::Bind
                                    | KeyTransparencyEventType::Rotate => {
                                        active
                                            .entry(entry.user_id.clone())
                                            .or_insert(ScopeMemberRole::Member);
                                    }
                                    KeyTransparencyEventType::Revoke => {
                                        active.remove(&entry.user_id);
                                    }
                                }
                            }
                        }
                        if let Some(ep) = latest {
                            for uid in ep.wraps.keys() {
                                active.entry(uid.clone()).or_insert(ScopeMemberRole::Member);
                            }
                        }
                        active
                    };

                let members = member_roles
                    .into_iter()
                    .map(|(uid, role)| {
                        let id_key = st.identities.get(&uid);
                        let has_current_epoch_wrap = wrapped_users.contains(uid.as_str());
                        ScopeMember {
                            user_id: uid,
                            role,
                            key_version: id_key.map(|k| k.key_version),
                            ed25519_pub: id_key.map(|k| k.ed25519_pub.clone()),
                            x25519_pub: id_key.map(|k| k.x25519_pub.clone()),
                            pq_pub: id_key.and_then(|k| k.pq_pub.clone()),
                            binding_signature: id_key.map(|k| k.binding_signature.clone()),
                            has_current_epoch_wrap,
                        }
                    })
                    .collect();

                Ok(ScopeMemberList {
                    scope_id,
                    latest_epoch,
                    members,
                })
            })
        }

        fn get_scope_epoch(
            &self,
            scope_id: &str,
            epoch: u32,
        ) -> BoxFuture<'_, CoreResult<Option<ScopeEpoch>>> {
            let user_id = self.user_id.clone();
            let scope_id = scope_id.to_owned();
            Box::pin(async move {
                let st = self.server.state.locked();
                check_acl(&st, &scope_id, &user_id)?;
                Ok(st
                    .epochs
                    .get(&(scope_id, epoch))
                    .map(|stored| stored.to_view(&user_id)))
            })
        }

        fn put_scope_epoch_wraps(
            &self,
            scope_id: &str,
            epoch: u32,
            body: &ScopeEpochWrapsPut,
        ) -> BoxFuture<'_, CoreResult<()>> {
            let user_id = self.user_id.clone();
            let scope_id = scope_id.to_owned();
            let body = body.clone();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                check_acl(&st, &scope_id, &user_id)?;
                check_wrap_targets(&st, &scope_id, &body.wraps)?;
                let stored = st
                    .epochs
                    .get_mut(&(scope_id, epoch))
                    .ok_or_else(|| CoreError::from("scope epoch not found"))?;
                for w in body.wraps {
                    stored.wraps.insert(
                        w.member_user_id.clone(),
                        ScopeEpochWrap {
                            member_user_id: w.member_user_id,
                            recipient_key_version: w.recipient_key_version,
                            wrapped_epoch_key: w.wrapped_epoch_key,
                            wrapped_by: user_id.clone(),
                            created_at: now_iso(),
                        },
                    );
                }
                Ok(())
            })
        }

        fn revoke_scope_member(
            &self,
            scope_id: &str,
            body: &ScopeMemberRevoke,
        ) -> BoxFuture<'_, CoreResult<ScopeMemberRevokeResult>> {
            let actor = self.user_id.clone();
            let scope_id = scope_id.to_owned();
            let member = body.member_user_id.clone();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                check_acl(&st, &scope_id, &actor)?;
                st.revoked_members
                    .insert((scope_id.clone(), member.clone()));
                if let Some(acl) = st.scope_acls.get_mut(&scope_id) {
                    acl.remove(&member);
                }
                let mut latest_epoch = 0u32;
                for ((sid, ep_num), ep) in &mut st.epochs {
                    if sid == &scope_id {
                        latest_epoch = latest_epoch.max(*ep_num);
                        ep.wraps.remove(&member);
                    }
                }
                if latest_epoch > 0 {
                    if let Some(ep) = st.epochs.get_mut(&(scope_id.clone(), latest_epoch)) {
                        ep.rotate_required = true;
                    }
                }
                if let Some(id_key) = st.identities.get(&member).cloned() {
                    append_kt_entry(
                        &mut st,
                        Some(scope_id.clone()),
                        member.clone(),
                        KeyTransparencyEventType::Revoke,
                        id_key.key_version,
                        id_key.ed25519_pub,
                        id_key.x25519_pub,
                        id_key.pq_pub,
                        id_key.binding_signature,
                        actor,
                    );
                }
                Ok(ScopeMemberRevokeResult {
                    scope_id,
                    member_user_id: member,
                    epoch: latest_epoch.max(1),
                    rotate_required: latest_epoch > 0,
                    revoked_at: now_iso(),
                })
            })
        }

        fn get_transparency_log(
            &self,
            scope_id: &str,
            after_id: Option<i64>,
        ) -> BoxFuture<'_, CoreResult<KeyTransparencyLog>> {
            let user_id = self.user_id.clone();
            let scope_id = scope_id.to_owned();
            Box::pin(async move {
                let st = self.server.state.locked();
                check_acl(&st, &scope_id, &user_id)?;
                let entries = st
                    .kt_entries
                    .iter()
                    .filter(|e| {
                        e.scope_id.as_deref() == Some(scope_id.as_str())
                            && after_id.is_none_or(|after| e.id > after)
                    })
                    .cloned()
                    .collect();
                Ok(KeyTransparencyLog { scope_id, entries })
            })
        }

        fn get_quota(&self) -> BoxFuture<'_, CoreResult<CloudStateQuota>> {
            Box::pin(async move {
                let st = self.server.state.locked();
                let mut brain_bytes = 0u64;
                let mut archive_bytes = 0u64;
                let mut media_bytes = 0u64;
                for obj in st.objects.values() {
                    if obj.deleted_at.is_none() {
                        match obj.tier {
                            CloudStateTier::Brain => brain_bytes += obj.size_bytes,
                            CloudStateTier::Archive => archive_bytes += obj.size_bytes,
                            CloudStateTier::Media => media_bytes += obj.size_bytes,
                        }
                    }
                }
                Ok(CloudStateQuota {
                    plan: "pro".into(),
                    brain_unlimited: true,
                    brain_bytes,
                    archive_bytes,
                    media_bytes,
                    tier2_used_bytes: archive_bytes + media_bytes,
                    tier2_limit_bytes: 5 * 1024 * 1024 * 1024,
                    tier2_default_ttl_days: Some(90),
                })
            })
        }

        fn upload_start(
            &self,
            body: &CloudStateObjectUploadStart,
        ) -> BoxFuture<'_, CoreResult<CloudStateObjectUploadTicket>> {
            let user_id = self.user_id.clone();
            let body = body.clone();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                check_write_acl(&st, &body.scope_id, &user_id)?;
                if let Some(existing_id) = body.object_id.as_deref() {
                    if let Some(existing) = st.objects.get(existing_id).cloned() {
                        if existing.deleted_at.is_some() {
                            return Err(CoreError::from(
                                "cloud state 409 Conflict: object has been crypto-shredded",
                            )
                            .with_detail(serde_json::json!({ "httpStatus": 409 })));
                        }
                        if let Some(expected) = body.expected_version {
                            if expected != existing.version {
                                return Err(build_conflict_error(
                                    &mut st,
                                    existing_id,
                                    &body.scope_id,
                                    expected,
                                ));
                            }
                        }
                    } else if let Some(expected) = body.expected_version {
                        if expected > 0 {
                            return Err(build_conflict_error(
                                &mut st,
                                existing_id,
                                &body.scope_id,
                                expected,
                            ));
                        }
                    }
                }
                st.next_upload_seq += 1;
                let object_id = body
                    .object_id
                    .unwrap_or_else(|| Uuid::new_v4().hyphenated().to_string());
                let upload_id = Uuid::new_v4().hyphenated().to_string();
                let r2_key = format!(
                    "cloud-state/{}/{}/{}/{}.bin",
                    body.scope_id,
                    body.tier.as_str(),
                    object_id,
                    st.next_upload_seq
                );
                st.pending_uploads.insert(
                    upload_id.clone(),
                    PendingUpload {
                        object_id: object_id.clone(),
                        scope_id: body.scope_id.clone(),
                        tier: body.tier,
                        epoch: body.epoch,
                        r2_key: r2_key.clone(),
                        size_bytes: body.size_bytes,
                        expected_version: body.expected_version,
                    },
                );
                Ok(CloudStateObjectUploadTicket {
                    upload_id,
                    object_id,
                    scope_id: body.scope_id,
                    tier: body.tier,
                    epoch: body.epoch,
                    upload_url: format!("mock-r2://{r2_key}"),
                    r2_key,
                    expires_at: now_iso(),
                })
            })
        }

        fn upload_blob(&self, upload_url: &str, bytes: Vec<u8>) -> BoxFuture<'_, CoreResult<()>> {
            let key = upload_url
                .strip_prefix("mock-r2://")
                .unwrap_or(upload_url)
                .to_owned();
            Box::pin(async move {
                self.server.state.locked().blobs.insert(key, bytes);
                Ok(())
            })
        }

        fn upload_commit(
            &self,
            object_id: &str,
            body: &CloudStateObjectUploadCommit,
        ) -> BoxFuture<'_, CoreResult<CloudStateObjectMeta>> {
            let user_id = self.user_id.clone();
            let object_id = object_id.to_owned();
            let body = body.clone();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                let pending = st
                    .pending_uploads
                    .remove(&body.upload_id)
                    .ok_or_else(|| CoreError::from("upload ticket not found"))?;
                if pending.object_id != object_id {
                    return Err(CoreError::from("upload ticket objectId mismatch"));
                }
                check_write_acl(&st, &pending.scope_id, &user_id)?;
                if !st.blobs.contains_key(&pending.r2_key) {
                    return Err(CoreError::from("uploaded blob missing from mock R2"));
                }
                let effective_expected = body.expected_version.or(pending.expected_version);
                st.commit_expected_versions
                    .push((object_id.clone(), effective_expected));
                let existing = st.objects.get(&object_id).cloned();
                if existing
                    .as_ref()
                    .is_some_and(|obj| obj.deleted_at.is_some())
                {
                    return Err(CoreError::from(
                        "cloud state 409 Conflict: object has been crypto-shredded",
                    )
                    .with_detail(serde_json::json!({ "httpStatus": 409 })));
                }
                let current_version = existing.as_ref().map(|obj| obj.version).unwrap_or(0);
                if let Some(expected) = effective_expected {
                    if expected != current_version {
                        return Err(build_conflict_error(
                            &mut st,
                            &object_id,
                            &pending.scope_id,
                            expected,
                        ));
                    }
                }
                let next_version = if current_version == 0 {
                    1
                } else {
                    current_version.saturating_add(1)
                };
                let created_at = existing
                    .as_ref()
                    .map(|obj| obj.created_at.clone())
                    .unwrap_or_else(now_iso);
                let ttl_expires_at =
                    if pending.tier == CloudStateTier::Brain || body.no_expiry == Some(true) {
                        None
                    } else {
                        body.ttl_seconds
                            .map(|secs| format!("2026-12-26T00:00:00Z+{secs}s"))
                    };
                if let Some(flag) = body.no_expiry {
                    st.object_no_expiry.insert(object_id.clone(), flag);
                }
                let meta = CloudStateObjectMeta {
                    object_id: object_id.clone(),
                    scope_id: pending.scope_id,
                    tier: pending.tier,
                    epoch: pending.epoch,
                    version: next_version,
                    wrapped_dek: Some(body.wrapped_dek),
                    r2_key: pending.r2_key,
                    size_bytes: pending.size_bytes,
                    content_hmac: body.content_hmac,
                    ttl_expires_at,
                    created_at,
                    updated_at: now_iso(),
                    deleted_at: None,
                };
                st.objects.insert(object_id, meta.clone());
                Ok(meta)
            })
        }

        fn list_objects(
            &self,
            scope_id: &str,
            tier: Option<CloudStateTier>,
        ) -> BoxFuture<'_, CoreResult<CloudStateObjectList>> {
            let user_id = self.user_id.clone();
            let scope_id = scope_id.to_owned();
            Box::pin(async move {
                let st = self.server.state.locked();
                check_acl(&st, &scope_id, &user_id)?;
                let objects = st
                    .objects
                    .values()
                    .filter(|obj| {
                        obj.scope_id == scope_id
                            && obj.deleted_at.is_none()
                            && tier.is_none_or(|t| obj.tier == t)
                    })
                    .cloned()
                    .collect();
                Ok(CloudStateObjectList { scope_id, objects })
            })
        }

        fn get_object(
            &self,
            object_id: &str,
        ) -> BoxFuture<'_, CoreResult<Option<CloudStateObjectGet>>> {
            let user_id = self.user_id.clone();
            let object_id = object_id.to_owned();
            Box::pin(async move {
                let st = self.server.state.locked();
                let Some(obj) = st.objects.get(&object_id) else {
                    return Ok(None);
                };
                check_acl(&st, &obj.scope_id, &user_id)?;
                if obj.deleted_at.is_some() || obj.wrapped_dek.is_none() {
                    return Ok(None);
                }
                let uncompacted_delta_count = st
                    .deltas
                    .get(&object_id)
                    .map(|list| list.len() as u32)
                    .unwrap_or(0);
                Ok(Some(CloudStateObjectGet {
                    download_url: format!("mock-r2://{}", obj.r2_key),
                    object: obj.clone(),
                    download_expires_at: now_iso(),
                    uncompacted_delta_count,
                }))
            })
        }

        fn download_blob(&self, download_url: &str) -> BoxFuture<'_, CoreResult<Vec<u8>>> {
            let key = download_url
                .strip_prefix("mock-r2://")
                .unwrap_or(download_url)
                .to_owned();
            Box::pin(async move {
                self.server
                    .state
                    .locked()
                    .blobs
                    .get(&key)
                    .cloned()
                    .ok_or_else(|| CoreError::from("mock R2 blob not found"))
            })
        }

        fn download_blob_range(
            &self,
            download_url: &str,
            start: u64,
            end_inclusive: u64,
        ) -> BoxFuture<'_, CoreResult<Vec<u8>>> {
            let key = download_url
                .strip_prefix("mock-r2://")
                .unwrap_or(download_url)
                .to_owned();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                let blob = st
                    .blobs
                    .get(&key)
                    .ok_or_else(|| CoreError::from("mock R2 blob not found"))?;
                let s = start as usize;
                let out = if s >= blob.len() || start > end_inclusive {
                    Vec::new()
                } else {
                    let e = (end_inclusive as usize).min(blob.len().saturating_sub(1));
                    blob.get(s..=e).map(<[u8]>::to_vec).unwrap_or_default()
                };
                st.range_download_calls += 1;
                st.range_download_bytes += out.len() as u64;
                Ok(out)
            })
        }

        fn delete_object(
            &self,
            object_id: &str,
        ) -> BoxFuture<'_, CoreResult<CloudStateObjectDeleteResult>> {
            let user_id = self.user_id.clone();
            let object_id = object_id.to_owned();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                if let Some(obj) = st.objects.get(&object_id) {
                    let scope_id = obj.scope_id.clone();
                    check_acl(&st, &scope_id, &user_id)?;
                }
                let deleted_at = now_iso();
                let r2_deleted = if let Some(obj) = st.objects.get_mut(&object_id) {
                    obj.wrapped_dek = None;
                    obj.deleted_at = Some(deleted_at.clone());
                    true
                } else {
                    false
                };
                st.deltas.remove(&object_id);
                Ok(CloudStateObjectDeleteResult {
                    object_id,
                    shredded_at: deleted_at,
                    r2_deleted,
                })
            })
        }

        fn append_delta(
            &self,
            object_id: &str,
            body: &CloudStateDeltaAppend,
        ) -> BoxFuture<'_, CoreResult<CloudStateDelta>> {
            let user_id = self.user_id.clone();
            let object_id = object_id.to_owned();
            let body = body.clone();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                let obj = st
                    .objects
                    .get(&object_id)
                    .ok_or_else(|| CoreError::from("cloud state object not found"))?;
                let scope_id = obj.scope_id.clone();
                check_acl(&st, &scope_id, &user_id)?;
                let size_bytes = STANDARD
                    .decode(&body.sealed_delta)
                    .map(|b| b.len() as u64)
                    .unwrap_or(body.sealed_delta.len() as u64);
                let list = st.deltas.entry(object_id).or_default();
                let seq = body
                    .seq
                    .unwrap_or_else(|| list.iter().map(|d| d.seq).max().unwrap_or(0) + 1);
                if list.iter().any(|d| d.seq == seq) {
                    return Err(CoreError::from("duplicate cloud state delta seq"));
                }
                let delta = CloudStateDelta {
                    seq,
                    epoch: body.epoch,
                    sealed_delta: body.sealed_delta,
                    size_bytes,
                    created_at: now_iso(),
                };
                list.push(delta.clone());
                sikemux_base::sort::by_key(list, |d| d.seq);
                Ok(delta)
            })
        }

        fn list_deltas(
            &self,
            object_id: &str,
            after_seq: Option<u64>,
        ) -> BoxFuture<'_, CoreResult<CloudStateDeltaList>> {
            let user_id = self.user_id.clone();
            let object_id = object_id.to_owned();
            Box::pin(async move {
                let st = self.server.state.locked();
                let scope_id = st
                    .objects
                    .get(&object_id)
                    .map(|o| o.scope_id.clone())
                    .unwrap_or_default();
                if !scope_id.is_empty() {
                    check_acl(&st, &scope_id, &user_id)?;
                }
                let deltas = st
                    .deltas
                    .get(&object_id)
                    .map(|list| {
                        list.iter()
                            .filter(|d| after_seq.is_none_or(|after| d.seq > after))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                Ok(CloudStateDeltaList {
                    object_id,
                    scope_id,
                    deltas,
                })
            })
        }

        fn compact_object(
            &self,
            object_id: &str,
            body: &CloudStateCompactRequest,
        ) -> BoxFuture<'_, CoreResult<CloudStateCompactResult>> {
            let user_id = self.user_id.clone();
            let object_id = object_id.to_owned();
            let body = body.clone();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                let pending = st
                    .pending_uploads
                    .remove(&body.upload_id)
                    .ok_or_else(|| CoreError::from("compaction upload ticket not found"))?;
                if pending.object_id != object_id {
                    return Err(CoreError::from(
                        "compaction upload ticket objectId mismatch",
                    ));
                }
                check_acl(&st, &pending.scope_id, &user_id)?;
                if !st.blobs.contains_key(&pending.r2_key) {
                    return Err(CoreError::from("compacted blob missing from mock R2"));
                }
                let effective_expected = body.expected_version.or(pending.expected_version);
                st.commit_expected_versions
                    .push((object_id.clone(), effective_expected));
                let existing = st.objects.get(&object_id).cloned();
                if existing
                    .as_ref()
                    .is_some_and(|obj| obj.deleted_at.is_some())
                {
                    return Err(CoreError::from(
                        "cloud state 409 Conflict: object has been crypto-shredded",
                    )
                    .with_detail(serde_json::json!({ "httpStatus": 409 })));
                }
                let current_version = existing.as_ref().map(|obj| obj.version).unwrap_or(0);
                if let Some(expected) = effective_expected {
                    if expected != current_version {
                        return Err(build_conflict_error(
                            &mut st,
                            &object_id,
                            &pending.scope_id,
                            expected,
                        ));
                    }
                }
                let next_version = if current_version == 0 {
                    1
                } else {
                    current_version.saturating_add(1)
                };
                let created_at = existing
                    .as_ref()
                    .map(|obj| obj.created_at.clone())
                    .unwrap_or_else(now_iso);
                let previous_r2_deleted = existing.is_some();
                let meta = CloudStateObjectMeta {
                    object_id: object_id.clone(),
                    scope_id: pending.scope_id,
                    tier: pending.tier,
                    epoch: body.epoch,
                    version: next_version,
                    wrapped_dek: Some(body.wrapped_dek),
                    r2_key: pending.r2_key,
                    size_bytes: pending.size_bytes,
                    content_hmac: body.content_hmac,
                    ttl_expires_at: None,
                    created_at,
                    updated_at: now_iso(),
                    deleted_at: None,
                };
                st.objects.insert(object_id.clone(), meta.clone());
                let mut pruned = 0u64;
                if let Some(list) = st.deltas.get_mut(&object_id) {
                    let before = list.len();
                    list.retain(|d| d.seq > body.up_to_seq);
                    pruned = (before - list.len()) as u64;
                }
                Ok(CloudStateCompactResult {
                    object: meta,
                    compacted_deltas: pruned,
                    previous_r2_deleted,
                })
            })
        }
    }
}
