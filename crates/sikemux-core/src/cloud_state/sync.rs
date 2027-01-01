//! Wave 2 host-side E2EE Cloud State sync coordinator & background daemon.
//!
//! Coordinates:
//! - Tier-1 Compounding Brain sync & cold-start reinstall hydration (`memory.sqlite3`, decisions,
//!   living research topic cards, primary sources, boards/tasks, workspace/session/page pointers,
//!   and the Wave 1C compact E2EE Search Manifest hydrated into `cloud-search.sqlite3`).
//! - Tier-2 Folded Chat Archive sync (Wave 1C `fold_log` + `Redactor`, hot turn deltas, chunked
//!   R2 `AssetSeal` compaction, non-`localOnly` media blobs, and instant crypto-shredding delete).
//! - On-demand historical chat restore with `unifiedDiff` reconstruction.

use std::collections::{BTreeSet, HashMap};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use notify::{EventKind, RecursiveMode, Watcher};
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use sikemux_crypto::object::{ObjectDek, ObjectPlace};
use sikemux_fold::ChatEvent;
use sikemux_process::files::write_atomic;
use sikemux_process::sync::Locked;
use sikemux_remote::server::cloud_state::{
    brain_object_id, chat_archive_object_id, chunked_envelope_cipher_range, cloud_state_conflict,
    is_cloud_state_forbidden, media_blob_object_id, open_chunked_envelope,
    open_chunked_envelope_range, org_project_scope_id, parse_chunked_envelope_header,
    seal_chunked_envelope, source_blob_object_id, unlock_from_local_keychain, CloudStateApi,
    CloudStateCompactRequest, CloudStateDeltaAppend, CloudStateObjectConflictDetail,
    CloudStateObjectDeleteResult, CloudStateObjectUploadCommit, CloudStateObjectUploadStart,
    CloudStateTier, HttpCloudStateClient, LocalCloudStateMeta, ScopeKeyManager, ScopeSealKey,
    SystemKeychainStore, ENVELOPE_HEADER_PROBE_BYTES,
};
use sikemux_remote::server::registry::ServerContext;
use sikemux_remote::server::remote_state::RemoteParts;
use tokio::sync::Mutex;

use super::archive::{fold_log, fold_reader, ArchiveBlob};
use super::brain::{
    capture_brain_for_server, hydrate_brain, is_forbidden_cloud_path, is_foreign_host_path,
    row_matches_cloud_scope_for_server, BrainSnapshot, HydrationReport, SEARCH_INDEX_FILE,
};
use super::manifest::Manifest;
use super::redact::{Redactor, Scope};
use super::restore::{
    encode_restored_log_zst, referenced_media_blob_ids, restore_archive, RestoredChat,
};
use super::source_blobs::SourceBlobCache;
use crate::server::board_state::BoardParts;
use crate::server::changed::{ChangedCore, What};
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;

const DEFAULT_BRAIN_DEBOUNCE: Duration = Duration::from_secs(5);
const DEFAULT_ARCHIVE_IDLE_DEBOUNCE: Duration = Duration::from_secs(15);
const BACKGROUND_SWEEP_INTERVAL: Duration = Duration::from_secs(5 * 60);
const DEFAULT_COMPACT_AFTER_DELTAS: usize = 16;
const MAX_CAS_ATTEMPTS: usize = 4;
const DENIED_SCOPE_COOLDOWN: Duration = Duration::from_secs(15 * 60);

/// Policy knobs controlling privacy, redaction, and sync cadence for a host.
#[derive(Clone, Debug)]
pub struct SyncPolicy {
    /// When `true`, Tier-2 folded transcripts, hot deltas, and media never leave the host while
    /// Tier-1 Brain (memory, decisions, research cards, boards, manifest) still syncs.
    pub local_only_transcripts: bool,
    /// Optional explicit redaction override (`None` = on for shared scopes, off for personal).
    pub redaction_override: Option<bool>,
    /// Optional in-memory secret literals to scrub from transcripts/manifests. Never persisted.
    pub vault_literals: Vec<String>,
    pub brain_debounce: Duration,
    pub archive_idle_debounce: Duration,
    pub compact_after_deltas: usize,
}

