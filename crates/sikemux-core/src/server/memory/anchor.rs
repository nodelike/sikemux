//! Deterministic code-anchored staleness helpers for agent-noted rules and knowledge.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use sikemux_calls::memory::MemoryCheckStaleParams;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::memory::{CheckOutcome, LastCheck, MemoryCheck, Stale};
use sikemux_view::playbook::Playbook;

use super::tell_clients;
use crate::git::Git;
use crate::server::access::Peer;
use crate::server::board::project_at;
use crate::server::connection::blocking;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

const MAX_ANCHORED_PATHS: usize = 12;

const PATH_EXTENSIONS: [&str; 22] = [
    ".rs", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".swift", ".kt", ".kts", ".py", ".go",
    ".json", ".toml", ".yml", ".yaml", ".md", ".sql", ".css", ".html", ".sh", ".xml",
];

pub(super) fn stale_reason(stale: &Stale) -> String {
    match stale {
        Stale::CodeChanged { paths, .. } => match paths.as_slice() {
            [] => "anchored code changed".to_owned(),
            [only] => format!("{only} changed"),
            [first, rest @ ..] => format!("{first} and {} more changed", rest.len()),
        },
        Stale::Failed { why, .. } => why.clone(),
        Stale::Disputed { why, .. } => why.clone(),
    }
}

pub(crate) fn extract_anchored_paths(project: &Path, text: &str, about: &[String]) -> Vec<String> {
    let dir_exists = project.is_dir();
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for raw in about {
        if let Some(clean) = normalize_repo_path(raw) {
            if is_too_broad_anchor(project, &clean) {
                continue;
            }
            let valid = if dir_exists {
                project.join(&clean).exists()
            } else {
                looks_like_path(&clean)
            };
            if valid && seen.insert(clean.clone()) {
                out.push(clean);
                if out.len() >= MAX_ANCHORED_PATHS {
                    return out;
                }
            }
        }
    }

    if dir_exists {
        for token in text.split_whitespace() {
            let Some(clean) = normalize_repo_path(token) else {
                continue;
            };
            if !looks_like_path(&clean) || is_too_broad_anchor(project, &clean) {
                continue;
            }
            if project.join(&clean).exists() && seen.insert(clean.clone()) {
                out.push(clean);
                if out.len() >= MAX_ANCHORED_PATHS {
                    break;
                }
            }
        }
    }

    out
}

pub(super) fn extract_text_paths(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for token in text.split_whitespace() {
        let Some(clean) = normalize_repo_path(token) else {
            continue;
        };
        if !looks_like_path(&clean) {
            continue;
        }
        if seen.insert(clean.clone()) {
            out.push(clean);
            if out.len() >= MAX_ANCHORED_PATHS {
                break;
            }
        }
    }
    out
}

/// Rejects overly broad path anchors that cause false-positive `CodeChanged` staleness:
/// requires at least 2 path segments and rejects broad top-level/crate-root directories (depth <= 3).
pub(super) fn is_too_broad_anchor(project: &Path, clean: &str) -> bool {
    let depth = clean.split('/').count();
    if depth < 2 {
        return true;
    }
    if depth <= 3 {
        if project.is_dir() {
            return project.join(clean).is_dir();
        }
        return !has_known_extension(clean);
    }
    false
}

