use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Git;

pub const HANDOFF_REF_PREFIX: &str = "refs/sikemux/handoff/";
const MAX_TOUCHED_FILES: usize = 64;
const MAX_PATCH_BYTES: usize = 6 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatonGitSnapshot {
    pub repo_root: String,
    pub ref_name: String,
    pub commit: String,
    pub base_commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub dirty: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub touched_files: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub inside: String,
}

struct ScratchFile(PathBuf);

impl ScratchFile {
    fn new(kind: &str) -> Self {
        Self(std::env::temp_dir().join(format!(
            "sikemux-baton-{kind}-{}",
            uuid::Uuid::new_v4().simple()
        )))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub fn valid_baton_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub fn shadow_ref_name(baton_id: &str) -> Result<String, String> {
    if !valid_baton_id(baton_id) {
        return Err(format!("invalid baton id: {baton_id}"));
    }
    Ok(format!("{HANDOFF_REF_PREFIX}{baton_id}"))
}

fn relative_inside(cwd: &Path, repo_root: &Path) -> String {
    let direct = cwd.strip_prefix(repo_root).ok();
    let canonical = || {
        let cwd = sikemux_process::files::real_path(cwd).ok()?;
        let root = sikemux_process::files::real_path(repo_root).ok()?;
        cwd.strip_prefix(root).ok().map(Path::to_path_buf)
    };
    let rel = direct.map(Path::to_path_buf).or_else(canonical);
    rel.filter(|path| !path.as_os_str().is_empty())
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn create_shadow_snapshot(
    cwd: &Path,
    baton_id: &str,
    message: &str,
) -> Result<Option<BatonGitSnapshot>, String> {
    let ref_name = shadow_ref_name(baton_id)?;
    let Ok(repo_root_str) =
        Git::quick(cwd).trimmed(&["rev-parse", "--path-format=absolute", "--show-toplevel"])
    else {
        return Ok(None);
    };
    if repo_root_str.is_empty() {
        return Ok(None);
    }
    let repo_root = PathBuf::from(&repo_root_str);
    let Ok(base_commit) =
        Git::quick(&repo_root).trimmed(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
    else {
        return Ok(None);
    };
    if base_commit.is_empty() {
        return Ok(None);
    }
    let head_tree = Git::quick(&repo_root)
        .trimmed(&["rev-parse", "--verify", "--quiet", "HEAD^{tree}"])
        .unwrap_or_default();
    let branch = Git::quick(&repo_root)
        .trimmed(&["symbolic-ref", "--quiet", "--short", "HEAD"])
        .ok()
        .filter(|name| !name.is_empty());

    let index_path = Git::quick(&repo_root).trimmed(&[
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        "index",
    ])?;
    let scratch_index = ScratchFile::new("index");
    if Path::new(&index_path).exists() {
        std::fs::copy(&index_path, scratch_index.path())
            .map_err(|error| format!("could not copy git index: {error}"))?;
    }

    Git::slow(&repo_root)
        .index(scratch_index.path())
        .trimmed(&["add", "--all"])?;

    let touched_raw = Git::slow(&repo_root)
        .index(scratch_index.path())
        .text(&["diff", "--cached", "--name-only", "HEAD"])
        .unwrap_or_default();
    let touched_files: Vec<String> = touched_raw
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(MAX_TOUCHED_FILES)
        .map(str::to_owned)
        .collect();

    let tree_oid = Git::slow(&repo_root)
        .index(scratch_index.path())
        .trimmed(&["write-tree"])?;

    let dirty = !tree_oid.is_empty() && tree_oid != head_tree;
    let commit = if dirty {
        let note = if message.trim().is_empty() {
            format!("Sikemux baton snapshot {baton_id}")
        } else {
            message.trim().to_owned()
        };
        Git::quick(&repo_root)
            .config("commit.gpgsign", "false")
            .env("GIT_AUTHOR_NAME", "Sikemux Baton")
            .env("GIT_AUTHOR_EMAIL", "baton@sikemux.local")
            .env("GIT_COMMITTER_NAME", "Sikemux Baton")
            .env("GIT_COMMITTER_EMAIL", "baton@sikemux.local")
            .trimmed(&["commit-tree", &tree_oid, "-p", &base_commit, "-m", &note])?
    } else {
        base_commit.clone()
    };

    Git::quick(&repo_root).trimmed(&["update-ref", &ref_name, &commit])?;

    Ok(Some(BatonGitSnapshot {
        repo_root: repo_root_str,
        ref_name,
        commit,
        base_commit,
        branch,
        dirty,
        touched_files,
        inside: relative_inside(cwd, &repo_root),
    }))
}

pub fn has_commit_or_ref(repo_root: &Path, rev: &str) -> bool {
    if rev.starts_with('-') || rev.is_empty() {
        return false;
    }
    Git::quick(repo_root)
        .trimmed(&[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ])
        .is_ok()
}

pub fn diff_patch_from_shadow(
    repo_root: &Path,
    base_commit: &str,
    snapshot_commit: &str,
) -> Result<Option<String>, String> {
    if base_commit.is_empty() || snapshot_commit.is_empty() || base_commit == snapshot_commit {
        return Ok(None);
    }
    let patch_file = ScratchFile::new("patch");
    let output = format!("--output={}", patch_file.path().display());
    Git::slow(repo_root).trimmed(&[
        "diff",
        "--binary",
        "--no-color",
        &output,
        base_commit,
        snapshot_commit,
    ])?;
    let text = std::fs::read_to_string(patch_file.path()).unwrap_or_default();
    if text.len() > MAX_PATCH_BYTES {
        return Err(format!(
            "baton changes come to {} MB, over the 6 MB cross-host transfer limit",
            text.len() / (1024 * 1024)
        ));
    }
    Ok((!text.trim().is_empty()).then_some(text))
}

pub fn reset_worktree_to_base(worktree: &Path, base_commit: &str) -> Result<(), String> {
    if base_commit.is_empty() || base_commit.starts_with('-') {
        return Ok(());
    }
    let parent = Git::quick(worktree)
        .trimmed(&["rev-parse", "--verify", "--quiet", "HEAD~1^{commit}"])
        .ok();
    if parent.as_deref() == Some(base_commit) {
        Git::quick(worktree).trimmed(&["reset", "--mixed", base_commit])?;
    }
    Ok(())
}

pub fn delete_shadow_ref(repo_root: &Path, ref_name: &str) -> Result<(), String> {
    if !ref_name.starts_with(HANDOFF_REF_PREFIX) {
        return Err(format!("refusing to delete non-handoff ref: {ref_name}"));
    }
    let _ = Git::quick(repo_root).trimmed(&["update-ref", "-d", ref_name]);
    Ok(())
}
