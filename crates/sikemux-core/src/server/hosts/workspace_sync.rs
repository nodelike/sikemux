//! Non-git (`ws:<uuid>`) and 0-commit git workspace snapshot transfer + `blake3`-verified
//! `LandWorkspace` delta write-back between linked hosts.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Digest as _;
use sikemux_process::files;

use super::super::connection::blocking;
use super::super::parts::Parts;
use super::super::worktree::slug;
use super::super::Core;
use super::calls::{self as asks, params_of, HostAsk};
use super::code::{Checked, Code, Scratch};
use super::link::{Received, Refusal};
use super::mirror;
use super::name_of;
use super::team::{Role, Tree};
use crate::git::Git;

pub(crate) const MAX_SNAPSHOT_FILES: usize = 50_000;
pub(crate) const MAX_SNAPSHOT_COMPRESSED_BYTES: u64 = 250 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024 * 1024;
const ARCHIVE_MAGIC: &[u8; 8] = b"SMXWS001";
const IO_BUF_BYTES: usize = 64 * 1024;

const SKIP_DIRS: [&str; 7] = [
    ".git",
    "node_modules",
    "target",
    ".venv",
    "dist",
    ".next",
    ".sikemux",
];

const SKIP_FILES: [&str; 2] = [mirror::MIRROR_META_FILE, ".sikemux-snapshot.json"];
const SKIP_EXTENSIONS: [&str; 2] = ["dmg", "iso"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ManifestEntry {
    pub hash: String,
    pub size: u64,
    pub mode: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symlink_target: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Manifest {
    pub entries: BTreeMap<String, ManifestEntry>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveHeader {
    manifest: Manifest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArrivingWorkspace {
    pub agent_id: String,
    pub revision: String,
    pub count: usize,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub base_hashes: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub land: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PullWorkspaceParams {
    pub agent_id: String,
    pub revision: String,
}

/// Result of computing a worker's workspace delta against its unpacked baseline manifest.
pub(crate) struct BuiltDelta {
    pub revision: String,
    pub count: usize,
    pub base_hashes: BTreeMap<String, String>,
    pub deleted: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ApplyError {
    Conflict(Vec<String>),
    Other(String),
}

impl std::fmt::Display for ApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict(paths) => write!(
                f,
                "origin files changed since this worker started ({})",
                paths.join(", ")
            ),
            Self::Other(why) => f.write_str(why),
        }
    }
}

/// Deterministic `blake3` digest over a [`Manifest`].
pub(crate) fn manifest_digest(manifest: &Manifest) -> String {
    let mut hasher = blake3::Hasher::new();
    for (rel, entry) in &manifest.entries {
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        hasher.update(entry.hash.as_bytes());
        hasher.update(b"\0");
        hasher.update(&entry.size.to_le_bytes());
        hasher.update(&entry.mode.to_le_bytes());
        if let Some(target) = &entry.symlink_target {
            hasher.update(b"L");
            hasher.update(target.as_bytes());
        }
        hasher.update(b"\n");
    }
    hasher.finalize().to_hex().to_string()
}

/// Validates a relative archive path so extraction can never escape its destination folder.
pub(crate) fn validate_rel_path(rel: &str) -> Result<PathBuf, String> {
    if rel.is_empty() || rel.contains('\0') || rel.contains('\\') || rel.starts_with('/') {
        return Err(format!("unsafe workspace path: {rel}"));
    }
    let path = Path::new(rel);
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                let text = part
                    .to_str()
                    .ok_or_else(|| format!("non-UTF-8 workspace path: {rel}"))?;
                if text.is_empty() || text == "." || text == ".." {
                    return Err(format!("unsafe workspace path: {rel}"));
                }
                if normalized.as_os_str().is_empty() && text == ".git" {
                    return Err(format!("workspace archive must not touch .git: {rel}"));
                }
                normalized.push(part);
            }
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(format!("unsafe workspace path: {rel}"));
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(format!("empty workspace path: {rel}"));
    }
    Ok(normalized)
}

/// Validates a relative symlink target from `rel_path`, ensuring it stays inside the root folder.
pub(crate) fn validate_symlink_target(rel_path: &Path, target: &str) -> Result<(), String> {
    if target.is_empty()
        || target.contains('\0')
        || target.contains('\\')
        || target.starts_with('/')
    {
        return Err(format!(
            "unsafe symlink target {target} at {}",
            rel_path.display()
        ));
    }
    let target_path = Path::new(target);
    if target_path.is_absolute() {
        return Err(format!(
            "absolute symlink target {target} at {}",
            rel_path.display()
        ));
    }
    let mut stack: Vec<std::ffi::OsString> = rel_path
        .parent()
        .map(|parent| {
            parent
                .components()
                .filter_map(|c| match c {
                    Component::Normal(part) => Some(part.to_os_string()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    for component in target_path.components() {
        match component {
            Component::Normal(part) => stack.push(part.to_os_string()),
            Component::CurDir => {}
            Component::ParentDir => {
                if stack.pop().is_none() {
                    return Err(format!(
                        "symlink target {target} at {} escapes workspace root",
                        rel_path.display()
                    ));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "unsafe symlink target {target} at {}",
                    rel_path.display()
                ));
            }
        }
    }
    if stack
        .first()
        .is_some_and(|first| first == std::ffi::OsStr::new(".git"))
    {
        return Err(format!(
            "symlink target {target} at {} points into .git",
            rel_path.display()
        ));
    }
    Ok(())
}

/// Scans `root` respecting `.gitignore` and built-in safety excludes, returning its [`Manifest`].
pub(crate) fn scan_workspace(root: &Path) -> Result<Manifest, String> {
    scan_workspace_with_limit(root, MAX_SNAPSHOT_FILES)
}

pub(crate) fn scan_workspace_with_limit(root: &Path, max_files: usize) -> Result<Manifest, String> {
    if !root.is_dir() {
        return Err(format!("{} is not a folder", root.display()));
    }
    let mut builder = WalkBuilder::new(root);
    builder
        .standard_filters(false)
        .hidden(false)
        .parents(false)
        .ignore(true)
        .git_ignore(true)
        .git_exclude(false)
        .git_global(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            let is_dir = entry
                .file_type()
                .is_some_and(|kind| kind.is_dir() && !kind.is_symlink());
            if is_dir && SKIP_DIRS.iter().any(|skip| *skip == name.as_ref()) {
                return false;
            }
            if !is_dir && SKIP_FILES.iter().any(|skip| *skip == name.as_ref()) {
                return false;
            }
            if !is_dir {
                let ext = Path::new(name.as_ref())
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(str::to_ascii_lowercase);
                if ext
                    .as_deref()
                    .is_some_and(|ext| SKIP_EXTENSIONS.contains(&ext))
                {
                    return false;
                }
            }
            true
        });

    let mut entries = BTreeMap::new();
    for entry in builder.build() {
        let entry = entry.map_err(|error| format!("could not scan workspace: {error}"))?;
        if entry.depth() == 0 {
            continue;
        }
        let path = entry.path();
        let Ok(rel_path) = path.strip_prefix(root) else {
            continue;
        };
        let rel = path_to_slash(rel_path)?;
        let meta = fs::symlink_metadata(path)
            .map_err(|error| format!("could not inspect {}: {error}", path.display()))?;
        let file_type = meta.file_type();
        if file_type.is_dir() {
            continue;
        }
        if entries.len() >= max_files {
            return Err(format!(
                "this folder has more than {max_files} files after .gitignore and build-directory filters; add large generated folders to .gitignore before running on another host"
            ));
        }
        if file_type.is_symlink() {
            let target = fs::read_link(path)
                .map_err(|error| format!("could not read symlink {}: {error}", path.display()))?;
            let Some(target_str) = target.to_str() else {
                continue;
            };
            let normalized_target = target_str.replace('\\', "/");
            if validate_symlink_target(rel_path, &normalized_target).is_err() {
                continue;
            }
            let hash = blake3::hash(normalized_target.as_bytes())
                .to_hex()
                .to_string();
            entries.insert(
                rel,
                ManifestEntry {
                    hash,
                    size: 0,
                    mode: 0o120_777,
                    symlink_target: Some(normalized_target),
                },
            );
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let (hash, size) = hash_file(path)?;
        entries.insert(
            rel,
            ManifestEntry {
                hash,
                size,
                mode: file_mode(&meta),
                symlink_target: None,
            },
        );
    }
    Ok(Manifest { entries })
}

/// Packs `root` into a compressed framed zstd archive at a scratch path.
pub(crate) fn pack_workspace(root: &Path) -> Result<(Scratch, Manifest), String> {
    let manifest = scan_workspace(root)?;
    let scratch = Scratch::new("workspace");
    pack_selected(
        root,
        &manifest,
        scratch.path(),
        MAX_SNAPSHOT_COMPRESSED_BYTES,
    )?;
    Ok((scratch, manifest))
}

pub(crate) fn pack_selected(
    root: &Path,
    manifest: &Manifest,
    dest: &Path,
    max_compressed_bytes: u64,
) -> Result<(), String> {
    if manifest.entries.len() > MAX_SNAPSHOT_FILES {
        return Err(format!(
            "workspace snapshot exceeds the {MAX_SNAPSHOT_FILES}-file limit"
        ));
    }
    let file = File::create(dest)
        .map_err(|error| format!("could not create workspace archive: {error}"))?;
    let limited = LimitWriter::new(file, max_compressed_bytes);
    let mut encoder = zstd::stream::write::Encoder::new(limited, 3)
        .map_err(|error| format!("could not start workspace compressor: {error}"))?;
    let header = serde_json::to_vec(&ArchiveHeader {
        manifest: manifest.clone(),
    })
    .map_err(|error| format!("could not encode workspace manifest: {error}"))?;
    let header_len = u32::try_from(header.len())
        .map_err(|_| "workspace manifest header is too large".to_owned())?;

    let write_result = (|| -> io::Result<()> {
        encoder.write_all(ARCHIVE_MAGIC)?;
        encoder.write_all(&header_len.to_le_bytes())?;
        encoder.write_all(&header)?;
        let mut buf = vec![0u8; IO_BUF_BYTES];
        for (rel, entry) in &manifest.entries {
            if entry.symlink_target.is_some() {
                continue;
            }
            let rel_path = validate_rel_path(rel)
                .map_err(|why| io::Error::new(io::ErrorKind::InvalidInput, why))?;
            let mut src = File::open(root.join(rel_path))?;
            let mut remaining = entry.size;
            while remaining > 0 {
                let to_read = (remaining as usize).min(buf.len());
                let slice = buf.get_mut(..to_read).unwrap_or_default();
                let n = src.read(slice)?;
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!("{rel} shrank while packing workspace"),
                    ));
                }
                encoder.write_all(buf.get(..n).unwrap_or_default())?;
                remaining -= n as u64;
            }
        }
        Ok(())
    })();

    let finished = match write_result {
        Ok(()) => encoder.finish().map(|_| ()),
        Err(error) => {
            let _ = encoder.finish();
            Err(error)
        }
    };
    if let Err(error) = finished {
        let _ = fs::remove_file(dest);
        if error.kind() == io::ErrorKind::WriteZero {
            return Err(format!(
                "workspace archive exceeds the {} MB compressed transfer limit; add large artifacts to .gitignore",
                max_compressed_bytes / (1024 * 1024)
            ));
        }
        return Err(format!("could not pack workspace archive: {error}"));
    }
    Ok(())
}

/// Unpacks a framed zstd workspace archive into `dest`, validating every path, symlink, and `blake3` hash.
pub(crate) fn unpack_archive(archive: &Path, dest: &Path) -> Result<Manifest, String> {
    let file = File::open(archive)
        .map_err(|error| format!("could not open workspace archive: {error}"))?;
    let mut decoder = zstd::stream::read::Decoder::new(file)
        .map_err(|error| format!("could not decode workspace archive: {error}"))?;

    let mut magic = [0u8; 8];
    decoder
        .read_exact(&mut magic)
        .map_err(|error| format!("invalid workspace archive header: {error}"))?;
    if &magic != ARCHIVE_MAGIC {
        return Err("invalid workspace archive magic".into());
    }
    let mut len_buf = [0u8; 4];
    decoder
        .read_exact(&mut len_buf)
        .map_err(|error| format!("invalid workspace archive length: {error}"))?;
    let header_len = u32::from_le_bytes(len_buf) as usize;
    if header_len > MAX_HEADER_BYTES {
        return Err("workspace archive manifest header is too large".into());
    }
    let mut header_bytes = vec![0u8; header_len];
    decoder
        .read_exact(&mut header_bytes)
        .map_err(|error| format!("truncated workspace archive manifest: {error}"))?;
    let header: ArchiveHeader = sikemux_base::json::from_slice(&header_bytes)
        .map_err(|error| format!("unreadable workspace archive manifest: {error}"))?;

    if header.manifest.entries.len() > MAX_SNAPSHOT_FILES {
        return Err(format!(
            "workspace archive exceeds the {MAX_SNAPSHOT_FILES}-file limit"
        ));
    }

    // Validate all paths & symlink targets before creating anything on disk.
    let mut validated: Vec<(&str, PathBuf, &ManifestEntry)> =
        Vec::with_capacity(header.manifest.entries.len());
    for (rel, entry) in &header.manifest.entries {
        let rel_path = validate_rel_path(rel)?;
        if let Some(target) = &entry.symlink_target {
            validate_symlink_target(&rel_path, target)?;
        }
        validated.push((rel.as_str(), rel_path, entry));
    }

    fs::create_dir_all(dest)
        .map_err(|error| format!("could not make {}: {error}", dest.display()))?;

    let mut buf = vec![0u8; IO_BUF_BYTES];
    for (rel, rel_path, entry) in validated {
        let out_path = dest.join(&rel_path);
        ensure_no_symlink_ancestors(dest, &rel_path)?;
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("could not make {}: {error}", parent.display()))?;
        }
        if let Some(target) = &entry.symlink_target {
            let expected = blake3::hash(target.as_bytes()).to_hex().to_string();
            if expected != entry.hash {
                return Err(format!("symlink hash mismatch for {rel}"));
            }
            if out_path.symlink_metadata().is_ok() {
                let _ = fs::remove_file(&out_path);
            }
            create_symlink(Path::new(target), &out_path)
                .map_err(|error| format!("could not create symlink {rel}: {error}"))?;
            continue;
        }
        let mut out = File::create(&out_path)
            .map_err(|error| format!("could not create {}: {error}", out_path.display()))?;
        let mut hasher = blake3::Hasher::new();
        let mut remaining = entry.size;
        while remaining > 0 {
            let to_read = (remaining as usize).min(buf.len());
            let slice = buf.get_mut(..to_read).unwrap_or_default();
            let n = decoder.read(slice).map_err(|error| {
                format!("corrupt workspace archive while reading {rel}: {error}")
            })?;
            if n == 0 {
                return Err(format!("truncated workspace archive while reading {rel}"));
            }
            let chunk = buf.get(..n).unwrap_or_default();
            hasher.update(chunk);
            out.write_all(chunk)
                .map_err(|error| format!("could not write {rel}: {error}"))?;
            remaining -= n as u64;
        }
        out.flush()
            .map_err(|error| format!("could not flush {rel}: {error}"))?;
        let actual_hash = hasher.finalize().to_hex().to_string();
        if actual_hash != entry.hash {
            return Err(format!("integrity check failed for {rel}"));
        }
        apply_file_mode(&out_path, entry.mode);
    }

    Ok(header.manifest)
}

