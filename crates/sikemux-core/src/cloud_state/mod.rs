//! What leaves a host for the account's cloud state, shaped and scrubbed before it is sealed:
//! the folded chat archive and the search manifest each device indexes for itself.

mod archive;
mod collect;
mod diff;
mod index;
mod manifest;
mod redact;

pub use archive::{
    fold_log, fold_reader, read_archive, Archive, ArchiveBlob, ArchiveStats, EPHEMERAL_TTL_DAYS,
    TOOL_OUTPUT_CAP,
};
pub use collect::{collect, prompt_records};
pub use index::{Hit, SearchIndex};
pub use manifest::{Delta, Manifest, Record, RecordKind};
pub use redact::{Redactor, Scope};