pub(super) fn has_known_extension(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    PATH_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

pub(super) fn normalize_repo_path(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim_matches(|c: char| {
            matches!(
                c,
                '`' | '\'' | '"' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | ':'
            )
        })
        .trim_end_matches('.')
        .trim_start_matches("./");
    if trimmed.is_empty()
        || trimmed.len() > 240
        || trimmed.contains("://")
        || trimmed.starts_with('/')
        || trimmed.starts_with('~')
        || trimmed.contains(char::is_whitespace)
    {
        return None;
    }
    let path = Path::new(trimmed);
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => parts.push(part.to_str()?),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

pub(super) fn looks_like_path(s: &str) -> bool {
    if s.contains('/') {
        return true;
    }
    has_known_extension(s)
}

/// Builds an O(1) lookup index of changed files (depth >= 2) and specific ancestor directories
/// (depth >= 4) so `on_land_diff` runs without filesystem stat syscalls or quadratic scans under
/// the global memory lock.
fn build_changed_index(changed_files: &[String]) -> (HashSet<String>, HashSet<String>) {
    let mut exact = HashSet::new();
    let mut dirs = HashSet::new();
    for raw in changed_files {
        let Some(clean) = normalize_repo_path(raw) else {
            continue;
        };
        if clean.split('/').count() < 2 {
            continue;
        }
        let mut cursor = clean.as_str();
        while let Some((parent, _)) = cursor.rsplit_once('/') {
            if parent.split('/').count() >= 4 {
                dirs.insert(parent.to_owned());
            } else {
                break;
            }
            cursor = parent;
        }
        exact.insert(clean);
    }
    (exact, dirs)
}

pub(crate) fn on_land_diff(core: &Core, project: &str, changed_files: &[String], new_sha: &str) {
    let (changed_exact, changed_dirs) = build_changed_index(changed_files);
    if changed_exact.is_empty() {
        return;
    }
    let now = epoch_ms();
    let mut state = core.memory().state.locked();
    let key = state.key_of(project);
    let Some(held) = state.held.get_mut(&key) else {
        return;
    };
    let mut stale_moved = false;
    let mut mutated = false;
    for known in &mut held.knowledge {
        if known.superseded_by.is_some() || known.anchored_paths.is_empty() {
            continue;
        }
        let hits: Vec<String> = known
            .anchored_paths
            .iter()
            .filter(|anchor| {
                changed_exact.contains(anchor.as_str()) || changed_dirs.contains(anchor.as_str())
            })
            .cloned()
            .collect();
        if hits.is_empty() {
            continue;
        }
        let was_stale = known.stale.is_some();
        known.stale = Some(Stale::CodeChanged {
            since: now,
            paths: hits,
            sha: new_sha.to_owned(),
        });
        stale_moved |= !was_stale;
        mutated = true;
    }
    for rule in &mut held.rules {
        if rule.superseded_by.is_some()
            || rule.learned.agent.is_none()
            || rule.anchored_paths.is_empty()
        {
            continue;
        }
        let hits: Vec<String> = rule
            .anchored_paths
            .iter()
            .filter(|anchor| {
                changed_exact.contains(anchor.as_str()) || changed_dirs.contains(anchor.as_str())
            })
            .cloned()
            .collect();
        if hits.is_empty() {
            continue;
        }
        let was_stale = rule.stale.is_some();
        rule.stale = Some(Stale::CodeChanged {
            since: now,
            paths: hits,
            sha: new_sha.to_owned(),
        });
        stale_moved |= !was_stale;
        mutated = true;
    }
    if mutated {
        core.memory().save(&mut state, &key);
        drop(state);
        tell_clients(core, stale_moved);
    }
}

pub(crate) fn head_sha(project: &Path) -> Option<String> {
    if !project.is_dir() || resolve_git_dir(project).is_none() {
        return None;
    }
    if let Some(sha) = fast_head_sha(project) {
        return Some(sha);
    }
    Git::quick(project)
        .trimmed(&["rev-parse", "HEAD"])
        .ok()
        .filter(|sha| is_hex_sha(sha))
}

fn fast_head_sha(project: &Path) -> Option<String> {
    let git_dir = resolve_git_dir(project)?;
    let head_raw = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head_raw.trim();
    if is_hex_sha(head) {
        return Some(head.to_owned());
    }
    let ref_name = head.strip_prefix("ref:")?.trim();
    if let Ok(val) = std::fs::read_to_string(git_dir.join(ref_name)) {
        let val = val.trim();
        if is_hex_sha(val) {
            return Some(val.to_owned());
        }
    }
    let common_dir = std::fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|rel| git_dir.join(rel.trim()))
        .unwrap_or(git_dir);
    if let Ok(val) = std::fs::read_to_string(common_dir.join(ref_name)) {
        let val = val.trim();
        if is_hex_sha(val) {
            return Some(val.to_owned());
        }
    }
    let packed = std::fs::read_to_string(common_dir.join("packed-refs")).ok()?;
    for line in packed.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
            continue;
        }
        let mut split = line.split_whitespace();
        if let (Some(sha), Some(name)) = (split.next(), split.next()) {
            if name == ref_name && is_hex_sha(sha) {
                return Some(sha.to_owned());
            }
        }
    }
    None
}

fn resolve_git_dir(project: &Path) -> Option<PathBuf> {
    let mut cur = project.to_path_buf();
    loop {
        let dot_git = cur.join(".git");
        if dot_git.is_dir() {
            return Some(dot_git);
        }
        if dot_git.is_file() {
            let content = std::fs::read_to_string(&dot_git).ok()?;
            let raw = content.trim().strip_prefix("gitdir:")?.trim();
            let path = Path::new(raw);
            return Some(if path.is_absolute() {
                path.to_path_buf()
            } else {
                cur.join(path)
            });
        }
        if !cur.pop() {
            return None;
        }
    }
}