/// Returns the cached workspace mirror directory for a remote workspace project.
pub(crate) fn workspace_mirror_dir(core: &Core, host: &str, code: &Code) -> PathBuf {
    let key = code
        .workspace_id
        .as_deref()
        .or(code.identity.as_deref())
        .or(code.remote.as_deref())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{host}:{}", code.project));
    let digest = hex::encode(sha2::Sha256::digest(key.as_bytes()));
    let base = core
        .config()
        .data_dir
        .clone()
        .unwrap_or_else(std::env::temp_dir)
        .join(mirror::WORKSPACES);
    base.join(format!(
        "{}-{}",
        slug(&code.project),
        digest.get(..12).unwrap_or(&digest)
    ))
}

/// Checks out an isolated worker workspace on the peer host from a warm base mirror or incoming
/// snapshot archive.
pub(crate) fn checkout_workspace(
    core: &Core,
    host: &str,
    agent_id: &str,
    code: &Code,
    archive: Option<&Path>,
    branch: &str,
) -> Result<Checked, String> {
    mirror::prune_mirrors(core);
    let inside = super::code::relative(&code.inside)?;
    let mirror_dir = workspace_mirror_dir(core, host, code);
    let base_dir = mirror_dir.join("base");
    let digest_file = mirror_dir.join("base.digest");
    let base_manifest_file = mirror_dir.join("base.manifest.json");

    let cached_digest = fs::read_to_string(&digest_file)
        .ok()
        .map(|s| s.trim().to_owned());
    let has_warm_base = !code.commit.is_empty()
        && cached_digest.as_deref() == Some(code.commit.as_str())
        && base_dir.is_dir()
        && base_manifest_file.is_file();

    let manifest = if has_warm_base {
        let bytes = fs::read(&base_manifest_file)
            .map_err(|error| format!("could not read cached workspace manifest: {error}"))?;
        sikemux_base::json::from_slice::<Manifest>(&bytes)
            .map_err(|error| format!("corrupt cached workspace manifest: {error}"))?
    } else {
        let Some(archive) = archive else {
            return Ok(Checked::NeedsWorkspace);
        };
        fs::create_dir_all(&mirror_dir)
            .map_err(|error| format!("could not make {}: {error}", mirror_dir.display()))?;
        let staging = mirror_dir.join(format!("staging-{}", uuid::Uuid::new_v4().simple()));
        let unpacked = unpack_archive(archive, &staging);
        let manifest = match unpacked {
            Ok(manifest) => manifest,
            Err(error) => {
                let _ = fs::remove_dir_all(&staging);
                return Err(error);
            }
        };
        let actual_digest = manifest_digest(&manifest);
        if !code.commit.is_empty() && actual_digest != code.commit {
            let _ = fs::remove_dir_all(&staging);
            return Err("the workspace snapshot digest did not match what the lead sent".into());
        }
        if base_dir.exists() {
            let _ = fs::remove_dir_all(&base_dir);
        }
        fs::rename(&staging, &base_dir).map_err(|error| {
            let _ = fs::remove_dir_all(&staging);
            format!("could not install workspace mirror: {error}")
        })?;
        let manifest_bytes = serde_json::to_vec(&manifest)
            .map_err(|error| format!("could not encode workspace manifest: {error}"))?;
        files::write_atomic(&base_manifest_file, &manifest_bytes, false)
            .map_err(|error| format!("could not save workspace manifest: {error}"))?;
        files::write_atomic(&digest_file, actual_digest.as_bytes(), false)
            .map_err(|error| format!("could not save workspace digest: {error}"))?;
        manifest
    };

    mirror::record_mirror_use(
        &mirror_dir,
        code.identity.clone().or_else(|| code.workspace_id.clone()),
        code.root_commit.clone(),
        code.workspace_id.clone(),
        host,
        false,
    );
    core.hosts().copies.wake.now();

    let worker_dir = mirror_dir.join(agent_id);
    if worker_dir.exists() {
        let _ = fs::remove_dir_all(&worker_dir);
    }
    cow_clone_dir(&base_dir, &worker_dir)?;

    if code.zero_commit_git {
        Git::quick(&worker_dir).trimmed(&["init", "--quiet"])?;
        if let Some(remote) = code.fetch_url() {
            let _ = Git::quick(&worker_dir).trimmed(&["remote", "add", "origin", remote]);
        }
    }

    let worker_manifest = mirror_dir.join(format!("{agent_id}.base-manifest.json"));
    let manifest_bytes = serde_json::to_vec(&manifest)
        .map_err(|error| format!("could not encode worker manifest: {error}"))?;
    files::write_atomic(&worker_manifest, &manifest_bytes, false)
        .map_err(|error| format!("could not save worker manifest: {error}"))?;

    let cwd = worker_dir.join(inside);
    if !cwd.is_dir() {
        fs::create_dir_all(&cwd)
            .map_err(|error| format!("could not make {}: {error}", cwd.display()))?;
    }

    Ok(Checked::Ready(
        Box::new(Tree {
            agent_id: agent_id.to_owned(),
            repo: mirror_dir,
            path: worker_dir,
            branch: branch.to_owned(),
            base: code.commit.clone(),
            lead_changes: None,
            sent: None,
            workspace_sync: true,
            zero_commit_git: code.zero_commit_git,
            base_manifest: Some(worker_manifest),
            remote_only: false,
            repo_alias: None,
            read_only: false,
        }),
        cwd,
    ))
}

