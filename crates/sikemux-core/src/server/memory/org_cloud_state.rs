//! Project-scoped organization E2EE memory synchronization over MIT `cloud_state`
//! `scope_epochs` (`project:<org_id>:<org_project_id>`).
//!
//! Replaces per-project `org_vault_entries` reads/writes once Cloud State is unlocked,
//! sharing ONE E2EE epoch-wrapping, Key Transparency, and key-rotation engine across
//! Personal, Space, and Org Projects — including cryptographic `assigned_only` isolation,
//! explicit guest access without holding the org-wide vault key, and automatic epoch
//! rotation on member/grant revocation.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sikemux_crypto::object::{ObjectDek, ObjectPlace};
use sikemux_remote::server::cloud_state::{
    cloud_state_conflict, open_chunked_envelope, org_project_scope_id, org_scope_id,
    project_memory_object_id, seal_chunked_envelope, unlock_from_local_keychain, CloudStateApi,
    CloudStateObjectConflictDetail, CloudStateObjectUploadCommit, CloudStateObjectUploadStart,
    CloudStateTier, HttpCloudStateClient, ScopeKeyManager, ScopeSealKey, SystemKeychainStore,
};
use sikemux_remote::server::remote_state::RemoteParts;
use tokio::sync::Mutex;

use super::org::Body;
use crate::server::parts::Parts;
use crate::server::Core;

const DOC_VERSION: u32 = 1;
const CLOUD_MADE_PREFIX: &str = "cloud-state:";
const MAX_CAS_ATTEMPTS: usize = 4;

/// Sealed payload stored at `project_memory_object_id(scope_id)` in `CloudStateTier::Brain`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CloudProjectMemoryDoc {
    pub version: u32,
    pub revision: i64,
    pub body: Body,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct PulledCloudProjectMemory {
    pub doc: CloudProjectMemoryDoc,
    pub epoch: u32,
    pub object_version: u32,
    pub content_hmac: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct PushedCloudProjectMemory {
    pub revision: i64,
    pub epoch: u32,
    pub object_version: u32,
    pub object_id: String,
    pub content_hmac: String,
    pub body: Body,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CloudOrgMemoryError {
    /// Caller was revoked or has no grant for this org project (`403` / missing wrap).
    Revoked(String),
    /// Caller has read-only access (e.g. `viewer` or archived project) and cannot write.
    ReadOnly(String),
    /// Transient transport, server, or decoding error.
    Transport(String),
}

impl std::fmt::Display for CloudOrgMemoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Revoked(msg) | Self::ReadOnly(msg) | Self::Transport(msg) => f.write_str(msg),
        }
    }
}

pub(super) type OrgScopeManagerMap = HashMap<(String, String), Arc<Mutex<ScopeKeyManager>>>;

pub(super) fn cloud_state_made(scope_id: &str) -> String {
    format!("{CLOUD_MADE_PREFIX}{scope_id}")
}

pub(super) fn is_cloud_state_made(made: Option<&str>) -> bool {
    made.is_some_and(|m| m.starts_with(CLOUD_MADE_PREFIX))
}

fn classify_scope_error(err: String) -> CloudOrgMemoryError {
    let lower = err.to_ascii_lowercase();
    if lower.contains("read-only") || lower.contains("read only") {
        return CloudOrgMemoryError::ReadOnly(err);
    }
    if lower.contains("403")
        || lower.contains("forbidden")
        || lower.contains("revoked")
        || lower.contains("not a member")
        || lower.contains("do not have access")
        || lower.contains("no epoch")
        || lower.contains("no wrap")
    {
        return CloudOrgMemoryError::Revoked(err);
    }
    CloudOrgMemoryError::Transport(err)
}

fn encode_doc_zstd(doc: &CloudProjectMemoryDoc) -> Result<Vec<u8>, CloudOrgMemoryError> {
    let json = serde_json::to_vec(doc)
        .map_err(|e| CloudOrgMemoryError::Transport(format!("serialize project memory: {e}")))?;
    let mut enc = zstd::stream::write::Encoder::new(Vec::new(), 6)
        .map_err(|e| CloudOrgMemoryError::Transport(format!("zstd encoder init: {e}")))?;
    enc.write_all(&json)
        .map_err(|e| CloudOrgMemoryError::Transport(format!("zstd encode: {e}")))?;
    enc.finish()
        .map_err(|e| CloudOrgMemoryError::Transport(format!("zstd finish: {e}")))
}

