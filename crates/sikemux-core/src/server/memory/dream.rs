//! Code-anchored staleness and quiet background memory consolidation ("Dreaming") with a
//! reversible per-change log. Dreams only touch agent-noted Knowledge, agent-noted Rules, and
//! agent-authored Decisions — never user-authored Rules or Facts.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sikemux_calls::memory::{
    DreamChangeParams, DreamNowParams, MemoryCheckStaleParams, MemoryParams,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::memory::{CheckOutcome, Knowledge, LastCheck, MemoryRule, Stale, Store};
use sikemux_view::playbook::{
    DreamChangeKind, DreamChangeView, DreamCounts, DreamNoteSummary, DreamRunView, DreamState,
    DreamStatus, Playbook,
};
use sikemux_view::slice::Decision;

use super::{said_by, tell_clients, Held, State, MAX_ABOUT};
use crate::git::Git;
use crate::server::access::Peer;
use crate::server::board::{self, project_at};
use crate::server::chat_state::ChatParts;
use crate::server::connection::blocking;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

const MAX_DREAM_RUNS: usize = 20;
const MAX_ANCHORED_PATHS: usize = 12;
const STALE_RETIRE_AGE_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const AUTO_DREAM_INTERVAL_MS: u64 = 12 * 60 * 60 * 1000;
const NIGHTLY_RECENT_MS: u64 = 4 * 60 * 60 * 1000;
const SCHEDULER_START_DELAY: Duration = Duration::from_secs(5 * 60);
const SCHEDULER_TICK: Duration = Duration::from_secs(15 * 60);

const PATH_EXTENSIONS: [&str; 22] = [
    ".rs", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".swift", ".kt", ".kts", ".py", ".go",
    ".json", ".toml", ".yml", ".yaml", ".md", ".sql", ".css", ".html", ".sh", ".xml",
];

const STOP_WORDS: [&str; 44] = [
    "a", "an", "the", "and", "or", "but", "for", "nor", "so", "yet", "in", "on", "at", "to", "of",
    "by", "as", "is", "it", "be", "am", "are", "was", "were", "been", "this", "that", "these",
    "those", "with", "from", "into", "about", "after", "before", "under", "over", "where", "which",
    "while", "would", "could", "should", "have",
];

const NEGATIVE_CUES: [&str; 10] = [
    "never", "not", "dont", "don't", "avoid", "disabled", "off", "forbid", "banned", "without",
];

const POSITIVE_CUES: [&str; 9] = [
    "always", "must", "enabled", "on", "require", "required", "prefer", "use", "only",
];

/// Persisted reversible dream history stored on each project's `Held`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DreamLog {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<DreamRunRecord>,
}

impl DreamLog {
    pub(super) fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    pub(super) fn take_in(&mut self, other: DreamLog) {
        for run in other.runs {
            if !self.runs.iter().any(|existing| existing.id == run.id) {
                self.runs.push(run);
            }
        }
        self.runs.sort_by_key(|run| std::cmp::Reverse(run.ran_at));
        self.runs.truncate(MAX_DREAM_RUNS);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DreamRunRecord {
    pub id: String,
    pub ran_at: u64,
    pub how: String,
    pub checked: u32,
    pub duration_ms: u64,
    pub counts: DreamCounts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<DreamChangeRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "entryKind", rename_all = "camelCase")]
pub(super) enum SnapEntry {
    Knowledge(Box<Knowledge>),
    AgentRule(Box<MemoryRule>),
    Decision(Box<Decision>),
}

impl SnapEntry {
    fn id(&self) -> u64 {
        match self {
            SnapEntry::Knowledge(k) => k.id,
            SnapEntry::AgentRule(r) => r.id,
            SnapEntry::Decision(d) => d.id,
        }
    }

    fn summary(&self) -> DreamNoteSummary {
        match self {
            SnapEntry::Knowledge(k) => DreamNoteSummary {
                id: k.id,
                text: k.text.clone(),
                who: said_by(&k.learned),
                at: k.learned.at,
            },
            SnapEntry::AgentRule(r) => DreamNoteSummary {
                id: r.id,
                text: r.text.clone(),
                who: said_by(&r.learned),
                at: r.learned.at,
            },
            SnapEntry::Decision(d) => DreamNoteSummary {
                id: d.id,
                text: d.text.clone(),
                who: said_by(&d.learned),
                at: d.learned.at,
            },
        }
    }

    fn text(&self) -> &str {
        match self {
            SnapEntry::Knowledge(k) => &k.text,
            SnapEntry::AgentRule(r) => &r.text,
            SnapEntry::Decision(d) => &d.text,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DreamChangeRecord {
    pub id: String,
    pub kind: DreamChangeKind,
    pub before: Vec<SnapEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<SnapEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default)]
    pub undone: bool,
}

impl DreamRunRecord {
    fn recompute_counts(&mut self, stale_flagged: u32) {
        let mut counts = DreamCounts {
            needs_check: stale_flagged,
            ..DreamCounts::default()
        };
        for change in &self.changes {
            if change.undone {
                continue;
            }
            match change.kind {
                DreamChangeKind::Merge => counts.merged += 1,
                DreamChangeKind::Retire => counts.retired += 1,
                DreamChangeKind::Pin => counts.pinned += 1,
                DreamChangeKind::Contradiction => counts.needs_check += 1,
            }
        }
        self.counts = counts;
    }

