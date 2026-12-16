use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use crate::git::Git;

pub fn copy(source: &Path, target: &Path) -> Result<usize, String> {
    let diff = Git::slow(source)
        .stdout(&["diff", "--no-renames", "--name-status", "-z", "HEAD"])
        .map_err(|error| format!("could not read uncommitted tracked changes: {error}"))?;
    let others = Git::slow(source)
        .stdout(&["ls-files", "--others", "--exclude-standard", "-z"])
        .map_err(|error| format!("could not list untracked files: {error}"))?;

    let mut deletes = Vec::new();
    let mut copies = Vec::new();
    let mut seen = HashSet::new();

    parse_diff(&diff, &mut deletes, &mut copies, &mut seen)?;
    parse_others(&others, &mut copies, &mut seen)?;

    let mut applied = 0;
    for rel in deletes {
        remove_target(target, &rel)?;
        applied += 1;
    }
    for rel in copies {
        if copy_entry(source, target, &rel)? {
            applied += 1;
        }
    }
    Ok(applied)
}

fn parse_diff(
    raw: &[u8],
    deletes: &mut Vec<PathBuf>,
    copies: &mut Vec<PathBuf>,
    seen: &mut HashSet<PathBuf>,
) -> Result<(), String> {
    let mut parts = raw.split(|byte| *byte == 0);
    while let Some(status_bytes) = parts.next() {
        if status_bytes.is_empty() {
            continue;
        }
        let status = std::str::from_utf8(status_bytes)
            .map_err(|error| format!("non-utf8 git diff status: {error}"))?;
        let path_bytes = parts
            .next()
            .filter(|bytes| !bytes.is_empty())
            .ok_or_else(|| format!("missing path after git diff status {status}"))?;
        let rel = safe_relative(path_bytes)?;
        if status.starts_with('D') {
            deletes.push(rel);
        } else if seen.insert(rel.clone()) {
            copies.push(rel);
        }
    }
    Ok(())
}

fn parse_others(
    raw: &[u8],
    copies: &mut Vec<PathBuf>,
    seen: &mut HashSet<PathBuf>,
) -> Result<(), String> {
    for path_bytes in raw.split(|byte| *byte == 0) {
        if path_bytes.is_empty() || path_bytes.ends_with(b"/") {
            continue;
        }
        let rel = safe_relative(path_bytes)?;
        if seen.insert(rel.clone()) {
            copies.push(rel);
        }
    }
    Ok(())
}

fn safe_relative(raw: &[u8]) -> Result<PathBuf, String> {
    let text =
        std::str::from_utf8(raw).map_err(|error| format!("non-utf8 uncommitted path: {error}"))?;
    let rel = PathBuf::from(text);
    if rel.as_os_str().is_empty() || rel.is_absolute() {
        return Err(format!("invalid uncommitted path {text:?}"));
    }
    for component in rel.components() {
        match component {
            Component::Normal(part) if part != ".git" => {}
            _ => return Err(format!("unsafe uncommitted path {text:?}")),
        }
    }
    Ok(rel)
}

fn remove_target(target: &Path, rel: &Path) -> Result<(), String> {
    let dst = target.join(rel);
    if let Ok(meta) = std::fs::symlink_metadata(&dst) {
        if meta.file_type().is_dir() {
            std::fs::remove_dir_all(&dst)
                .map_err(|error| format!("could not remove {}: {error}", rel.display()))?;
        } else {
            std::fs::remove_file(&dst)
                .map_err(|error| format!("could not remove {}: {error}", rel.display()))?;
        }
    }
    let mut parent = dst.parent();
    while let Some(dir) = parent {
        if dir == target {
            break;
        }
        if std::fs::remove_dir(dir).is_err() {
            break;
        }
        parent = dir.parent();
    }
    Ok(())
}

fn copy_entry(source: &Path, target: &Path, rel: &Path) -> Result<bool, String> {
    let src = source.join(rel);
    let meta = std::fs::symlink_metadata(&src)
        .map_err(|error| format!("could not inspect {}: {error}", rel.display()))?;
    if meta.file_type().is_dir() {
        return Ok(false);
    }
    let dst = target.join(rel);
    if let Ok(existing) = std::fs::symlink_metadata(&dst) {
        if existing.file_type().is_dir() {
            std::fs::remove_dir_all(&dst)
                .map_err(|error| format!("could not replace {}: {error}", rel.display()))?;
        } else {
            std::fs::remove_file(&dst)
                .map_err(|error| format!("could not replace {}: {error}", rel.display()))?;
        }
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("could not make folder for {}: {error}", rel.display()))?;
    }
    if meta.file_type().is_symlink() {
        let link = std::fs::read_link(&src)
            .map_err(|error| format!("could not read symlink {}: {error}", rel.display()))?;
        create_symlink(&link, &dst, &src)
            .map_err(|error| format!("could not copy symlink {}: {error}", rel.display()))?;
    } else {
        std::fs::copy(&src, &dst)
            .map_err(|error| format!("could not copy {}: {error}", rel.display()))?;
    }
    Ok(true)
}

#[cfg(unix)]
fn create_symlink(link: &Path, dst: &Path, _src: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(link, dst)
}

#[cfg(windows)]
fn create_symlink(link: &Path, dst: &Path, src: &Path) -> std::io::Result<()> {
    if std::fs::metadata(src).is_ok_and(|meta| meta.is_dir()) {
        std::os::windows::fs::symlink_dir(link, dst)
    } else {
        std::os::windows::fs::symlink_file(link, dst)
    }
}
