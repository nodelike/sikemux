use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rayon::prelude::*;
use serde_json::Value;
use std::collections::HashSet;

use super::context::{last_line_matching, session_transcript_path, SessionContext};
use super::dir_cache;
use super::index::{indexed, Indexed};
use super::is_jsonl;
use super::recent::{Found, Hit, Listed, PageScan};
use super::rename::append_line;
use super::roots::agent_config_root;
use super::search::{Hear, Speaker};
use super::tokens::{ModelTally, ReadState, TokenCount};
use super::transcript::{self, written, Said};
use super::AgentSession;
use super::{
    condense, file_stamp, push_texts, read_prefix, read_suffix, text_from_content, FileStamp,
    MAX_AGENT_TRANSCRIPTS_INSPECTED,
};
use crate::agent_accounts::defaults::{clean_model, json_effort, json_model};
use crate::agent_accounts::folders;
use crate::agent_accounts::sign_in::{self, SignIn};
use crate::agent_accounts::status::{self, AccountStatus, AgentStatus};
use crate::agent_accounts::usage::{self, Usage};
use crate::agent_catalog::AgentKind;
use crate::agent_ops::AskOnce;
use crate::agent_ops::Pending;
use crate::agent_ops::{AgentOps, SessionPlaces};
use crate::agent_ops::{SaidReader, TokenCounter};
use crate::git::ai_provider;
use crate::launch::skills;
use crate::launch::tools::TerminalSetup;
use notify::RecursiveMode;
use sikemux_process::user_environment::shell_var;
use std::collections::BTreeMap;
use std::future::ready;

// ---- claude — ~/.claude/projects/<cwd-dashed>/<uuid>.jsonl --------------
const MAX_PROJECT_DIR_NAME: usize = 200;

/// Claude Code turns every character of the cwd that is not an ASCII letter or digit into
/// `-`, counting UTF-16 units, and cuts names past 200 characters before adding a hash.
pub fn claude_project_dir(root: &Path, cwd: &str) -> PathBuf {
    let projects = root.join("projects");
    let mut name = String::new();
    for c in cwd.chars() {
        if c.is_ascii_alphanumeric() {
            name.push(c);
        } else {
            name.extend(std::iter::repeat_n('-', c.len_utf16()));
        }
    }
    if name.len() <= MAX_PROJECT_DIR_NAME {
        return projects.join(name);
    }
    let prefix = format!("{}-", name.get(..MAX_PROJECT_DIR_NAME).unwrap_or(&name));
    fs::read_dir(&projects)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&prefix))
        })
        .unwrap_or_else(|| projects.join(prefix))
}

pub(super) fn claude_sessions(cwd: &str, config_path: Option<&str>) -> Vec<AgentSession> {
    let Some(root) = agent_config_root("claude", config_path) else {
        return Vec::new();
    };
    let dir = claude_project_dir(&root, cwd);
    let mut files = dir_cache::list_dir(&dir, is_jsonl, true);
    files.sort_unstable_by_key(|file| std::cmp::Reverse(file.stamp.modified_ns));
    files.truncate(MAX_AGENT_TRANSCRIPTS_INSPECTED);
    // Titles come from reading each transcript, so fan the per-file work out
    // across rayon's pool instead of scanning sessions one at a time.
    let mut out: Vec<AgentSession> = files
        .par_iter()
        .filter_map(|file| {
            let id = file.path.file_stem().and_then(|s| s.to_str())?;
            let read = claude_read_cached(&file.path, file.stamp, file.indexed.as_ref());
            let title = read.title.clone()?;
            Some(AgentSession {
                id: id.to_string(),
                title,
                mtime: file.stamp.unix_secs(),
            })
        })
        .collect();
    out.sort_by_key(|item| std::cmp::Reverse(item.mtime));
    out
}

pub(super) fn claude_session(path: &Path, stamp: FileStamp) -> Option<AgentSession> {
    let id = path.file_stem().and_then(|s| s.to_str())?;
    let title = claude_read(path, stamp).title.clone()?;
    Some(AgentSession {
        id: id.to_string(),
        title,
        mtime: stamp.unix_secs(),
    })
}