fn decode_doc_zstd(bytes: &[u8]) -> Result<CloudProjectMemoryDoc, CloudOrgMemoryError> {
    let mut dec = zstd::stream::read::Decoder::new(bytes)
        .map_err(|e| CloudOrgMemoryError::Transport(format!("zstd decoder init: {e}")))?;
    let mut json = Vec::new();
    dec.read_to_end(&mut json)
        .map_err(|e| CloudOrgMemoryError::Transport(format!("zstd decode: {e}")))?;
    sikemux_base::json::from_slice(&json)
        .map_err(|e| CloudOrgMemoryError::Transport(format!("parse project memory: {e}")))
}

/// Resolves the HTTP `CloudStateApi` client, `ServerContext`, and cached `ScopeKeyManager`
/// for `server_id` if the server is signed in and has an unlocked Cloud State keychain.
pub(crate) async fn session_for_server(
    core: &Arc<Core>,
    server_id: &sikemux_accounts::ServerId,
) -> Option<(
    Arc<dyn CloudStateApi>,
    Arc<crate::server::registry::ServerContext>,
    Arc<Mutex<ScopeKeyManager>>,
)> {
    let server = core.servers().get(server_id)?;
    server.remote.signed_in_api()?;
    let user_id = server.remote.owner()?;
    let cache_key = (server.server_id.as_str().to_owned(), user_id.clone());
    let api: Arc<dyn CloudStateApi> = Arc::new(HttpCloudStateClient::new(server.clone()));

    {
        let cache = core.memory().org_scopes.lock().await;
        if let Some(existing) = cache.get(&cache_key) {
            return Some((api, server, existing.clone()));
        }
    }

    let session = match unlock_from_local_keychain(
        api.as_ref(),
        &SystemKeychainStore,
        server.server_id.as_str(),
        &user_id,
    )
    .await
    {
        Ok(Some(session)) => session,
        Ok(None) | Err(_) => return None,
    };

    let mut cache = core.memory().org_scopes.lock().await;
    let mgr = cache
        .entry(cache_key)
        .or_insert_with(|| Arc::new(Mutex::new(ScopeKeyManager::new(session))))
        .clone();
    Some((api, server, mgr))
}

/// Resolves the HTTP `CloudStateApi` client, raw server org ID, and cached `ScopeKeyManager`
/// for `org_id` if the owning server is signed in and has an unlocked Cloud State keychain.
pub(crate) async fn session_for_org(
    core: &Arc<Core>,
    org_id: &sikemux_accounts::CanonicalOrgId,
) -> Option<(
    Arc<dyn CloudStateApi>,
    sikemux_accounts::RawOrgId,
    Arc<Mutex<ScopeKeyManager>>,
)> {
    let (server, raw_org) = core.servers().for_org(org_id)?;
    let (api, _, mgr) = session_for_server(core, &server.server_id).await?;
    Some((api, raw_org, mgr))
}

/// Evicts cached `ScopeKeyManager` epoch keys & Key Transparency state for a revoked
/// org project (or the entire org when `whole_org_revoked` is true).
pub(crate) async fn evict_org_project_scope_keys(
    core: &Core,
    org_id: &str,
    org_project_id: &str,
    whole_org_revoked: bool,
) {
    let canonical = crate::server::shares::canonical_org_id(core, org_id);
    let raw_org = core
        .servers()
        .for_org_str(org_id)
        .map(|(_, raw)| raw.into_inner())
        .unwrap_or_else(|| org_id.to_owned());

    let mut scope_ids = vec![org_project_scope_id(&raw_org, org_project_id)];
    if canonical != raw_org {
        scope_ids.push(org_project_scope_id(&canonical, org_project_id));
    }
    if org_id != raw_org && org_id != canonical {
        scope_ids.push(org_project_scope_id(org_id, org_project_id));
    }
    if whole_org_revoked {
        scope_ids.push(org_scope_id(&raw_org));
        if canonical != raw_org {
            scope_ids.push(org_scope_id(&canonical));
        }
    }

    let managers: Vec<Arc<Mutex<ScopeKeyManager>>> = {
        let cache = core.memory().org_scopes.lock().await;
        cache.values().cloned().collect()
    };
    for mgr in managers {
        let mut guard = mgr.lock().await;
        for scope_id in &scope_ids {
            guard.evict_scope(scope_id);
        }
    }
}

