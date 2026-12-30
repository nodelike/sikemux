use sikemux_fold::UpdateKind;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde_json::Value;

use crate::agent_catalog::AgentKind;

use super::dir_cache;
use super::recent::{Found, Hit, Listed, PageScan};
use super::rename::now_iso8601;
use super::search::{each_line, Hear, Speaker};
use super::AgentSession;
use super::{condense, mtime_of, MAX_AGENT_TRANSCRIPTS_INSPECTED, MAX_AGENT_TRANSCRIPT_PATHS};
use super::{file_stamp, FileStamp};
use crate::agent_accounts::defaults::{clean_effort, clean_model, toml_section_string};
use crate::agent_ops::Pending;
use crate::agent_ops::{AgentOps, SessionPlaces};
use crate::git_guard::homes::{self, GitHook};
use crate::git_guard::shim;
use crate::launch::tools::TerminalSetup;
use crate::launch::tools::Tools;
use notify::RecursiveMode;

fn collect_grok_session_dirs(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for group in dir_cache::list_subdirs(&root.join("sessions")) {
        if out.len() >= MAX_AGENT_TRANSCRIPT_PATHS {
            break;
        }
        for session in dir_cache::list_subdirs(&group) {
            if out.len() >= MAX_AGENT_TRANSCRIPT_PATHS {
                break;
            }
            if session.join("updates.jsonl").is_file()
                || session.join("chat_history.jsonl").is_file()
            {
                out.push(session);
            }
        }
    }
    out
}

pub(super) fn percent_decode(input: &str) -> Option<String> {
    let hex = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    };
    let mut bytes = input.bytes();
    let mut out = Vec::with_capacity(input.len());
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            out.push(byte);
            continue;
        }
        out.push(hex(bytes.next()?)? * 16 + hex(bytes.next()?)?);
    }
    String::from_utf8(out).ok()
}

fn grok_group_cwd(group: &Path) -> Option<PathBuf> {
    let explicit = fs::read_to_string(group.join(".cwd")).ok();
    if let Some(cwd) = explicit
        .as_deref()
        .map(str::trim)
        .filter(|cwd| !cwd.is_empty())
    {
        return Some(PathBuf::from(cwd));
    }
    let name = group.file_name()?.to_str()?;
    percent_decode(name)
        .filter(|cwd| !cwd.is_empty())
        .map(PathBuf::from)
}

fn grok_content_text(content: &Value) -> Option<String> {
    if let Some(text) = content.as_str() {
        return Some(text.to_string());
    }
    if let Some(text) = content.get("text").and_then(Value::as_str) {
        return Some(text.to_string());
    }
    content.as_array().map(|parts| {
        parts
            .iter()
            .filter_map(|part| {
                part.as_str()
                    .or_else(|| part.get("text").and_then(Value::as_str))
            })
            .collect::<Vec<_>>()
            .join("")
    })
}

fn grok_user_query(text: &str) -> &str {
    text.split_once("<user_query>")
        .and_then(|(_, rest)| rest.split_once("</user_query>"))
        .map(|(body, _)| body)
        .unwrap_or(text)
}

fn grok_first_user(session_dir: &Path) -> Option<String> {
    if let Ok(file) = fs::File::open(session_dir.join("updates.jsonl")) {
        let mut chunks = String::new();
        for line in BufReader::new(file).lines().take(300).map_while(Result::ok) {
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let Some(update) = value.pointer("/params/update") else {
                continue;
            };
            match UpdateKind::of(update) {
                Some(UpdateKind::UserMessageChunk) => {
                    if let Some(text) = update.get("content").and_then(grok_content_text) {
                        chunks.push_str(&text);
                    }
                }
                Some(_) if !chunks.is_empty() => break,
                _ => {}
            }
        }
        if let Some(title) = condense(grok_user_query(&chunks)) {
            return Some(title);
        }
    }
    let file = fs::File::open(session_dir.join("chat_history.jsonl")).ok()?;
    for line in BufReader::new(file).lines().take(300).map_while(Result::ok) {
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) != Some("user")
            || value.get("synthetic_reason").is_some()
        {
            continue;
        }
        let text = value.get("content").and_then(grok_content_text)?;
        if let Some(title) = condense(grok_user_query(&text)) {
            return Some(title);
        }
    }
    None
}