/// Each project has its own transcript folder, so only the projects asked for are read.
pub(super) fn claude_recent(scan: &PageScan<'_>, config_path: Option<&str>) -> Vec<Hit> {
    let Some(root) = agent_config_root("claude", config_path) else {
        return Vec::new();
    };
    let explicit = scan.projects().is_some();
    let folders: Vec<(PathBuf, Option<String>)> = match scan.projects() {
        Some(projects) => projects
            .map(|project| (claude_project_dir(&root, project), Some(project.clone())))
            .collect(),
        None => dir_cache::list_subdirs(&root.join("projects"))
            .into_iter()
            .map(|path| (path, None))
            .collect(),
    };
    let mut listed = Vec::new();
    for (folder, project) in folders {
        for file in dir_cache::list_dir(&folder, is_jsonl, explicit) {
            listed.push(Listed {
                at_ms: file.stamp.unix_millis(),
                key: file.key,
                item: (file.path, file.stamp, file.indexed, project.clone()),
            });
        }
    }
    scan.collect(listed, |(path, stamp, cached, project)| {
        let id = path.file_stem().and_then(|s| s.to_str())?;
        let read = claude_read_cached(path, *stamp, cached.as_ref());
        let title = read.title.clone()?;
        let project = project.clone().or_else(|| read.cwd.clone())?;
        Some(Found {
            project,
            session: AgentSession {
                id: id.to_string(),
                title,
                mtime: stamp.unix_secs(),
            },
            place: Some(path.clone()),
            stamp: Some(*stamp),
        })
    })
}

fn claude_read_cached(
    path: &Path,
    stamp: FileStamp,
    cached: Option<&Arc<Indexed>>,
) -> Arc<Indexed> {
    if let Some(read) = cached {
        return read.clone();
    }
    let read = claude_read(path, stamp);
    dir_cache::remember_indexed(path, stamp, read.clone());
    read
}

fn claude_read(path: &Path, stamp: FileStamp) -> Arc<Indexed> {
    indexed(AgentKind::Claude, path, stamp, || claude_index(path))
}

#[derive(Default)]
struct ClaudeTitles {
    custom: Option<String>,
    ai: Option<String>,
    first_user: Option<String>,
    /// Text Claude Code wrote into the conversation itself, such as a message
    /// relayed from another session. It names a session only when nothing was typed.
    first_harness: Option<String>,
}

impl ClaudeTitles {
    /// `custom-title` is what `/rename` and the Claude desktop app write, so it
    /// outranks the title Claude generates for itself.
    fn resolve(self) -> Option<String> {
        self.custom
            .or(self.ai)
            .or(self.first_user)
            .or(self.first_harness)
    }
}

/// Pull a stored title out of one transcript line. Both kinds are appended as the
/// session grows, so the last one wins.
fn scan_claude_title_line(line: &str, titles: &mut ClaudeTitles) {
    if line.contains("\"type\":\"custom-title\"") {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            if let Some(t) = v
                .get("customTitle")
                .and_then(|t| t.as_str())
                .and_then(condense)
            {
                titles.custom = Some(t);
            }
        }
    } else if line.contains("\"type\":\"ai-title\"") {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            if let Some(t) = v.get("aiTitle").and_then(|t| t.as_str()).and_then(condense) {
                titles.ai = Some(t);
            }
        }
    }
}

/// As above, plus `first_user` (first write wins) for sessions with no stored title.
fn scan_claude_line(line: &str, titles: &mut ClaudeTitles) {
    scan_claude_title_line(line, titles);
    if titles.first_user.is_none() && line.contains("\"type\":\"user\"") {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            if v.get("type").and_then(|t| t.as_str()) == Some("user") {
                let text = v
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(text_from_content)
                    .and_then(|text| condense(&super::for_agent::person_wrote(&text)));
                if v.get("isMeta").and_then(Value::as_bool) == Some(true) {
                    titles.first_harness = titles.first_harness.take().or(text);
                } else {
                    titles.first_user = text;
                }
            }
        }
    }
}

/// Names a session the way Claude's `/rename` does.
fn rename_claude_session(
    cwd: &str,
    session_id: &str,
    name: &str,
    config_path: Option<&str>,
) -> Result<(), String> {
    let path = session_transcript_path(AgentKind::Claude, cwd, session_id, config_path)
        .filter(|path| path.is_file())
        .ok_or("session not found")?;
    let line = format!(
        r#"{{"type":"custom-title","customTitle":{},"sessionId":{}}}"#,
        Value::from(name),
        Value::from(session_id),
    );
    append_line(&path, &line)
}