/// Pulls and decrypts the org project's memory document from `cloud_state`.
/// Returns `Ok(None)` when the scope has not been seeded with a project memory object yet.
pub(super) async fn pull_org_project_memory(
    api: &dyn CloudStateApi,
    scopes: &mut ScopeKeyManager,
    scope_id: &str,
) -> Result<Option<PulledCloudProjectMemory>, CloudOrgMemoryError> {
    let object_id = project_memory_object_id(scope_id);
    let got = match api.get_object(&object_id).await {
        Ok(Some(got)) => got,
        Ok(None) => return Ok(None),
        Err(err) => {
            let classified = classify_scope_error(err.to_string());
            if matches!(classified, CloudOrgMemoryError::Revoked(_)) {
                scopes.evict_scope(scope_id);
            }
            return Err(classified);
        }
    };
    let Some(wrapped_dek) = got.object.wrapped_dek.as_deref() else {
        return Ok(None);
    };

    let seal_key = match scopes
        .read_key_for_epoch(api, scope_id, got.object.epoch)
        .await
    {
        Ok(key) => key,
        Err(err) => {
            let classified = classify_scope_error(err.to_string());
            if matches!(classified, CloudOrgMemoryError::Revoked(_)) {
                scopes.evict_scope(scope_id);
            }
            return Err(classified);
        }
    };

    let place = ObjectPlace {
        scope_id,
        object_id: &object_id,
        epoch: got.object.epoch,
    };
    let dek = seal_key
        .unwrap_dek(place, wrapped_dek)
        .map_err(|e| CloudOrgMemoryError::Transport(format!("unwrap object DEK: {e}")))?;

    let ciphertext = api
        .download_blob(&got.download_url)
        .await
        .map_err(|e| classify_scope_error(e.to_string()))?;
    let plain_zst = open_chunked_envelope(
        &dek,
        scope_id,
        &object_id,
        &ciphertext,
        Some(&got.object.content_hmac),
    )
    .map_err(|e| CloudOrgMemoryError::Transport(format!("open envelope: {e}")))?;
    let doc = decode_doc_zstd(&plain_zst)?;

    Ok(Some(PulledCloudProjectMemory {
        doc,
        epoch: got.object.epoch,
        object_version: got.object.version,
        content_hmac: got.object.content_hmac,
    }))
}

async fn open_conflict_doc(
    api: &dyn CloudStateApi,
    scopes: &mut ScopeKeyManager,
    scope_id: &str,
    object_id: &str,
    conflict: &CloudStateObjectConflictDetail,
) -> Result<Option<(CloudProjectMemoryDoc, u32)>, CloudOrgMemoryError> {
    if conflict.current_version == 0 {
        return Ok(None);
    }
    if let (Some(obj), Some(download_url)) =
        (conflict.object.as_ref(), conflict.download_url.as_deref())
    {
        if let Some(wrapped_dek) = obj.wrapped_dek.as_deref() {
            let seal_key = scopes
                .read_key_for_epoch(api, scope_id, obj.epoch)
                .await
                .map_err(|err| {
                    let classified = classify_scope_error(err.to_string());
                    if matches!(classified, CloudOrgMemoryError::Revoked(_)) {
                        scopes.evict_scope(scope_id);
                    }
                    classified
                })?;
            let place = ObjectPlace {
                scope_id,
                object_id,
                epoch: obj.epoch,
            };
            let dek = seal_key
                .unwrap_dek(place, wrapped_dek)
                .map_err(|e| CloudOrgMemoryError::Transport(format!("unwrap object DEK: {e}")))?;
            let ciphertext = api
                .download_blob(download_url)
                .await
                .map_err(|e| classify_scope_error(e.to_string()))?;
            let plain_zst = open_chunked_envelope(
                &dek,
                scope_id,
                object_id,
                &ciphertext,
                Some(&obj.content_hmac),
            )
            .map_err(|e| CloudOrgMemoryError::Transport(format!("open envelope: {e}")))?;
            let doc = decode_doc_zstd(&plain_zst)?;
            return Ok(Some((doc, conflict.current_version)));
        }
    }
    match pull_org_project_memory(api, scopes, scope_id).await? {
        Some(pulled) => Ok(Some((pulled.doc, pulled.object_version))),
        None => Ok(None),
    }
}

/// Encrypts and uploads the org project's memory document to `cloud_state`, automatically
/// bootstrapping epoch 1, rotating when `rotate_required` is set (e.g. after member/grant
/// revocation), and backfilling epoch wraps for newly authorized teammates and guests.
#[cfg(test)]
pub(super) async fn push_org_project_memory(
    api: &dyn CloudStateApi,
    scopes: &mut ScopeKeyManager,
    scope_id: &str,
    revision: i64,
    body: &Body,
) -> Result<PushedCloudProjectMemory, CloudOrgMemoryError> {
    push_org_project_memory_cas(api, scopes, scope_id, revision, body, None).await
}

