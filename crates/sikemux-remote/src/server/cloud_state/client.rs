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

    async fn send_json<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Req>,
    ) -> CoreResult<Resp> {
        let upload = body
            .map(|payload| {
                serde_json::to_vec(payload).map(|bytes| Upload {
                    bytes,
                    content_type: "application/json".into(),
                    headers: Vec::new(),
                })
            })
            .transpose()?;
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
        serde_json::from_slice(&bytes).map_err(|error| {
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
        let parsed = serde_json::from_slice(&bytes).map_err(|error| {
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
        let upload = body
            .map(|payload| {
                serde_json::to_vec(payload).map(|bytes| Upload {
                    bytes,
                    content_type: "application/json".into(),
                    headers: Vec::new(),
                })
            })
            .transpose()?;
        let response = host_send_any_on(&self.server, method, path, upload).await?;
        let status = response.status();
        if !status.is_success() {
            let bytes = response.bytes().await.unwrap_or_default();
            return Err(http_error(status, &bytes));
        }
        Ok(())
    }
}

fn encode_segment(raw: &str) -> String {
    url::form_urlencoded::byte_serialize(raw.as_bytes()).collect()
}

fn http_error(status: StatusCode, body: &[u8]) -> CoreError {
    let text = String::from_utf8_lossy(body);
    if let Ok(parsed) = serde_json::from_str::<crate::accounts::protocol::ApiError>(&text) {
        let msg = parsed.error.message.trim();
        if !msg.is_empty() {
            return CoreError::from(format!("cloud state {status}: {msg}"));
        }
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        CoreError::from(format!("cloud state server answered {status}"))
    } else {
        CoreError::from(format!("cloud state server answered {status}: {trimmed}"))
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
            #[derive(serde::Deserialize)]
            struct Resp {
                epochs: Vec<ScopeEpoch>,
            }
            let resp: Resp = self.send_json::<(), _>(Method::GET, &path, None).await?;
            Ok(resp.epochs)
        })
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
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use sikemux_process::sync::Locked;

    use super::*;
    use crate::server::cloud_state::kt::{compute_kt_entry_hash, GENESIS_HASH};

    #[derive(Clone, Default)]
    pub struct MockCloudStateServer {
        state: Arc<Mutex<MockState>>,
    }

    #[derive(Default)]
    struct MockState {
        keybags: BTreeMap<String, AccountKeybag>,
        identities: BTreeMap<String, UserIdentityKey>,
        epochs: BTreeMap<(String, u32), StoredEpoch>,
        kt_entries: Vec<KeyTransparencyEntry>,
        next_kt_id: i64,
        objects: BTreeMap<String, CloudStateObjectMeta>,
        object_no_expiry: BTreeMap<String, bool>,
        blobs: BTreeMap<String, Vec<u8>>,
        deltas: BTreeMap<String, Vec<CloudStateDelta>>,
        revoked_members: std::collections::BTreeSet<(String, String)>,
        next_upload_seq: u64,
        range_download_calls: usize,
        range_download_bytes: u64,
    }

    #[derive(Clone)]
    struct StoredEpoch {
        scope_id: String,
        epoch: u32,
        created_by: String,
        created_at: String,
        rotate_required: bool,
        org_recovery_slot: Option<String>,
        epoch_history_blob: Option<String>,
        wraps: BTreeMap<String, ScopeEpochWrap>,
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

        /// Returns whether `noExpiry` was explicitly requested on commit for `object_id`.
        pub fn object_no_expiry(&self, object_id: &str) -> Option<bool> {
            self.state.locked().object_no_expiry.get(object_id).copied()
        }

        /// Returns `(range_download_calls, range_download_bytes)` recorded by the mock server.
        pub fn range_download_stats(&self) -> (usize, u64) {
            let st = self.state.locked();
            (st.range_download_calls, st.range_download_bytes)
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
                        kdf_params: s.kdf_params.unwrap_or_default(),
                        aad_context: s.aad_context,
                        created_at: now_iso(),
                        revoked_at: None,
                    })
                    .collect();
                let bag = AccountKeybag {
                    user_id: user_id.clone(),
                    version: next_version,
                    ark_fingerprint: body.ark_fingerprint,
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
                    kdf_params: body.kdf_params.unwrap_or_default(),
                    aad_context: body.aad_context,
                    created_at: now_iso(),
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
                let key = (scope_id.clone(), body.epoch);
                if st.epochs.contains_key(&key) {
                    return Err(CoreError::from("scope epoch already exists"));
                }
                let mut wraps = BTreeMap::new();
                for w in body.wraps {
                    wraps.insert(
                        w.member_user_id.clone(),
                        ScopeEpochWrap {
                            member_user_id: w.member_user_id,
                            wrapped_epoch_key: w.wrapped_epoch_key,
                            wrapped_by_user_id: user_id.clone(),
                            created_at: now_iso(),
                        },
                    );
                }
                // Clear rotate_required on earlier epochs once a new epoch lands.
                for ((sid, _), ep) in &mut st.epochs {
                    if sid == &scope_id {
                        ep.rotate_required = false;
                    }
                }
                let stored = StoredEpoch {
                    scope_id: scope_id.clone(),
                    epoch: body.epoch,
                    created_by: user_id.clone(),
                    created_at: now_iso(),
                    rotate_required: false,
                    org_recovery_slot: body.org_recovery_slot,
                    epoch_history_blob: body.epoch_history_blob,
                    wraps,
                };
                let view = ScopeEpoch {
                    scope_id: stored.scope_id.clone(),
                    epoch: stored.epoch,
                    created_by: stored.created_by.clone(),
                    created_at: stored.created_at.clone(),
                    rotate_required: stored.rotate_required,
                    org_recovery_slot: stored.org_recovery_slot.clone(),
                    epoch_history_blob: stored.epoch_history_blob.clone(),
                    my_wrap: stored.wraps.get(&user_id).cloned(),
                };
                st.epochs.insert(key, stored);
                Ok(view)
            })
        }

        fn list_scope_epochs(&self, scope_id: &str) -> BoxFuture<'_, CoreResult<Vec<ScopeEpoch>>> {
            let user_id = self.user_id.clone();
            let scope_id = scope_id.to_owned();
            Box::pin(async move {
                let st = self.server.state.locked();
                if st
                    .revoked_members
                    .contains(&(scope_id.clone(), user_id.clone()))
                {
                    return Err(CoreError::from(format!(
                        "cloud state error (403 Forbidden): member {user_id} revoked from {scope_id}"
                    )));
                }
                let epochs = st
                    .epochs
                    .iter()
                    .filter(|((sid, _), _)| sid == &scope_id)
                    .map(|(_, stored)| ScopeEpoch {
                        scope_id: stored.scope_id.clone(),
                        epoch: stored.epoch,
                        created_by: stored.created_by.clone(),
                        created_at: stored.created_at.clone(),
                        rotate_required: stored.rotate_required,
                        org_recovery_slot: stored.org_recovery_slot.clone(),
                        epoch_history_blob: stored.epoch_history_blob.clone(),
                        my_wrap: stored.wraps.get(&user_id).cloned(),
                    })
                    .collect();
                Ok(epochs)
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
                if st
                    .revoked_members
                    .contains(&(scope_id.clone(), user_id.clone()))
                {
                    return Err(CoreError::from(format!(
                        "cloud state error (403 Forbidden): member {user_id} revoked from {scope_id}"
                    )));
                }
                Ok(st.epochs.get(&(scope_id, epoch)).map(|stored| ScopeEpoch {
                    scope_id: stored.scope_id.clone(),
                    epoch: stored.epoch,
                    created_by: stored.created_by.clone(),
                    created_at: stored.created_at.clone(),
                    rotate_required: stored.rotate_required,
                    org_recovery_slot: stored.org_recovery_slot.clone(),
                    epoch_history_blob: stored.epoch_history_blob.clone(),
                    my_wrap: stored.wraps.get(&user_id).cloned(),
                }))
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
                let stored = st
                    .epochs
                    .get_mut(&(scope_id, epoch))
                    .ok_or_else(|| CoreError::from("scope epoch not found"))?;
                for w in body.wraps {
                    stored.wraps.insert(
                        w.member_user_id.clone(),
                        ScopeEpochWrap {
                            member_user_id: w.member_user_id,
                            wrapped_epoch_key: w.wrapped_epoch_key,
                            wrapped_by_user_id: user_id.clone(),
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
                st.revoked_members
                    .insert((scope_id.clone(), member.clone()));
                let mut wraps_deleted = 0u32;
                let mut latest_epoch = 0u32;
                for ((sid, ep_num), ep) in &mut st.epochs {
                    if sid == &scope_id {
                        latest_epoch = latest_epoch.max(*ep_num);
                        if ep.wraps.remove(&member).is_some() {
                            wraps_deleted += 1;
                        }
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
                    revoked_user_id: member,
                    wraps_deleted,
                    rotate_required: latest_epoch > 0,
                    latest_epoch,
                })
            })
        }

        fn get_transparency_log(
            &self,
            scope_id: &str,
            after_id: Option<i64>,
        ) -> BoxFuture<'_, CoreResult<KeyTransparencyLog>> {
            let scope_id = scope_id.to_owned();
            Box::pin(async move {
                let st = self.server.state.locked();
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
            let user_id = self.user_id.clone();
            Box::pin(async move {
                let st = self.server.state.locked();
                let mut used = 0u64;
                let mut count = 0u64;
                for obj in st.objects.values() {
                    if obj.deleted_at.is_none() {
                        used += obj.size_bytes;
                        count += 1;
                    }
                }
                Ok(CloudStateQuota {
                    owner_type: "user".into(),
                    owner_id: user_id,
                    used_bytes: used,
                    limit_bytes: 5 * 1024 * 1024 * 1024,
                    object_count: count,
                })
            })
        }

        fn upload_start(
            &self,
            body: &CloudStateObjectUploadStart,
        ) -> BoxFuture<'_, CoreResult<CloudStateObjectUploadTicket>> {
            let body = body.clone();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                st.next_upload_seq += 1;
                let r2_key = format!(
                    "cloud-state/{}/{}/{}/{}.bin",
                    body.scope_id,
                    body.tier.as_str(),
                    body.object_id,
                    st.next_upload_seq
                );
                Ok(CloudStateObjectUploadTicket {
                    object_id: body.object_id,
                    upload_url: format!("mock-r2://{r2_key}"),
                    r2_key,
                    expires_in_seconds: 900,
                    max_bytes: body.size_bytes.max(1024),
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
            let object_id = object_id.to_owned();
            let body = body.clone();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                if !st.blobs.contains_key(&body.r2_key) {
                    return Err(CoreError::from("uploaded blob missing from mock R2"));
                }
                let expires_at =
                    if body.tier == CloudStateTier::Brain || body.no_expiry == Some(true) {
                        None
                    } else {
                        body.expires_at
                    };
                if let Some(flag) = body.no_expiry {
                    st.object_no_expiry.insert(object_id.clone(), flag);
                }
                let meta = CloudStateObjectMeta {
                    object_id: object_id.clone(),
                    scope_id: body.scope_id,
                    tier: body.tier,
                    epoch: body.epoch,
                    wrapped_dek: Some(body.wrapped_dek),
                    r2_key: body.r2_key,
                    size_bytes: body.size_bytes,
                    content_hmac: body.content_hmac,
                    created_at: now_iso(),
                    updated_at: now_iso(),
                    expires_at,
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
                if st
                    .revoked_members
                    .contains(&(scope_id.clone(), user_id.clone()))
                {
                    return Err(CoreError::from(format!(
                        "cloud state error (403 Forbidden): member {user_id} revoked from {scope_id}"
                    )));
                }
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
                if st
                    .revoked_members
                    .contains(&(obj.scope_id.clone(), user_id.clone()))
                {
                    return Err(CoreError::from(format!(
                        "cloud state error (403 Forbidden): member {user_id} revoked from {}",
                        obj.scope_id
                    )));
                }
                if obj.deleted_at.is_some() || obj.wrapped_dek.is_none() {
                    return Ok(None);
                }
                Ok(Some(CloudStateObjectGet {
                    download_url: format!("mock-r2://{}", obj.r2_key),
                    object: obj.clone(),
                    expires_in_seconds: 900,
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
            let object_id = object_id.to_owned();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                let deleted_at = now_iso();
                let shredded = if let Some(obj) = st.objects.get_mut(&object_id) {
                    // Instant crypto-shredding: null out wrapped_dek + prune deltas.
                    obj.wrapped_dek = None;
                    obj.deleted_at = Some(deleted_at.clone());
                    true
                } else {
                    false
                };
                st.deltas.remove(&object_id);
                Ok(CloudStateObjectDeleteResult {
                    object_id,
                    shredded,
                    deleted_at,
                })
            })
        }

        fn append_delta(
            &self,
            object_id: &str,
            body: &CloudStateDeltaAppend,
        ) -> BoxFuture<'_, CoreResult<CloudStateDelta>> {
            let object_id = object_id.to_owned();
            let body = body.clone();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                let size_bytes = STANDARD
                    .decode(&body.ciphertext_b64)
                    .map(|b| b.len() as u64)
                    .unwrap_or(body.ciphertext_b64.len() as u64);
                let delta = CloudStateDelta {
                    object_id: object_id.clone(),
                    scope_id: body.scope_id,
                    seq: body.seq,
                    ciphertext_b64: body.ciphertext_b64,
                    size_bytes,
                    created_at: now_iso(),
                };
                let list = st.deltas.entry(object_id).or_default();
                if list.iter().any(|d| d.seq == delta.seq) {
                    return Err(CoreError::from("duplicate cloud state delta seq"));
                }
                list.push(delta.clone());
                list.sort_by_key(|d| d.seq);
                Ok(delta)
            })
        }

        fn list_deltas(
            &self,
            object_id: &str,
            after_seq: Option<u64>,
        ) -> BoxFuture<'_, CoreResult<CloudStateDeltaList>> {
            let object_id = object_id.to_owned();
            Box::pin(async move {
                let st = self.server.state.locked();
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
                Ok(CloudStateDeltaList { object_id, deltas })
            })
        }

        fn compact_object(
            &self,
            object_id: &str,
            body: &CloudStateCompactRequest,
        ) -> BoxFuture<'_, CoreResult<CloudStateCompactResult>> {
            let object_id = object_id.to_owned();
            let body = body.clone();
            Box::pin(async move {
                let mut st = self.server.state.locked();
                if !st.blobs.contains_key(&body.r2_key) {
                    return Err(CoreError::from("compacted blob missing from mock R2"));
                }
                let meta = CloudStateObjectMeta {
                    object_id: object_id.clone(),
                    scope_id: body.scope_id,
                    tier: CloudStateTier::Archive,
                    epoch: body.epoch,
                    wrapped_dek: Some(body.wrapped_dek),
                    r2_key: body.r2_key,
                    size_bytes: body.size_bytes,
                    content_hmac: body.content_hmac,
                    created_at: now_iso(),
                    updated_at: now_iso(),
                    expires_at: None,
                    deleted_at: None,
                };
                st.objects.insert(object_id.clone(), meta.clone());
                let mut pruned = 0u64;
                if let Some(list) = st.deltas.get_mut(&object_id) {
                    let before = list.len();
                    list.retain(|d| d.seq > body.compacted_up_to_seq);
                    pruned = (before - list.len()) as u64;
                }
                Ok(CloudStateCompactResult {
                    object: meta,
                    deltas_pruned: pruned,
                })
            })
        }
    }
}