/// Claude keeps a session's subagent transcripts, file snapshots and todo lists
/// beside the transcript, each named by the session id.
fn remove_claude_leftovers(root: &Path, transcript: &Path, session_id: &str) {
    if let Some(project) = transcript.parent() {
        let _ = fs::remove_dir_all(project.join(session_id));
    }
    let _ = fs::remove_dir_all(root.join("file-history").join(session_id));
    let Ok(todos) = fs::read_dir(root.join("todos")) else {
        return;
    };
    let prefix = format!("{session_id}-");
    for entry in todos.flatten() {
        let name = entry.file_name();
        let ours = name
            .to_str()
            .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".json"));
        if ours {
            let _ = fs::remove_file(entry.path());
        }
    }
}

// Bound the per-file read: the first user prompt sits near the top and Claude
// emits `ai-title` entries continuously (so the freshest title sits at the end),
// which lets us skip the middle of multi-MB transcripts.
pub(super) const CLAUDE_HEAD_BYTES: u64 = 128 * 1024;
pub(super) const CLAUDE_TAIL_BYTES: u64 = 128 * 1024;

/// Its title, and the folder it ran in, which its project folder's name keeps only lossily.
fn claude_index(path: &Path) -> Indexed {
    let Ok(mut file) = fs::File::open(path) else {
        return Indexed::default();
    };
    let len = file.metadata().map_or(0, |metadata| metadata.len());

    let mut titles = ClaudeTitles::default();
    let mut cwd = None;

    // Head: captures the first user prompt and any early title. For small
    // transcripts this covers the whole file, keeping the result exact.
    // Cheap substring guards keep us from JSON-parsing every line.
    let head = read_prefix(&mut file, CLAUDE_HEAD_BYTES.min(len)).unwrap_or_default();
    for line in head.lines() {
        scan_claude_line(line, &mut titles);
        if cwd.is_none() && line.contains("\"cwd\"") {
            cwd = serde_json::from_str::<Value>(line)
                .ok()
                .and_then(|value| value.get("cwd")?.as_str().map(str::to_owned));
        }
    }

    // Tail: the freshest title lives at the end of large transcripts. Skip the
    // first (likely partial) line.
    if len > CLAUDE_HEAD_BYTES {
        if let Some(tail) = read_suffix(&mut file, len.saturating_sub(CLAUDE_TAIL_BYTES)) {
            for line in tail.lines().skip(1) {
                scan_claude_title_line(line, &mut titles);
            }
        }
    }

    Indexed {
        id: None,
        cwd,
        title: titles.resolve(),
    }
}

/// Lines the CLI wrote itself: injected context, subagents' turns, the summary
/// a compacted session starts from, and API errors.
const ASIDES: [&str; 4] = [
    "isMeta",
    "isSidechain",
    "isCompactSummary",
    "isApiErrorMessage",
];

/// What one transcript line adds to what the person and Claude wrote: typed
/// prompts and Claude's replies, never tool calls, their output or thinking.
pub(super) fn claude_prose(line: &str, prose: &mut dyn Hear) {
    let user = line.contains("\"type\":\"user\"");
    if user && line.contains("\"tool_result\"") {
        return;
    }
    let replied = line.contains("\"type\":\"assistant\"") && line.contains("\"type\":\"text\"");
    if !user && !replied {
        return;
    }
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let kind = value.get("type").and_then(Value::as_str);
    let aside = |key: &str| value.get(key).and_then(Value::as_bool) == Some(true);
    if !matches!(kind, Some("user" | "assistant")) || ASIDES.into_iter().any(aside) {
        return;
    }
    let Some(content) = value
        .get("message")
        .and_then(|message| message.get("content"))
    else {
        return;
    };
    let by = match kind {
        Some("user") => Speaker::Person,
        _ => Speaker::Agent,
    };
    push_texts(content, by, prose);
}

/// Claude keeps each session in `projects/<project>/<session>.jsonl`.
fn claude_transcript(root: &Path, cwd: Option<&str>, id: &str) -> Option<PathBuf> {
    let file_name = format!("{id}.jsonl");
    if let Some(path) = cwd.and_then(|cwd| written(claude_project_dir(root, cwd).join(&file_name)))
    {
        return Some(path);
    }
    let mut projects: Vec<PathBuf> = fs::read_dir(root.join("projects"))
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    projects.sort();
    projects
        .into_iter()
        .find_map(|project| written(project.join(&file_name)))
}