    fn to_view(&self) -> DreamRunView {
        DreamRunView {
            id: self.id.clone(),
            ran_at: self.ran_at,
            how: self.how.clone(),
            checked: self.checked,
            duration_ms: self.duration_ms,
            counts: self.counts.clone(),
            changes: self
                .changes
                .iter()
                .map(|change| DreamChangeView {
                    id: change.id.clone(),
                    kind: change.kind,
                    after: change.after.as_ref().map(|a| a.text().to_owned()),
                    before: change.before.iter().map(SnapEntry::summary).collect(),
                    short: change.short.clone(),
                    why: change.why.clone(),
                    undone: change.undone,
                })
                .collect(),
        }
    }
}

pub(super) struct RunningDream {
    pub progress: u32,
    pub total: u32,
    pub cancel: Arc<AtomicBool>,
}

/// Formats a concise user-facing staleness reason for Playbook rows.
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

/// Extracts repository-relative file/directory paths from `about` and `text` for code anchoring.
pub(crate) fn extract_anchored_paths(project: &Path, text: &str, about: &[String]) -> Vec<String> {
    let dir_exists = project.is_dir();
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for raw in about {
        if let Some(clean) = normalize_repo_path(raw) {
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
            if !looks_like_path(&clean) {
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

fn normalize_repo_path(raw: &str) -> Option<String> {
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

fn looks_like_path(s: &str) -> bool {
    if s.contains('/') {
        return true;
    }
    let lower = s.to_ascii_lowercase();
    PATH_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

/// Fast pure-Rust HEAD SHA lookup (reads `.git/HEAD` directly, falling back to `git rev-parse`).
pub(crate) fn head_sha(project: &Path) -> Option<String> {
    if !project.is_dir() {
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

/// Computes `(anchored_paths, anchored_sha)` for a newly saved or updated agent note.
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

fn changed_paths_since(project: &Path, from_sha: &str, to_sha: &str) -> Vec<String> {
    if from_sha == to_sha || !project.is_dir() {
        return Vec::new();
    }
    let range = format!("{from_sha}..{to_sha}");
    let Ok(output) = Git::quick(project).text(&["diff", "--name-only", &range]) else {
        return Vec::new();
    };
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

fn anchored_path_matches(anchor: &str, changed: &str) -> bool {
    let anchor = anchor.trim_end_matches('/');
    changed == anchor
        || changed
            .strip_prefix(anchor)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Reads the current `DreamState` for `project` (live running progress + persisted log).
pub(crate) fn dream_state(core: &Core, project: &str) -> DreamState {
    let key = core.memory().state.locked().key_of(project);
    let (status, progress, total) = match core.memory().dreaming.locked().get(&key) {
        Some(running) => (DreamStatus::Running, running.progress, running.total),
        None => (DreamStatus::Idle, 0, 0),
    };
    let runs = core
        .memory()
        .state
        .locked()
        .held
        .get(&key)
        .map(|held| {
            held.dream_log
                .runs
                .iter()
                .map(DreamRunRecord::to_view)
                .collect()
        })
        .unwrap_or_default();
    DreamState {
        status,
        progress,
        total,
        runs,
    }
}

/// Triggers a Dreaming pass on demand (`Dream now` RPC).
pub(crate) async fn dream_now(
    core: &Arc<Core>,
    params: DreamNowParams,
) -> Result<DreamState, String> {
    let project = project_at(core, &params.project)?;
    let core_bg = core.clone();
    let project_bg = project.clone();
    blocking(move || {
        run_dream_sync(&core_bg, &project_bg, "asked by you");
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?;
    Ok(dream_state(core, &project))
}

/// Cancels an active dream pass for `project`, leaving everything unchanged.
pub(crate) async fn dream_stop(
    core: &Arc<Core>,
    params: MemoryParams,
) -> Result<DreamState, String> {
    let project = project_at(core, &params.project)?;
    let key = core.memory().state.locked().key_of(&project);
    let cancelled = {
        let dreaming = core.memory().dreaming.locked();
        if let Some(running) = dreaming.get(&key) {
            running.cancel.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    };
    if cancelled {
        tell_clients(core, false);
    }
    Ok(dream_state(core, &project))
}

/// Undoes (or redoes when `params.redo` is true) a single change in a dream run.
pub(crate) async fn dream_undo(
    core: &Arc<Core>,
    params: DreamChangeParams,
) -> Result<DreamState, String> {
    let project = project_at(core, &params.project)?;
    let core_bg = core.clone();
    let project_bg = project.clone();
    blocking(move || {
        apply_undo_redo(
            &core_bg,
            &project_bg,
            &params.run_id,
            &params.change_id,
            params.redo,
        )
        .map_err(Into::into)
    })
    .await
    .map_err(|error| error.to_string())?;
    Ok(dream_state(core, &project))
}

/// Re-checks or marks verified a stale entry (`Check now` / `Still stands` RPC).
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
    } else if let Some(sikemux_view::memory::MemoryCheck::PathExists { path }) = &check {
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
    tell_clients(core, stale_moved);
    Ok(())
}

/// Background idle/nightly dreaming scheduler. Never runs while agents in a project are active,
/// and never blocks hot paths.
pub(super) async fn serve(core: Arc<Core>) {
    tokio::time::sleep(SCHEDULER_START_DELAY).await;
    let mut ticker = tokio::time::interval(SCHEDULER_TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await;
    loop {
        ticker.tick().await;
        let now = epoch_ms();
        let is_nightly_hour = time::OffsetDateTime::now_utc().hour() == 2;
        let elsewhere = crate::server::hosts::record::elsewhere_identities(&core);
        let projects: Vec<(String, String)> = core
            .workspaces()
            .projects()
            .into_iter()
            .map(|p| {
                let folder = p.path.to_string_lossy().into_owned();
                let key = p.identity.unwrap_or_else(|| folder.clone());
                (folder, key)
            })
            .filter(|(_, key)| !elsewhere.contains(key))
            .collect();

        for (folder, key) in projects {
            if core.memory().dreaming.locked().contains_key(&key) {
                continue;
            }
            if project_has_busy_chat(&core, &folder) {
                continue;
            }
            let (has_agent_notes, last_dream_at) = {
                let state = core.memory().state.locked();
                match state.held.get(&key) {
                    Some(held) if !held.mirrored => {
                        let notes = held.knowledge.iter().any(|k| k.learned.agent.is_some())
                            || held.rules.iter().any(|r| r.learned.agent.is_some());
                        let last = held.dream_log.runs.first().map(|r| r.ran_at).unwrap_or(0);
                        (notes, last)
                    }
                    _ => (false, 0),
                }
            };
            if !has_agent_notes {
                continue;
            }
            let elapsed = now.saturating_sub(last_dream_at);
            let how = if is_nightly_hour && elapsed >= NIGHTLY_RECENT_MS {
                Some("nightly")
            } else if elapsed >= AUTO_DREAM_INTERVAL_MS {
                Some("while idle")
            } else {
                None
            };
            let Some(how) = how else {
                continue;
            };
            let core_bg = core.clone();
            let folder_bg = folder.clone();
            let _ = blocking(move || {
                run_dream_sync(&core_bg, &folder_bg, how);
                Ok(())
            })
            .await;
        }
    }
}

fn project_has_busy_chat(core: &Core, folder: &str) -> bool {
    let names = core.names();
    for agent_id in core.chats().ids() {
        let Some(entry) = names.get(&agent_id) else {
            continue;
        };
        if entry.project != folder {
            continue;
        }
        if let Some(chat) = core.chats().get(&agent_id) {
            if chat.working() {
                return true;
            }
        }
    }
    false
}

/// Runs a full consolidation & code-anchored staleness pass for `project`.
pub(crate) fn run_dream_sync(core: &Core, project: &str, how: &str) {
    let started = Instant::now();
    let now = epoch_ms();
    let key = core.memory().state.locked().key_of(project);

    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut dreaming = core.memory().dreaming.locked();
        if dreaming.contains_key(&key) {
            return;
        }
        dreaming.insert(
            key.clone(),
            RunningDream {
                progress: 0,
                total: 0,
                cancel: cancel.clone(),
            },
        );
    }

    let (agent_knowledge, agent_rules) = {
        let state = core.memory().state.locked();
        match state.held.get(&key) {
            Some(held) if !held.mirrored => (
                held.knowledge
                    .iter()
                    .filter(|k| k.learned.agent.is_some())
                    .cloned()
                    .collect::<Vec<_>>(),
                held.rules
                    .iter()
                    .filter(|r| r.learned.agent.is_some())
                    .cloned()
                    .collect::<Vec<_>>(),
            ),
            _ => (Vec::new(), Vec::new()),
        }
    };
    let agent_decisions: Vec<Decision> = board::goal::standing(core, project)
        .into_iter()
        .filter(|d| d.learned.agent.is_some())
        .collect();

    let total = (agent_knowledge.len() + agent_rules.len() + agent_decisions.len()) as u32;
    {
        let mut dreaming = core.memory().dreaming.locked();
        if let Some(running) = dreaming.get_mut(&key) {
            running.total = total;
        }
    }
    tell_clients(core, false);

    let project_dir = Path::new(project);
    let current_head = head_sha(project_dir);

    let plan = compute_dream_plan(
        project_dir,
        current_head.as_deref(),
        &agent_knowledge,
        &agent_rules,
        &agent_decisions,
        now,
        &cancel,
        |done| {
            let mut dreaming = core.memory().dreaming.locked();
            if let Some(running) = dreaming.get_mut(&key) {
                running.progress = done;
            }
        },
    );

    if cancel.load(Ordering::SeqCst) {
        core.memory().dreaming.locked().remove(&key);
        tell_clients(core, false);
        return;
    }

    let duration_ms = started.elapsed().as_millis() as u64;
    let (stale_moved, decision_updates, delta_summary) = {
        let mut state = core.memory().state.locked();
        let result = commit_dream_plan(&mut state, &key, now, how, total, duration_ms, plan);
        core.memory().save(&mut state, &key);
        result
    };

    if !decision_updates.is_empty() {
        board::goal::update_decision_staleness(core, project, &decision_updates);
    }

    core.memory().dreaming.locked().remove(&key);
    if let Some(delta) = delta_summary {
        core.memory().record_change(Some(key), delta);
    }
    tell_clients(core, stale_moved);
}

type AnchorUpdate = board::goal::DecisionAnchorUpdate;

#[derive(Default)]
struct DreamPlan {
    knowledge_anchor_updates: Vec<AnchorUpdate>,
    rule_anchor_updates: Vec<AnchorUpdate>,
    decision_anchor_updates: Vec<AnchorUpdate>,
    merges_knowledge: Vec<PlannedMerge<Knowledge>>,
    merges_rules: Vec<PlannedMerge<MemoryRule>>,
    retires_knowledge: Vec<(Knowledge, String, String)>,
    retires_rules: Vec<(MemoryRule, String, String)>,
    pins_knowledge: Vec<(Knowledge, String, String)>,
    contradictions: Vec<(SnapEntry, SnapEntry, String)>,
    stale_flagged: u32,
}

struct PlannedMerge<T> {
    before: Vec<T>,
    merged_text: String,
    merged_about: Vec<String>,
    merged_paths: Vec<String>,
    merged_sha: Option<String>,
    why: String,
}

fn cached_changed<'a>(
    diff_cache: &'a mut HashMap<String, Vec<String>>,
    project_dir: &Path,
    from_sha: &str,
    current_head: Option<&str>,
) -> &'a [String] {
    let Some(head) = current_head else {
        return &[];
    };
    if !diff_cache.contains_key(from_sha) {
        let files = changed_paths_since(project_dir, from_sha, head);
        diff_cache.insert(from_sha.to_owned(), files);
    }
    diff_cache.get(from_sha).map(Vec::as_slice).unwrap_or(&[])
}

#[allow(clippy::too_many_arguments)]
fn compute_dream_plan(
    project_dir: &Path,
    current_head: Option<&str>,
    agent_knowledge: &[Knowledge],
    agent_rules: &[MemoryRule],
    agent_decisions: &[Decision],
    now: u64,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u32),
) -> DreamPlan {
    let mut plan = DreamPlan::default();
    let mut diff_cache: HashMap<String, Vec<String>> = HashMap::new();
    let dir_exists = project_dir.is_dir();

    let mut progress = 0u32;
    let mut retired_k_ids: HashSet<u64> = HashSet::new();
    let mut retired_r_ids: HashSet<u64> = HashSet::new();

    // Pass 1: Code-anchored staleness & dead-file retirement on agent knowledge.
    for known in agent_knowledge {
        if cancel.load(Ordering::SeqCst) {
            return plan;
        }
        progress += 1;
        on_progress(progress);

        if known.superseded_by.is_some() {
            retired_k_ids.insert(known.id);
            plan.retires_knowledge.push((
                known.clone(),
                "superseded".to_owned(),
                "Replaced by a newer note.".to_owned(),
            ));
            continue;
        }

        if !known.pinned {
            if let Some(Stale::Failed { since, why }) = &known.stale {
                if now.saturating_sub(*since) >= STALE_RETIRE_AGE_MS {
                    retired_k_ids.insert(known.id);
                    plan.retires_knowledge.push((
                        known.clone(),
                        "stale 30+ days".to_owned(),
                        format!("Failing check for over 30 days: {why}"),
                    ));
                    continue;
                }
            } else if let Some(Stale::Disputed { why, by }) = &known.stale {
                if now.saturating_sub(by.at) >= STALE_RETIRE_AGE_MS {
                    retired_k_ids.insert(known.id);
                    plan.retires_knowledge.push((
                        known.clone(),
                        "disputed 30+ days".to_owned(),
                        format!("Disputed for over 30 days: {why}"),
                    ));
                    continue;
                }
            }
        }

        let paths = if known.anchored_paths.is_empty() {
            extract_anchored_paths(project_dir, &known.text, &known.about)
        } else {
            known.anchored_paths.clone()
        };
        if paths.is_empty() {
            continue;
        }
        let sha = known
            .anchored_sha
            .clone()
            .or_else(|| current_head.map(str::to_owned));

        let deleted: Vec<String> = if dir_exists {
            paths
                .iter()
                .filter(|p| !project_dir.join(p).exists())
                .cloned()
                .collect()
        } else {
            Vec::new()
        };

        if dir_exists && !deleted.is_empty() && deleted.len() == paths.len() && !known.pinned {
            retired_k_ids.insert(known.id);
            let listed = deleted.join(", ");
            plan.retires_knowledge.push((
                known.clone(),
                "file deleted".to_owned(),
                format!("{listed} no longer exists in the repository."),
            ));
            continue;
        }

        let mut changed_here: Vec<String> = deleted;
        if let (Some(from_sha), Some(_)) = (sha.as_deref(), current_head) {
            let changed_files =
                cached_changed(&mut diff_cache, project_dir, from_sha, current_head);
            for anchor in &paths {
                if changed_files
                    .iter()
                    .any(|f| anchored_path_matches(anchor, f))
                    && !changed_here.contains(anchor)
                {
                    changed_here.push(anchor.clone());
                }
            }
        }

        if !changed_here.is_empty() {
            plan.stale_flagged += 1;
            let new_stale = Some(Stale::CodeChanged {
                since: now,
                paths: changed_here,
                sha: current_head.unwrap_or_default().to_owned(),
            });
            plan.knowledge_anchor_updates
                .push((known.id, paths, sha, new_stale));
        } else if known.anchored_paths != paths
            || known.anchored_sha != sha
            || matches!(known.stale, Some(Stale::CodeChanged { .. }))
        {
            let cleared = match &known.stale {
                Some(Stale::CodeChanged { .. }) => None,
                other => other.clone(),
            };
            plan.knowledge_anchor_updates.push((
                known.id,
                paths,
                current_head.map(str::to_owned).or(sha),
                cleared,
            ));
        }
    }

    // Pass 1b: Code-anchored staleness & dead-file retirement on agent-noted rules.
    for rule in agent_rules {
        if cancel.load(Ordering::SeqCst) {
            return plan;
        }
        progress += 1;
        on_progress(progress);

        if rule.superseded_by.is_some() {
            retired_r_ids.insert(rule.id);
            plan.retires_rules.push((
                rule.clone(),
                "superseded".to_owned(),
                "Replaced by a newer note.".to_owned(),
            ));
            continue;
        }

        let paths = if rule.anchored_paths.is_empty() {
            extract_anchored_paths(project_dir, &rule.text, &[])
        } else {
            rule.anchored_paths.clone()
        };
        if paths.is_empty() {
            continue;
        }
        let sha = rule
            .anchored_sha
            .clone()
            .or_else(|| current_head.map(str::to_owned));

        let deleted: Vec<String> = if dir_exists {
            paths
                .iter()
                .filter(|p| !project_dir.join(p).exists())
                .cloned()
                .collect()
        } else {
            Vec::new()
        };

        if dir_exists && !deleted.is_empty() && deleted.len() == paths.len() && !rule.pinned {
            retired_r_ids.insert(rule.id);
            let listed = deleted.join(", ");
            plan.retires_rules.push((
                rule.clone(),
                "file deleted".to_owned(),
                format!("{listed} no longer exists in the repository."),
            ));
            continue;
        }

        let mut changed_here: Vec<String> = deleted;
        if let (Some(from_sha), Some(_)) = (sha.as_deref(), current_head) {
            let changed_files =
                cached_changed(&mut diff_cache, project_dir, from_sha, current_head);
            for anchor in &paths {
                if changed_files
                    .iter()
                    .any(|f| anchored_path_matches(anchor, f))
                    && !changed_here.contains(anchor)
                {
                    changed_here.push(anchor.clone());
                }
            }
        }

        if !changed_here.is_empty() {
            plan.stale_flagged += 1;
            let new_stale = Some(Stale::CodeChanged {
                since: now,
                paths: changed_here,
                sha: current_head.unwrap_or_default().to_owned(),
            });
            plan.rule_anchor_updates
                .push((rule.id, paths, sha, new_stale));
        } else if rule.anchored_paths != paths
            || rule.anchored_sha != sha
            || matches!(rule.stale, Some(Stale::CodeChanged { .. }))
        {
            let cleared = match &rule.stale {
                Some(Stale::CodeChanged { .. }) => None,
                other => other.clone(),
            };
            plan.rule_anchor_updates.push((
                rule.id,
                paths,
                current_head.map(str::to_owned).or(sha),
                cleared,
            ));
        }
    }

    // Pass 1c: Code-anchored staleness on agent-authored decisions.
    for decision in agent_decisions {
        if cancel.load(Ordering::SeqCst) {
            return plan;
        }
        progress += 1;
        on_progress(progress);

        let paths = if decision.anchored_paths.is_empty() {
            extract_anchored_paths(project_dir, &decision.text, &[])
        } else {
            decision.anchored_paths.clone()
        };
        if paths.is_empty() {
            continue;
        }
        let sha = decision
            .anchored_sha
            .clone()
            .or_else(|| current_head.map(str::to_owned));

        let mut changed_here: Vec<String> = if dir_exists {
            paths
                .iter()
                .filter(|p| !project_dir.join(p).exists())
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        if let (Some(from_sha), Some(_)) = (sha.as_deref(), current_head) {
            let changed_files =
                cached_changed(&mut diff_cache, project_dir, from_sha, current_head);
            for anchor in &paths {
                if changed_files
                    .iter()
                    .any(|f| anchored_path_matches(anchor, f))
                    && !changed_here.contains(anchor)
                {
                    changed_here.push(anchor.clone());
                }
            }
        }
        if !changed_here.is_empty() {
            plan.stale_flagged += 1;
            plan.decision_anchor_updates.push((
                decision.id,
                paths,
                sha,
                Some(Stale::CodeChanged {
                    since: now,
                    paths: changed_here,
                    sha: current_head.unwrap_or_default().to_owned(),
                }),
            ));
        } else if decision.anchored_paths != paths
            || decision.anchored_sha != sha
            || matches!(decision.stale, Some(Stale::CodeChanged { .. }))
        {
            let cleared = match &decision.stale {
                Some(Stale::CodeChanged { .. }) => None,
                other => other.clone(),
            };
            plan.decision_anchor_updates.push((
                decision.id,
                paths,
                current_head.map(str::to_owned).or(sha),
                cleared,
            ));
        }
    }

    // Pass 2: Deduplicate & merge near-identical / overlapping agent knowledge notes.
    let active_knowledge: Vec<&Knowledge> = agent_knowledge
        .iter()
        .filter(|k| !retired_k_ids.contains(&k.id) && k.stale.is_none())
        .collect();
    let k_clusters = cluster_duplicates(&active_knowledge, |k| (&k.text, &k.anchored_paths));
    let mut merged_k_ids: HashSet<u64> = HashSet::new();
    for cluster in k_clusters {
        if cluster.len() < 2 {
            continue;
        }
        let before: Vec<Knowledge> = cluster.iter().map(|k| (*k).clone()).collect();
        for k in &before {
            merged_k_ids.insert(k.id);
        }
        let merged_text = merge_texts(&before.iter().map(|k| k.text.as_str()).collect::<Vec<_>>());
        let mut merged_about = Vec::new();
        for k in &before {
            for tag in &k.about {
                if !merged_about
                    .iter()
                    .any(|existing: &String| existing.eq_ignore_ascii_case(tag))
                    && merged_about.len() < MAX_ABOUT
                {
                    merged_about.push(tag.clone());
                }
            }
        }
        let mut merged_paths = Vec::new();
        for k in &before {
            for p in &k.anchored_paths {
                if !merged_paths.contains(p) && merged_paths.len() < MAX_ANCHORED_PATHS {
                    merged_paths.push(p.clone());
                }
            }
        }
        let why = format!("Combined {} overlapping agent notes.", before.len());
        plan.merges_knowledge.push(PlannedMerge {
            before,
            merged_text,
            merged_about,
            merged_paths,
            merged_sha: current_head.map(str::to_owned),
            why,
        });
    }

    // Pass 2b: Deduplicate & merge near-identical / overlapping agent-noted rules.
    let active_rules: Vec<&MemoryRule> = agent_rules
        .iter()
        .filter(|r| !retired_r_ids.contains(&r.id) && r.stale.is_none())
        .collect();
    let r_clusters = cluster_duplicates(&active_rules, |r| (&r.text, &r.anchored_paths));
    let mut merged_r_ids: HashSet<u64> = HashSet::new();
    for cluster in r_clusters {
        if cluster.len() < 2 {
            continue;
        }
        let before: Vec<MemoryRule> = cluster.iter().map(|r| (*r).clone()).collect();
        for r in &before {
            merged_r_ids.insert(r.id);
        }
        let merged_text = merge_texts(&before.iter().map(|r| r.text.as_str()).collect::<Vec<_>>());
        let mut merged_paths = Vec::new();
        for r in &before {
            for p in &r.anchored_paths {
                if !merged_paths.contains(p) && merged_paths.len() < MAX_ANCHORED_PATHS {
                    merged_paths.push(p.clone());
                }
            }
        }
        let why = format!("Combined {} overlapping agent notes.", before.len());
        plan.merges_rules.push(PlannedMerge {
            before,
            merged_text,
            merged_about: Vec::new(),
            merged_paths,
            merged_sha: current_head.map(str::to_owned),
            why,
        });
    }

    // Pass 3: Pin recurring patterns (unpinned agent knowledge whose anchored paths are shared by 3+ active entries).
    let mut path_freq: HashMap<&str, usize> = HashMap::new();
    for known in &active_knowledge {
        for p in &known.anchored_paths {
            *path_freq.entry(p.as_str()).or_insert(0) += 1;
        }
    }
    for known in &active_knowledge {
        if known.pinned || merged_k_ids.contains(&known.id) {
            continue;
        }
        if let Some((hot_path, count)) = known
            .anchored_paths
            .iter()
            .filter_map(|p| path_freq.get(p.as_str()).map(|c| (p.as_str(), *c)))
            .find(|(_, c)| *c >= 3)
        {
            plan.pins_knowledge.push((
                (*known).clone(),
                format!("referenced {count}x"),
                format!("Anchored to {hot_path}, referenced across {count} project notes."),
            ));
            break;
        }
    }

    // Pass 4: Contradiction detection among remaining active agent notes.
    let remaining: Vec<SnapEntry> = active_knowledge
        .iter()
        .filter(|k| !merged_k_ids.contains(&k.id))
        .map(|k| SnapEntry::Knowledge(Box::new((*k).clone())))
        .chain(
            active_rules
                .iter()
                .filter(|r| !merged_r_ids.contains(&r.id))
                .map(|r| SnapEntry::AgentRule(Box::new((*r).clone()))),
        )
        .collect();
    let mut flagged_pairs: HashSet<(u64, u64)> = HashSet::new();
    for (i, a) in remaining.iter().enumerate() {
        for b in remaining.iter().skip(i + 1) {
            if !flagged_pairs.contains(&(a.id(), b.id())) && notes_contradict(a, b) {
                flagged_pairs.insert((a.id(), b.id()));
                plan.contradictions.push((
                    a.clone(),
                    b.clone(),
                    "These two agent notes appear to disagree on the same topic; review which one stands."
                        .to_owned(),
                ));
            }
        }
    }

    plan
}

fn commit_dream_plan(
    state: &mut State,
    key: &str,
    now: u64,
    how: &str,
    checked: u32,
    duration_ms: u64,
    plan: DreamPlan,
) -> (bool, Vec<AnchorUpdate>, Option<String>) {
    let mut stale_moved = false;
    let mut changes: Vec<DreamChangeRecord> = Vec::new();
    let mut change_seq = 0u32;
    let mut next_change_id = || {
        change_seq += 1;
        format!("c-{now}-{change_seq}")
    };

    // 1. Apply staleness / anchor updates to agent entries (strictly checking learned.agent.is_some()).
    if let Some(held) = state.held.get_mut(key) {
        for (id, paths, sha, stale) in plan.knowledge_anchor_updates {
            if let Some(known) = held
                .knowledge
                .iter_mut()
                .find(|k| k.id == id && k.learned.agent.is_some())
            {
                let was_stale = known.stale.is_some();
                known.anchored_paths = paths;
                known.anchored_sha = sha;
                known.stale = stale;
                stale_moved |= was_stale != known.stale.is_some();
            }
        }
        for (id, paths, sha, stale) in plan.rule_anchor_updates {
            if let Some(rule) = held
                .rules
                .iter_mut()
                .find(|r| r.id == id && r.learned.agent.is_some())
            {
                let was_stale = rule.stale.is_some();
                rule.anchored_paths = paths;
                rule.anchored_sha = sha;
                rule.stale = stale;
                stale_moved |= was_stale != rule.stale.is_some();
            }
        }
    }

    // 2. Apply knowledge merges.
    for merge in plan.merges_knowledge {
        let all_present = state.held.get(key).is_some_and(|held| {
            merge.before.iter().all(|b| {
                held.knowledge
                    .iter()
                    .any(|k| k.id == b.id && k.learned.agent.is_some())
            })
        });
        if !all_present {
            continue;
        }
        let new_id = state.next_id(key);
        let Some(held) = state.held.get_mut(key) else {
            break;
        };
        let ids: HashSet<u64> = merge.before.iter().map(|k| k.id).collect();
        let Some(newest) = merge.before.iter().max_by_key(|k| k.learned.at).cloned() else {
            continue;
        };
        let pinned = merge.before.iter().any(|k| k.pinned) || merge.before.len() >= 3;
        let sensitive = merge.before.iter().any(|k| k.sensitive);
        let check = merge.before.iter().find_map(|k| k.check.clone());
        let merged = Knowledge {
            id: new_id,
            text: merge.merged_text,
            about: merge.merged_about,
            sensitive,
            check,
            learned: newest.learned,
            was: None,
            checked: None,
            stale: None,
            moved: None,
            pinned,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: Some(now),
            anchored_paths: merge.merged_paths,
            anchored_sha: merge.merged_sha,
        };
        held.knowledge.retain(|k| !ids.contains(&k.id));
        held.knowledge.push(merged.clone());
        changes.push(DreamChangeRecord {
            id: next_change_id(),
            kind: DreamChangeKind::Merge,
            before: merge
                .before
                .into_iter()
                .map(|k| SnapEntry::Knowledge(Box::new(k)))
                .collect(),
            after: Some(SnapEntry::Knowledge(Box::new(merged))),
            short: None,
            why: Some(merge.why),
            undone: false,
        });
    }

    // 3. Apply agent-rule merges.
    for merge in plan.merges_rules {
        let all_present = state.held.get(key).is_some_and(|held| {
            merge.before.iter().all(|b| {
                held.rules
                    .iter()
                    .any(|r| r.id == b.id && r.learned.agent.is_some())
            })
        });
        if !all_present {
            continue;
        }
        let new_id = state.next_id(key);
        let Some(held) = state.held.get_mut(key) else {
            break;
        };
        let ids: HashSet<u64> = merge.before.iter().map(|r| r.id).collect();
        let Some(newest) = merge.before.iter().max_by_key(|r| r.learned.at).cloned() else {
            continue;
        };
        let pinned = merge.before.iter().any(|r| r.pinned) || merge.before.len() >= 3;
        let sensitive = merge.before.iter().any(|r| r.sensitive);
        let merged = MemoryRule {
            id: new_id,
            text: merge.merged_text,
            sensitive,
            learned: newest.learned,
            was: None,
            moved: None,
            pinned,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: Some(now),
            anchored_paths: merge.merged_paths,
            anchored_sha: merge.merged_sha,
            stale: None,
        };
        held.rules.retain(|r| !ids.contains(&r.id));
        held.rules.push(merged.clone());
        changes.push(DreamChangeRecord {
            id: next_change_id(),
            kind: DreamChangeKind::Merge,
            before: merge
                .before
                .into_iter()
                .map(|r| SnapEntry::AgentRule(Box::new(r)))
                .collect(),
            after: Some(SnapEntry::AgentRule(Box::new(merged))),
            short: None,
            why: Some(merge.why),
            undone: false,
        });
    }

    // 4. Apply agent knowledge & agent rule retirements.
    if let Some(held) = state.held.get_mut(key) {
        for (known, short, why) in plan.retires_knowledge {
            if let Some(pos) = held
                .knowledge
                .iter()
                .position(|k| k.id == known.id && k.learned.agent.is_some())
            {
                let removed = held.knowledge.remove(pos);
                stale_moved |= removed.stale.is_some();
                changes.push(DreamChangeRecord {
                    id: next_change_id(),
                    kind: DreamChangeKind::Retire,
                    before: vec![SnapEntry::Knowledge(Box::new(removed))],
                    after: None,
                    short: Some(short),
                    why: Some(why),
                    undone: false,
                });
            }
        }
        for (rule, short, why) in plan.retires_rules {
            if let Some(pos) = held
                .rules
                .iter()
                .position(|r| r.id == rule.id && r.learned.agent.is_some())
            {
                let removed = held.rules.remove(pos);
                stale_moved |= removed.stale.is_some();
                changes.push(DreamChangeRecord {
                    id: next_change_id(),
                    kind: DreamChangeKind::Retire,
                    before: vec![SnapEntry::AgentRule(Box::new(removed))],
                    after: None,
                    short: Some(short),
                    why: Some(why),
                    undone: false,
                });
            }
        }
        for (known, short, why) in plan.pins_knowledge {
            if let Some(entry) = held
                .knowledge
                .iter_mut()
                .find(|k| k.id == known.id && k.learned.agent.is_some() && !k.pinned)
            {
                let prior = entry.clone();
                entry.pinned = true;
                changes.push(DreamChangeRecord {
                    id: next_change_id(),
                    kind: DreamChangeKind::Pin,
                    before: vec![SnapEntry::Knowledge(Box::new(prior))],
                    after: Some(SnapEntry::Knowledge(Box::new(entry.clone()))),
                    short: Some(short),
                    why: Some(why),
                    undone: false,
                });
            }
        }
    }

    // 5. Record contradictions (non-destructive).
    for (a, b, why) in plan.contradictions {
        changes.push(DreamChangeRecord {
            id: next_change_id(),
            kind: DreamChangeKind::Contradiction,
            before: vec![a, b],
            after: None,
            short: Some("contradiction".to_owned()),
            why: Some(why),
            undone: false,
        });
    }

    let mut run = DreamRunRecord {
        id: format!("dream-{now}"),
        ran_at: now,
        how: how.to_owned(),
        checked,
        duration_ms,
        counts: DreamCounts::default(),
        changes,
    };
    run.recompute_counts(plan.stale_flagged);

    let delta_summary = if run.counts.merged > 0 || run.counts.retired > 0 || run.counts.pinned > 0
    {
        Some(format!(
            "Dream consolidation: {} merged, {} retired, {} pinned.",
            run.counts.merged, run.counts.retired, run.counts.pinned
        ))
    } else {
        None
    };

    let held = state
        .held
        .entry(key.to_owned())
        .or_insert_with(|| Held::new(key, Store::Project));
    held.dream_log.runs.insert(0, run);
    held.dream_log.runs.truncate(MAX_DREAM_RUNS);

    (stale_moved, plan.decision_anchor_updates, delta_summary)
}

fn apply_undo_redo(
    core: &Core,
    project: &str,
    run_id: &str,
    change_id: &str,
    redo: bool,
) -> Result<(), String> {
    let mut state = core.memory().state.locked();
    let key = state.key_of(project);
    let Some(held) = state.held.get_mut(&key) else {
        return Err("No dream log kept for this project".into());
    };
    let Some(run_idx) = held.dream_log.runs.iter().position(|r| r.id == run_id) else {
        return Err("Dream run not found".into());
    };
    let Some(run) = held.dream_log.runs.get(run_idx) else {
        return Err("Dream run not found".into());
    };
    let Some(chg_idx) = run.changes.iter().position(|c| c.id == change_id) else {
        return Err("Dream change not found".into());
    };
    let Some(change) = run.changes.get(chg_idx).cloned() else {
        return Err("Dream change not found".into());
    };
    let target_undone = !redo;
    if change.undone == target_undone {
        return Ok(());
    }

    match change.kind {
        DreamChangeKind::Merge => {
            if target_undone {
                // Undo merge: remove merged entry, restore every original snapshot verbatim.
                if let Some(after) = &change.after {
                    remove_snap_id(held, after);
                }
                for snap in &change.before {
                    restore_snap(held, snap);
                }
            } else {
                // Redo merge: remove original entries, restore merged entry.
                for snap in &change.before {
                    remove_snap_id(held, snap);
                }
                if let Some(after) = &change.after {
                    restore_snap(held, after);
                }
            }
        }
        DreamChangeKind::Retire => {
            if target_undone {
                for snap in &change.before {
                    restore_snap(held, snap);
                }
            } else {
                for snap in &change.before {
                    remove_snap_id(held, snap);
                }
            }
        }
        DreamChangeKind::Pin => {
            if let Some(first) = change.before.first() {
                match first {
                    SnapEntry::Knowledge(prior) => {
                        if let Some(k) = held.knowledge.iter_mut().find(|k| k.id == prior.id) {
                            k.pinned = if target_undone { prior.pinned } else { true };
                        }
                    }
                    SnapEntry::AgentRule(prior) => {
                        if let Some(r) = held.rules.iter_mut().find(|r| r.id == prior.id) {
                            r.pinned = if target_undone { prior.pinned } else { true };
                        }
                    }
                    SnapEntry::Decision(_) => {}
                }
            }
        }
        DreamChangeKind::Contradiction => {}
    }

    if let Some(run) = held.dream_log.runs.get_mut(run_idx) {
        let active_contradictions = run
            .changes
            .iter()
            .filter(|c| c.kind == DreamChangeKind::Contradiction && !c.undone)
            .count() as u32;
        let stale_only = run.counts.needs_check.saturating_sub(active_contradictions);
        if let Some(chg) = run.changes.get_mut(chg_idx) {
            chg.undone = target_undone;
        }
        run.recompute_counts(stale_only);
    }
    core.memory().save(&mut state, &key);
    drop(state);

    let verb = if target_undone { "undone" } else { "redone" };
    core.memory()
        .record_change(Some(key), format!("Dream change {change_id} {verb}."));
    tell_clients(core, true);
    Ok(())
}

fn remove_snap_id(held: &mut Held, snap: &SnapEntry) {
    match snap {
        SnapEntry::Knowledge(k) => held.knowledge.retain(|entry| entry.id != k.id),
        SnapEntry::AgentRule(r) => held.rules.retain(|entry| entry.id != r.id),
        SnapEntry::Decision(_) => {}
    }
}

fn restore_snap(held: &mut Held, snap: &SnapEntry) {
    match snap {
        SnapEntry::Knowledge(k) => {
            if let Some(existing) = held.knowledge.iter_mut().find(|entry| entry.id == k.id) {
                *existing = (**k).clone();
            } else {
                held.knowledge.push((**k).clone());
            }
        }
        SnapEntry::AgentRule(r) => {
            if let Some(existing) = held.rules.iter_mut().find(|entry| entry.id == r.id) {
                *existing = (**r).clone();
            } else {
                held.rules.push((**r).clone());
            }
        }
        SnapEntry::Decision(_) => {}
    }
}

fn normalized_words(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_ascii_lowercase)
        .filter(|w| w.chars().count() >= 3 && !STOP_WORDS.contains(&w.as_str()))
        .collect()
}

fn normalize_plain(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn has_cue(text: &str, cues: &[&str]) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'')
        .map(str::to_ascii_lowercase)
        .any(|w| cues.contains(&w.as_str()))
}

fn opposite_polarity(a: &str, b: &str) -> bool {
    let (a_neg, a_pos) = (has_cue(a, &NEGATIVE_CUES), has_cue(a, &POSITIVE_CUES));
    let (b_neg, b_pos) = (has_cue(b, &NEGATIVE_CUES), has_cue(b, &POSITIVE_CUES));
    (a_neg && !a_pos && b_pos && !b_neg) || (b_neg && !b_pos && a_pos && !a_neg)
}

fn distinct_numbers(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn notes_contradict(a: &SnapEntry, b: &SnapEntry) -> bool {
    let (ta, tb) = (a.text(), b.text());
    let (wa, wb) = (normalized_words(ta), normalized_words(tb));
    if wa.len() < 3 || wb.len() < 3 {
        return false;
    }
    let shared = wa.intersection(&wb).count();
    let union = wa.union(&wb).count();
    if shared < 3 || union == 0 {
        return false;
    }
    let jaccard = shared as f32 / union as f32;
    if jaccard < 0.35 {
        return false;
    }
    if opposite_polarity(ta, tb) {
        return true;
    }
    let (na, nb) = (distinct_numbers(ta), distinct_numbers(tb));
    !na.is_empty() && !nb.is_empty() && na != nb && jaccard >= 0.45
}

fn are_mergeable(a_text: &str, a_paths: &[String], b_text: &str, b_paths: &[String]) -> bool {
    if opposite_polarity(a_text, b_text) {
        return false;
    }
    let (na, nb) = (normalize_plain(a_text), normalize_plain(b_text));
    if na == nb {
        return true;
    }
    if na.len().min(nb.len()) >= 18 && (na.contains(&nb) || nb.contains(&na)) {
        return true;
    }
    let (wa, wb) = (normalized_words(a_text), normalized_words(b_text));
    if wa.is_empty() || wb.is_empty() {
        return false;
    }
    let shared = wa.intersection(&wb).count();
    let union = wa.union(&wb).count();
    let jaccard = shared as f32 / union as f32;
    if shared >= 3 && jaccard >= 0.62 {
        return true;
    }
    let shared_path = !a_paths.is_empty() && a_paths.iter().any(|p| b_paths.iter().any(|q| p == q));
    shared_path && shared >= 2 && jaccard >= 0.45
}

fn cluster_duplicates<'a, T>(
    items: &[&'a T],
    fields: impl Fn(&T) -> (&str, &[String]),
) -> Vec<Vec<&'a T>> {
    let mut visited: HashSet<usize> = HashSet::new();
    let mut clusters = Vec::new();
    for (i, item_i) in items.iter().enumerate() {
        if !visited.insert(i) {
            continue;
        }
        let mut group = vec![*item_i];
        let (ti, pi) = fields(item_i);
        for (j, item_j) in items.iter().enumerate().skip(i + 1) {
            if visited.contains(&j) {
                continue;
            }
            let (tj, pj) = fields(item_j);
            if are_mergeable(ti, pi, tj, pj) {
                visited.insert(j);
                group.push(*item_j);
            }
        }
        if group.len() >= 2 {
            clusters.push(group);
        }
    }
    clusters
}

fn merge_texts(texts: &[&str]) -> String {
    let mut sorted: Vec<&str> = texts.to_vec();
    sorted.sort_by_key(|s| std::cmp::Reverse(s.chars().count()));
    let Some((first, rest)) = sorted.split_first() else {
        return String::new();
    };
    let base = first.trim().to_owned();
    let mut base_words = normalized_words(&base);
    let mut out = base;
    for extra in rest {
        let extra = extra.trim();
        let extra_words = normalized_words(extra);
        if extra_words.is_empty() {
            continue;
        }
        let novel = extra_words
            .iter()
            .filter(|w| !base_words.contains(*w))
            .count();
        if novel * 5 >= extra_words.len() * 2
            && out.chars().count() + extra.chars().count() + 2 <= 280
        {
            let trimmed_out = out.trim_end_matches('.');
            out = format!("{trimmed_out}; {extra}");
            base_words.extend(extra_words);
        }
    }
    out
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
mod tests {
    use super::*;
    use sikemux_view::memory::Learned;

    fn agent_learned(name: &str, at: u64) -> Learned {
        Learned {
            agent: Some(format!("agent-{name}")),
            name: Some(name.to_owned()),
            feed: None,
            turn: None,
            at,
            with: None,
            person: None,
        }
    }

    fn person_learned(at: u64) -> Learned {
        Learned {
            agent: None,
            name: None,
            feed: None,
            turn: None,
            at,
            with: None,
            person: Some("Kishore".to_owned()),
        }
    }

    fn sample_knowledge(
        id: u64,
        text: &str,
        about: Vec<&str>,
        anchored_paths: Vec<&str>,
        anchored_sha: Option<&str>,
        learned: Learned,
    ) -> Knowledge {
        Knowledge {
            id,
            text: text.to_owned(),
            about: about.into_iter().map(str::to_owned).collect(),
            sensitive: false,
            check: None,
            learned,
            was: None,
            checked: None,
            stale: None,
            moved: None,
            pinned: false,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: anchored_paths.into_iter().map(str::to_owned).collect(),
            anchored_sha: anchored_sha.map(str::to_owned),
        }
    }

    fn sample_rule(id: u64, text: &str, learned: Learned) -> MemoryRule {
        MemoryRule {
            id,
            text: text.to_owned(),
            sensitive: false,
            learned,
            was: None,
            moved: None,
            pinned: false,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
            stale: None,
        }
    }

    #[test]
    fn dreaming_never_touches_user_rules_and_merges_and_undoes_agent_notes() {
        let dir = tempfile::tempdir().unwrap();
        let src_dir = dir.path().join("src/webhooks");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("stripe.ts"), "export const ok = true;\n").unwrap();

        let mut state = State::default();
        let key = dir.path().to_string_lossy().into_owned();
        let mut held = Held::new(&key, Store::Project);
        held.next = 20;
        // User-authored rules (including near-duplicates): MUST NEVER be touched by dreaming.
        held.rules.push(sample_rule(
            1,
            "Always run pnpm check before every commit.",
            person_learned(100),
        ));
        held.rules.push(sample_rule(
            2,
            "Always run pnpm check before every commit!",
            person_learned(200),
        ));
        // Duplicate agent knowledge notes on the same anchored file: SHOULD be merged.
        held.knowledge.push(sample_knowledge(
            10,
            "Stripe webhooks retry for up to 3 days in src/webhooks/stripe.ts.",
            vec!["src/webhooks/stripe.ts"],
            vec!["src/webhooks/stripe.ts"],
            None,
            agent_learned("Suzuha", 300),
        ));
        held.knowledge.push(sample_knowledge(
            11,
            "Stripe webhooks retry for 3 days so src/webhooks/stripe.ts must stay idempotent.",
            vec!["src/webhooks/stripe.ts"],
            vec!["src/webhooks/stripe.ts"],
            None,
            agent_learned("Yajirobe", 400),
        ));
        // Agent note anchored to a deleted file: SHOULD be retired.
        held.knowledge.push(sample_knowledge(
            12,
            "Product search reads Algolia in src/search/algolia.ts.",
            vec!["src/search/algolia.ts"],
            vec!["src/search/algolia.ts"],
            None,
            agent_learned("Botan", 500),
        ));
        state.held.insert(key.clone(), held);

        let agent_k: Vec<Knowledge> = state.held[&key]
            .knowledge
            .iter()
            .filter(|k| k.learned.agent.is_some())
            .cloned()
            .collect();
        let agent_r: Vec<MemoryRule> = state.held[&key]
            .rules
            .iter()
            .filter(|r| r.learned.agent.is_some())
            .cloned()
            .collect();

        let cancel = AtomicBool::new(false);
        let plan = compute_dream_plan(
            dir.path(),
            None,
            &agent_k,
            &agent_r,
            &[],
            10_000,
            &cancel,
            |_| {},
        );
        commit_dream_plan(&mut state, &key, 10_000, "asked by you", 3, 12, plan);

        let held = &state.held[&key];
        // Hard invariant: user rules are 100% untouched.
        assert_eq!(held.rules.len(), 2);
        assert_eq!(held.rules[0].id, 1);
        assert_eq!(held.rules[1].id, 2);

        // Agent notes: #10 and #11 merged into 1 new note, #12 retired.
        assert_eq!(held.knowledge.len(), 1);
        assert_eq!(held.dream_log.runs.len(), 1);
        let run = &held.dream_log.runs[0];
        assert_eq!(run.counts.merged, 1);
        assert_eq!(run.counts.retired, 1);

        // Verify exact 1-click Undo restores both merged notes and retired note cleanly.
        let merge_change = run
            .changes
            .iter()
            .find(|c| c.kind == DreamChangeKind::Merge)
            .unwrap()
            .clone();
        let retire_change = run
            .changes
            .iter()
            .find(|c| c.kind == DreamChangeKind::Retire)
            .unwrap()
            .clone();

        let held = state.held.get_mut(&key).unwrap();
        if let Some(after) = &merge_change.after {
            remove_snap_id(held, after);
        }
        for snap in &merge_change.before {
            restore_snap(held, snap);
        }
        for snap in &retire_change.before {
            restore_snap(held, snap);
        }
        let ids: HashSet<u64> = held.knowledge.iter().map(|k| k.id).collect();
        assert!(ids.contains(&10));
        assert!(ids.contains(&11));
        assert!(ids.contains(&12));
        assert_eq!(held.knowledge.len(), 3);
    }

    #[test]
    fn code_anchored_staleness_flags_entries_when_git_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| Git::at(dir.path()).text(args).expect("git command");
        git(&["init"]);
        git(&["config", "user.email", "test@sikemux.dev"]);
        git(&["config", "user.name", "Test"]);

        let tax_dir = dir.path().join("src/tax");
        std::fs::create_dir_all(&tax_dir).unwrap();
        std::fs::write(tax_dir.join("rules.ts"), "export const vat = 0.25;\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "initial"]);

        let sha1 = head_sha(dir.path()).expect("HEAD sha1");
        let extracted = extract_anchored_paths(
            dir.path(),
            "Tax rules live in src/tax/rules.ts and run at checkout.",
            &["src/tax/rules.ts".to_owned()],
        );
        assert_eq!(extracted, vec!["src/tax/rules.ts"]);

        let note = sample_knowledge(
            42,
            "Tax rules live in src/tax/rules.ts and run at checkout.",
            vec!["src/tax/rules.ts"],
            vec!["src/tax/rules.ts"],
            Some(&sha1),
            agent_learned("Crusch", 100),
        );

        // Modify the anchored file and commit.
        std::fs::write(tax_dir.join("rules.ts"), "export const vat = 0.20;\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "change tax rate"]);
        let sha2 = head_sha(dir.path()).expect("HEAD sha2");
        assert_ne!(sha1, sha2);

        let cancel = AtomicBool::new(false);
        let plan = compute_dream_plan(
            dir.path(),
            Some(&sha2),
            &[note],
            &[],
            &[],
            20_000,
            &cancel,
            |_| {},
        );
        assert_eq!(plan.stale_flagged, 1);
        assert_eq!(plan.knowledge_anchor_updates.len(), 1);
        match &plan.knowledge_anchor_updates[0].3 {
            Some(Stale::CodeChanged { paths, sha, .. }) => {
                assert_eq!(paths, &vec!["src/tax/rules.ts".to_owned()]);
                assert_eq!(sha, &sha2);
            }
            other => panic!("expected CodeChanged stale, got {other:?}"),
        }
    }
}