/// Same as `push_org_project_memory`, with explicit optimistic CAS `expected_version` and
/// bounded HTTP 409 fetch-merge-retry.
pub(super) async fn push_org_project_memory_cas(
    api: &dyn CloudStateApi,
    scopes: &mut ScopeKeyManager,
    scope_id: &str,
    revision: i64,
    body: &Body,
    expected_version: Option<u32>,
) -> Result<PushedCloudProjectMemory, CloudOrgMemoryError> {
    let object_id = project_memory_object_id(scope_id);
    let mut current_expected = expected_version.unwrap_or(0);
    let mut current_revision = revision;
    let mut working_body = body.clone();

    for attempt in 0..MAX_CAS_ATTEMPTS {
        let (epoch, epoch_key) = match scopes.ensure_org_project_epoch(api, scope_id).await {
            Ok(pair) => pair,
            Err(err) => {
                let classified = classify_scope_error(err.to_string());
                if matches!(classified, CloudOrgMemoryError::Revoked(_)) {
                    scopes.evict_scope(scope_id);
                }
                return Err(classified);
            }
        };

        let doc = CloudProjectMemoryDoc {
            version: DOC_VERSION,
            revision: current_revision,
            body: working_body.clone(),
        };
        let plain_zst = encode_doc_zstd(&doc)?;
        let dek = ObjectDek::generate()
            .ok_or_else(|| CloudOrgMemoryError::Transport("could not generate ObjectDek".into()))?;
        let place = ObjectPlace {
            scope_id,
            object_id: &object_id,
            epoch,
        };
        let wrapped_dek = ScopeSealKey::Shared(epoch_key)
            .wrap_dek(&dek, place)
            .map_err(|e| CloudOrgMemoryError::Transport(format!("wrap object DEK: {e}")))?;
        let (envelope, content_hmac) =
            seal_chunked_envelope(&dek, scope_id, &object_id, &plain_zst)
                .map_err(|e| CloudOrgMemoryError::Transport(format!("seal envelope: {e}")))?;
        let size_bytes = envelope.len() as u64;

        let ticket = match api
            .upload_start(&CloudStateObjectUploadStart {
                object_id: Some(object_id.clone()),
                scope_id: scope_id.to_owned(),
                tier: CloudStateTier::Brain,
                epoch,
                size_bytes,
                ttl_seconds: None,
                expected_version: Some(current_expected),
            })
            .await
        {
            Ok(ticket) => ticket,
            Err(err) => {
                if let Some(conflict) = cloud_state_conflict(&err) {
                    if attempt + 1 < MAX_CAS_ATTEMPTS {
                        if let Some((remote_doc, remote_ver)) =
                            open_conflict_doc(api, scopes, scope_id, &object_id, &conflict).await?
                        {
                            let mut merged = remote_doc.body;
                            merged.merge_from(working_body);
                            working_body = merged;
                            current_revision = remote_doc.revision.max(current_revision) + 1;
                            current_expected = remote_ver;
                        } else {
                            current_expected = conflict.current_version;
                        }
                        tokio::time::sleep(Duration::from_millis(25 * (1u64 << attempt))).await;
                        continue;
                    }
                }
                let classified = classify_scope_error(err.to_string());
                if matches!(classified, CloudOrgMemoryError::Revoked(_)) {
                    scopes.evict_scope(scope_id);
                }
                return Err(classified);
            }
        };

        api.upload_blob(&ticket.upload_url, envelope)
            .await
            .map_err(|e| classify_scope_error(e.to_string()))?;

        match api
            .upload_commit(
                &object_id,
                &CloudStateObjectUploadCommit {
                    upload_id: ticket.upload_id,
                    wrapped_dek,
                    content_hmac: content_hmac.clone(),
                    ttl_seconds: None,
                    no_expiry: None,
                    expected_version: Some(current_expected),
                },
            )
            .await
        {
            Ok(meta) => {
                return Ok(PushedCloudProjectMemory {
                    revision: current_revision,
                    epoch,
                    object_version: meta.version,
                    object_id,
                    content_hmac,
                    body: working_body,
                });
            }
            Err(err) => {
                if let Some(conflict) = cloud_state_conflict(&err) {
                    if attempt + 1 < MAX_CAS_ATTEMPTS {
                        if let Some((remote_doc, remote_ver)) =
                            open_conflict_doc(api, scopes, scope_id, &object_id, &conflict).await?
                        {
                            let mut merged = remote_doc.body;
                            merged.merge_from(working_body);
                            working_body = merged;
                            current_revision = remote_doc.revision.max(current_revision) + 1;
                            current_expected = remote_ver;
                        } else {
                            current_expected = conflict.current_version;
                        }
                        tokio::time::sleep(Duration::from_millis(25 * (1u64 << attempt))).await;
                        continue;
                    }
                }
                let classified = classify_scope_error(err.to_string());
                if matches!(classified, CloudOrgMemoryError::Revoked(_)) {
                    scopes.evict_scope(scope_id);
                }
                return Err(classified);
            }
        }
    }

    Err(CloudOrgMemoryError::Transport(format!(
        "cloud_state CAS conflict persisted after {MAX_CAS_ATTEMPTS} attempts for {scope_id}"
    )))
}