/// A main-thread assistant message fills the window with everything it read
/// and wrote.
fn claude_context_line(line: &str) -> Option<SessionContext> {
    if !line.contains("\"type\":\"assistant\"") {
        return None;
    }
    let value = serde_json::from_str::<Value>(line).ok()?;
    if value.get("type").and_then(Value::as_str) != Some("assistant")
        || value.get("isSidechain").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let message = value.get("message")?;
    let model = message.get("model").and_then(Value::as_str);
    if model == Some("<synthetic>") {
        return None;
    }
    let usage = message.get("usage")?;
    let used = [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
        "output_tokens",
    ]
    .iter()
    .map(|key| usage.get(key).and_then(Value::as_u64).unwrap_or(0))
    .sum();
    Some(SessionContext {
        used,
        size: None,
        model: model.map(str::to_owned),
    })
}

pub struct Claude;

impl AgentOps for Claude {
    fn sessions(&self, cwd: &str, config_path: Option<&str>) -> Vec<AgentSession> {
        claude_sessions(cwd, config_path)
    }

    fn recent(&self, scan: &PageScan<'_>, config_path: Option<&str>) -> Vec<Hit> {
        claude_recent(scan, config_path)
    }

    fn session_place(&self, path: &Path) -> Option<PathBuf> {
        is_jsonl(path).then(|| path.to_path_buf())
    }

    /// Claude files each project's transcripts in a folder of their own, so this
    /// trusts the caller on the folder.
    fn session_at(
        &self,
        place: &Path,
        _cwd: &str,
        _config_path: Option<&str>,
    ) -> Option<AgentSession> {
        claude_session(place, file_stamp(place))
    }

    fn session_places(&self, cwd: &str, config_path: Option<&str>) -> SessionPlaces {
        SessionPlaces {
            sessions: agent_config_root("claude", config_path)
                .map(|root| (claude_project_dir(&root, cwd), RecursiveMode::NonRecursive))
                .into_iter()
                .collect(),
            listings: Vec::new(),
        }
    }

    fn prose_line(&self) -> Option<fn(&str, &mut dyn Hear)> {
        Some(claude_prose)
    }

    fn rename_saved(
        &self,
        cwd: &str,
        session_id: &str,
        name: &str,
        config_path: Option<&str>,
    ) -> Option<Result<(), String>> {
        Some(rename_claude_session(cwd, session_id, name, config_path))
    }

    fn transcript(&self, root: &Path, cwd: Option<&str>, id: &str) -> Option<PathBuf> {
        claude_transcript(root, cwd, id)
    }

    fn context(&self, transcript: &Path) -> Option<SessionContext> {
        last_line_matching(transcript, claude_context_line)
    }

    fn project_folder(&self, root: &Path, cwd: &str) -> Option<PathBuf> {
        Some(claude_project_dir(root, cwd))
    }

    fn delete_leftovers(&self, root: &Path, transcript: &Path, session_id: &str) {
        remove_claude_leftovers(root, transcript, session_id);
    }

