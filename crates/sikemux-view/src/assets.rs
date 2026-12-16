//! Unified asset projection and anchored feedback thread types.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Canonical kind for an indexed artifact or promoted generated asset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    #[default]
    Artifact,
    Markdown,
    Html,
    Image,
    Screenshot,
    Recording,
    Video,
    Audio,
    Pdf,
    Deck,
    Workbook,
    Document,
    Table,
    PullRequest,
    Diff,
    File,
    PreviewUrl,
    BrowserTab,
    Simulator,
    Link,
    Evidence,
    Bundle,
    #[serde(other)]
    Unknown,
}

impl AssetKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Artifact => "artifact",
            Self::Markdown => "markdown",
            Self::Html => "html",
            Self::Image => "image",
            Self::Screenshot => "screenshot",
            Self::Recording => "recording",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Pdf => "pdf",
            Self::Deck => "deck",
            Self::Workbook => "workbook",
            Self::Document => "document",
            Self::Table => "table",
            Self::PullRequest => "pull_request",
            Self::Diff => "diff",
            Self::File => "file",
            Self::PreviewUrl => "preview_url",
            Self::BrowserTab => "browser_tab",
            Self::Simulator => "simulator",
            Self::Link => "link",
            Self::Evidence => "evidence",
            Self::Bundle => "bundle",
            Self::Unknown => "unknown",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "artifact" | "" => Self::Artifact,
            "markdown" | "md" => Self::Markdown,
            "html" | "htm" => Self::Html,
            "image" | "img" => Self::Image,
            "screenshot" => Self::Screenshot,
            "recording" => Self::Recording,
            "video" => Self::Video,
            "audio" => Self::Audio,
            "pdf" => Self::Pdf,
            "deck" | "slides" => Self::Deck,
            "workbook" | "spreadsheet" => Self::Workbook,
            "document" | "doc" => Self::Document,
            "table" => Self::Table,
            "pull_request" | "pr" => Self::PullRequest,
            "diff" => Self::Diff,
            "file" => Self::File,
            "preview_url" => Self::PreviewUrl,
            "browser_tab" => Self::BrowserTab,
            "simulator" => Self::Simulator,
            "link" => Self::Link,
            "evidence" => Self::Evidence,
            "bundle" => Self::Bundle,
            _ => Self::Unknown,
        }
    }

    pub fn from_path(path: &Path) -> Self {
        let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
            return Self::Artifact;
        };
        match ext.to_ascii_lowercase().as_str() {
            "md" | "markdown" | "mdx" => Self::Markdown,
            "html" | "htm" => Self::Html,
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "bmp" | "avif" => Self::Image,
            "mp4" | "mov" | "webm" | "mkv" | "m4v" => Self::Video,
            "mp3" | "wav" | "m4a" | "ogg" | "flac" | "aac" => Self::Audio,
            "pdf" => Self::Pdf,
            "pptx" | "ppt" | "key" | "odp" => Self::Deck,
            "xlsx" | "xls" | "csv" | "tsv" | "ods" => Self::Workbook,
            "docx" | "doc" | "rtf" | "odt" => Self::Document,
            _ => Self::File,
        }
    }

    /// True for kinds whose primary payload lives in the pages store rather than `source_path`.
    pub const fn is_stored_page(self) -> bool {
        matches!(self, Self::Artifact | Self::Markdown | Self::Html)
    }
}

/// Unified projection of an indexed artifact or promoted generated asset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetRef {
    pub id: String,
    pub title: String,
    pub project: String,
    pub agent: String,
    pub agent_id: String,
    pub shown_at: u64,
    pub version: u64,
    pub versions: u64,
    pub latest_id: String,
    pub version_group: String,
    pub starred: bool,
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_id: Option<i64>,
    pub asset_kind: AssetKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_meta_json: Option<String>,
    pub open_thread_count: u64,
    pub total_thread_count: u64,
}

/// Spatial, textual, or temporal coordinate anchored onto an asset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum AnchorTarget {
    MarkdownBlock {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        heading_slug: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block_index: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quote: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefix: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suffix: Option<String>,
    },
    ImagePin {
        x: f64,
        y: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<f64>,
    },
    VideoTime {
        start_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<f64>,
    },
    PdfRegion {
        page: u32,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
    UrlSelector {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selector: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text_hint: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        viewport_w: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        viewport_h: Option<u32>,
    },
    Asset,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorThreadStatus {
    #[default]
    Open,
    Resolved,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnchorNote {
    pub id: String,
    pub thread_id: String,
    pub author_id: String,
    pub author_name: String,
    pub author_kind: String,
    pub body: String,
    pub created_at: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnchorThread {
    pub id: String,
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_id: Option<i64>,
    pub asset_version: u64,
    pub target: AnchorTarget,
    pub status: AnchorThreadStatus,
    pub resolved: bool,
    pub created_by: String,
    pub created_by_name: String,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<AnchorNote>,
}
