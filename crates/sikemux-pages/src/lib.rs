//! HTML pages kept in the data folder with local pictures/fonts inlined and media copied beside them.

mod assets;
mod build;
mod deliverables;
mod html;
mod lint;
mod markdown_page;
pub mod office;
mod ooxml;
mod share;
mod storage;

use serde::Serialize;

pub const FOLDER: &str = "pages";

pub(crate) const MIB: u64 = 1024 * 1024;
/// Under the 16 MiB wire limit so replies can always fetch the page.
pub const MAX_PAGE_BYTES: usize = 15 * MIB as usize;
/// Plaintext HTML budget that fits inside the accounts server's 25 MiB sealed base64url limit.
pub const MAX_SHARED_HTML_BYTES: usize = 19_600_000;
/// Self-contained HTML budget for remote device rendering (safe under the 16 MiB wire frame limit).
pub const MAX_STANDALONE_HTML_BYTES: usize = 10 * MIB as usize;
/// Maximum raw bytes returned by a single `pageAsset` chunk (~1.33 MiB base64 JSON).
pub const MAX_PAGE_ASSET_CHUNK_BYTES: u64 = MIB;
pub(crate) const MAX_TITLE_CHARS: usize = 120;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PageRef {
    pub id: String,
    pub title: String,
}

pub use assets::{read_lazy_html, read_page_asset, safe_relative, PageAssetChunk};
pub use build::{
    allowed_local_roots, allowed_page_roots, allowed_page_roots_with, build, build_preview,
    build_report, is_broad_folder, is_markdown_source, overwrite, overwrite_versioned, publish,
    read_prebuilt, refresh, refresh_versioned, BuiltPage, InlinedAsset, OverwriteResult,
};
pub use deliverables::{
    classify, extension_of, format_bytes, inspect_file, is_artifact_source, DeliverableKind,
    DeliverableMeta, InspectedDeliverable,
};
pub use html::{
    insert_head, markdown_in_theme, markdown_theme_script, network_closed, network_closed_lazy,
    prepare, text_excerpt, theme_rule, themed_panel, title,
};
pub use lint::{
    audit_markdown, audit_text, real_email_masked, PageLintWarning, WideTable,
    CODE_PATH_JARGON_MIN_DISTINCT, WALL_OF_TEXT_MIN_WORDS, WIDE_TABLE_MIN_COLUMNS,
};
pub use ooxml::strip_pptx_speaker_notes;
pub use share::{for_share, for_standalone, prepare_for_share, PreparedShare, ShareAsset};
pub use storage::{
    card_picture_file, compressed_file, gc_blobs, is_compressed_page, is_internal_page_url,
    is_page_id, keep_card_picture, media_folder, page_file, page_id_in_url, page_id_of,
    read_file_html, read_html, remove_page_files, source_file, write_compressed_html, written_in,
    written_in_file,
};

#[cfg(test)]
mod tests;