/// Removes an unpacked workspace checkout and its sibling base manifest.
pub(crate) fn remove_workspace_tree(tree: &Tree) {
    let _ = fs::remove_dir_all(&tree.path);
    if let Some(manifest) = &tree.base_manifest {
        let _ = fs::remove_file(manifest);
    }
}

/// Computes the worker's workspace delta against its baseline manifest and packs changed files
/// into `into`. Returns `Ok(None)` if nothing changed since baseline (or since last sent).
pub(crate) fn build_delta(tree: &Tree, into: &Path) -> Result<Option<BuiltDelta>, String> {
    let manifest_path = tree
        .base_manifest
        .as_deref()
        .ok_or("worker workspace has no baseline manifest")?;
    let base_bytes = fs::read(manifest_path)
        .map_err(|error| format!("could not read worker baseline manifest: {error}"))?;
    let base: Manifest = sikemux_base::json::from_slice(&base_bytes)
        .map_err(|error| format!("corrupt worker baseline manifest: {error}"))?;
    let current = scan_workspace(&tree.path)?;

    let mut changed_entries = BTreeMap::new();
    let mut base_hashes = BTreeMap::new();
    let mut deleted = Vec::new();

    for (rel, entry) in &current.entries {
        match base.entries.get(rel) {
            Some(prev) if prev == entry => {}
            Some(prev) => {
                base_hashes.insert(rel.clone(), prev.hash.clone());
                changed_entries.insert(rel.clone(), entry.clone());
            }
            None => {
                changed_entries.insert(rel.clone(), entry.clone());
            }
        }
    }
    for (rel, prev) in &base.entries {
        if !current.entries.contains_key(rel) {
            base_hashes.insert(rel.clone(), prev.hash.clone());
            deleted.push(rel.clone());
        }
    }

    let count = changed_entries.len() + deleted.len();
    if count == 0 {
        return Ok(None);
    }

    let delta_manifest = Manifest {
        entries: changed_entries,
    };
    let mut rev_hasher = blake3::Hasher::new();
    rev_hasher.update(manifest_digest(&delta_manifest).as_bytes());
    for del in &deleted {
        rev_hasher.update(b"\0D:");
        rev_hasher.update(del.as_bytes());
    }
    let revision = rev_hasher.finalize().to_hex().to_string();

    if tree.sent.as_deref() == Some(revision.as_str()) {
        return Ok(None);
    }

    pack_selected(
        &tree.path,
        &delta_manifest,
        into,
        MAX_SNAPSHOT_COMPRESSED_BYTES,
    )?;

    Ok(Some(BuiltDelta {
        revision,
        count,
        base_hashes,
        deleted,
    }))
}