impl Default for SyncPolicy {
    fn default() -> Self {
        Self {
            local_only_transcripts: false,
            redaction_override: None,
            vault_literals: Vec::new(),
            brain_debounce: DEFAULT_BRAIN_DEBOUNCE,
            archive_idle_debounce: DEFAULT_ARCHIVE_IDLE_DEBOUNCE,
            compact_after_deltas: DEFAULT_COMPACT_AFTER_DELTAS,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrainSyncOutcome {
    SkippedUnchanged {
        sha256: String,
    },
    Uploaded {
        object_id: String,
        epoch: u32,
        version: u32,
        cas_retries: usize,
        merged_report: Option<Box<HydrationReport>>,
        sha256: String,
        bytes: usize,
        manifest_records: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeltaSyncOutcome {
    SkippedLocalOnly,
    Appended {
        object_id: String,
        seq: u64,
        events: usize,
        bytes: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArchiveSyncOutcome {
    SkippedLocalOnly,
    SkippedUnchanged {
        object_id: String,
        sha256: String,
    },
    Uploaded {
        object_id: String,
        epoch: u32,
        media_uploaded: usize,
        local_only_skipped: usize,
        archive_bytes: usize,
        compacted_up_to_seq: u64,
        deltas_pruned: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PullMergeOutcome {
    RemoteMissing,
    UpToDate {
        content_hmac: String,
    },
    Merged {
        object_id: String,
        epoch: u32,
        content_hmac: String,
        report: Box<HydrationReport>,
        dirty_scopes_synced: usize,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceBlobSyncOutcome {
    pub uploaded: usize,
    pub skipped_existing: usize,
    pub bytes_uploaded: usize,
}

/// Host-side E2EE sync coordinator bridging `sikemux-remote`'s Keybag/Scope Epoch client with
/// Wave 1C's folded archive, secret redactor, search manifest, and Wave 2 restore reader.
pub struct CloudStateSyncEngine {
    api: Arc<dyn CloudStateApi>,
    scopes: Arc<Mutex<ScopeKeyManager>>,
    data_dir: PathBuf,
    policy: SyncPolicy,
    server_id: String,
    source_blob_cache: SourceBlobCache,
    mirror_cache_base: Option<PathBuf>,
    denied_scopes: std::sync::Mutex<BTreeSet<String>>,
    write_denied_scopes: std::sync::Mutex<BTreeSet<String>>,
}

impl CloudStateSyncEngine {
    pub fn new(
        api: Arc<dyn CloudStateApi>,
        scopes: ScopeKeyManager,
        data_dir: PathBuf,
        policy: SyncPolicy,
    ) -> Self {
        Self {
            api,
            scopes: Arc::new(Mutex::new(scopes)),
            data_dir,
            policy,
            server_id: sikemux_accounts::CLOUD_SERVER_ID.to_owned(),
            source_blob_cache: SourceBlobCache::default_host(),
            mirror_cache_base: None,
            denied_scopes: std::sync::Mutex::new(BTreeSet::new()),
            write_denied_scopes: std::sync::Mutex::new(BTreeSet::new()),
        }
    }

    pub fn with_server_id(mut self, server_id: impl Into<String>) -> Self {
        self.server_id = server_id.into();
        self
    }

    pub fn with_source_blob_cache(mut self, cache: SourceBlobCache) -> Self {
        self.source_blob_cache = cache;
        self
    }

    pub fn with_mirror_cache_base(mut self, cache_base: PathBuf) -> Self {
        self.mirror_cache_base = Some(cache_base);
        self
    }

    pub fn source_blob_cache(&self) -> &SourceBlobCache {
        &self.source_blob_cache
    }

    pub fn is_scope_denied(&self, scope_id: &str) -> bool {
        self.denied_scopes.locked().contains(scope_id)
    }

    pub fn clear_denied_scope(&self, scope_id: &str) {
        self.denied_scopes.locked().remove(scope_id);
    }

    pub fn is_write_denied(&self, scope_id: &str) -> bool {
        self.write_denied_scopes.locked().contains(scope_id)
    }

    pub fn clear_write_denied_scope(&self, scope_id: &str) {
        self.write_denied_scopes.locked().remove(scope_id);
    }

    fn meta_key(&self, key: &str) -> String {
        LocalCloudStateMeta::scoped_key(&self.server_id, key)
    }

    fn extend_kt_tails(
        &self,
        local_meta: &mut LocalCloudStateMeta,
        kt_tails: std::collections::BTreeMap<
            String,
            sikemux_remote::server::cloud_state::PinnedKtTail,
        >,
    ) {
        for (scope, tail) in kt_tails {
            local_meta.kt_tails.insert(self.meta_key(&scope), tail);
        }
    }

    fn effective_mirror_cache_base(&self) -> PathBuf {
        self.mirror_cache_base.clone().unwrap_or_else(|| {
            sikemux_process::paths::cache_dir()
                .unwrap_or_else(|| std::env::temp_dir().join("sikemux-cache"))
        })
    }

    fn is_explicit_revocation_message(err: &str) -> bool {
        let lower = err.to_ascii_lowercase();
        lower.contains("revoked")
            || lower.contains("not an active member")
            || lower.contains("not a member")
            || lower.contains("no epoch wrap for user")
            || lower.contains("not accessible to this member")
    }

    fn is_read_only_write_error(err: &str, is_write: bool) -> bool {
        if !is_write {
            return false;
        }
        let lower = err.to_ascii_lowercase();
        lower.contains("read-only") || lower.contains("read only") || lower.contains("viewer")
    }

    async fn handle_core_error(
        &self,
        scope_id: &str,
        error: &crate::server::CoreError,
        is_write: bool,
    ) -> String {
        let msg = error.to_string();
        let forbidden = is_cloud_state_forbidden(error);
        let explicit_revocation = Self::is_explicit_revocation_message(&msg);

        // Read-only viewers/guests hitting a write-403 keep their read-only mirrors and read keys,
        // and back off future uploads instead of wiping local data or looping every tick.
        if is_write
            && !explicit_revocation
            && (Self::is_read_only_write_error(&msg, true) || forbidden)
        {
            self.write_denied_scopes
                .locked()
                .insert(scope_id.to_owned());
            return msg;
        }

        // Any read-403 or explicit revocation evicts scope keys, marks the scope denied to stop
        // retry loops, and atomically wipes ONLY that scope's mirrors (for `org:<raw>`,
        // `wipe_scope_by_data_dir_in` strictly wipes org-wide mirrors and never touches granted
        // project mirrors).
        if forbidden || explicit_revocation {
            self.denied_scopes.locked().insert(scope_id.to_owned());
            self.scopes.lock().await.evict_scope(scope_id);
            let cache_base = self.effective_mirror_cache_base();
            crate::server::memory::mirror::wipe_scope_by_data_dir_in(
                &self.data_dir,
                &cache_base,
                &self.server_id,
                scope_id,
            );
            self.source_blob_cache.evict_scope(scope_id);
        }
        msg
    }

    async fn check_scope_result<T>(
        &self,
        scope_id: &str,
        res: Result<T, crate::server::CoreError>,
    ) -> Result<T, String> {
        self.check_scope_result_mode(scope_id, res, false).await
    }

    async fn check_scope_result_mode<T>(
        &self,
        scope_id: &str,
        res: Result<T, crate::server::CoreError>,
        is_write: bool,
    ) -> Result<T, String> {
        match res {
            Ok(val) => Ok(val),
            Err(error) => Err(self.handle_core_error(scope_id, &error, is_write).await),
        }
    }

    async fn write_key_for_scope(
        &self,
        scope_id: &str,
    ) -> Result<
        (
            u32,
            ScopeSealKey,
            std::collections::BTreeMap<String, sikemux_remote::server::cloud_state::PinnedKtTail>,
        ),
        String,
    > {
        let res = {
            let mut scopes = self.scopes.lock().await;
            let key_res = if scope_id.starts_with("project:") {
                scopes
                    .ensure_org_project_epoch(self.api.as_ref(), scope_id)
                    .await
                    .map(|(epoch, epoch_key)| (epoch, ScopeSealKey::Shared(epoch_key)))
            } else {
                scopes.active_write_key(self.api.as_ref(), scope_id).await
            };
            key_res.map(|(epoch, seal_key)| (epoch, seal_key, scopes.kt_tails()))
        };
        self.check_scope_result_mode(scope_id, res, true).await
    }

    async fn merge_conflict_brain(
        &self,
        scope_id: &str,
        object_id: &str,
        conflict: &CloudStateObjectConflictDetail,
        local_meta: &mut LocalCloudStateMeta,
    ) -> Result<Option<HydrationReport>, String> {
        let obj_meta_key = self.meta_key(object_id);
        let scope_meta_key = self.meta_key(scope_id);
        if conflict.current_version == 0 {
            local_meta.object_versions.insert(obj_meta_key, 0);
            local_meta
                .save(&self.data_dir)
                .map_err(|error| format!("save cloud-state.json: {error}"))?;
            return Ok(None);
        }

        let (remote_obj, download_url) =
            match (conflict.object.clone(), conflict.download_url.clone()) {
                (Some(obj), Some(url)) => (obj, url),
                _ => {
                    let Some(fetched) = self
                        .check_scope_result(scope_id, self.api.get_object(object_id).await)
                        .await?
                    else {
                        local_meta.object_versions.insert(obj_meta_key, 0);
                        local_meta
                            .save(&self.data_dir)
                            .map_err(|error| format!("save cloud-state.json: {error}"))?;
                        return Ok(None);
                    };
                    (fetched.object, fetched.download_url)
                }
            };

        let Some(wrapped_dek) = remote_obj.wrapped_dek.as_deref() else {
            local_meta
                .object_versions
                .insert(obj_meta_key, remote_obj.version);
            local_meta
                .save(&self.data_dir)
                .map_err(|error| format!("save cloud-state.json: {error}"))?;
            return Ok(None);
        };

        let read_key_res = {
            let mut scopes = self.scopes.lock().await;
            scopes
                .read_key_for_epoch(self.api.as_ref(), scope_id, remote_obj.epoch)
                .await
        };
        let seal_key = self.check_scope_result(scope_id, read_key_res).await?;
        let (dek, kt_tails) = {
            let scopes = self.scopes.lock().await;
            let place = ObjectPlace {
                scope_id,
                object_id,
                epoch: remote_obj.epoch,
            };
            let dek = seal_key
                .unwrap_dek(place, wrapped_dek)
                .map_err(|error| error.to_string())?;
            (dek, scopes.kt_tails())
        };

        let envelope = self
            .check_scope_result(scope_id, self.api.download_blob(&download_url).await)
            .await?;

        let data_dir = self.data_dir.clone();
        let server_id = self.server_id.clone();
        let cache_base = self.effective_mirror_cache_base();
        let scope_owned = scope_id.to_owned();
        let object_owned = object_id.to_owned();
        let expected_hmac = remote_obj.content_hmac.clone();

        let report =
            sikemux_base::runtime::spawn_blocking(move || -> Result<HydrationReport, String> {
                let plain_zst = open_chunked_envelope(
                    &dek,
                    &scope_owned,
                    &object_owned,
                    &envelope,
                    Some(&expected_hmac),
                )
                .map_err(|error| error.to_string())?;
                let snapshot = BrainSnapshot::decode_zstd(&plain_zst)?;
                let report = hydrate_brain(&data_dir, &snapshot)?;
                if !report.dirty_scopes.is_empty() {
                    let _ = crate::server::memory::mirror::sync_dirty_scopes_from_db_in(
                        &data_dir,
                        &cache_base,
                        &server_id,
                        &report.dirty_scopes,
                    );
                }
                Ok(report)
            })
            .await
            .map_err(|error| format!("brain conflict merge task failed: {error}"))??;

        local_meta.object_versions.insert(
            obj_meta_key,
            conflict.current_version.max(remote_obj.version),
        );
        local_meta
            .last_pulled_brain_hmac
            .insert(scope_meta_key, remote_obj.content_hmac);
        self.extend_kt_tails(local_meta, kt_tails);
        local_meta
            .save(&self.data_dir)
            .map_err(|error| format!("save cloud-state.json: {error}"))?;

        Ok(Some(report))
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn policy(&self) -> &SyncPolicy {
        &self.policy
    }

    fn scope_kind(scope_id: &str) -> Scope {
        if scope_id.starts_with("personal:") {
            Scope::Personal
        } else {
            Scope::SharedOrg
        }
    }

    fn redactor_for(&self, scope_id: &str) -> Redactor {
        Redactor::new(
            Self::scope_kind(scope_id),
            self.policy.redaction_override,
            self.policy.vault_literals.clone(),
        )
    }

    async fn blob_naming_key(&self, scope_id: &str) -> [u8; 32] {
        let scopes = self.scopes.lock().await;
        let mut hasher = Sha256::new();
        hasher.update(b"sikemux-cloud-state|blob-naming|v1|");
        hasher.update(scopes.session().ark.as_bytes());
        hasher.update(b"|");
        hasher.update(scope_id.as_bytes());
        hasher.finalize().into()
    }

    /// Captures Tier-1 Compounding Brain state from `data_dir` (off the async runtime via
    /// `spawn_blocking`), encrypts it into an AAD-bound chunked `AssetSeal` envelope, and uploads
    /// it using optimistic CAS (`expectedVersion`) with bounded HTTP 409 fetch-merge-retry.
    pub async fn sync_brain(&self, scope_id: &str) -> Result<BrainSyncOutcome, String> {
        if self.is_scope_denied(scope_id) {
            return Err(format!("cloud state scope {scope_id} is denied"));
        }
        if self.is_write_denied(scope_id) {
            return Err(format!("cloud state scope {scope_id} is read-only"));
        }

        let object_id = brain_object_id(scope_id);
        let obj_meta_key = self.meta_key(&object_id);
        let scope_meta_key = self.meta_key(scope_id);
        let scope_kind = Self::scope_kind(scope_id);
        let mut merged_report: Option<HydrationReport> = None;

        for attempt in 0..MAX_CAS_ATTEMPTS {
            let data_dir = self.data_dir.clone();
            let server_id = self.server_id.clone();
            let scope = scope_id.to_owned();
            let redactor = self.redactor_for(scope_id);

            let (plain_zst, plain_sha256, manifest_records, empty_shared) =
                sikemux_base::runtime::spawn_blocking(
                    move || -> Result<(Vec<u8>, String, usize, bool), String> {
                        let snapshot = capture_brain_for_server(
                            &data_dir, &server_id, &scope, scope_kind, &redactor,
                        )?;
                        let empty_shared = scope_kind == Scope::SharedOrg
                            && snapshot.memory.stores.is_empty()
                            && snapshot.memory.entries.is_empty()
                            && snapshot.memory.memory_edges.is_empty()
                            && snapshot.memory.sources.is_empty()
                            && snapshot.trigger_state.is_none();
                        let count = if snapshot.search_manifest_zstd_b64.is_empty() {
                            0
                        } else {
                            let manifest_bytes = STANDARD
                                .decode(&snapshot.search_manifest_zstd_b64)
                                .map_err(|error| format!("decode captured manifest: {error}"))?;
                            let manifest = Manifest::decode(&manifest_bytes)
                                .map_err(|error| format!("parse captured manifest: {error}"))?;
                            manifest.records().count()
                        };
                        let sha = sha256_hex(&snapshot.content_bytes()?);
                        let zst = snapshot.encode_zstd()?;
                        Ok((zst, sha, count, empty_shared))
                    },
                )
                .await
                .map_err(|error| format!("brain capture task failed: {error}"))??;

            if attempt == 0 && empty_shared {
                return Ok(BrainSyncOutcome::SkippedUnchanged {
                    sha256: plain_sha256,
                });
            }

            let mut local_meta = LocalCloudStateMeta::load(&self.data_dir);
            if attempt == 0 && local_meta.brain_hashes.get(&scope_meta_key) == Some(&plain_sha256) {
                return Ok(BrainSyncOutcome::SkippedUnchanged {
                    sha256: plain_sha256,
                });
            }

            let expected_version = local_meta
                .object_versions
                .get(&obj_meta_key)
                .copied()
                .unwrap_or(0);

            let (epoch, seal_key, kt_tails) = self.write_key_for_scope(scope_id).await?;
            let dek = ObjectDek::generate()
                .ok_or_else(|| "could not generate ObjectDek for brain".to_owned())?;
            let place = ObjectPlace {
                scope_id,
                object_id: &object_id,
                epoch,
            };
            let wrapped_dek = seal_key
                .wrap_dek(&dek, place)
                .map_err(|error| error.to_string())?;

            let scope_owned = scope_id.to_owned();
            let object_owned = object_id.clone();
            let (envelope, content_hmac) = sikemux_base::runtime::spawn_blocking(
                move || -> Result<(Vec<u8>, String), String> {
                    seal_chunked_envelope(&dek, &scope_owned, &object_owned, &plain_zst)
                        .map_err(|error| error.to_string())
                },
            )
            .await
            .map_err(|error| format!("brain seal task failed: {error}"))??;

            let size_bytes = envelope.len() as u64;
            let ticket = match self
                .api
                .upload_start(&CloudStateObjectUploadStart {
                    object_id: Some(object_id.clone()),
                    scope_id: scope_id.to_owned(),
                    tier: CloudStateTier::Brain,
                    epoch,
                    size_bytes,
                    ttl_seconds: None,
                    expected_version: Some(expected_version),
                })
                .await
            {
                Ok(ticket) => ticket,
                Err(error) => {
                    if let Some(conflict) = cloud_state_conflict(&error) {
                        if attempt + 1 < MAX_CAS_ATTEMPTS {
                            if let Some(report) = self
                                .merge_conflict_brain(
                                    scope_id,
                                    &object_id,
                                    &conflict,
                                    &mut local_meta,
                                )
                                .await?
                            {
                                match merged_report.as_mut() {
                                    Some(acc) => acc.merge_from(report),
                                    None => merged_report = Some(report),
                                }
                            }
                            tokio::time::sleep(Duration::from_millis(25 * (1u64 << attempt))).await;
                            continue;
                        }
                        return Err(format!(
                            "cloud state brain CAS conflict persisted after {MAX_CAS_ATTEMPTS} attempts: {error}"
                        ));
                    }
                    return Err(self.handle_core_error(scope_id, &error, true).await);
                }
            };

            self.check_scope_result_mode(
                scope_id,
                self.api.upload_blob(&ticket.upload_url, envelope).await,
                true,
            )
            .await?;

            match self
                .api
                .upload_commit(
                    &object_id,
                    &CloudStateObjectUploadCommit {
                        upload_id: ticket.upload_id,
                        wrapped_dek,
                        content_hmac,
                        ttl_seconds: None,
                        no_expiry: None,
                        expected_version: Some(expected_version),
                    },
                )
                .await
            {
                Ok(committed) => {
                    local_meta
                        .brain_hashes
                        .insert(scope_meta_key.clone(), plain_sha256.clone());
                    local_meta
                        .last_pulled_brain_hmac
                        .insert(scope_meta_key.clone(), committed.content_hmac.clone());
                    local_meta
                        .object_versions
                        .insert(obj_meta_key.clone(), committed.version);
                    self.extend_kt_tails(&mut local_meta, kt_tails);
                    local_meta
                        .save(&self.data_dir)
                        .map_err(|error| format!("save cloud-state.json: {error}"))?;

                    return Ok(BrainSyncOutcome::Uploaded {
                        object_id,
                        epoch: committed.epoch,
                        version: committed.version,
                        cas_retries: attempt,
                        merged_report: merged_report.map(Box::new),
                        sha256: plain_sha256,
                        bytes: size_bytes as usize,
                        manifest_records,
                    });
                }
                Err(error) => {
                    if let Some(conflict) = cloud_state_conflict(&error) {
                        if attempt + 1 < MAX_CAS_ATTEMPTS {
                            if let Some(report) = self
                                .merge_conflict_brain(
                                    scope_id,
                                    &object_id,
                                    &conflict,
                                    &mut local_meta,
                                )
                                .await?
                            {
                                match merged_report.as_mut() {
                                    Some(acc) => acc.merge_from(report),
                                    None => merged_report = Some(report),
                                }
                            }
                            tokio::time::sleep(Duration::from_millis(25 * (1u64 << attempt))).await;
                            continue;
                        }
                        return Err(format!(
                            "cloud state brain CAS conflict persisted after {MAX_CAS_ATTEMPTS} attempts: {error}"
                        ));
                    }
                    return Err(self.handle_core_error(scope_id, &error, true).await);
                }
            }
        }

        Err(format!(
            "cloud state brain CAS conflict persisted after {MAX_CAS_ATTEMPTS} attempts"
        ))
    }

    /// Pulls the latest remote Tier-1 Brain snapshot for `scope_id` if its `content_hmac` changed
    /// since the last pull, merges `TopicCard` replicas deterministically into `memory.sqlite3`,
    /// and immediately refreshes only the dirty scopes in the disposable Markdown mirror.
    pub async fn pull_and_merge_brain(&self, scope_id: &str) -> Result<PullMergeOutcome, String> {
        if self.is_scope_denied(scope_id) {
            return Err(format!("cloud state scope {scope_id} is denied"));
        }
        let mut local_meta = LocalCloudStateMeta::load(&self.data_dir);
        let scope_meta_key = self.meta_key(scope_id);

        if !scope_id.starts_with("personal:") {
            let pin = local_meta.kt_tails.get(&scope_meta_key).cloned();
            let kt_res = {
                let mut scopes = self.scopes.lock().await;
                scopes
                    .sync_kt_log(self.api.as_ref(), scope_id, pin.as_ref())
                    .await
                    .map(|_| ())
            };
            self.check_scope_result(scope_id, kt_res).await?;
        }

        let object_id = brain_object_id(scope_id);
        let obj_meta_key = self.meta_key(&object_id);
        let Some(fetched) = self
            .check_scope_result(scope_id, self.api.get_object(&object_id).await)
            .await?
        else {
            return Ok(PullMergeOutcome::RemoteMissing);
        };
        let Some(wrapped_dek) = fetched.object.wrapped_dek.as_deref() else {
            return Ok(PullMergeOutcome::RemoteMissing);
        };

        let remote_hmac = fetched.object.content_hmac.clone();
        if self.data_dir.join("memory.sqlite3").exists()
            && local_meta.last_pulled_brain_hmac.get(&scope_meta_key) == Some(&remote_hmac)
        {
            if local_meta.object_versions.get(&obj_meta_key).copied()
                != Some(fetched.object.version)
            {
                local_meta
                    .object_versions
                    .insert(obj_meta_key, fetched.object.version);
                let _ = local_meta.save(&self.data_dir);
            }
            return Ok(PullMergeOutcome::UpToDate {
                content_hmac: remote_hmac,
            });
        }

        let read_key_res = {
            let mut scopes = self.scopes.lock().await;
            scopes
                .read_key_for_epoch(self.api.as_ref(), scope_id, fetched.object.epoch)
                .await
        };
        let seal_key = self.check_scope_result(scope_id, read_key_res).await?;
        let (dek, kt_tails) = {
            let scopes = self.scopes.lock().await;
            let place = ObjectPlace {
                scope_id,
                object_id: &object_id,
                epoch: fetched.object.epoch,
            };
            let dek = seal_key
                .unwrap_dek(place, wrapped_dek)
                .map_err(|error| error.to_string())?;
            (dek, scopes.kt_tails())
        };

        let envelope = self
            .check_scope_result(
                scope_id,
                self.api.download_blob(&fetched.download_url).await,
            )
            .await?;

        let data_dir = self.data_dir.clone();
        let server_id = self.server_id.clone();
        let cache_base = self.effective_mirror_cache_base();
        let scope_owned = scope_id.to_owned();
        let scope_kind = Self::scope_kind(scope_id);
        let redactor = self.redactor_for(scope_id);
        let object_owned = object_id.clone();
        let expected_hmac = remote_hmac.clone();
        let prev_brain_hash = local_meta.brain_hashes.get(&scope_meta_key).cloned();
        let was_fresh = !data_dir.join("memory.sqlite3").exists();

        let (report, dirty_scopes_synced, clean_post_pull_sha) =
            sikemux_base::runtime::spawn_blocking(
                move || -> Result<(HydrationReport, usize, Option<String>), String> {
                    let pre_snap = capture_brain_for_server(
                        &data_dir,
                        &server_id,
                        &scope_owned,
                        scope_kind,
                        &redactor,
                    )?;
                    let pre_empty = pre_snap.memory.stores.is_empty()
                        && pre_snap.memory.entries.is_empty()
                        && pre_snap.memory.memory_edges.is_empty()
                        && pre_snap.memory.sources.is_empty()
                        && pre_snap.boards.is_empty()
                        && pre_snap.chat_goals.is_none()
                        && pre_snap.workspace.is_none()
                        && pre_snap.sessions.is_empty()
                        && pre_snap.pages.is_empty()
                        && pre_snap.trigger_state.is_none();
                    let pre_sha = sha256_hex(&pre_snap.content_bytes()?);
                    let had_local_edits =
                        !pre_empty && prev_brain_hash.as_deref() != Some(pre_sha.as_str());

                    let plain_zst = open_chunked_envelope(
                        &dek,
                        &scope_owned,
                        &object_owned,
                        &envelope,
                        Some(&expected_hmac),
                    )
                    .map_err(|error| error.to_string())?;
                    let snapshot = BrainSnapshot::decode_zstd(&plain_zst)?;
                    let remote_sha = sha256_hex(&snapshot.content_bytes()?);
                    let report = hydrate_brain(&data_dir, &snapshot)?;
                    let synced = if !report.dirty_scopes.is_empty() {
                        crate::server::memory::mirror::sync_dirty_scopes_from_db_in(
                            &data_dir,
                            &cache_base,
                            &server_id,
                            &report.dirty_scopes,
                        )
                        .len()
                    } else if was_fresh {
                        crate::server::memory::mirror::sync_all_scopes_from_db_in(
                            &data_dir,
                            &cache_base,
                            &server_id,
                        )
                        .len()
                    } else {
                        0
                    };
                    let post_snap = capture_brain_for_server(
                        &data_dir,
                        &server_id,
                        &scope_owned,
                        scope_kind,
                        &redactor,
                    )?;
                    let post_sha = sha256_hex(&post_snap.content_bytes()?);
                    let clean_sha =
                        (!had_local_edits || post_sha == remote_sha).then_some(post_sha);
                    Ok((report, synced, clean_sha))
                },
            )
            .await
            .map_err(|error| format!("brain pull/merge task failed: {error}"))??;

        if let Some(post_sha) = clean_post_pull_sha {
            local_meta
                .brain_hashes
                .insert(scope_meta_key.clone(), post_sha);
        }
        local_meta
            .last_pulled_brain_hmac
            .insert(scope_meta_key, remote_hmac.clone());
        local_meta
            .object_versions
            .insert(obj_meta_key, fetched.object.version);
        self.extend_kt_tails(&mut local_meta, kt_tails);
        local_meta
            .save(&self.data_dir)
            .map_err(|error| format!("save cloud-state.json: {error}"))?;

        Ok(PullMergeOutcome::Merged {
            object_id,
            epoch: fetched.object.epoch,
            content_hmac: remote_hmac,
            report: Box::new(report),
            dirty_scopes_synced,
        })
    }

    /// Pulls and merges remote Tier-1 updates before pushing local Tier-1 Brain + Tier-2 source
    /// blobs so concurrent multi-host `TopicCard` edits converge cleanly without clobbering.
    pub async fn pull_then_push_brain(
        &self,
        scope_id: &str,
    ) -> Result<(PullMergeOutcome, BrainSyncOutcome, SourceBlobSyncOutcome), String> {
        let pulled = self.pull_and_merge_brain(scope_id).await?;
        let pushed = self.sync_brain(scope_id).await?;
        let blobs = self.sync_source_blobs(scope_id).await?;
        Ok((pulled, pushed, blobs))
    }

    /// Uploads un-synced promoted research source bodies for `scope_id` as immutable,
    /// content-addressed Tier-2 R2 `AssetSeal` blobs with `no_expiry: Some(true)`
    /// (`ttl_expires_at: null`) and caches plaintext locally under [`SourceBlobCache`].
    pub async fn sync_source_blobs(&self, scope_id: &str) -> Result<SourceBlobSyncOutcome, String> {
        if self.is_scope_denied(scope_id) {
            return Err(format!("cloud state scope {scope_id} is denied"));
        }
        if self.is_write_denied(scope_id) {
            return Err(format!("cloud state scope {scope_id} is read-only"));
        }
        let data_dir = self.data_dir.clone();
        let server_id = self.server_id.clone();
        let scope_owned = scope_id.to_owned();
        let scope_kind = Self::scope_kind(scope_id);
        let redactor = self.redactor_for(scope_id);

        let local_sources =
            sikemux_base::runtime::spawn_blocking(move || -> Result<Vec<(String, Vec<u8>)>, String> {
                let db_path = data_dir.join("memory.sqlite3");
                if !db_path.is_file() {
                    return Ok(Vec::new());
                }
                let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .map_err(|e| format!("open memory.sqlite3 for source blobs: {e}"))?;
                let _ = conn.busy_timeout(Duration::from_secs(5));
                let has_sources: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sources')",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap_or(false);
                if !has_sources {
                    return Ok(Vec::new());
                }
                let has_deleted: bool = conn
                    .prepare("PRAGMA table_info(sources)")
                    .ok()
                    .and_then(|mut s| {
                        s.query_map([], |row| row.get::<_, String>(1))
                            .ok()
                            .map(|rows| rows.flatten().any(|c| c == "deleted_at_ms"))
                    })
                    .unwrap_or(false);
                let deleted_filter = if has_deleted {
                    "AND deleted_at_ms IS NULL"
                } else {
                    ""
                };
                let sql = format!(
                    "SELECT store_key, org_id, content_sha256, raw_text_zstd
                     FROM sources
                     WHERE archived_at IS NULL {deleted_filter} AND length(raw_text_zstd) > 0
                     ORDER BY content_sha256"
                );
                let mut stmt = conn
                    .prepare(&sql)
                    .map_err(|e| format!("query sources for blob sync: {e}"))?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, Vec<u8>>(3)?,
                        ))
                    })
                    .map_err(|e| format!("read sources for blob sync: {e}"))?;

                let mut seen = BTreeSet::new();
                let mut out = Vec::new();
                for (store_key, org_id, sha, zstd_blob) in rows.flatten() {
                    if sha.trim().is_empty()
                        || !row_matches_cloud_scope_for_server(
                            &store_key,
                            org_id.as_deref(),
                            &scope_owned,
                            &server_id,
                        )
                    {
                        continue;
                    }
                    if !seen.insert(sha.clone()) {
                        continue;
                    }
                    let text = crate::server::memory::sources::decompress_text(&zstd_blob)?;
                    if text.is_empty() {
                        continue;
                    }
                    let scrubbed = if scope_kind == Scope::SharedOrg {
                        redactor.text(&text).into_owned()
                    } else {
                        text
                    };
                    out.push((sha, scrubbed.into_bytes()));
                }
                Ok(out)
            })
            .await
            .map_err(|e| format!("collect source blobs task failed: {e}"))??;

        if local_sources.is_empty() {
            return Ok(SourceBlobSyncOutcome::default());
        }

        let mut local_meta = LocalCloudStateMeta::load(&self.data_dir);
        let scope_meta_key = self.meta_key(scope_id);
        let mut recorded: BTreeSet<String> = local_meta
            .uploaded_source_blobs
            .get(&scope_meta_key)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        let mut meta_dirty = false;
        let mut outcome = SourceBlobSyncOutcome::default();

        for (content_sha256, plaintext) in local_sources {
            let _ = self
                .source_blob_cache
                .put(scope_id, &content_sha256, &plaintext);

            if recorded.contains(&content_sha256) {
                outcome.skipped_existing += 1;
                continue;
            }

            let object_id = source_blob_object_id(scope_id, &content_sha256);
            let obj_meta_key = self.meta_key(&object_id);
            if self
                .check_scope_result(scope_id, self.api.get_object(&object_id).await)
                .await?
                .is_some()
            {
                recorded.insert(content_sha256);
                meta_dirty = true;
                outcome.skipped_existing += 1;
                continue;
            }

            let (epoch, seal_key, kt_tails) = self.write_key_for_scope(scope_id).await?;
            let dek = ObjectDek::generate()
                .ok_or_else(|| "could not generate ObjectDek for source blob".to_owned())?;
            let place = ObjectPlace {
                scope_id,
                object_id: &object_id,
                epoch,
            };
            let wrapped_dek = seal_key
                .wrap_dek(&dek, place)
                .map_err(|error| error.to_string())?;

            let scope_for_seal = scope_id.to_owned();
            let object_for_seal = object_id.clone();
            let (envelope, content_hmac) = sikemux_base::runtime::spawn_blocking(
                move || -> Result<(Vec<u8>, String), String> {
                    seal_chunked_envelope(&dek, &scope_for_seal, &object_for_seal, &plaintext)
                        .map_err(|error| error.to_string())
                },
            )
            .await
            .map_err(|error| format!("source blob seal task failed: {error}"))??;

            let size_bytes = envelope.len() as u64;
            let ticket = match self
                .api
                .upload_start(&CloudStateObjectUploadStart {
                    object_id: Some(object_id.clone()),
                    scope_id: scope_id.to_owned(),
                    tier: CloudStateTier::Media,
                    epoch,
                    size_bytes,
                    ttl_seconds: None,
                    expected_version: Some(0),
                })
                .await
            {
                Ok(ticket) => ticket,
                Err(error) => {
                    if let Some(conflict) = cloud_state_conflict(&error) {
                        if conflict.current_version >= 1 {
                            // Content-addressed blob already uploaded concurrently by another host.
                            recorded.insert(content_sha256);
                            local_meta
                                .object_versions
                                .insert(obj_meta_key, conflict.current_version);
                            meta_dirty = true;
                            outcome.skipped_existing += 1;
                            continue;
                        }
                    }
                    return Err(self.handle_core_error(scope_id, &error, true).await);
                }
            };

            self.check_scope_result_mode(
                scope_id,
                self.api.upload_blob(&ticket.upload_url, envelope).await,
                true,
            )
            .await?;

            match self
                .api
                .upload_commit(
                    &object_id,
                    &CloudStateObjectUploadCommit {
                        upload_id: ticket.upload_id,
                        wrapped_dek,
                        content_hmac,
                        ttl_seconds: None,
                        no_expiry: Some(true),
                        expected_version: Some(0),
                    },
                )
                .await
            {
                Ok(meta) => {
                    local_meta
                        .object_versions
                        .insert(obj_meta_key, meta.version);
                    recorded.insert(content_sha256);
                    self.extend_kt_tails(&mut local_meta, kt_tails);
                    meta_dirty = true;
                    outcome.uploaded += 1;
                    outcome.bytes_uploaded += size_bytes as usize;
                }
                Err(error) => {
                    if let Some(conflict) = cloud_state_conflict(&error) {
                        if conflict.current_version >= 1 {
                            local_meta
                                .object_versions
                                .insert(obj_meta_key, conflict.current_version);
                            recorded.insert(content_sha256);
                            meta_dirty = true;
                            outcome.skipped_existing += 1;
                            continue;
                        }
                    }
                    return Err(self.handle_core_error(scope_id, &error, true).await);
                }
            }
        }

        if meta_dirty {
            local_meta
                .uploaded_source_blobs
                .insert(scope_meta_key, recorded.into_iter().collect());
            local_meta
                .save(&self.data_dir)
                .map_err(|error| format!("save cloud-state.json: {error}"))?;
        }

        Ok(outcome)
    }

    /// Reads an inclusive plaintext byte range `[start, end_inclusive]` of a promoted Tier-2
    /// research source blob. Serves hits directly from the bounded local [`SourceBlobCache`] and
    /// otherwise performs 1 MiB random-access HTTP `Range` decryption via `AssetSeal::decrypt_range`.
    pub async fn read_source_blob_range(
        &self,
        scope_id: &str,
        content_sha256: &str,
        start: u64,
        end_inclusive: u64,
    ) -> Result<Option<Vec<u8>>, String> {
        if start > end_inclusive {
            return Err("source blob range start exceeds end".to_owned());
        }
        if let Some(cached) = self.source_blob_cache.get(scope_id, content_sha256) {
            let len = cached.len() as u64;
            if start >= len {
                return Err(format!("source blob range start {start} >= len {len}"));
            }
            let clamped_end = end_inclusive.min(len - 1) as usize;
            let slice = cached
                .get(start as usize..=clamped_end)
                .map(<[u8]>::to_vec)
                .ok_or_else(|| {
                    format!("source blob range {start}..={clamped_end} out of bounds")
                })?;
            return Ok(Some(slice));
        }

        let object_id = source_blob_object_id(scope_id, content_sha256);
        let Some(fetched) = self
            .check_scope_result(scope_id, self.api.get_object(&object_id).await)
            .await?
        else {
            return Ok(None);
        };
        let Some(wrapped_dek) = fetched.object.wrapped_dek.as_deref() else {
            return Ok(None);
        };

        let read_key_res = {
            let mut scopes = self.scopes.lock().await;
            scopes
                .read_key_for_epoch(self.api.as_ref(), scope_id, fetched.object.epoch)
                .await
        };
        let seal_key = self.check_scope_result(scope_id, read_key_res).await?;
        let dek = {
            let place = ObjectPlace {
                scope_id,
                object_id: &object_id,
                epoch: fetched.object.epoch,
            };
            seal_key
                .unwrap_dek(place, wrapped_dek)
                .map_err(|error| error.to_string())?
        };

        let probe_end = fetched
            .object
            .size_bytes
            .saturating_sub(1)
            .min(ENVELOPE_HEADER_PROBE_BYTES - 1);
        let prefix = self
            .check_scope_result(
                scope_id,
                self.api
                    .download_blob_range(&fetched.download_url, 0, probe_end)
                    .await,
            )
            .await?;
        let header = parse_chunked_envelope_header(&prefix).map_err(|e| e.to_string())?;
        if header.plain_len == 0 {
            return Ok(Some(Vec::new()));
        }
        if start >= header.plain_len {
            return Err(format!(
                "source blob range start {start} >= plain_len {}",
                header.plain_len
            ));
        }
        let clamped_end = end_inclusive.min(header.plain_len - 1);
        let (cipher_start, cipher_end) = chunked_envelope_cipher_range(&header, start, clamped_end)
            .map_err(|e| e.to_string())?;
        let cipher_slice = self
            .check_scope_result(
                scope_id,
                self.api
                    .download_blob_range(&fetched.download_url, cipher_start, cipher_end)
                    .await,
            )
            .await?;

        let scope_owned = scope_id.to_owned();
        let object_owned = object_id.clone();
        let plain_range =
            sikemux_base::runtime::spawn_blocking(move || -> Result<Vec<u8>, String> {
                open_chunked_envelope_range(
                    &dek,
                    &scope_owned,
                    &object_owned,
                    &header,
                    start,
                    clamped_end,
                    &cipher_slice,
                )
                .map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| format!("source blob range decrypt task failed: {error}"))??;

        Ok(Some(plain_range))
    }

    /// Fetches a full promoted Tier-2 research source blob, decrypting and caching it locally
    /// under [`SourceBlobCache`] (enforcing 256 MiB/scope and 1 GiB host LRU caps).
    pub async fn fetch_source_blob(
        &self,
        scope_id: &str,
        content_sha256: &str,
    ) -> Result<Option<Vec<u8>>, String> {
        if let Some(cached) = self.source_blob_cache.get(scope_id, content_sha256) {
            return Ok(Some(cached));
        }

        let object_id = source_blob_object_id(scope_id, content_sha256);
        let Some(fetched) = self
            .check_scope_result(scope_id, self.api.get_object(&object_id).await)
            .await?
        else {
            return Ok(None);
        };
        let Some(wrapped_dek) = fetched.object.wrapped_dek.as_deref() else {
            return Ok(None);
        };

        let read_key_res = {
            let mut scopes = self.scopes.lock().await;
            scopes
                .read_key_for_epoch(self.api.as_ref(), scope_id, fetched.object.epoch)
                .await
        };
        let seal_key = self.check_scope_result(scope_id, read_key_res).await?;
        let dek = {
            let place = ObjectPlace {
                scope_id,
                object_id: &object_id,
                epoch: fetched.object.epoch,
            };
            seal_key
                .unwrap_dek(place, wrapped_dek)
                .map_err(|error| error.to_string())?
        };

        let envelope = self
            .check_scope_result(
                scope_id,
                self.api.download_blob(&fetched.download_url).await,
            )
            .await?;

        let scope_owned = scope_id.to_owned();
        let object_owned = object_id.clone();
        let expected_hmac = fetched.object.content_hmac.clone();
        let plain = sikemux_base::runtime::spawn_blocking(move || -> Result<Vec<u8>, String> {
            open_chunked_envelope(
                &dek,
                &scope_owned,
                &object_owned,
                &envelope,
                Some(&expected_hmac),
            )
            .map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| format!("source blob decrypt task failed: {error}"))??;

        let _ = self.source_blob_cache.put(scope_id, content_sha256, &plain);
        Ok(Some(plain))
    }

    /// Hydrates Tier-1 Brain state (memory, decisions, living research topic cards, primary
    /// sources, boards/tasks, session/page pointers, and local FTS5 `cloud-search.sqlite3`) onto
    /// a freshly installed or wiped host.
    pub async fn hydrate_fresh_host(
        &self,
        scope_id: &str,
    ) -> Result<Option<HydrationReport>, String> {
        if self.is_scope_denied(scope_id) {
            return Err(format!("cloud state scope {scope_id} is denied"));
        }
        let mut local_meta = LocalCloudStateMeta::load(&self.data_dir);
        let scope_meta_key = self.meta_key(scope_id);

        if !scope_id.starts_with("personal:") {
            let pin = local_meta.kt_tails.get(&scope_meta_key).cloned();
            let kt_res = {
                let mut scopes = self.scopes.lock().await;
                scopes
                    .sync_kt_log(self.api.as_ref(), scope_id, pin.as_ref())
                    .await
                    .map(|_| ())
            };
            self.check_scope_result(scope_id, kt_res).await?;
        }

        let object_id = brain_object_id(scope_id);
        let obj_meta_key = self.meta_key(&object_id);
        let Some(fetched) = self
            .check_scope_result(scope_id, self.api.get_object(&object_id).await)
            .await?
        else {
            return Ok(None);
        };
        let Some(wrapped_dek) = fetched.object.wrapped_dek.as_deref() else {
            return Ok(None);
        };

        let read_key_res = {
            let mut scopes = self.scopes.lock().await;
            scopes
                .read_key_for_epoch(self.api.as_ref(), scope_id, fetched.object.epoch)
                .await
        };
        let seal_key = self.check_scope_result(scope_id, read_key_res).await?;
        let (dek, kt_tails) = {
            let scopes = self.scopes.lock().await;
            let place = ObjectPlace {
                scope_id,
                object_id: &object_id,
                epoch: fetched.object.epoch,
            };
            let dek = seal_key
                .unwrap_dek(place, wrapped_dek)
                .map_err(|error| error.to_string())?;
            (dek, scopes.kt_tails())
        };

        let envelope = self
            .check_scope_result(
                scope_id,
                self.api.download_blob(&fetched.download_url).await,
            )
            .await?;

        let data_dir = self.data_dir.clone();
        let server_id = self.server_id.clone();
        let cache_base = self.effective_mirror_cache_base();
        let scope_owned = scope_id.to_owned();
        let scope_kind = Self::scope_kind(scope_id);
        let redactor = self.redactor_for(scope_id);
        let object_owned = object_id.clone();
        let expected_hmac = fetched.object.content_hmac.clone();

        let (report, plain_sha256) = sikemux_base::runtime::spawn_blocking(
            move || -> Result<(HydrationReport, String), String> {
                let plain_zst = open_chunked_envelope(
                    &dek,
                    &scope_owned,
                    &object_owned,
                    &envelope,
                    Some(&expected_hmac),
                )
                .map_err(|error| error.to_string())?;
                let snapshot = BrainSnapshot::decode_zstd(&plain_zst)?;
                let report = hydrate_brain(&data_dir, &snapshot)?;
                if !report.dirty_scopes.is_empty() {
                    let _ = crate::server::memory::mirror::sync_dirty_scopes_from_db_in(
                        &data_dir,
                        &cache_base,
                        &server_id,
                        &report.dirty_scopes,
                    );
                } else {
                    let _ = crate::server::memory::mirror::sync_all_scopes_from_db_in(
                        &data_dir,
                        &cache_base,
                        &server_id,
                    );
                }
                let post_snap = capture_brain_for_server(
                    &data_dir,
                    &server_id,
                    &scope_owned,
                    scope_kind,
                    &redactor,
                )?;
                let sha = sha256_hex(&post_snap.content_bytes()?);
                Ok((report, sha))
            },
        )
        .await
        .map_err(|error| format!("brain hydrate task failed: {error}"))??;

        local_meta
            .brain_hashes
            .insert(scope_meta_key.clone(), plain_sha256);
        local_meta
            .last_pulled_brain_hmac
            .insert(scope_meta_key, fetched.object.content_hmac);
        local_meta
            .object_versions
            .insert(obj_meta_key, fetched.object.version);
        self.extend_kt_tails(&mut local_meta, kt_tails);
        local_meta
            .save(&self.data_dir)
            .map_err(|error| format!("save cloud-state.json: {error}"))?;

        Ok(Some(report))
    }

    /// Appends one hot-turn delta to a chat's Tier-2 archive object after folding and secret
    /// redaction. Ensures the base archive object exists so deltas share its `ObjectDek`.
    pub async fn append_chat_turn_delta(
        &self,
        scope_id: &str,
        chat_id: &str,
        seq: u64,
        events: &[ChatEvent],
    ) -> Result<DeltaSyncOutcome, String> {
        if self.policy.local_only_transcripts {
            return Ok(DeltaSyncOutcome::SkippedLocalOnly);
        }

        let naming_key = self.blob_naming_key(scope_id).await;
        let redactor = self.redactor_for(scope_id);
        let events_owned = events.to_vec();

        let folded = sikemux_base::runtime::spawn_blocking(
            move || -> Result<super::archive::Archive, String> {
                let mut raw = Vec::new();
                for event in &events_owned {
                    let line = serde_json::to_vec(event)
                        .map_err(|error| format!("serialize turn event: {error}"))?;
                    raw.extend_from_slice(&line);
                    raw.push(b'\n');
                }
                fold_reader(Cursor::new(raw), &naming_key, &redactor)
                    .map_err(|error| format!("fold turn delta: {error}"))
            },
        )
        .await
        .map_err(|error| format!("fold delta task failed: {error}"))??;

        for blob in &folded.blobs {
            if !blob.local_only && !blob.data.is_empty() {
                self.upload_media_blob(scope_id, blob).await?;
            }
        }

        let object_id = chat_archive_object_id(scope_id, chat_id);
        let (epoch, dek) = self.ensure_archive_dek(scope_id, &object_id).await?;

        let sealed = dek
            .seal(&object_id, seq, &folded.bytes)
            .ok_or_else(|| "could not seal hot-turn delta".to_owned())?;
        let sealed_len = sealed.len();

        self.check_scope_result(
            scope_id,
            self.api
                .append_delta(
                    &object_id,
                    &CloudStateDeltaAppend {
                        seq: Some(seq),
                        epoch,
                        sealed_delta: STANDARD.encode(sealed),
                    },
                )
                .await,
        )
        .await?;

        Ok(DeltaSyncOutcome::Appended {
            object_id,
            seq,
            events: folded.stats.output_events as usize,
            bytes: sealed_len,
        })
    }

    /// Folds a chat history log on disk via Wave 1C's encoder + secret redactor, uploads any
    /// non-`localOnly` media blobs, and writes (or compacts) the chunked `AssetSeal` archive.
    pub async fn sync_chat_archive(
        &self,
        scope_id: &str,
        chat_id: &str,
        log_path: &Path,
        compacted_up_to_seq: u64,
    ) -> Result<ArchiveSyncOutcome, String> {
        if self.policy.local_only_transcripts {
            return Ok(ArchiveSyncOutcome::SkippedLocalOnly);
        }
        if is_forbidden_cloud_path(log_path) {
            return Err(format!(
                "refused to archive forbidden local path: {}",
                log_path.display()
            ));
        }

        let naming_key = self.blob_naming_key(scope_id).await;
        let redactor = self.redactor_for(scope_id);
        let path_owned = log_path.to_path_buf();

        let (archive, archive_sha) = sikemux_base::runtime::spawn_blocking(
            move || -> Result<(super::archive::Archive, String), String> {
                let archive = fold_log(&path_owned, &naming_key, &redactor)
                    .map_err(|error| format!("fold chat log: {error}"))?;
                let sha = sha256_hex(&archive.bytes);
                Ok((archive, sha))
            },
        )
        .await
        .map_err(|error| format!("fold chat task failed: {error}"))??;

        let object_id = chat_archive_object_id(scope_id, chat_id);
        let obj_meta_key = self.meta_key(&object_id);
        let mut local_meta = LocalCloudStateMeta::load(&self.data_dir);
        if compacted_up_to_seq == 0
            && local_meta.chat_last_digest.get(&obj_meta_key) == Some(&archive_sha)
        {
            return Ok(ArchiveSyncOutcome::SkippedUnchanged {
                object_id,
                sha256: archive_sha,
            });
        }

        let mut media_uploaded = 0usize;
        let mut local_only_skipped = 0usize;
        for blob in &archive.blobs {
            if blob.local_only {
                local_only_skipped += 1;
                continue;
            }
            if !blob.data.is_empty() {
                self.upload_media_blob(scope_id, blob).await?;
                media_uploaded += 1;
            }
        }

        let plain_bytes = archive.bytes;
        for attempt in 0..MAX_CAS_ATTEMPTS {
            let existing = self
                .check_scope_result(scope_id, self.api.get_object(&object_id).await)
                .await?;
            let has_existing = existing.is_some();
            let expected_version = existing.as_ref().map(|obj| obj.object.version).unwrap_or(0);

            let (epoch, seal_key, kt_tails) = self.write_key_for_scope(scope_id).await?;
            let place = ObjectPlace {
                scope_id,
                object_id: &object_id,
                epoch,
            };
            // Keep the existing ObjectDek within the same epoch so any hot deltas arriving above
            // `compacted_up_to_seq` stay decryptable alongside the compacted snapshot.
            let existing_same_epoch_dek = existing
                .as_ref()
                .filter(|obj| obj.object.epoch == epoch)
                .and_then(|obj| obj.object.wrapped_dek.as_deref())
                .and_then(|wrapped| seal_key.unwrap_dek(place, wrapped).ok());
            let dek = match existing_same_epoch_dek {
                Some(dek) => dek,
                None => ObjectDek::generate()
                    .ok_or_else(|| "could not generate ObjectDek for chat archive".to_owned())?,
            };
            let wrapped_dek = seal_key
                .wrap_dek(&dek, place)
                .map_err(|error| error.to_string())?;

            let scope_owned = scope_id.to_owned();
            let object_owned = object_id.clone();
            let plain_for_seal = plain_bytes.clone();
            let (envelope, content_hmac) = sikemux_base::runtime::spawn_blocking(
                move || -> Result<(Vec<u8>, String), String> {
                    seal_chunked_envelope(&dek, &scope_owned, &object_owned, &plain_for_seal)
                        .map_err(|error| error.to_string())
                },
            )
            .await
            .map_err(|error| format!("archive seal task failed: {error}"))??;

            let size_bytes = envelope.len() as u64;
            let ticket = match self
                .api
                .upload_start(&CloudStateObjectUploadStart {
                    object_id: Some(object_id.clone()),
                    scope_id: scope_id.to_owned(),
                    tier: CloudStateTier::Archive,
                    epoch,
                    size_bytes,
                    ttl_seconds: None,
                    expected_version: Some(expected_version),
                })
                .await
            {
                Ok(ticket) => ticket,
                Err(error) => {
                    if cloud_state_conflict(&error).is_some() && attempt + 1 < MAX_CAS_ATTEMPTS {
                        tokio::time::sleep(Duration::from_millis(25 * (1u64 << attempt))).await;
                        continue;
                    }
                    return Err(self.handle_core_error(scope_id, &error, true).await);
                }
            };

            self.check_scope_result_mode(
                scope_id,
                self.api.upload_blob(&ticket.upload_url, envelope).await,
                true,
            )
            .await?;

            let commit_res = if compacted_up_to_seq > 0 && has_existing {
                self.api
                    .compact_object(
                        &object_id,
                        &CloudStateCompactRequest {
                            upload_id: ticket.upload_id,
                            epoch,
                            wrapped_dek,
                            content_hmac,
                            up_to_seq: compacted_up_to_seq,
                            expected_version: Some(expected_version),
                        },
                    )
                    .await
                    .map(|compacted| {
                        (
                            compacted.object.epoch,
                            compacted.object.version,
                            compacted.compacted_deltas,
                        )
                    })
            } else {
                self.api
                    .upload_commit(
                        &object_id,
                        &CloudStateObjectUploadCommit {
                            upload_id: ticket.upload_id,
                            wrapped_dek,
                            content_hmac,
                            ttl_seconds: None,
                            no_expiry: None,
                            expected_version: Some(expected_version),
                        },
                    )
                    .await
                    .map(|committed| (committed.epoch, committed.version, 0u64))
            };

            match commit_res {
                Ok((final_epoch, final_version, deltas_pruned)) => {
                    local_meta
                        .chat_last_digest
                        .insert(obj_meta_key.clone(), archive_sha);
                    local_meta
                        .object_versions
                        .insert(obj_meta_key.clone(), final_version);
                    if compacted_up_to_seq > 0 {
                        local_meta
                            .chat_compacted_seq
                            .insert(obj_meta_key, compacted_up_to_seq);
                    }
                    self.extend_kt_tails(&mut local_meta, kt_tails);
                    local_meta
                        .save(&self.data_dir)
                        .map_err(|error| format!("save cloud-state.json: {error}"))?;

                    return Ok(ArchiveSyncOutcome::Uploaded {
                        object_id,
                        epoch: final_epoch,
                        media_uploaded,
                        local_only_skipped,
                        archive_bytes: size_bytes as usize,
                        compacted_up_to_seq,
                        deltas_pruned,
                    });
                }
                Err(error) => {
                    if cloud_state_conflict(&error).is_some() && attempt + 1 < MAX_CAS_ATTEMPTS {
                        tokio::time::sleep(Duration::from_millis(25 * (1u64 << attempt))).await;
                        continue;
                    }
                    return Err(self.handle_core_error(scope_id, &error, true).await);
                }
            }
        }

        Err(format!(
            "cloud state archive CAS conflict persisted after {MAX_CAS_ATTEMPTS} attempts"
        ))
    }

    /// Pulls and decrypts a historical chat archive on demand (including any uncompacted hot-turn
    /// deltas and referenced non-`localOnly` media blobs), reconstructing `oldText`/`newText` from
    /// Wave 1C `unifiedDiff` blocks. Optionally caches the restored `.jsonl.zst` locally.
    pub async fn restore_chat_on_demand(
        &self,
        scope_id: &str,
        chat_id: &str,
        cache_locally: bool,
    ) -> Result<Option<RestoredChat>, String> {
        let object_id = chat_archive_object_id(scope_id, chat_id);
        let Some(fetched) = self
            .check_scope_result(scope_id, self.api.get_object(&object_id).await)
            .await?
        else {
            return Ok(None);
        };
        let Some(wrapped_dek) = fetched.object.wrapped_dek.as_deref() else {
            return Ok(None);
        };

        let read_key_res = {
            let mut scopes = self.scopes.lock().await;
            scopes
                .read_key_for_epoch(self.api.as_ref(), scope_id, fetched.object.epoch)
                .await
        };
        let seal_key = self.check_scope_result(scope_id, read_key_res).await?;
        let dek = {
            let place = ObjectPlace {
                scope_id,
                object_id: &object_id,
                epoch: fetched.object.epoch,
            };
            seal_key
                .unwrap_dek(place, wrapped_dek)
                .map_err(|error| error.to_string())?
        };

        let envelope = self
            .api
            .download_blob(&fetched.download_url)
            .await
            .map_err(|error| error.to_string())?;

        let archive_plain = open_chunked_envelope(
            &dek,
            scope_id,
            &object_id,
            &envelope,
            Some(&fetched.object.content_hmac),
        )
        .map_err(|error| error.to_string())?;

        let mut deltas = self
            .api
            .list_deltas(&object_id, None)
            .await
            .map_err(|error| error.to_string())?
            .deltas;
        sikemux_base::sort::by_key(&mut deltas, |delta| delta.seq);

        let mut delta_plains = Vec::with_capacity(deltas.len());
        for delta in &deltas {
            let ciphertext = STANDARD
                .decode(&delta.sealed_delta)
                .map_err(|error| format!("decode delta {}: {error}", delta.seq))?;
            let plain = dek
                .open(&object_id, delta.seq, &ciphertext)
                .ok_or_else(|| format!("could not decrypt delta {}", delta.seq))?;
            delta_plains.push(plain);
        }

        // First pass without media blobs discovers which externalized non-localOnly blobs to pull.
        let initial = restore_archive(
            (!archive_plain.is_empty()).then_some(archive_plain.as_slice()),
            &delta_plains,
            &HashMap::new(),
        )
        .map_err(|error| format!("restore archive pass: {error}"))?;
        let needed_blobs = referenced_media_blob_ids(&initial.events);

        let mut blobs = HashMap::with_capacity(needed_blobs.len());
        for blob_id in needed_blobs {
            if let Some(bytes) = self.download_media_blob(scope_id, &blob_id).await? {
                blobs.insert(blob_id, bytes);
            }
        }

        let restored = sikemux_base::runtime::spawn_blocking(move || {
            restore_archive(
                (!archive_plain.is_empty()).then_some(archive_plain.as_slice()),
                &delta_plains,
                &blobs,
            )
            .map_err(|error| format!("restore archive with media: {error}"))
        })
        .await
        .map_err(|error| format!("restore task failed: {error}"))??;

        if cache_locally {
            let encoded = encode_restored_log_zst(&restored.events)
                .map_err(|error| format!("encode cached chat log: {error}"))?;
            let target = self
                .data_dir
                .join("chat-history")
                .join(format!("{chat_id}.jsonl.zst"));
            write_atomic(&target, &encoded, true)
                .map_err(|error| format!("cache restored chat log: {error}"))?;
        }

        Ok(Some(restored))
    }

    /// Crypto-shreds a chat archive immediately on the server (`wrapped_dek` cleared, blob + deltas
    /// deleted) and clears its local sync digest.
    pub async fn delete_chat_archive(
        &self,
        scope_id: &str,
        chat_id: &str,
    ) -> Result<CloudStateObjectDeleteResult, String> {
        let object_id = chat_archive_object_id(scope_id, chat_id);
        let result = self
            .api
            .delete_object(&object_id)
            .await
            .map_err(|error| error.to_string())?;
        let obj_meta_key = self.meta_key(&object_id);
        let mut meta = LocalCloudStateMeta::load(&self.data_dir);
        meta.chat_last_digest.remove(&obj_meta_key);
        meta.chat_compacted_seq.remove(&obj_meta_key);
        meta.object_versions.remove(&obj_meta_key);
        let _ = meta.save(&self.data_dir);
        Ok(result)
    }

    async fn ensure_archive_dek(
        &self,
        scope_id: &str,
        object_id: &str,
    ) -> Result<(u32, ObjectDek), String> {
        if let Some(existing) = self
            .api
            .get_object(object_id)
            .await
            .map_err(|error| error.to_string())?
        {
            if let Some(wrapped_dek) = existing.object.wrapped_dek.as_deref() {
                let mut scopes = self.scopes.lock().await;
                let seal_key = scopes
                    .read_key_for_epoch(self.api.as_ref(), scope_id, existing.object.epoch)
                    .await
                    .map_err(|error| error.to_string())?;
                let place = ObjectPlace {
                    scope_id,
                    object_id,
                    epoch: existing.object.epoch,
                };
                let dek = seal_key
                    .unwrap_dek(place, wrapped_dek)
                    .map_err(|error| error.to_string())?;
                return Ok((existing.object.epoch, dek));
            }
        }

        // Seed an empty initial archive object so hot deltas attach cleanly before compaction.
        let (epoch, seal_key, _) = self.write_key_for_scope(scope_id).await?;
        let dek = ObjectDek::generate()
            .ok_or_else(|| "could not generate ObjectDek for archive bootstrap".to_owned())?;
        let place = ObjectPlace {
            scope_id,
            object_id,
            epoch,
        };
        let wrapped_dek = seal_key
            .wrap_dek(&dek, place)
            .map_err(|error| error.to_string())?;

        let (envelope, content_hmac) = seal_chunked_envelope(&dek, scope_id, object_id, &[])
            .map_err(|error| error.to_string())?;
        let size_bytes = envelope.len() as u64;

        let ticket = match self
            .api
            .upload_start(&CloudStateObjectUploadStart {
                object_id: Some(object_id.to_owned()),
                scope_id: scope_id.to_owned(),
                tier: CloudStateTier::Archive,
                epoch,
                size_bytes,
                ttl_seconds: None,
                expected_version: Some(0),
            })
            .await
        {
            Ok(ticket) => ticket,
            Err(error) => {
                if cloud_state_conflict(&error).is_some() {
                    if let Some(existing) = self
                        .check_scope_result(scope_id, self.api.get_object(object_id).await)
                        .await?
                    {
                        if let Some(wrapped) = existing.object.wrapped_dek.as_deref() {
                            let mut scopes = self.scopes.lock().await;
                            let read_key = scopes
                                .read_key_for_epoch(
                                    self.api.as_ref(),
                                    scope_id,
                                    existing.object.epoch,
                                )
                                .await
                                .map_err(|e| e.to_string())?;
                            let winner_dek = read_key
                                .unwrap_dek(
                                    ObjectPlace {
                                        scope_id,
                                        object_id,
                                        epoch: existing.object.epoch,
                                    },
                                    wrapped,
                                )
                                .map_err(|e| e.to_string())?;
                            return Ok((existing.object.epoch, winner_dek));
                        }
                    }
                }
                return Err(self.handle_core_error(scope_id, &error, true).await);
            }
        };

        self.check_scope_result_mode(
            scope_id,
            self.api.upload_blob(&ticket.upload_url, envelope).await,
            true,
        )
        .await?;

        match self
            .api
            .upload_commit(
                object_id,
                &CloudStateObjectUploadCommit {
                    upload_id: ticket.upload_id,
                    wrapped_dek,
                    content_hmac,
                    ttl_seconds: None,
                    no_expiry: None,
                    expected_version: Some(0),
                },
            )
            .await
        {
            Ok(_) => Ok((epoch, dek)),
            Err(error) => {
                if cloud_state_conflict(&error).is_some() {
                    if let Some(existing) = self
                        .check_scope_result(scope_id, self.api.get_object(object_id).await)
                        .await?
                    {
                        if let Some(wrapped) = existing.object.wrapped_dek.as_deref() {
                            let mut scopes = self.scopes.lock().await;
                            let read_key = scopes
                                .read_key_for_epoch(
                                    self.api.as_ref(),
                                    scope_id,
                                    existing.object.epoch,
                                )
                                .await
                                .map_err(|e| e.to_string())?;
                            let winner_dek = read_key
                                .unwrap_dek(
                                    ObjectPlace {
                                        scope_id,
                                        object_id,
                                        epoch: existing.object.epoch,
                                    },
                                    wrapped,
                                )
                                .map_err(|e| e.to_string())?;
                            return Ok((existing.object.epoch, winner_dek));
                        }
                    }
                }
                Err(self.handle_core_error(scope_id, &error, true).await)
            }
        }
    }

    async fn upload_media_blob(&self, scope_id: &str, blob: &ArchiveBlob) -> Result<(), String> {
        let object_id = media_blob_object_id(scope_id, &blob.id);
        if self
            .check_scope_result(scope_id, self.api.get_object(&object_id).await)
            .await?
            .is_some()
        {
            return Ok(());
        }

        let (epoch, seal_key, _) = self.write_key_for_scope(scope_id).await?;
        let dek = ObjectDek::generate()
            .ok_or_else(|| "could not generate ObjectDek for media blob".to_owned())?;
        let place = ObjectPlace {
            scope_id,
            object_id: &object_id,
            epoch,
        };
        let wrapped_dek = seal_key
            .wrap_dek(&dek, place)
            .map_err(|error| error.to_string())?;

        let (envelope, content_hmac) =
            seal_chunked_envelope(&dek, scope_id, &object_id, &blob.data)
                .map_err(|error| error.to_string())?;
        let size_bytes = envelope.len() as u64;

        let ticket = match self
            .api
            .upload_start(&CloudStateObjectUploadStart {
                object_id: Some(object_id.clone()),
                scope_id: scope_id.to_owned(),
                tier: CloudStateTier::Media,
                epoch,
                size_bytes,
                ttl_seconds: None,
                expected_version: Some(0),
            })
            .await
        {
            Ok(ticket) => ticket,
            Err(error) => {
                if cloud_state_conflict(&error).is_some_and(|c| c.current_version >= 1) {
                    return Ok(());
                }
                return Err(self.handle_core_error(scope_id, &error, true).await);
            }
        };

        self.check_scope_result_mode(
            scope_id,
            self.api.upload_blob(&ticket.upload_url, envelope).await,
            true,
        )
        .await?;

        match self
            .api
            .upload_commit(
                &object_id,
                &CloudStateObjectUploadCommit {
                    upload_id: ticket.upload_id,
                    wrapped_dek,
                    content_hmac,
                    ttl_seconds: None,
                    no_expiry: None,
                    expected_version: Some(0),
                },
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(error) => {
                if cloud_state_conflict(&error).is_some_and(|c| c.current_version >= 1) {
                    return Ok(());
                }
                Err(self.handle_core_error(scope_id, &error, true).await)
            }
        }
    }

    async fn download_media_blob(
        &self,
        scope_id: &str,
        blob_id: &str,
    ) -> Result<Option<Vec<u8>>, String> {
        let object_id = media_blob_object_id(scope_id, blob_id);
        let Some(fetched) = self
            .check_scope_result(scope_id, self.api.get_object(&object_id).await)
            .await?
        else {
            return Ok(None);
        };
        let Some(wrapped_dek) = fetched.object.wrapped_dek.as_deref() else {
            return Ok(None);
        };

        let read_key_res = {
            let mut scopes = self.scopes.lock().await;
            scopes
                .read_key_for_epoch(self.api.as_ref(), scope_id, fetched.object.epoch)
                .await
        };
        let seal_key = self.check_scope_result(scope_id, read_key_res).await?;
        let dek = {
            let place = ObjectPlace {
                scope_id,
                object_id: &object_id,
                epoch: fetched.object.epoch,
            };
            seal_key
                .unwrap_dek(place, wrapped_dek)
                .map_err(|error| error.to_string())?
        };

        let envelope = self
            .api
            .download_blob(&fetched.download_url)
            .await
            .map_err(|error| error.to_string())?;
        let plain = open_chunked_envelope(
            &dek,
            scope_id,
            &object_id,
            &envelope,
            Some(&fetched.object.content_hmac),
        )
        .map_err(|error| error.to_string())?;
        Ok(Some(plain))
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn is_watchable_state_path(path: &Path) -> bool {
    if is_forbidden_cloud_path(path) {
        return false;
    }
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if matches!(name, "cloud-state.json" | SEARCH_INDEX_FILE)
        || name.ends_with("-wal")
        || name.ends_with("-shm")
        || name.ends_with(".tmp")
    {
        return false;
    }
    true
}

/// Scans `<data_dir>/chat-history` for completed/idle logs whose mtime is older than
/// `archive_idle_debounce` and syncs any that changed since the last pass.
async fn sync_idle_chat_archives(engine: &CloudStateSyncEngine, scope_id: &str) {
    let history_dir = engine.data_dir().join("chat-history");
    let Ok(entries) = std::fs::read_dir(&history_dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || is_forbidden_cloud_path(&path) {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let chat_id = if let Some(stem) = name.strip_suffix(".jsonl.zst") {
            stem
        } else if let Some(stem) = name.strip_suffix(".jsonl") {
            stem
        } else {
            continue;
        };
        let is_idle = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|mtime| now.duration_since(mtime).ok())
            .is_some_and(|age| age >= engine.policy().archive_idle_debounce);
        if !is_idle {
            continue;
        }
        if let Err(error) = engine.sync_chat_archive(scope_id, chat_id, &path, 0).await {
            eprintln!("sikemux cloud-state: archive sync for {chat_id} deferred: {error}");
        }
    }
}

fn is_valid_cloud_scope_suffix(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

/// Summary of live in-memory Core stores refreshed after Cloud State hydration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LiveReloadSummary {
    pub memory_stores_reloaded: usize,
    pub boards_reloaded: usize,
    pub chat_goals_reloaded: usize,
    pub workspace_spaces_added: usize,
    pub workspace_projects_updated: usize,
}

/// Refreshes live in-memory Core state (`Memory`, `Boards`, and portable `Workspaces` metadata)
/// after `hydrate_brain` writes merged files to `data_dir`, without restarting or clobbering
/// host-local paths.
pub(crate) fn reload_hydrated_core_state(
    core: &crate::server::Core,
    data_dir: &Path,
    report: &HydrationReport,
) -> LiveReloadSummary {
    let mut summary = LiveReloadSummary::default();

    if report.memory_stores > 0
        || report.memory_entries > 0
        || report.research_topic_cards > 0
        || report.sources > 0
    {
        match crate::server::memory::Memory::reload_from_db(core) {
            Ok(stores) => summary.memory_stores_reloaded = stores,
            Err(error) => {
                eprintln!("sikemux cloud-state: live memory reload failed: {error}");
            }
        }
    }

    if !report.hydrated_boards.is_empty() {
        let boards_dir = data_dir.join("boards");
        for file_name in &report.hydrated_boards {
            let path = boards_dir.join(file_name);
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let Ok(mut val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                continue;
            };
            let key = val
                .get("project")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_owned();
            if key.is_empty() {
                continue;
            }
            if let Some(obj) = val.as_object_mut() {
                let foreign_folder = obj
                    .get("folder")
                    .and_then(|v| v.as_str())
                    .is_some_and(is_foreign_host_path);
                if foreign_folder {
                    obj.insert("folder".into(), serde_json::Value::String(String::new()));
                }
            }
            let exists_in_ram = {
                let state = core.boards().state.locked();
                state.boards.contains_key(&key)
            };
            if !exists_in_ram {
                let raw_folder = val.get("folder").and_then(|v| v.as_str()).unwrap_or("");
                let local_folder = if !raw_folder.is_empty() && !is_foreign_host_path(raw_folder) {
                    raw_folder.to_owned()
                } else if !is_foreign_host_path(&key) {
                    key.clone()
                } else {
                    String::new()
                };
                let mut state = core.boards().state.locked();
                state
                    .boards
                    .entry(key.clone())
                    .or_insert_with(|| crate::server::board::Board::empty(&key, &local_folder));
            }
            if crate::server::board::record::merge_in(core, &key, val).is_ok() {
                core.boards().wake.now();
                summary.boards_reloaded += 1;
            }
        }
    }

    if report.hydrated_chat_goals {
        summary.chat_goals_reloaded = core.boards().reload_chat_goals_from_disk();
        if summary.chat_goals_reloaded > 0 {
            core.boards().wake.now();
        }
    }

    if report.hydrated_workspace {
        let reloaded = core.workspaces().reload_portable_from_disk();
        summary.workspace_spaces_added = reloaded.spaces_added;
        summary.workspace_projects_updated = reloaded.projects_updated;
    }

    if summary.boards_reloaded > 0
        || summary.chat_goals_reloaded > 0
        || summary.workspace_spaces_added > 0
        || summary.workspace_projects_updated > 0
    {
        core.changed(What::View);
    }

    summary
}

pub(crate) fn discover_active_cloud_scopes(
    core: &crate::server::Core,
    server: &ServerContext,
    personal_scope: &str,
) -> Vec<String> {
    let mut scopes = Vec::new();
    let mut push_unique = |scope_id: String| {
        if !scopes.contains(&scope_id) {
            scopes.push(scope_id);
        }
    };

    push_unique(personal_scope.to_owned());

    let mut server_org_ids: BTreeSet<String> = BTreeSet::new();
    if let Some(orgs) = server.account.orgs() {
        for org in orgs {
            let raw = server.raw_org_id(&org.id).unwrap_or_else(|| org.id.clone());
            if !is_valid_cloud_scope_suffix(&raw) {
                continue;
            }
            let canonical = server.canonical_org_id(&raw);
            server_org_ids.insert(org.id.clone());
            server_org_ids.insert(raw.clone());
            server_org_ids.insert(canonical.clone());

            // Guests do not hold org-wide scope access; skip `org:<raw>` so they never enter
            // a 403 wipe/retry loop and sync only their granted `project:<raw>:<proj>` scopes.
            if org.role != sikemux_view::device::OrgRole::Guest {
                push_unique(format!("org:{raw}"));
            }

            // Discover active EE org projects for this org from the cached org catalog.
            for project in core.org_catalog_sync().cached_projects(&canonical) {
                if project.status == sikemux_calls::org_catalog::OrgProjectStatus::Active
                    && is_valid_cloud_scope_suffix(&project.id)
                {
                    push_unique(org_project_scope_id(&raw, &project.id));
                }
            }
        }
    }

    // Also include active org projects linked on open workspaces belonging to this server.
    for project in core.workspaces().projects() {
        let Some(link) = project.org_project.as_ref() else {
            continue;
        };
        if link.org_sync_state != sikemux_view::org_catalog::OrgSyncState::Active {
            continue;
        }
        if !is_valid_cloud_scope_suffix(&link.org_project_id) {
            continue;
        }
        let raw_org = if let Some((owning_server, raw)) = core.servers().for_org_str(&link.org_id) {
            if owning_server.server_id != server.server_id {
                continue;
            }
            raw.into_inner()
        } else if server_org_ids.contains(&link.org_id) {
            server
                .raw_org_id(&link.org_id)
                .unwrap_or_else(|| link.org_id.clone())
        } else {
            continue;
        };
        if is_valid_cloud_scope_suffix(&raw_org) {
            push_unique(org_project_scope_id(&raw_org, &link.org_project_id));
        }
    }

    let is_primary = server.server_id == core.servers().primary().server_id;
    for space in core.workspaces().spaces() {
        if !is_valid_cloud_scope_suffix(&space.id) {
            continue;
        }
        let belongs_here = match space.org_id.as_deref() {
            Some(org_id) => {
                server_org_ids.contains(org_id)
                    || server
                        .raw_org_id(org_id)
                        .is_some_and(|raw| server_org_ids.contains(&raw))
            }
            None => is_primary,
        };
        if belongs_here {
            push_unique(format!("space:{}", space.id));
        }
    }

    scopes
}

/// Event-driven, debounced background sync daemon spawned by `sikemux-core`.
/// Runs strictly off hot paths: never blocks streaming chats, typing, or terminal output.
pub(crate) async fn serve(core: Arc<crate::server::Core>, data_dir: PathBuf) {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(8);
    let _watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(event) = res {
            let relevant = matches!(
                event.kind,
                EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
            ) && event.paths.iter().any(|p| is_watchable_state_path(p));
            if relevant {
                let _ = tx.try_send(());
            }
        }
    })
    .and_then(|mut watcher| {
        watcher.watch(&data_dir, RecursiveMode::Recursive)?;
        Ok(watcher)
    })
    .ok();

    let mut shutdown = core.shutdown().subscribe();
    let mut sweep = tokio::time::interval(BACKGROUND_SWEEP_INTERVAL);
    sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut hydrated_scopes: BTreeSet<String> = BTreeSet::new();
    let mut denied_scopes: HashMap<String, Instant> = HashMap::new();
    let mut write_denied_scopes: HashMap<String, Instant> = HashMap::new();

    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            _ = sweep.tick() => {}
            Some(()) = rx.recv() => {
                // Coalesce rapid bursts of SQLite/JSON writes before running a sync pass.
                tokio::time::sleep(DEFAULT_BRAIN_DEBOUNCE).await;
                while rx.try_recv().is_ok() {}
            }
        }

        let now = Instant::now();
        denied_scopes.retain(|_, until| *until > now);
        write_denied_scopes.retain(|_, until| *until > now);

        let mut servers = core.servers().list();
        if servers.is_empty() {
            servers.push(core.servers().primary());
        }

        for server in servers {
            if server.remote.signed_in_api().is_none() {
                continue;
            }
            let Some(user_id) = server.remote.owner() else {
                continue;
            };

            let api: Arc<dyn CloudStateApi> = Arc::new(HttpCloudStateClient::new(server.clone()));
            let session = match unlock_from_local_keychain(
                api.as_ref(),
                &SystemKeychainStore,
                server.server_id.as_str(),
                &user_id,
            )
            .await
            {
                Ok(Some(session)) => session,
                Ok(None) => continue,
                Err(error) => {
                    eprintln!("sikemux cloud-state: keychain unlock deferred: {error}");
                    continue;
                }
            };

            let personal_scope = session.personal_scope_id();
            let active_scopes = discover_active_cloud_scopes(&core, &server, &personal_scope);
            let meta = LocalCloudStateMeta::load(&data_dir);
            let policy = SyncPolicy {
                local_only_transcripts: meta.local_only_transcripts,
                ..SyncPolicy::default()
            };
            let engine = CloudStateSyncEngine::new(
                api,
                ScopeKeyManager::new(session),
                data_dir.clone(),
                policy,
            )
            .with_server_id(server.server_id.as_str());

            for scope_id in &active_scopes {
                let scope_key = format!("{}|{scope_id}", server.server_id.as_str());
                if denied_scopes.contains_key(&scope_key) {
                    continue;
                }
                let is_personal = scope_id == &personal_scope;
                let needs_fresh_hydration = is_personal
                    && !hydrated_scopes.contains(&scope_key)
                    && !data_dir.join("memory.sqlite3").exists()
                    && !data_dir.join(SEARCH_INDEX_FILE).exists();

                if needs_fresh_hydration {
                    match engine.hydrate_fresh_host(scope_id).await {
                        Ok(Some(report)) => {
                            reload_hydrated_core_state(&core, &data_dir, &report);
                            hydrated_scopes.insert(scope_key.clone());
                            continue;
                        }
                        Ok(None) => {
                            hydrated_scopes.insert(scope_key.clone());
                        }
                        Err(error) => {
                            if engine.is_scope_denied(scope_id) {
                                denied_scopes
                                    .insert(scope_key, Instant::now() + DENIED_SCOPE_COOLDOWN);
                            }
                            eprintln!(
                                "sikemux cloud-state: fresh-host hydration for {scope_id} deferred: {error}"
                            );
                            continue;
                        }
                    }
                } else {
                    hydrated_scopes.insert(scope_key.clone());
                }

                // Pull-before-push with deterministic merge, live RAM reload, and dirty mirror sync.
                match engine.pull_and_merge_brain(scope_id).await {
                    Ok(PullMergeOutcome::Merged { report, .. }) => {
                        reload_hydrated_core_state(&core, &data_dir, &report);
                    }
                    Ok(_) => {}
                    Err(error) => {
                        if engine.is_scope_denied(scope_id) {
                            denied_scopes
                                .insert(scope_key.clone(), Instant::now() + DENIED_SCOPE_COOLDOWN);
                            eprintln!(
                                "sikemux cloud-state: pull/merge for {scope_id} denied: {error}"
                            );
                            continue;
                        }
                        eprintln!(
                            "sikemux cloud-state: pull/merge for {scope_id} deferred: {error}"
                        );
                    }
                }
                if write_denied_scopes.contains_key(&scope_key) {
                    continue;
                }
                match engine.sync_brain(scope_id).await {
                    Ok(BrainSyncOutcome::Uploaded {
                        merged_report: Some(report),
                        ..
                    }) => {
                        reload_hydrated_core_state(&core, &data_dir, &report);
                    }
                    Ok(BrainSyncOutcome::Uploaded { cas_retries, .. }) if cas_retries > 0 => {
                        let _ = crate::server::memory::Memory::reload_from_db(&core);
                    }
                    Ok(_) => {}
                    Err(error) => {
                        if engine.is_scope_denied(scope_id) {
                            denied_scopes
                                .insert(scope_key.clone(), Instant::now() + DENIED_SCOPE_COOLDOWN);
                            eprintln!(
                                "sikemux cloud-state: brain sync for {scope_id} denied: {error}"
                            );
                            continue;
                        }
                        if engine.is_write_denied(scope_id) {
                            write_denied_scopes
                                .insert(scope_key.clone(), Instant::now() + DENIED_SCOPE_COOLDOWN);
                            continue;
                        }
                        eprintln!(
                            "sikemux cloud-state: brain sync for {scope_id} deferred: {error}"
                        );
                    }
                }
                if let Err(error) = engine.sync_source_blobs(scope_id).await {
                    if engine.is_scope_denied(scope_id) {
                        denied_scopes.insert(scope_key, Instant::now() + DENIED_SCOPE_COOLDOWN);
                    } else if engine.is_write_denied(scope_id) {
                        write_denied_scopes
                            .insert(scope_key, Instant::now() + DENIED_SCOPE_COOLDOWN);
                    }
                    eprintln!(
                        "sikemux cloud-state: source blob sync for {scope_id} deferred: {error}"
                    );
                }
            }

            sync_idle_chat_archives(&engine, &personal_scope).await;
        }
    }
}
