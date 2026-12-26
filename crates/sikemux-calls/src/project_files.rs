use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// One local directory root indexed by a [`ProjectFiles`] snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFileRoot {
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Display prefix prepended to entries from this root in multi-root snapshots (e.g. `"api"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
}

impl ProjectFileRoot {
    /// Resolves a `ProjectFiles` entry belonging to this root to its absolute host path.
    pub fn resolve(&self, entry: &str) -> PathBuf {
        let rel = match self.prefix.as_deref() {
            Some(prefix) => entry
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_prefix('/'))
                .unwrap_or(entry),
            None => entry,
        };
        Path::new(&self.path).join(rel)
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFiles {
    pub scan_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed: Option<Vec<String>>,
    /// Ordered table of local roots indexed by this snapshot (`root_indices` indexes into this).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<ProjectFileRoot>,
    /// Parallel root index for each entry in `files`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_indices: Option<Vec<u16>>,
    /// Parallel root index for each entry in `added`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_root_indices: Option<Vec<u16>>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFilesParams {
    pub project: String,
    #[serde(default)]
    pub since: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEntriesParams {
    pub project: String,
    #[serde(default)]
    pub query: String,
    #[serde(default = "entries_shown")]
    pub limit: usize,
}

pub fn entries_shown() -> usize {
    8
}