/// Verifies optimistic `blake3` baselines and atomically applies a workspace delta onto `origin_root`.
/// If ANY origin file diverged since snapshot time, aborts atomically before writing any file.
pub(crate) fn apply_delta(
    origin_root: &Path,
    delta: &ArrivingWorkspace,
    archive: &Path,
) -> Result<usize, ApplyError> {
    if !origin_root.is_dir() {
        return Err(ApplyError::Other(format!(
            "{} is no longer there",
            origin_root.display()
        )));
    }
    for del in &delta.deleted {
        validate_rel_path(del).map_err(ApplyError::Other)?;
    }

    let staging = tempfile::tempdir()
        .map_err(|error| ApplyError::Other(format!("could not make staging folder: {error}")))?;
    let changed = unpack_archive(archive, staging.path()).map_err(ApplyError::Other)?;

    // Phase 1: check every modified, added, and deleted path against current origin state.
    let mut conflicts = Vec::new();
    for (rel, incoming) in &changed.entries {
        let rel_path = validate_rel_path(rel).map_err(ApplyError::Other)?;
        ensure_no_symlink_ancestors(origin_root, &rel_path).map_err(ApplyError::Other)?;
        let target = origin_root.join(&rel_path);
        let current_hash = current_entry_hash(&target).map_err(ApplyError::Other)?;
        match delta.base_hashes.get(rel) {
            Some(expected) => {
                if current_hash.as_deref() != Some(expected.as_str())
                    && current_hash.as_deref() != Some(incoming.hash.as_str())
                {
                    conflicts.push(rel.clone());
                }
            }
            None => {
                if let Some(existing) = current_hash {
                    if existing != incoming.hash {
                        conflicts.push(rel.clone());
                    }
                }
            }
        }
    }
    for del in &delta.deleted {
        let rel_path = validate_rel_path(del).map_err(ApplyError::Other)?;
        ensure_no_symlink_ancestors(origin_root, &rel_path).map_err(ApplyError::Other)?;
        let target = origin_root.join(&rel_path);
        let current_hash = current_entry_hash(&target).map_err(ApplyError::Other)?;
        if let Some(existing) = current_hash {
            let expected = delta.base_hashes.get(del).map(String::as_str);
            if Some(existing.as_str()) != expected {
                conflicts.push(del.clone());
            }
        }
    }

    if !conflicts.is_empty() {
        conflicts.sort();
        conflicts.dedup();
        return Err(ApplyError::Conflict(conflicts));
    }

    // Phase 2: apply staged files atomically via sibling temp file + rename.
    let mut applied = 0usize;
    for (rel, entry) in &changed.entries {
        let rel_path = validate_rel_path(rel).map_err(ApplyError::Other)?;
        let dst = origin_root.join(&rel_path);
        let parent = dst
            .parent()
            .ok_or_else(|| ApplyError::Other(format!("target {} has no parent", dst.display())))?;
        fs::create_dir_all(parent).map_err(|error| {
            ApplyError::Other(format!("could not make {}: {error}", parent.display()))
        })?;
        let tmp_name = format!(".sikemux-land-{}", uuid::Uuid::new_v4().simple());
        let tmp = parent.join(&tmp_name);
        if let Some(link_target) = &entry.symlink_target {
            create_symlink(Path::new(link_target), &tmp).map_err(|error| {
                ApplyError::Other(format!("could not stage symlink {rel}: {error}"))
            })?;
            replace_path(&tmp, &dst).map_err(|error| {
                let _ = fs::remove_file(&tmp);
                ApplyError::Other(format!("could not replace {rel}: {error}"))
            })?;
        } else {
            let src = staging.path().join(&rel_path);
            fs::copy(&src, &tmp).map_err(|error| {
                let _ = fs::remove_file(&tmp);
                ApplyError::Other(format!("could not stage {rel}: {error}"))
            })?;
            apply_file_mode(&tmp, entry.mode);
            replace_path(&tmp, &dst).map_err(|error| {
                let _ = fs::remove_file(&tmp);
                ApplyError::Other(format!("could not replace {rel}: {error}"))
            })?;
        }
        applied += 1;
    }

    for del in &delta.deleted {
        let rel_path = validate_rel_path(del).map_err(ApplyError::Other)?;
        let dst = origin_root.join(&rel_path);
        if dst.symlink_metadata().is_ok() {
            fs::remove_file(&dst)
                .map_err(|error| ApplyError::Other(format!("could not delete {del}: {error}")))?;
            prune_empty_parents(origin_root, dst.parent());
            applied += 1;
        }
    }

    Ok(applied)
}