fn is_hex_sha(s: &str) -> bool {
    s.len() >= 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn anchor_for(
    project: &str,
    text: &str,
    about: &[String],
) -> (Vec<String>, Option<String>) {
    let dir = Path::new(project);
    let paths = extract_anchored_paths(dir, text, about);
    if paths.is_empty() {
        return (paths, None);
    }
    let sha = head_sha(dir);
    (paths, sha)
}

pub(crate) async fn check_stale(
    core: &Arc<Core>,
    peer: Peer,
    params: MemoryCheckStaleParams,
) -> Result<Playbook, String> {
    let project = project_at(core, &params.project)?;
    let core_bg = core.clone();
    let project_bg = project.clone();
    blocking(move || {
        check_stale_sync(&core_bg, &project_bg, params.id, params.verify).map_err(Into::into)
    })
    .await
    .map_err(|error| error.to_string())?;
    Ok(crate::server::playbook::playbook_view(
        core, &project, &peer,
    ))
}

fn check_stale_sync(core: &Core, project: &str, id: u64, verify: bool) -> Result<(), String> {
    let now = epoch_ms();
    let project_dir = Path::new(project);
    let current_head = head_sha(project_dir);

    let (key, anchored_paths, check) = {
        let state = core.memory().state.locked();
        let key = state.key_holding(project, id)?;
        let held = state
            .held
            .get(&key)
            .ok_or_else(|| format!("Nothing Sikemux keeps for this project is #{id}"))?;
        if let Some(known) = held.knowledge.iter().find(|k| k.id == id) {
            (key, known.anchored_paths.clone(), known.check.clone())
        } else if let Some(rule) = held.rules.iter().find(|r| r.id == id) {
            (key, rule.anchored_paths.clone(), None)
        } else {
            return Err(format!("Nothing Sikemux keeps for this project is #{id}"));
        }
    };

    let missing_paths: Vec<String> = if verify || !project_dir.is_dir() {
        Vec::new()
    } else {
        anchored_paths
            .iter()
            .filter(|p| !project_dir.join(p).exists())
            .cloned()
            .collect()
    };

    let path_check_failed = if verify {
        None
    } else if let Some(MemoryCheck::PathExists { path }) = &check {
        let full = project_dir.join(path);
        if !full.exists() {
            Some(format!("{} does not exist", full.display()))
        } else {
            None
        }
    } else {
        None
    };

    let mut state = core.memory().state.locked();
    let Some(held) = state.held.get_mut(&key) else {
        return Err("the store went while checking staleness".into());
    };
    let mut stale_moved = false;
    if let Some(known) = held.knowledge.iter_mut().find(|k| k.id == id) {
        let was_stale = known.stale.is_some();
        if verify || (missing_paths.is_empty() && path_check_failed.is_none()) {
            known.stale = None;
            if current_head.is_some() {
                known.anchored_sha = current_head;
            }
            known.checked = Some(LastCheck {
                at: now,
                outcome: CheckOutcome::Passed,
                why: None,
            });
        } else if let Some(why) = path_check_failed {
            known.stale = Some(Stale::Failed {
                since: now,
                why: why.clone(),
            });
            known.checked = Some(LastCheck {
                at: now,
                outcome: CheckOutcome::Failed,
                why: Some(why),
            });
        } else {
            known.stale = Some(Stale::CodeChanged {
                since: now,
                paths: missing_paths,
                sha: current_head.unwrap_or_default(),
            });
        }
        stale_moved = was_stale != known.stale.is_some();
    } else if let Some(rule) = held.rules.iter_mut().find(|r| r.id == id) {
        let was_stale = rule.stale.is_some();
        if verify || missing_paths.is_empty() {
            rule.stale = None;
            if current_head.is_some() {
                rule.anchored_sha = current_head;
            }
        } else {
            rule.stale = Some(Stale::CodeChanged {
                since: now,
                paths: missing_paths,
                sha: current_head.unwrap_or_default(),
            });
        }
        stale_moved = was_stale != rule.stale.is_some();
    }
    core.memory().save(&mut state, &key);
    drop(state);
    if verify {
        core.activity_log().record_check_override("human");
        core.work_graph().record_check_override(
            core,
            None,
            Some("human"),
            Some("memory_anchor_verify"),
        );
    }
    tell_clients(core, stale_moved);
    Ok(())
}
