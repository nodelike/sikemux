use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub struct FileListParams {
    pub dirs: Vec<String>,
    /// Where in each folder, sorted as answered, to start.
    #[serde(default)]
    pub from: usize,
}

/// One folder's entries, folders first then files, both by name. `total`
/// counts them all, so a client knows when `entries` stops short.
#[derive(Serialize, Deserialize)]
pub struct FileListing {
    pub dir: String,
    pub entries: Vec<FileEntry>,
    pub total: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dir: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignored: bool,
}

#[derive(Deserialize, Serialize)]
pub struct FileKindsParams {
    pub paths: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    File,
    Dir,
}

#[derive(Deserialize, Serialize)]
pub struct FileReadParams {
    pub path: String,
    /// The byte to start at, where the last piece ended.
    #[serde(default)]
    pub at: u64,
}

/// A piece of a text file. `next` is the byte after it; the piece that
/// reaches `size` carries the whole file's `version`, which a save names to
/// say what it replaces. `stamp` changes when the file does, so a client
/// reading it in pieces starts again when it moves under it.
#[derive(Serialize, Deserialize)]
pub struct FilePiece {
    pub text: String,
    pub next: u64,
    pub size: u64,
    pub stamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct FileReadTextParams {
    pub path: String,
    /// The most bytes the file may have, up to the read limit.
    pub limit: u64,
}

#[derive(Deserialize, Serialize)]
pub struct FileCopyIntoParams {
    pub from: String,
    pub dir: String,
}

#[derive(Deserialize, Serialize)]
pub struct FileWriteBytesParams {
    pub dir: String,
    pub name: String,
    pub base64: String,
}

#[derive(Deserialize, Serialize)]
pub struct FilePreviewParams {
    pub path: String,
}

/// What a file is, for a preview: its type, size and when it last changed,
/// in epoch milliseconds.
#[derive(Serialize, Deserialize)]
pub struct FilePreview {
    pub mime: String,
    pub size: u64,
    pub modified: u64,
}

#[derive(Deserialize, Serialize)]
pub struct FileBytesParams {
    pub path: String,
    #[serde(default)]
    pub at: u64,
    pub length: u64,
}

/// A piece of a file as base64, for a client that cannot read this host's
/// disk to show a picture or play media.
#[derive(Serialize, Deserialize)]
pub struct FileBytes {
    pub base64: String,
    pub size: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileWriteParams {
    pub path: String,
    pub text: String,
    /// The version the client read; the save is refused when the file on
    /// disk is no longer it.
    pub version: Option<String>,
    /// Refuse to replace anything already at `path`.
    #[serde(default)]
    pub new: bool,
    /// The save this piece continues.
    pub upload: Option<String>,
    /// More pieces follow this one.
    #[serde(default)]
    pub more: bool,
}

/// A finished save's `version`, or the `upload` the next piece names.
#[derive(Serialize, Deserialize)]
pub struct FileWritten {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct FileCreateParams {
    pub path: String,
    /// A folder rather than an empty file.
    #[serde(default)]
    pub dir: bool,
}

#[derive(Deserialize, Serialize)]
pub struct FileRenameParams {
    pub from: String,
    pub to: String,
}

#[derive(Deserialize, Serialize)]
pub struct FilePathParams {
    pub path: String,
}