/// Handles `LandWorkspace` on the origin host when a remote worker sends back non-git / 0-commit edits.
pub(super) async fn land_here(
    core: &Arc<Core>,
    host: &str,
    params: ArrivingWorkspace,
    body: Option<Received>,
) -> Result<Value, Refusal> {
    let worker = core
        .hosts()
        .team
        .get(&params.agent_id)
        .filter(|worker| worker.host == host && worker.role == Role::Worker)
        .ok_or("that worker is not one this host started")?;
    let host_name = name_of(core, host);
    let refused = |why: String| {
        if let Some(lead) = worker.parent.clone() {
            super::route::notice(
                core,
                lead,
                format!(
                    "The workspace edits {} on {host_name} sent back did not land: {why}. They stay in its workspace there.",
                    worker.name
                ),
            );
        }
        if params.land {
            super::route::notice(
                core,
                worker.agent_id.clone(),
                format!("Your workspace edits did not land on your lead's host: {why}."),
            );
        }
        Refusal::from(why)
    };
    let origin_root = worker
        .repo
        .clone()
        .ok_or_else(|| refused("this host does not know where that worker's lead works".into()))?;
    if !origin_root.is_dir() {
        return Err(refused(format!(
            "{} is no longer there",
            origin_root.display()
        )));
    }
    if worker.landed_head.as_deref() == Some(params.revision.as_str()) {
        return Ok(json!({ "applied": params.count }));
    }
    let body = match body {
        Some(body) => body,
        None => {
            let wanted = params_of::<asks::PullWorkspace>(&PullWorkspaceParams {
                agent_id: params.agent_id.clone(),
                revision: params.revision.clone(),
            });
            super::pull(core, host, asks::PullWorkspace::METHOD, wanted)
                .await
                .map_err(|failed| match failed.passing() {
                    true => Refusal::retry(failed.to_string()),
                    false => Refusal::from(failed.to_string()),
                })?
        }
    };
    let delta = params.clone();
    let applied = blocking(move || Ok(apply_delta(&origin_root, &delta, body.path())))
        .await
        .map_err(|error| Refusal::retry(error.to_string()))?;

    let applied = match applied {
        Ok(count) => count,
        Err(ApplyError::Conflict(paths)) => {
            return Err(refused(format!(
                "origin files changed since this worker started: {}",
                paths.join(", ")
            )));
        }
        Err(ApplyError::Other(why)) => return Err(Refusal::retry(why)),
    };

    core.hosts().team.update(&params.agent_id, |worker| {
        worker.landed = Some(("workspace".to_owned(), applied));
        worker.landed_head = Some(params.revision.clone());
    });
    if params.land {
        super::route::notice(
            core,
            worker.agent_id.clone(),
            format!("Landed {applied} workspace file change(s) cleanly on your lead's host."),
        );
    }
    Ok(json!({ "applied": applied }))
}