/// The files Grok keeps in each session's folder.
pub(super) const GROK_SESSION_FILES: [&str; 3] =
    ["summary.json", "updates.jsonl", "chat_history.jsonl"];

fn grok_session_mtime(session_dir: &Path) -> u64 {
    GROK_SESSION_FILES
        .iter()
        .map(|name| mtime_of(&session_dir.join(name)))
        .max()
        .unwrap_or(0)
}

pub(super) fn grok_session(session_dir: &Path, cwd: &str) -> Option<AgentSession> {
    grok_session_with_mtime(session_dir, grok_session_mtime(session_dir), cwd)
}

fn grok_session_with_mtime(session_dir: &Path, mtime: u64, cwd: &str) -> Option<AgentSession> {
    grok_found_with_mtime(session_dir, mtime)
        .filter(|found| Path::new(&found.project) == Path::new(cwd))
        .map(|found| found.session)
}

fn grok_found_with_mtime(session_dir: &Path, mtime: u64) -> Option<Found> {
    let summary_path = session_dir.join("summary.json");
    let summary = fs::read_to_string(&summary_path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let workspace = summary
        .as_ref()
        .and_then(|value| value.pointer("/info/cwd"))
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .or_else(|| session_dir.parent().and_then(grok_group_cwd))?;
    let id = summary
        .as_ref()
        .and_then(|value| value.pointer("/info/id"))
        .and_then(Value::as_str)
        .or_else(|| session_dir.file_name().and_then(|name| name.to_str()))?;
    let title = summary
        .as_ref()
        .and_then(|value| value.get("generated_title"))
        .and_then(Value::as_str)
        .and_then(condense)
        .or_else(|| {
            summary
                .as_ref()
                .and_then(|value| value.get("session_summary"))
                .and_then(Value::as_str)
                .and_then(condense)
        })
        .or_else(|| grok_first_user(session_dir))
        .unwrap_or_else(|| id.chars().take(13).collect());
    Some(Found {
        project: workspace.to_string_lossy().into_owned(),
        session: AgentSession {
            id: id.to_string(),
            title,
            mtime,
        },
        place: Some(session_dir.to_path_buf()),
        stamp: None,
    })
}

pub(super) fn grok_sessions(cwd: &str) -> Vec<AgentSession> {
    let Some(root) = AgentKind::Grok.home_root() else {
        return Vec::new();
    };
    grok_sessions_in(&root, cwd, grok_session_mtime)
}

fn grok_sessions_in(
    root: &Path,
    cwd: &str,
    mut mtime_of_dir: impl FnMut(&Path) -> u64,
) -> Vec<AgentSession> {
    // Snapshot each folder's mtime once before sorting so concurrent writes cannot
    // mutate keys mid-sort and violate Rust's total-order check.
    let mut dirs: Vec<(PathBuf, u64)> = collect_grok_session_dirs(root)
        .into_iter()
        .map(|path| {
            let mtime = mtime_of_dir(&path);
            (path, mtime)
        })
        .collect();
    dirs.sort_unstable_by_key(|(_, mtime)| std::cmp::Reverse(*mtime));
    dirs.truncate(MAX_AGENT_TRANSCRIPTS_INSPECTED);
    let mut out: Vec<_> = dirs
        .par_iter()
        .filter_map(|(path, mtime)| grok_session_with_mtime(path, *mtime, cwd))
        .collect();
    sikemux_base::sort::by_key(&mut out, |item| std::cmp::Reverse(item.mtime));
    out
}

pub(super) fn grok_recent(scan: &PageScan<'_>) -> Vec<Hit> {
    let Some(root) = AgentKind::Grok.home_root() else {
        return Vec::new();
    };
    let listed = collect_grok_session_dirs(&root)
        .into_iter()
        .map(|dir| {
            let mtime = grok_session_mtime(&dir);
            Listed {
                at_ms: mtime * 1000,
                key: dir.to_string_lossy().into_owned(),
                item: (dir, mtime),
            }
        })
        .collect();
    scan.collect(listed, |(dir, mtime)| grok_found_with_mtime(dir, *mtime))
}

/// Names a session the way Grok's `/rename` does: a title marked manual, so generated titles never replace it.
pub(super) fn rename_grok_session(
    root: &Path,
    cwd: &str,
    session_id: &str,
    name: &str,
) -> Result<(), String> {
    let session_dir = collect_grok_session_dirs(root)
        .into_iter()
        .find(|dir| grok_session(dir, cwd).is_some_and(|session| session.id == session_id))
        .ok_or("session not found")?;
    let summary_path = session_dir.join("summary.json");
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(session_dir.join("summary.json.lock"))
        .map_err(|error| error.to_string())?;
    lock_exclusive(&lock)?;
    let mut summary = sikemux_process::files::read_parsed(&summary_path, |bytes| {
        serde_json::from_slice::<serde_json::Map<String, Value>>(bytes)
    })?
    .ok_or("session not found")?;
    summary.insert("generated_title".to_owned(), Value::from(name));
    summary.insert("title_is_manual".to_owned(), Value::Bool(true));
    summary.insert("updated_at".to_owned(), Value::from(now_iso8601()));
    if summary
        .get("session_summary")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        summary.insert("session_summary".to_owned(), Value::from(name));
    }
    let text = serde_json::to_string_pretty(&summary).map_err(|error| error.to_string())?;
    sikemux_process::files::write_atomic(&summary_path, text.as_bytes(), false)
        .map_err(|error| error.to_string())
}

