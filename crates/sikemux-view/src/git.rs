use serde::{Deserialize, Serialize};

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DiffKind {
    Add,
    Mod,
    Del,
}

#[derive(Serialize)]
pub struct DiffHunk {
    pub kind: DiffKind,
    pub start: u32,
    pub end: u32,
}

/// A run of deleted lines followed by the lines that replaced them, both
/// 0-based. A pure insertion deletes nothing and a pure deletion adds nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub old_start: usize,
    pub old_len: usize,
    pub new_start: usize,
    pub new_len: usize,
}

impl Change {
    pub fn kind(&self) -> DiffKind {
        match (self.old_len, self.new_len) {
            (_, 0) => DiffKind::Del,
            (0, _) => DiffKind::Add,
            _ => DiffKind::Mod,
        }
    }
}

pub const ROW_CONTEXT: u8 = 0;
pub const ROW_ADDED: u8 = 1;
pub const ROW_DELETED: u8 = 2;
pub const ROW_HIDDEN: u8 = 3;

/// One row of a unified diff sent over IPC.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DiffRow(pub u8, pub u32, pub String);

/// What changed about a file on one side, as git's status letter says.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitChange {
    #[serde(rename = " ")]
    Unchanged,
    #[serde(rename = "M")]
    Modified,
    #[serde(rename = "A")]
    Added,
    #[serde(rename = "D")]
    Deleted,
    #[serde(rename = "R")]
    Renamed,
    #[serde(rename = "C")]
    Copied,
    #[serde(rename = "T")]
    TypeChanged,
    #[serde(rename = "U")]
    Unmerged,
    #[serde(rename = "?")]
    Untracked,
}

impl GitChange {
    pub fn of(letter: char) -> Self {
        match letter {
            ' ' => Self::Unchanged,
            'A' => Self::Added,
            'D' => Self::Deleted,
            'R' => Self::Renamed,
            'C' => Self::Copied,
            'T' => Self::TypeChanged,
            'U' => Self::Unmerged,
            '?' => Self::Untracked,
            _ => Self::Modified,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct GitFile {
    pub path: String,
    pub index: GitChange,
    pub worktree: GitChange,
}

impl GitFile {
    pub fn is_staged(&self) -> bool {
        !matches!(self.index, GitChange::Unchanged | GitChange::Untracked)
    }

    pub fn has_unstaged(&self) -> bool {
        self.worktree != GitChange::Unchanged
    }

    /// How the file reads once staged, before git has said so.
    pub fn staged(&self) -> Self {
        let mut moved = self.clone();
        if self.has_unstaged() {
            if !self.is_staged() {
                moved.index = match self.worktree {
                    GitChange::Untracked => GitChange::Added,
                    change => change,
                };
            }
            moved.worktree = GitChange::Unchanged;
        }
        moved
    }

    /// How the file reads once unstaged, before git has said so.
    pub fn unstaged(&self) -> Self {
        let mut moved = self.clone();
        if self.is_staged() {
            let worktree = if self.has_unstaged() {
                self.worktree
            } else if self.index == GitChange::Added {
                GitChange::Untracked
            } else {
                self.index
            };
            moved.index = match worktree {
                GitChange::Untracked => GitChange::Untracked,
                _ => GitChange::Unchanged,
            };
            moved.worktree = worktree;
        }
        moved
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct GitStatus {
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: i32,
    pub behind: i32,
    pub files: Vec<GitFile>,
}

impl GitStatus {
    pub fn clone_head(&self) -> Self {
        Self {
            branch: self.branch.clone(),
            upstream: self.upstream.clone(),
            ahead: self.ahead,
            behind: self.behind,
            files: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredRepo {
    pub path: String,
    pub name: String,
    pub branch: String,
    #[serde(default)]
    pub upstream: bool,
    pub ahead: i32,
    pub behind: i32,
    pub changes: usize,
}

/// The repository a project's Git views open on, and the repositories inside the project
/// folder when it is not one itself.
#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct ProjectRepo {
    /// None while the person has to pick among several.
    pub repo: Option<String>,
    pub repos: Option<Vec<DiscoveredRepo>>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct GitCommit {
    pub hash: String,
    pub full_hash: String,
    pub parents: Vec<String>,
    pub author: String,
    pub author_email: String,
    pub date: String,
    #[serde(skip)]
    pub time: i64,
    pub subject: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub footer: bool,
    pub refs: Vec<String>,
    pub unpushed: bool,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct GitCompare {
    /// Where the branch left its base; diffs are drawn from here.
    pub merge_base: String,
    pub files: Vec<GitCompareFile>,
    pub commits: Vec<GitCommit>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct GitCompareFile {
    pub path: String,
    /// `A`, `M`, `D` or `R`, as the status column shows it.
    pub status: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct BlameCommit {
    pub sha: String,
    pub short: String,
    pub author: String,
    pub author_email: String,
    pub time: String,
    pub timestamp: i64,
    pub summary: String,
    pub uncommitted: bool,
}

#[derive(Serialize, Deserialize, Default)]
pub struct GitBlame {
    pub commits: Vec<BlameCommit>,
    pub lines: Vec<u32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GitWorktree {
    pub path: String,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub reference: Option<String>,
    pub detached: bool,
    pub locked: bool,
    pub lock_reason: Option<String>,
    pub prunable: bool,
    pub prune_reason: Option<String>,
    pub bare: bool,
    pub current: bool,
    pub is_main: bool,
}