/// Returns the staged workspace delta archive waiting in the outbox for `PullWorkspace`.
pub(super) fn delta_for(
    core: &Core,
    host: &str,
    wanted: PullWorkspaceParams,
) -> Result<PathBuf, Refusal> {
    if super::route::lead_host(core, &wanted.agent_id).as_deref() != Some(host) {
        return Err("that worker's lead is not on your host".into());
    }
    core.hosts()
        .outbox
        .pulled_body(host, |post| {
            post.params.get("agentId").and_then(Value::as_str) == Some(wanted.agent_id.as_str())
                && post.params.get("revision").and_then(Value::as_str)
                    == Some(wanted.revision.as_str())
        })
        .filter(|path| path.is_file())
        .ok_or_else(|| "that workspace delta no longer waits here; a newer one replaced it".into())
}

struct LimitWriter<W> {
    inner: W,
    written: u64,
    limit: u64,
}

impl<W> LimitWriter<W> {
    fn new(inner: W, limit: u64) -> Self {
        Self {
            inner,
            written: 0,
            limit,
        }
    }
}

impl<W: Write> Write for LimitWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let next = self.written.saturating_add(buf.len() as u64);
        if next > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "compressed workspace snapshot limit exceeded",
            ));
        }
        let n = self.inner.write(buf)?;
        self.written = self.written.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn path_to_slash(path: &Path) -> Result<String, String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                let text = part
                    .to_str()
                    .ok_or_else(|| format!("non-UTF-8 path in workspace: {}", path.display()))?;
                parts.push(text);
            }
            _ => {
                return Err(format!(
                    "unexpected path component in workspace: {}",
                    path.display()
                ))
            }
        }
    }
    Ok(parts.join("/"))
}

fn hash_file(path: &Path) -> Result<(String, u64), String> {
    let mut file =
        File::open(path).map_err(|error| format!("could not open {}: {error}", path.display()))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; IO_BUF_BYTES];
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|error| format!("could not read {}: {error}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(buf.get(..n).unwrap_or_default());
        total = total.saturating_add(n as u64);
    }
    Ok((hasher.finalize().to_hex().to_string(), total))
}

fn current_entry_hash(path: &Path) -> Result<Option<String>, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!("could not inspect {}: {error}", path.display()));
        }
    };
    if meta.file_type().is_symlink() {
        let target = fs::read_link(path)
            .map_err(|error| format!("could not read symlink {}: {error}", path.display()))?;
        let text = target.to_string_lossy().replace('\\', "/");
        return Ok(Some(blake3::hash(text.as_bytes()).to_hex().to_string()));
    }
    if meta.file_type().is_file() {
        return Ok(Some(hash_file(path)?.0));
    }
    Err(format!("{} is not a regular file", path.display()))
}

