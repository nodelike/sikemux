use serde::{Deserialize, Serialize};
use sikemux_view::workspace::AgentWorktree;
use std::path::PathBuf;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeParams {
    pub agent_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRemovalInfo {
    pub branch: String,
    pub path: PathBuf,
    pub busy: bool,
    pub shared_with: Vec<String>,
    pub dirty_files: usize,
    pub unmerged_commits: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeReview {
    pub branch: String,
    pub path: PathBuf,
    pub summary: Option<String>,
    pub changed: Vec<String>,
    pub uncommitted: usize,
    pub tested: bool,
    pub passed: u64,
    pub failed: u64,
    pub url: Option<String>,
    pub failures: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveWorktreeParams {
    pub agent_id: String,
    #[serde(default)]
    pub discard_changes: bool,
    #[serde(default)]
    pub delete_branch: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRemoved {
    pub branch_deleted: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentWorktreeParams {
    pub agent_id: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<PathBuf>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MadeAgentWorktree {
    pub worktree: AgentWorktree,
    pub cwd: PathBuf,
    pub setup_error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncAllWorktreesParams {
    pub project: String,
    /// When true, skip any worker worktree with uncommitted local modifications.
    #[serde(default)]
    pub skip_dirty: bool,
    /// When true, include agents currently mid-turn; default false skips busy agents safely.
    #[serde(default)]
    pub include_busy: bool,
    /// When true, fast-forward/fetch origin before syncing worker worktrees.
    #[serde(default)]
    pub fetch: bool,
}