    fn terminal_tools<'a>(
        &'a self,
        setup: &'a mut TerminalSetup<'_>,
    ) -> Pending<'a, Result<Vec<String>, String>> {
        Box::pin(ready(setup.claude_args()))
    }

    fn chat_skills(
        &self,
        data_dir: &Path,
        _library: &Path,
        args: &mut Vec<String>,
        _env: &mut BTreeMap<String, String>,
    ) {
        args.splice(
            0..0,
            skills::skill_args(Some(data_dir), skills::claude_args),
        );
    }

    fn default_model(&self, config_path: Option<&str>) -> Option<String> {
        shell_var("ANTHROPIC_MODEL")
            .and_then(|value| clean_model(&value))
            .or_else(|| {
                json_model(
                    &agent_config_root("claude", config_path)?.join("settings.local.json"),
                    "model",
                )
            })
            .or_else(|| {
                json_model(
                    &agent_config_root("claude", config_path)?.join("settings.json"),
                    "model",
                )
            })
    }

    fn default_effort(&self, config_path: Option<&str>) -> Option<String> {
        json_effort(
            &agent_config_root("claude", config_path)?.join("settings.local.json"),
            "effortLevel",
            "claude",
        )
        .or_else(|| {
            json_effort(
                &agent_config_root("claude", config_path)?.join("settings.json"),
                "effortLevel",
                "claude",
            )
        })
    }

    fn seed_account(&self, home: &Path, directory: &Path) -> Result<(), String> {
        folders::seed_claude_account(home, directory)
    }

    fn account<'a>(
        &self,
        program: &'a Path,
        config_path: Option<&'a str>,
    ) -> Option<Pending<'a, Result<AccountStatus, String>>> {
        Some(Box::pin(status::claude_account(program, config_path)))
    }

    fn sign_in_status<'a>(
        &self,
        program: &'a Path,
        config_path: Option<&'a str>,
        _providers: BTreeMap<String, String>,
    ) -> Pending<'a, AgentStatus> {
        Box::pin(status::account_sign_in("claude", program, config_path))
    }

    fn usage<'a>(
        &self,
        program: &'a Path,
        config_path: Option<&'a str>,
    ) -> Option<Pending<'a, Result<Usage, String>>> {
        Some(Box::pin(usage::claude_usage(program, config_path)))
    }

    fn use_reset<'a>(
        &self,
        program: &'a Path,
        config_path: Option<&'a str>,
        kind: Option<&'a str>,
    ) -> Option<Pending<'a, Result<usage::ResetOutcome, String>>> {
        Some(Box::pin(usage::use_claude_reset(
            program,
            config_path,
            kind,
        )))
    }

    fn signed_in(&self, env: &BTreeMap<String, String>) -> Option<SignIn> {
        sign_in::claude_signed_in(env)
    }

    fn transcript_tokens(&self) -> Option<TokenCounter> {
        Some(count_tokens)
    }

    fn transcript_said(&self) -> Option<SaidReader> {
        Some(said)
    }

    /// Claude writes nothing where a turn ends.
    fn transcript_ends_turns(&self) -> bool {
        false
    }

    fn account_sign_in(&self, _config_path: Option<&str>, _remote: bool) -> Option<Vec<String>> {
        Some(["auth", "login", "--claudeai"].map(str::to_owned).to_vec())
    }

    fn account_sign_out(&self) -> Option<&'static [&'static str]> {
        Some(&["auth", "logout"])
    }

    fn skills_folder(&self) -> Option<PathBuf> {
        Some(AgentKind::Claude.home_root()?.join("skills"))
    }

    fn ask_once(&self) -> Option<AskOnce> {
        Some(ai_provider::claude_once)
    }
}