/// Zero-loss upgrade seed helper: merges legacy `org_vault_entries` `Body` (if any) with
/// local `Held` state and pushes epoch 1 into `cloud_state` when the cloud scope has no
/// project memory object yet.
pub(super) async fn migrate_legacy_body_if_missing(
    api: &dyn CloudStateApi,
    scopes: &mut ScopeKeyManager,
    scope_id: &str,
    legacy_vault_body: Option<Body>,
    local_body: Option<Body>,
) -> Result<Option<PulledCloudProjectMemory>, CloudOrgMemoryError> {
    if let Some(existing) = pull_org_project_memory(api, scopes, scope_id).await? {
        return Ok(Some(existing));
    }

    let mut merged = Body::default();
    if let Some(vault_body) = legacy_vault_body {
        merged.merge_from(vault_body);
    }
    if let Some(local) = local_body {
        merged.merge_from(local);
    }
    if merged.is_empty() {
        return Ok(None);
    }

    let pushed = push_org_project_memory_cas(api, scopes, scope_id, 1, &merged, Some(0)).await?;
    Ok(Some(PulledCloudProjectMemory {
        doc: CloudProjectMemoryDoc {
            version: DOC_VERSION,
            revision: pushed.revision,
            body: pushed.body,
        },
        epoch: pushed.epoch,
        object_version: pushed.object_version,
        content_hmac: pushed.content_hmac,
    }))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use sikemux_remote::server::cloud_state::client::mock::{
        MockCloudStateClient, MockCloudStateServer,
    };
    use sikemux_remote::server::cloud_state::{
        enroll_first_host, org_project_scope_id, org_scope_id, HostDeviceKey, MemorySecretStore,
        ScopeKeyManager, ScopeMemberRole,
    };
    use sikemux_view::memory::{Knowledge, Learned, MemoryRule};

    use super::*;

    fn learned() -> Learned {
        Learned {
            agent: None,
            name: None,
            feed: None,
            turn: None,
            at: 1_000,
            with: None,
            person: None,
        }
    }

    fn rule(id: u64, text: &str) -> MemoryRule {
        MemoryRule {
            id,
            text: text.into(),
            sensitive: false,
            learned: learned(),
            was: None,
            moved: None,
            pinned: false,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
            stale: None,
        }
    }

    fn knowledge(id: u64, text: &str) -> Knowledge {
        Knowledge {
            id,
            text: text.into(),
            about: Vec::new(),
            sensitive: false,
            check: None,
            learned: learned(),
            was: None,
            checked: None,
            stale: None,
            moved: None,
            pinned: false,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
        }
    }

    async fn setup_user(
        server: &Arc<MockCloudStateServer>,
        user_id: &str,
        seed: u8,
    ) -> (MockCloudStateClient, ScopeKeyManager) {
        let client = server.client_for(user_id);
        let store = MemorySecretStore::new();
        let host = HostDeviceKey::from_iroh(&iroh::SecretKey::from_bytes(&[seed; 32]));
        let enrolled = enroll_first_host(&client, &store, "primary", user_id, &host, None)
            .await
            .expect("bootstrap user keybag");
        (client, ScopeKeyManager::new(enrolled.session))
    }

    #[tokio::test]
    async fn assigned_only_cryptographic_isolation_and_guest_access() {
        let server = Arc::new(MockCloudStateServer::new());
        let (alice_api, mut alice_scopes) = setup_user(&server, "user_alice", 0x11).await;
        let (bob_api, mut bob_scopes) = setup_user(&server, "user_bob", 0x22).await;
        let (guest_api, mut guest_scopes) = setup_user(&server, "user_guest", 0x33).await;

        let org_id = "org-acme";
        let secret_scope = org_project_scope_id(org_id, "proj-secret");
        let other_scope = org_project_scope_id(org_id, "proj-other");
        let wide_scope = org_scope_id(org_id);

        // `proj-secret` is `assigned_only`: ONLY Alice (lead) and Guest (contributor). Bob is excluded!
        server.set_scope_members(
            &secret_scope,
            vec![
                ("user_alice".into(), ScopeMemberRole::Owner),
                ("user_guest".into(), ScopeMemberRole::Member),
            ],
            "user_alice",
        );
        // `proj-other` and `org:org-acme`: ONLY Alice & Bob. Guest is strictly excluded!
        server.set_scope_members(
            &other_scope,
            vec![
                ("user_alice".into(), ScopeMemberRole::Owner),
                ("user_bob".into(), ScopeMemberRole::Member),
            ],
            "user_alice",
        );
        server.set_scope_members(
            &wide_scope,
            vec![
                ("user_alice".into(), ScopeMemberRole::Owner),
                ("user_bob".into(), ScopeMemberRole::Member),
            ],
            "user_alice",
        );

        // Alice writes project memory to `proj-secret`.
        let body = Body::from_parts(
            2,
            vec![rule(1, "Assigned-only secret rule for Studio")],
            vec![],
            BTreeMap::from([(1, "member-alice".into())]),
        );
        let pushed =
            push_org_project_memory(&alice_api, &mut alice_scopes, &secret_scope, 1, &body)
                .await
                .expect("alice pushes assigned_only project memory");
        assert_eq!(pushed.epoch, 1);

        // Guest (who has NO org-wide vault key!) reads AND writes `proj-secret` cleanly.
        let guest_pulled = pull_org_project_memory(&guest_api, &mut guest_scopes, &secret_scope)
            .await
            .expect("guest pulls granted project")
            .expect("document exists");
        assert_eq!(guest_pulled.doc.body.rules_slice().len(), 1);
        assert_eq!(
            guest_pulled.doc.body.rules_slice()[0].text,
            "Assigned-only secret rule for Studio"
        );

        let guest_updated = Body::from_parts(
            3,
            vec![
                rule(1, "Assigned-only secret rule for Studio"),
                rule(2, "Guest contributor note"),
            ],
            vec![],
            BTreeMap::from([(1, "member-alice".into()), (2, "member-guest".into())]),
        );
        push_org_project_memory(
            &guest_api,
            &mut guest_scopes,
            &secret_scope,
            2,
            &guest_updated,
        )
        .await
        .expect("guest writes to granted project");

        // Bob (org member without grant on `proj-secret`) is cryptographically blocked (403).
        let bob_err = pull_org_project_memory(&bob_api, &mut bob_scopes, &secret_scope)
            .await
            .expect_err("unassigned org member must be denied");
        assert!(matches!(bob_err, CloudOrgMemoryError::Revoked(_)));

        // Guest is strictly denied on `org:org-acme` and unassigned `proj-other`.
        push_org_project_memory(&alice_api, &mut alice_scopes, &other_scope, 1, &body)
            .await
            .expect("alice pushes other project");
        let guest_other_err = pull_org_project_memory(&guest_api, &mut guest_scopes, &other_scope)
            .await
            .expect_err("guest must be denied on unassigned project");
        assert!(matches!(guest_other_err, CloudOrgMemoryError::Revoked(_)));
        let guest_wide_err = guest_scopes
            .ensure_org_project_epoch(&guest_api, &wide_scope)
            .await
            .err()
            .expect("guest must be denied on org-wide scope");
        assert!(guest_wide_err.to_string().contains("403"));
    }

    #[tokio::test]
    async fn grant_revocation_rotates_epoch_excludes_revoked_user_and_wipes_local_cache() {
        let server = Arc::new(MockCloudStateServer::new());
        let (alice_api, mut alice_scopes) = setup_user(&server, "user_alice", 0x11).await;
        let (bob_api, mut bob_scopes) = setup_user(&server, "user_bob", 0x22).await;
        let (carol_api, mut carol_scopes) = setup_user(&server, "user_carol", 0x33).await;

        let org_id = "org-acme";
        let op_id = "proj-core";
        let scope_id = org_project_scope_id(org_id, op_id);

        // Epoch 1: Alice & Bob are authorized.
        server.set_scope_members(
            &scope_id,
            vec![
                ("user_alice".into(), ScopeMemberRole::Owner),
                ("user_bob".into(), ScopeMemberRole::Member),
            ],
            "user_alice",
        );

        let v1 = Body::from_parts(
            2,
            vec![rule(1, "Epoch 1 rule")],
            vec![],
            BTreeMap::from([(1, "member-alice".into())]),
        );
        let p1 = push_org_project_memory(&alice_api, &mut alice_scopes, &scope_id, 1, &v1)
            .await
            .expect("epoch 1 push");
        assert_eq!(p1.epoch, 1);
        assert!(
            pull_org_project_memory(&bob_api, &mut bob_scopes, &scope_id)
                .await
                .unwrap()
                .is_some()
        );

        // Newly grant Carol -> Alice's next ensure backfills Carol's wrap on epoch 1.
        server.set_scope_members(
            &scope_id,
            vec![
                ("user_alice".into(), ScopeMemberRole::Owner),
                ("user_bob".into(), ScopeMemberRole::Member),
                ("user_carol".into(), ScopeMemberRole::Member),
            ],
            "user_alice",
        );
        let (ep_after_add, _) = alice_scopes
            .ensure_org_project_epoch(&alice_api, &scope_id)
            .await
            .expect("backfill carol wrap");
        assert_eq!(ep_after_add, 1);
        assert!(
            pull_org_project_memory(&carol_api, &mut carol_scopes, &scope_id)
                .await
                .unwrap()
                .is_some(),
            "newly granted teammate reads epoch 1 immediately"
        );

        // Revoke Bob -> server sets rotate_required = true and drops Bob's wrap.
        server.set_scope_members(
            &scope_id,
            vec![
                ("user_alice".into(), ScopeMemberRole::Owner),
                ("user_carol".into(), ScopeMemberRole::Member),
            ],
            "user_alice",
        );

        // Alice writes v2 -> automatically rotates to epoch 2 excluding Bob!
        let v2 = Body::from_parts(
            3,
            vec![rule(1, "Epoch 1 rule"), rule(2, "Post-revocation secret")],
            vec![],
            BTreeMap::from([(1, "member-alice".into()), (2, "member-alice".into())]),
        );
        let p2 = push_org_project_memory(&alice_api, &mut alice_scopes, &scope_id, 2, &v2)
            .await
            .expect("epoch 2 auto-rotation push");
        assert_eq!(p2.epoch, 2);

        // Carol decrypts epoch 2 cleanly.
        let carol_v2 = pull_org_project_memory(&carol_api, &mut carol_scopes, &scope_id)
            .await
            .expect("carol pulls v2")
            .expect("v2 exists");
        assert_eq!(carol_v2.epoch, 2);
        assert_eq!(carol_v2.doc.body.rules_slice().len(), 2);

        // Bob is rejected with Revoked AND his cached scope keys are evicted!
        let bob_err = pull_org_project_memory(&bob_api, &mut bob_scopes, &scope_id)
            .await
            .expect_err("revoked member denied on epoch 2");
        assert!(matches!(bob_err, CloudOrgMemoryError::Revoked(_)));
        assert!(
            !bob_scopes.has_cached_scope(&scope_id),
            "revoked member's cached epoch keys must be evicted"
        );
    }

    #[tokio::test]
    async fn zero_loss_upgrade_migration_preserves_legacy_vault_teammate_memory() {
        let server = Arc::new(MockCloudStateServer::new());
        let (alice_api, mut alice_scopes) = setup_user(&server, "user_alice", 0x11).await;
        let (guest_api, mut guest_scopes) = setup_user(&server, "user_guest", 0x33).await;

        let scope_id = org_project_scope_id("org-acme", "proj-legacy");
        server.set_scope_members(
            &scope_id,
            vec![
                ("user_alice".into(), ScopeMemberRole::Owner),
                ("user_guest".into(), ScopeMemberRole::Member),
            ],
            "user_alice",
        );

        // Legacy org_vault_entries had rules & knowledge written by two teammates.
        let legacy_vault_body = Body::from_parts(
            4,
            vec![
                rule(1, "Teammate A rule: always rebase PRs"),
                rule(2, "Teammate B rule: run migrations first"),
            ],
            vec![knowledge(3, "Production DB lives in eu-central-1")],
            BTreeMap::from([
                (1, "member-a".into()),
                (2, "member-b".into()),
                (3, "member-b".into()),
            ]),
        );
        // Local unsynced rule on Alice's machine.
        let local_body = Body::from_parts(
            2,
            vec![rule(1, "Alice local rule: never commit .env")],
            vec![],
            BTreeMap::from([(1, "member-alice".into())]),
        );

        let migrated = migrate_legacy_body_if_missing(
            &alice_api,
            &mut alice_scopes,
            &scope_id,
            Some(legacy_vault_body),
            Some(local_body),
        )
        .await
        .expect("migrate legacy vault to cloud_state")
        .expect("migrated doc returned");

        assert_eq!(migrated.epoch, 1);
        assert_eq!(migrated.doc.body.rules_slice().len(), 3);
        assert_eq!(migrated.doc.body.knowledge_slice().len(), 1);
        // Writer attribution preserved for teammates AND Alice.
        let writers = migrated.doc.body.writers_map();
        assert!(writers.values().any(|w| w == "member-a"));
        assert!(writers.values().any(|w| w == "member-b"));
        assert!(writers.values().any(|w| w == "member-alice"));

        // Guest (who NEVER had access to the legacy org vault) now reads all 3 migrated rules!
        let guest_read = pull_org_project_memory(&guest_api, &mut guest_scopes, &scope_id)
            .await
            .expect("guest reads migrated cloud_state project memory")
            .expect("migrated doc present");
        assert_eq!(guest_read.doc.body.rules_slice().len(), 3);
        assert_eq!(guest_read.doc.body.knowledge_slice().len(), 1);
    }

    #[tokio::test]
    async fn org_project_memory_cas_409_fetches_merges_and_retries() {
        let server = Arc::new(MockCloudStateServer::new());
        let (alice_api, mut alice_scopes) = setup_user(&server, "user_alice", 0x11).await;
        let (bob_api, mut bob_scopes) = setup_user(&server, "user_bob", 0x22).await;

        let scope_id = org_project_scope_id("org-acme", "proj-cas");
        server.set_scope_members(
            &scope_id,
            vec![
                ("user_alice".into(), ScopeMemberRole::Owner),
                ("user_bob".into(), ScopeMemberRole::Member),
            ],
            "user_alice",
        );

        let v1 = Body::from_parts(
            2,
            vec![rule(1, "Shared baseline rule")],
            vec![],
            BTreeMap::from([(1, "member-alice".into())]),
        );
        let p1 =
            push_org_project_memory_cas(&alice_api, &mut alice_scopes, &scope_id, 1, &v1, Some(0))
                .await
                .expect("alice creates v1");
        assert_eq!(p1.object_version, 1);

        let bob_v2 = Body::from_parts(
            3,
            vec![
                rule(1, "Shared baseline rule"),
                rule(2, "Bob concurrent rule"),
            ],
            vec![],
            BTreeMap::from([(1, "member-alice".into()), (2, "member-bob".into())]),
        );
        let p2 =
            push_org_project_memory_cas(&bob_api, &mut bob_scopes, &scope_id, 2, &bob_v2, Some(1))
                .await
                .expect("bob updates to v2");
        assert_eq!(p2.object_version, 2);

        // Alice still holds stale expected_version = 1 and writes her own concurrent rule.
        let alice_stale = Body::from_parts(
            3,
            vec![
                rule(1, "Shared baseline rule"),
                rule(2, "Alice concurrent rule"),
            ],
            vec![],
            BTreeMap::from([(1, "member-alice".into()), (2, "member-alice".into())]),
        );
        let p3 = push_org_project_memory_cas(
            &alice_api,
            &mut alice_scopes,
            &scope_id,
            2,
            &alice_stale,
            Some(1),
        )
        .await
        .expect("alice resolves 409 conflict via fetch-merge-retry");

        assert_eq!(p3.object_version, 3);
        assert!(
            server.conflict_409_count() >= 1,
            "stale expected_version must trigger HTTP 409 before merge-retry"
        );
        let texts: Vec<&str> = p3
            .body
            .rules_slice()
            .iter()
            .map(|r| r.text.as_str())
            .collect();
        assert!(texts.contains(&"Shared baseline rule"));
        assert!(texts.contains(&"Bob concurrent rule"));
        assert!(texts.contains(&"Alice concurrent rule"));

        let pulled = pull_org_project_memory(&bob_api, &mut bob_scopes, &scope_id)
            .await
            .expect("bob pulls merged v3")
            .expect("v3 exists");
        assert_eq!(pulled.object_version, 3);
        assert_eq!(pulled.doc.body.rules_slice().len(), 3);
    }
}