fn ensure_no_symlink_ancestors(root: &Path, rel_path: &Path) -> Result<(), String> {
    let mut current = root.to_path_buf();
    if let Some(parent) = rel_path.parent() {
        for component in parent.components() {
            if let Component::Normal(part) = component {
                current.push(part);
                if let Ok(meta) = fs::symlink_metadata(&current) {
                    if meta.file_type().is_symlink() {
                        return Err(format!(
                            "refusing to traverse symlink directory {}",
                            current.display()
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

fn prune_empty_parents(root: &Path, mut current: Option<&Path>) {
    while let Some(dir) = current {
        if dir == root || !dir.starts_with(root) {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        current = dir.parent();
    }
}

fn replace_path(tmp: &Path, dst: &Path) -> io::Result<()> {
    match fs::rename(tmp, dst) {
        Ok(()) => Ok(()),
        Err(_) if cfg!(windows) && dst.exists() => {
            let _ = fs::remove_file(dst);
            fs::rename(tmp, dst)
        }
        Err(error) => Err(error),
    }
}

fn cow_clone_dir(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("could not make {}: {error}", parent.display()))?;
    }
    #[cfg(target_os = "macos")]
    {
        if sikemux_process::user_environment::command("/bin/cp")
            .args(["-cR"])
            .arg(src)
            .arg(dst)
            .status()
            .is_ok_and(|status| status.success())
        {
            return Ok(());
        }
        let _ = fs::remove_dir_all(dst);
    }
    #[cfg(target_os = "linux")]
    {
        if sikemux_process::user_environment::command("cp")
            .args(["--reflink=auto", "-a"])
            .arg(src)
            .arg(dst)
            .status()
            .is_ok_and(|status| status.success())
        {
            return Ok(());
        }
        let _ = fs::remove_dir_all(dst);
    }
    copy_dir_recursive(src, dst)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst)
        .map_err(|error| format!("could not make {}: {error}", dst.display()))?;
    for entry in
        fs::read_dir(src).map_err(|error| format!("could not read {}: {error}", src.display()))?
    {
        let entry = entry.map_err(|error| format!("could not read {}: {error}", src.display()))?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let kind = entry
            .file_type()
            .map_err(|error| format!("could not inspect {}: {error}", from.display()))?;
        if kind.is_symlink() {
            let target = fs::read_link(&from)
                .map_err(|error| format!("could not read symlink {}: {error}", from.display()))?;
            create_symlink(&target, &to)
                .map_err(|error| format!("could not copy symlink {}: {error}", to.display()))?;
        } else if kind.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if kind.is_file() {
            fs::copy(&from, &to)
                .map_err(|error| format!("could not copy {}: {error}", from.display()))?;
            if let Ok(meta) = entry.metadata() {
                apply_file_mode(&to, file_mode(&meta));
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn file_mode(meta: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode()
}

#[cfg(not(unix))]
fn file_mode(_meta: &fs::Metadata) -> u32 {
    0o644
}

#[cfg(unix)]
fn apply_file_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let perm = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(perm));
}

#[cfg(not(unix))]
fn apply_file_mode(_path: &Path, _mode: u32) {}

#[cfg(unix)]
fn create_symlink(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn create_symlink(target: &Path, link: &Path) -> io::Result<()> {
    let resolved = link.parent().map(|p| p.join(target));
    if resolved.as_ref().is_some_and(|p| p.is_dir()) {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_and_unpack_respects_gitignore_and_safety_excludes() {
        let src = tempfile::tempdir().expect("src");
        let dst = tempfile::tempdir().expect("dst");

        fs::write(src.path().join(".gitignore"), "*.log\nsecret_dir/\n").expect("gitignore");
        fs::write(src.path().join("notes.md"), "# Hello\nworld\n").expect("notes");
        fs::create_dir_all(src.path().join("sub")).expect("sub");
        fs::write(src.path().join("sub/data.txt"), "payload").expect("data");
        // Ignored & excluded files/dirs:
        fs::write(src.path().join("debug.log"), "skip me").expect("log");
        fs::create_dir_all(src.path().join("secret_dir")).expect("secret_dir");
        fs::write(src.path().join("secret_dir/key.txt"), "nope").expect("key");
        fs::create_dir_all(src.path().join("node_modules/pkg")).expect("nm");
        fs::write(src.path().join("node_modules/pkg/index.js"), "big").expect("nm file");
        fs::create_dir_all(src.path().join("target/debug")).expect("target");
        fs::write(src.path().join("target/debug/bin"), "elf").expect("target file");
        fs::write(src.path().join("installer.dmg"), "disk image").expect("dmg");

        let (archive, packed_manifest) = pack_workspace(src.path()).expect("pack");
        assert!(packed_manifest.entries.contains_key(".gitignore"));
        assert!(packed_manifest.entries.contains_key("notes.md"));
        assert!(packed_manifest.entries.contains_key("sub/data.txt"));
        assert!(!packed_manifest.entries.contains_key("debug.log"));
        assert!(!packed_manifest.entries.contains_key("secret_dir/key.txt"));
        assert!(!packed_manifest
            .entries
            .contains_key("node_modules/pkg/index.js"));
        assert!(!packed_manifest.entries.contains_key("target/debug/bin"));
        assert!(!packed_manifest.entries.contains_key("installer.dmg"));

        let unpacked_manifest = unpack_archive(archive.path(), dst.path()).expect("unpack");
        assert_eq!(packed_manifest, unpacked_manifest);
        assert_eq!(
            fs::read_to_string(dst.path().join("notes.md")).expect("read notes"),
            "# Hello\nworld\n"
        );
        assert_eq!(
            fs::read_to_string(dst.path().join("sub/data.txt")).expect("read sub"),
            "payload"
        );
        assert!(!dst.path().join("node_modules").exists());
        assert!(!dst.path().join("debug.log").exists());
    }

    #[test]
    fn unpack_rejects_path_traversal_and_escaping_symlinks() {
        assert!(validate_rel_path("../escape.txt").is_err());
        assert!(validate_rel_path("/etc/passwd").is_err());
        assert!(validate_rel_path("a/../../escape").is_err());
        assert!(validate_rel_path(".git/config").is_err());
        assert!(validate_symlink_target(Path::new("sub/link"), "../../outside").is_err());
        assert!(validate_symlink_target(Path::new("link"), "/etc/passwd").is_err());
        assert!(validate_symlink_target(Path::new("sub/link"), "../notes.md").is_ok());

        // Craft a malicious archive with a `../evil.txt` entry and ensure unpack fails cleanly.
        let tmp = tempfile::tempdir().expect("tmp");
        let bad_archive = tmp.path().join("bad.wszst");
        let dest = tmp.path().join("dest");
        let mut entries = BTreeMap::new();
        entries.insert(
            "../evil.txt".to_owned(),
            ManifestEntry {
                hash: blake3::hash(b"evil").to_hex().to_string(),
                size: 4,
                mode: 0o644,
                symlink_target: None,
            },
        );
        let header = serde_json::to_vec(&ArchiveHeader {
            manifest: Manifest { entries },
        })
        .expect("header");
        let mut enc = zstd::stream::write::Encoder::new(File::create(&bad_archive).expect("f"), 1)
            .expect("enc");
        enc.write_all(ARCHIVE_MAGIC).expect("magic");
        enc.write_all(&(header.len() as u32).to_le_bytes())
            .expect("len");
        enc.write_all(&header).expect("hdr");
        enc.write_all(b"evil").expect("body");
        enc.finish().expect("finish");

        assert!(unpack_archive(&bad_archive, &dest).is_err());
        assert!(!tmp.path().join("evil.txt").exists());
    }

    #[test]
    fn pack_enforces_file_count_and_compressed_size_caps() {
        let src = tempfile::tempdir().expect("src");
        for i in 0..5 {
            fs::write(src.path().join(format!("f{i}.txt")), "hello").expect("write");
        }
        let err = scan_workspace_with_limit(src.path(), 3).expect_err("must enforce file cap");
        assert!(err.contains("more than 3 files"));

        // Write incompressible pseudo-random bytes and test compressed byte cap.
        let mut noise = vec![0u8; 4096];
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        for byte in &mut noise {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            *byte = (state >> 56) as u8;
        }
        fs::write(src.path().join("noise.bin"), &noise).expect("write noise");
        let manifest = scan_workspace(src.path()).expect("scan");
        let out = src.path().join("out.wszst");
        let err = pack_selected(src.path(), &manifest, &out, 512)
            .expect_err("must enforce compressed cap");
        assert!(err.contains("compressed transfer limit"));
    }

    #[test]
    fn delta_apply_updates_cleanly_and_aborts_atomically_on_blake3_conflict() {
        let origin = tempfile::tempdir().expect("origin");
        let worker = tempfile::tempdir().expect("worker");
        let scratch = tempfile::tempdir().expect("scratch");

        fs::write(origin.path().join("a.txt"), "v1\n").expect("a");
        fs::write(origin.path().join("b.txt"), "keep\n").expect("b");
        fs::write(origin.path().join("old.txt"), "remove me\n").expect("old");

        let (archive, base_manifest) = pack_workspace(origin.path()).expect("pack");
        unpack_archive(archive.path(), worker.path()).expect("unpack");
        let base_manifest_path = scratch.path().join("base.json");
        fs::write(
            &base_manifest_path,
            serde_json::to_vec(&base_manifest).expect("json"),
        )
        .expect("write base");

        // Worker edits a.txt, adds new.txt, deletes old.txt.
        fs::write(worker.path().join("a.txt"), "v2 from worker\n").expect("edit a");
        fs::write(worker.path().join("new.txt"), "brand new\n").expect("add new");
        fs::remove_file(worker.path().join("old.txt")).expect("del old");

        let tree = Tree {
            agent_id: "agent-test".to_owned(),
            repo: scratch.path().to_path_buf(),
            path: worker.path().to_path_buf(),
            branch: "work".to_owned(),
            base: manifest_digest(&base_manifest),
            lead_changes: None,
            sent: None,
            workspace_sync: true,
            zero_commit_git: false,
            base_manifest: Some(base_manifest_path),
            remote_only: false,
            repo_alias: None,
            read_only: false,
        };
        let delta_archive = scratch.path().join("delta.wszst");
        let built = build_delta(&tree, &delta_archive)
            .expect("build delta")
            .expect("has delta");
        assert_eq!(built.count, 3);

        let arriving = ArrivingWorkspace {
            agent_id: "agent-test".to_owned(),
            revision: built.revision.clone(),
            count: built.count,
            base_hashes: built.base_hashes.clone(),
            deleted: built.deleted.clone(),
            land: true,
        };

        // First test atomic conflict abort: modify origin's a.txt before applying.
        fs::write(origin.path().join("a.txt"), "v2 from human on origin\n").expect("origin edit");
        let conflict = apply_delta(origin.path(), &arriving, &delta_archive)
            .expect_err("must detect conflict");
        assert_eq!(conflict, ApplyError::Conflict(vec!["a.txt".to_owned()]));
        // Atomic guarantee: neither new.txt was written nor old.txt deleted!
        assert!(!origin.path().join("new.txt").exists());
        assert!(origin.path().join("old.txt").exists());

        // Restore origin's a.txt to baseline and verify clean apply succeeds.
        fs::write(origin.path().join("a.txt"), "v1\n").expect("restore a");
        let applied = apply_delta(origin.path(), &arriving, &delta_archive).expect("clean apply");
        assert_eq!(applied, 3);
        assert_eq!(
            fs::read_to_string(origin.path().join("a.txt")).expect("a"),
            "v2 from worker\n"
        );
        assert_eq!(
            fs::read_to_string(origin.path().join("new.txt")).expect("new"),
            "brand new\n"
        );
        assert!(!origin.path().join("old.txt").exists());
    }
}