/// Grok takes this lock around every change to a session's summary; it is released when the file closes.
fn lock_exclusive(file: &fs::File) -> Result<(), String> {
    file.lock().map_err(|error| error.to_string())
}

/// The file a Grok session's conversation is read from.
pub(super) fn grok_transcript(session_dir: &Path) -> Option<PathBuf> {
    ["updates.jsonl", "chat_history.jsonl"]
        .iter()
        .map(|name| session_dir.join(name))
        .find(|path| path.is_file())
}

/// What the person and Grok wrote: its streamed message chunks joined back into messages.
pub(super) fn grok_prose(session_dir: &Path, prose: &mut dyn Hear) {
    let Some(path) = grok_transcript(session_dir) else {
        return;
    };
    let mut message: Option<(bool, String)> = None;
    let flush = |message: &mut Option<(bool, String)>, prose: &mut dyn Hear| {
        if let Some((user, text)) = message.take() {
            match user {
                true => prose.push(Speaker::Person, grok_user_query(&text)),
                false => prose.push(Speaker::Agent, &text),
            }
        }
    };
    each_line(&path, |line| {
        if !line.contains("message") {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let (user, content) = match value.pointer("/params/update") {
            Some(update) => match UpdateKind::of(update) {
                Some(UpdateKind::UserMessageChunk) => (true, update.get("content")),
                Some(UpdateKind::AgentMessageChunk) => (false, update.get("content")),
                _ => return,
            },
            None => match value.get("type").and_then(Value::as_str) {
                Some("user") if value.get("synthetic_reason").is_none() => {
                    (true, value.get("content"))
                }
                Some("assistant") => (false, value.get("content")),
                _ => return,
            },
        };
        let Some(text) = content.and_then(grok_content_text) else {
            return;
        };
        match &mut message {
            Some((was_user, joined)) if *was_user == user => joined.push_str(&text),
            _ => {
                flush(&mut message, prose);
                message = Some((user, text));
            }
        }
    });
    flush(&mut message, prose);
}

pub struct Grok;

impl AgentOps for Grok {
    fn usage<'a>(
        &self,
        _program: &'a Path,
        config_path: Option<&'a str>,
    ) -> Option<Pending<'a, Result<crate::agent_accounts::usage::Usage, String>>> {
        Some(Box::pin(crate::agent_accounts::plan_limits::grok(
            config_path,
        )))
    }

    /// The plugin whose hook checks its shell commands, since its login
    /// profile's PATH puts the system's git ahead of Sikemux's.
    fn acp_plugin(&self) -> Option<&'static Path> {
        shim::grok_plugin()
    }

    fn sessions(&self, cwd: &str, _config_path: Option<&str>) -> Vec<AgentSession> {
        grok_sessions(cwd)
    }

    fn recent(&self, scan: &PageScan<'_>, _config_path: Option<&str>) -> Vec<Hit> {
        grok_recent(scan)
    }

    /// Grok keeps each session in a folder of its own.
    fn session_place(&self, path: &Path) -> Option<PathBuf> {
        let name = path.file_name()?.to_str()?;
        path.parent()
            .filter(|_| GROK_SESSION_FILES.contains(&name))
            .map(Path::to_path_buf)
    }

    fn session_at(
        &self,
        place: &Path,
        cwd: &str,
        _config_path: Option<&str>,
    ) -> Option<AgentSession> {
        grok_session(place, cwd)
    }

    fn session_places(&self, _cwd: &str, _config_path: Option<&str>) -> SessionPlaces {
        SessionPlaces {
            sessions: AgentKind::Grok
                .home_root()
                .map(|root| (root.join("sessions"), RecursiveMode::Recursive))
                .into_iter()
                .collect(),
            listings: Vec::new(),
        }
    }

    fn prose_stamp(&self, found: &Found) -> Option<FileStamp> {
        grok_transcript(found.place.as_deref()?).map(|path| file_stamp(&path))
    }

    fn prose(&self, found: &Found, prose: &mut dyn Hear) -> Option<()> {
        grok_prose(found.place.as_deref()?, prose);
        Some(())
    }

    fn account_sign_in(&self, _config_path: Option<&str>, remote: bool) -> Option<Vec<String>> {
        let args: &[&str] = match remote {
            true => &["login", "--device-auth"],
            false => &["login"],
        };
        Some(args.iter().map(|arg| (*arg).to_owned()).collect())
    }

    fn rename_saved(
        &self,
        cwd: &str,
        session_id: &str,
        name: &str,
        _config_path: Option<&str>,
    ) -> Option<Result<(), String>> {
        let Some(root) = AgentKind::Grok.home_root() else {
            return Some(Err("session not found".to_string()));
        };
        Some(rename_grok_session(&root, cwd, session_id, name))
    }

    fn terminal_tools<'a>(
        &'a self,
        setup: &'a mut TerminalSetup<'_>,
    ) -> Pending<'a, Result<Vec<String>, String>> {
        Box::pin(setup.grok_home())
    }

    fn chat_home<'a>(
        &self,
        tools: &'a Tools,
        agent_id: &'a str,
        program: &'a str,
        library: Option<&'a Path>,
        _instructions: Option<&'a str>,
    ) -> Option<Pending<'a, Result<Vec<(String, String)>, String>>> {
        let library = library?;
        Some(Box::pin(tools.grok_home(
            "grok-chat",
            agent_id,
            program,
            None,
            Some(library),
        )))
    }

    fn default_model(&self, _config_path: Option<&str>) -> Option<String> {
        fs::read_to_string(AgentKind::Grok.home_root()?.join("config.toml"))
            .ok()
            .and_then(|text| toml_section_string(&text, "models", "default"))
            .and_then(|value| clean_model(&value))
            .or_else(|| Some("grok-build".to_string()))
    }

    fn default_effort(&self, _config_path: Option<&str>) -> Option<String> {
        fs::read_to_string(AgentKind::Grok.home_root()?.join("config.toml"))
            .ok()
            .and_then(|text| toml_section_string(&text, "models", "default_reasoning_effort"))
            .and_then(|value| clean_effort("grok", &value))
    }

    /// A Grok chat loads the hook as a plugin instead.
    fn git_hook(&self, terminal: bool) -> Option<GitHook> {
        terminal.then_some(GitHook {
            config: homes::grok_config,
            environment: &[],
        })
    }

    fn skills_folder(&self) -> Option<PathBuf> {
        Some(AgentKind::Grok.home_root()?.join("skills"))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use super::{grok_session, grok_sessions_in, percent_decode, rename_grok_session};

    #[test]
    fn grok_sessions_snapshots_mtime_once_before_sorting() {
        let root = tempfile::tempdir().unwrap();
        let group = root.path().join("sessions").join("%2Frepo");
        for i in 0..32usize {
            let dir = group.join(format!("session-{i:02}"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("summary.json"),
                format!(
                    r#"{{"info":{{"id":"session-{i:02}","cwd":"/repo"}},"generated_title":"Session {i:02}"}}"#
                ),
            )
            .unwrap();
            std::fs::write(dir.join("updates.jsonl"), "{}\n").unwrap();
        }

        let mut reads = HashMap::<PathBuf, usize>::new();
        let sessions = grok_sessions_in(root.path(), "/repo", |path| {
            let count = reads.entry(path.to_path_buf()).or_insert(0);
            *count += 1;
            let idx = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix("session-"))
                .and_then(|num| num.parse::<u64>().ok())
                .unwrap();
            // Simulate a live mtime that flips on repeated reads (non-total-order if read in sort).
            if *count == 1 {
                1_000 + idx
            } else if (*count).is_multiple_of(2) {
                u64::MAX - idx
            } else {
                0
            }
        });

        assert_eq!(sessions.len(), 32);
        assert!(reads.values().all(|&count| count == 1));
        assert_eq!(sessions.first().unwrap().id, "session-31");
        assert_eq!(sessions.last().unwrap().id, "session-00");
        assert!(sessions.windows(2).all(|w| w[0].mtime >= w[1].mtime));
    }

    #[test]
    fn grok_summary_maps_workspace_title_and_resume_id() {
        let root = tempfile::tempdir().unwrap();
        let session = root.path().join("%2Frepo").join("session-1");
        std::fs::create_dir_all(&session).unwrap();
        std::fs::write(
            session.join("summary.json"),
            r#"{"info":{"id":"session-1","cwd":"/repo"},"generated_title":"Fix flaky tests"}"#,
        )
        .unwrap();
        std::fs::write(session.join("updates.jsonl"), "{}\n").unwrap();

        let result = grok_session(&session, "/repo").unwrap();
        assert_eq!(result.id, "session-1");
        assert_eq!(result.title, "Fix flaky tests");
        assert_eq!(percent_decode("%2Frepo").as_deref(), Some("/repo"));
        assert!(grok_session(&session, "/another").is_none());
    }

    #[test]
    fn a_renamed_grok_session_is_pinned_as_a_manual_title() {
        let root = tempfile::tempdir().unwrap();
        let dir = root
            .path()
            .join("sessions")
            .join("%2Frepo")
            .join("session-1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("updates.jsonl"), "").unwrap();
        std::fs::write(
            dir.join("summary.json"),
            r#"{"info":{"id":"session-1","cwd":"/repo"},"session_summary":"Fix flaky tests","generated_title":"Fix flaky tests","num_messages":2}"#,
        )
        .unwrap();

        rename_grok_session(root.path(), "/repo", "session-1", "Flaky test fix").unwrap();

        let summary: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("summary.json")).unwrap())
                .unwrap();
        assert_eq!(summary["generated_title"], "Flaky test fix");
        assert_eq!(summary["title_is_manual"], true);
        assert_eq!(summary["session_summary"], "Fix flaky tests");
        assert_eq!(summary["num_messages"], 2);
        assert!(summary["updated_at"].as_str().unwrap().ends_with('Z'));
        assert_eq!(grok_session(&dir, "/repo").unwrap().title, "Flaky test fix");
        assert!(rename_grok_session(root.path(), "/elsewhere", "session-1", "Name").is_err());
    }
}