pub fn said(record: &Value, items: &mut Vec<(bool, Said)>) {
    let flag = |key: &str| record.get(key).and_then(Value::as_bool) == Some(true);
    if flag("isSidechain") || flag("isMeta") {
        return;
    }
    let content = record
        .get("message")
        .and_then(|message| message.get("content"))
        .unwrap_or(&Value::Null);
    match record.get("type").and_then(Value::as_str) {
        Some("user") => {
            for block in content.as_array().into_iter().flatten() {
                if block.get("type").and_then(Value::as_str) == Some("tool_result")
                    && block.get("is_error").and_then(Value::as_bool) == Some(true)
                {
                    if let Some(id) = block.get("tool_use_id").and_then(Value::as_str) {
                        items.push((
                            false,
                            Said::Tool {
                                id: id.to_owned(),
                                title: None,
                                failed: true,
                            },
                        ));
                    }
                }
            }
            if let Some(text) = transcript::texts(content) {
                transcript::prompt(text, items);
            }
        }
        Some("assistant") => {
            for block in content.as_array().into_iter().flatten() {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(text) = block.get("text").and_then(transcript::text) {
                            items.push((false, Said::Message(text.to_owned())));
                        }
                    }
                    Some("tool_use") => {
                        let (Some(id), Some(name)) = (
                            block.get("id").and_then(Value::as_str),
                            block.get("name").and_then(Value::as_str),
                        ) else {
                            continue;
                        };
                        items.push((
                            false,
                            Said::Tool {
                                id: id.to_owned(),
                                title: Some(claude_title(name, &block["input"])),
                                failed: false,
                            },
                        ));
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn claude_title(name: &str, input: &Value) -> String {
    let field = |key: &str| input.get(key).and_then(Value::as_str);
    let detail = match name {
        "Bash" => field("command"),
        "Read" | "Write" | "Edit" | "MultiEdit" => field("file_path"),
        "NotebookEdit" => field("notebook_path"),
        "Grep" | "Glob" => field("pattern"),
        "WebFetch" => field("url"),
        "WebSearch" => field("query"),
        "Task" | "Agent" => field("description"),
        _ => None,
    };
    let name = name.rsplit("__").next().unwrap_or(name);
    match detail {
        Some(detail) => format!("{name} {detail}"),
        None => name.to_owned(),
    }
}

/// Claude writes one line per content block, each repeating its message's
/// usage, so a message counts once. `mark` is the last message counted.
pub(crate) fn count_tokens(text: &str, state: ReadState) -> (ModelTally, ReadState) {
    let mut tally = ModelTally::default();
    let mut seen: HashSet<String> = HashSet::new();
    let mut last = state.mark;
    if !last.is_empty() {
        seen.insert(last.clone());
    }
    for line in text.lines() {
        if !line.contains("\"usage\"") || !line.contains("\"assistant\"") {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(message) = value.get("message") else {
            continue;
        };
        let model = message
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if model == "<synthetic>" {
            continue;
        }
        let Some(usage) = message.get("usage") else {
            continue;
        };
        let id = message
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if !id.is_empty() && !seen.insert(id.clone()) {
            continue;
        }
        let field = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
        let speed = match usage.get("speed").and_then(Value::as_str) {
            Some("fast") => "fast",
            _ => "standard",
        };
        tally.add(
            model,
            speed,
            TokenCount {
                input: field("input_tokens"),
                output: field("output_tokens"),
                cache_read: field("cache_read_input_tokens"),
                cache_write: field("cache_creation_input_tokens"),
            },
        );
        if !id.is_empty() {
            last = id;
        }
    }
    (
        tally,
        ReadState {
            mark: last,
            ..ReadState::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::count_tokens;
    use super::{claude_project_dir, claude_sessions, CLAUDE_HEAD_BYTES};
    use crate::sessions::tokens::{ModelTokens, ReadState, TokenCount};

    #[test]
    fn project_folders_dash_every_character_claude_code_does() {
        let root = std::path::Path::new("/c");
        assert_eq!(
            claude_project_dir(root, "/Users/me/.superset/my_repo v2"),
            root.join("projects/-Users-me--superset-my-repo-v2")
        );
    }

    #[test]
    fn claude_sessions_omit_titleless_command_artifacts() {
        let root = tempfile::tempdir().unwrap();
        let sessions_dir = root.path().join("projects").join("-repo");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        std::fs::write(
            sessions_dir.join("conversation.jsonl"),
            "{\"type\":\"user\",\"message\":{\"content\":\"Fix top bar overlaps\"}}\n",
        )
        .unwrap();
        std::fs::write(
            sessions_dir.join("usage-command.jsonl"),
            "{\"type\":\"user\",\"message\":{\"content\":\"<command-name>/usage</command-name>\"}}\n",
        )
        .unwrap();
        std::fs::write(
            sessions_dir.join("cancelled-resume.jsonl"),
            "{\"type\":\"system\",\"subtype\":\"local_command\",\"content\":\"<command-name>/resume</command-name>\"}\n",
        )
        .unwrap();

        let sessions = claude_sessions("/repo", root.path().to_str());
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "conversation");
        assert_eq!(sessions[0].title, "Fix top bar overlaps");
    }

    #[test]
    fn claude_titles_skip_text_the_harness_wrote_before_the_first_prompt() {
        let root = tempfile::tempdir().unwrap();
        let sessions_dir = root.path().join("projects").join("-repo");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let skill = "{\"type\":\"user\",\"isMeta\":true,\"message\":{\"content\":\"Base directory for this skill: /skills/x\"}}\n";
        std::fs::write(
            sessions_dir.join("typed.jsonl"),
            format!(
                "{skill}{{\"type\":\"user\",\"message\":{{\"content\":\"Polish the rail\"}}}}\n"
            ),
        )
        .unwrap();
        std::fs::write(
            sessions_dir.join("relayed.jsonl"),
            "{\"type\":\"user\",\"isMeta\":true,\"message\":{\"content\":\"Another Claude session sent a message\"}}\n",
        )
        .unwrap();

        let sessions = claude_sessions("/repo", root.path().to_str());
        let title = |id: &str| {
            sessions
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.title.as_str())
        };
        assert_eq!(title("typed"), Some("Polish the rail"));
        assert_eq!(
            title("relayed"),
            Some("Another Claude session sent a message")
        );
    }

    #[test]
    fn claude_titles_prefer_the_stored_title_over_the_generated_one() {
        let root = tempfile::tempdir().unwrap();
        let sessions_dir = root.path().join("projects").join("-repo");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        std::fs::write(
            sessions_dir.join("renamed.jsonl"),
            concat!(
                "{\"type\":\"user\",\"message\":{\"content\":\"Rate this ContentIQ project codebase\"}}\n",
                "{\"type\":\"ai-title\",\"aiTitle\":\"Codebase rating\"}\n",
                "{\"type\":\"custom-title\",\"customTitle\":\"ContentIQ codebase quality assessment\"}\n",
            ),
        )
        .unwrap();
        std::fs::write(
            sessions_dir.join("generated.jsonl"),
            concat!(
                "{\"type\":\"user\",\"message\":{\"content\":\"check jira whats amitoj working on?\"}}\n",
                "{\"type\":\"ai-title\",\"aiTitle\":\"Amitoj work status\"}\n",
            ),
        )
        .unwrap();
        std::fs::write(
            sessions_dir.join("untitled.jsonl"),
            "{\"type\":\"user\",\"message\":{\"content\":\"What happens in this stage?\"}}\n",
        )
        .unwrap();

        let sessions = claude_sessions("/repo", root.path().to_str());
        let title = |id: &str| {
            sessions
                .iter()
                .find(|session| session.id == id)
                .map(|session| session.title.as_str())
        };

        assert_eq!(
            title("renamed"),
            Some("ContentIQ codebase quality assessment")
        );
        assert_eq!(title("generated"), Some("Amitoj work status"));
        assert_eq!(title("untitled"), Some("What happens in this stage?"));
    }

    #[test]
    fn claude_titles_find_a_rename_past_the_head_of_a_long_transcript() {
        let root = tempfile::tempdir().unwrap();
        let sessions_dir = root.path().join("projects").join("-repo");
        std::fs::create_dir_all(&sessions_dir).unwrap();

        let mut transcript =
            String::from("{\"type\":\"user\",\"message\":{\"content\":\"Handoff details\"}}\n");
        while transcript.len() < (CLAUDE_HEAD_BYTES as usize) + 4096 {
            transcript.push_str("{\"type\":\"assistant\",\"message\":{\"content\":\"filler\"}}\n");
        }
        transcript
            .push_str("{\"type\":\"custom-title\",\"customTitle\":\"SwishX ContentIQ V2 manual test pass\"}\n");
        std::fs::write(sessions_dir.join("long.jsonl"), transcript).unwrap();

        let sessions = claude_sessions("/repo", root.path().to_str());
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "SwishX ContentIQ V2 manual test pass");
    }

    fn claude_line(id: &str, input: u64, output: u64, read: u64, write: u64) -> String {
        format!(
            r#"{{"type":"assistant","message":{{"id":"{id}","model":"claude","usage":{{"input_tokens":{input},"output_tokens":{output},"cache_read_input_tokens":{read},"cache_creation_input_tokens":{write}}}}}}}"#
        )
    }

    #[test]
    fn a_claude_message_split_across_lines_counts_once() {
        let text = [
            claude_line("m1", 2, 40, 100, 10),
            claude_line("m1", 2, 40, 100, 10),
            claude_line("m2", 3, 5, 200, 0),
        ]
        .join("\n");
        let (tally, state) = count_tokens(&text, ReadState::default());
        assert_eq!(
            tally.0,
            vec![ModelTokens {
                model: "claude".into(),
                speed: "standard".into(),
                count: TokenCount {
                    input: 5,
                    output: 45,
                    cache_read: 300,
                    cache_write: 10
                }
            }]
        );
        assert_eq!(state.mark, "m2");
    }

    #[test]
    fn a_claude_message_counted_before_the_last_read_is_not_counted_again() {
        let text = [
            claude_line("m2", 3, 5, 200, 0),
            claude_line("m3", 1, 1, 0, 0),
        ]
        .join("\n");
        let state = ReadState {
            mark: "m2".into(),
            ..ReadState::default()
        };
        let (tally, _) = count_tokens(&text, state);
        assert_eq!(tally.0[0].count.output, 1);
    }
}
