//! What leaves a host for the account's cloud state, shaped and scrubbed before it is sealed:
//! the folded chat archive and the search manifest each device indexes for itself.

mod archive;
pub(crate) mod brain;
mod collect;
mod diff;
mod index;
mod manifest;
mod redact;
mod restore;
mod source_blobs;
mod sync;
#[cfg(test)]
mod sync_tests;

pub use archive::{
    fold_log, fold_reader, read_archive, Archive, ArchiveBlob, ArchiveStats, EPHEMERAL_TTL_DAYS,
    TOOL_OUTPUT_CAP,
};
pub use brain::{
    capture_brain, hydrate_brain, is_forbidden_cloud_path, BrainSnapshot, HydrationReport,
    TriggerSyncState, BRAIN_SCHEMA_VERSION, SEARCH_INDEX_FILE,
};
pub use collect::{collect, prompt_records};
pub use index::{Hit, SearchIndex};
pub use manifest::{Delta, Manifest, Record, RecordKind};
pub use redact::{Redactor, Scope};
pub use restore::{
    apply_unified_diff, decode_delta_events, encode_restored_log_zst, expand_event_diffs,
    reconstruct_diff, referenced_media_blob_ids, restore_archive, ReconstructedDiff, RestoredChat,
};
pub use source_blobs::{
    SourceBlobCache, MAX_HOST_SOURCE_BLOB_CACHE_BYTES, MAX_SCOPE_SOURCE_BLOB_CACHE_BYTES,
};
pub(crate) use sync::serve;
pub use sync::{
    ArchiveSyncOutcome, BrainSyncOutcome, CloudStateSyncEngine, DeltaSyncOutcome, PullMergeOutcome,
    SourceBlobSyncOutcome, SyncPolicy,
};
