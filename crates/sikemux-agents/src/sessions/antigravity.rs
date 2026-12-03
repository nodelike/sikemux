use std::collections::{BTreeMap, HashMap};
use std::future::ready;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use sikemux_process::paths::home;

use super::grok::percent_decode;
use super::recent::{Found, Hit, Listed, PageScan};
use super::{condense, AgentSession, FileStamp};
use crate::agent_accounts::antigravity;
use crate::agent_accounts::sign_in::SignIn;
use crate::agent_accounts::status::AgentStatus;
use crate::agent_ops::{AgentOps, Pending, SessionPlaces};
use crate::launch::named_account;
use crate::launch::tools::TerminalSetup;

fn antigravity_root() -> Option<PathBuf> {
    Some(home()?.join(".gemini/antigravity-cli"))
}

fn summaries_db() -> Option<Connection> {
    let db = antigravity_root()?.join("conversation_summaries.db");
    let conn = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    conn.busy_timeout(std::time::Duration::from_millis(100))
        .ok()?;
    Some(conn)
}

fn is_conversation_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Where Antigravity writes subagent conversation `child`'s steps as they happen, one JSON
/// object a line.
pub fn subagent_log(child: &str) -> Option<PathBuf> {
    is_conversation_id(child).then_some(())?;
    Some(antigravity_root()?.join(format!(
        "brain/{child}/.system_generated/logs/transcript.jsonl"
    )))
}

/// The subagent conversation `parent` started with `prompt`, other than those in `taken`.
/// Its log opens with a system message that carries the prompt it was given.
pub fn subagent_started(parent: &str, prompt: &str, taken: &[String]) -> Option<String> {
    let conn = summaries_db()?;
    let mut stmt = conn
        .prepare(
            "SELECT conversation_id FROM conversation_summaries \
             WHERE parent_conversation_id = ?1 ORDER BY last_modified_time DESC",
        )
        .ok()?;
    let children: Vec<String> = stmt
        .query_map([parent], |row| row.get(0))
        .ok()?
        .filter_map(Result::ok)
        .filter(|child| !taken.contains(child))
        .collect();
    let prompt = prompt.trim();
    children.into_iter().find(|child| {
        let opening = subagent_log(child)
            .and_then(|log| std::fs::File::open(log).ok())
            .and_then(|file| {
                std::io::BufRead::lines(std::io::BufReader::new(file))
                    .next()?
                    .ok()
            });
        opening.is_some_and(|line| {
            serde_json::from_str::<serde_json::Value>(&line)
                .ok()
                .and_then(|step| {
                    step.get("content")?
                        .as_str()
                        .map(|said| said.contains(prompt))
                })
                .unwrap_or(false)
        })
    })
}

/// How far a subagent conversation has got, from its own step log and Antigravity's summary.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SubagentRun {
    Working,
    Idle { last_step: Option<i64> },
    Failed,
    Killed,
    Gone,
}

const STEP_PENDING: i64 = 1;
const STEP_RUNNING: i64 = 2;
const STEP_CANCELLED: i64 = 6;
const STEP_GENERATING: i64 = 8;
const PLANNER_STEP: i64 = 15;

/// The step Antigravity records when an error ends a turn.
const ERROR_STEP: i64 = 17;

enum StepsState {
    Missing,
    Busy,
    Active,
    Cancelled,
    Failed,
    At { idx: i64, planner: bool },
}

enum SummaryState {
    Missing,
    Busy,
    Killed,
    Working,
    Idle,
}

fn open_read_only(path: &Path) -> Result<Connection, rusqlite::Error> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(std::time::Duration::from_millis(100))?;
    Ok(conn)
}

fn steps_state(root: &Path, child: &str) -> StepsState {
    if !is_conversation_id(child) {
        return StepsState::Missing;
    }
    let db = root.join(format!("conversations/{child}.db"));
    if !db.exists() {
        return StepsState::Missing;
    }
    let conn = match open_read_only(&db) {
        Ok(conn) => conn,
        Err(_) => return StepsState::Busy,
    };
    let active = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM steps WHERE status IN (?1, ?2, ?3))",
        [STEP_PENDING, STEP_RUNNING, STEP_GENERATING],
        |row| row.get::<_, bool>(0),
    );
    match active {
        Ok(true) => return StepsState::Active,
        Ok(false) => {}
        Err(_) => return StepsState::Busy,
    }
    match conn.query_row(
        "SELECT idx, step_type, status FROM steps ORDER BY idx DESC LIMIT 1",
        [],
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        },
    ) {
        Ok((_, _, status)) if status == STEP_CANCELLED => StepsState::Cancelled,
        Ok((_, kind, _)) if kind == ERROR_STEP => StepsState::Failed,
        Ok((idx, kind, _)) => StepsState::At {
            idx,
            planner: kind == PLANNER_STEP,
        },
        Err(rusqlite::Error::QueryReturnedNoRows) => StepsState::Active,
        Err(_) => StepsState::Busy,
    }
}

fn summary_state(root: &Path, child: &str) -> SummaryState {
    let db = root.join("conversation_summaries.db");
    if !db.exists() {
        return SummaryState::Missing;
    }
    let conn = match open_read_only(&db) {
        Ok(conn) => conn,
        Err(_) => return SummaryState::Busy,
    };
    match conn.query_row(
        "SELECT status, killed, not_fully_idle FROM conversation_summaries \
         WHERE conversation_id = ?1",
        [child],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, bool>(1)?,
                row.get::<_, bool>(2)?,
            ))
        },
    ) {
        Err(rusqlite::Error::QueryReturnedNoRows) => SummaryState::Missing,
        Err(_) => SummaryState::Busy,
        Ok((_, true, _)) => SummaryState::Killed,
        Ok((status, false, false)) if status == "CASCADE_RUN_STATUS_IDLE" => SummaryState::Idle,
        Ok(_) => SummaryState::Working,
    }
}

fn subagent_run_in(root: &Path, child: &str) -> SubagentRun {
    match (steps_state(root, child), summary_state(root, child)) {
        (StepsState::Cancelled, _) | (_, SummaryState::Killed) => SubagentRun::Killed,
        (StepsState::Failed, _) => SubagentRun::Failed,
        (StepsState::Active | StepsState::Busy, _)
        | (_, SummaryState::Working | SummaryState::Busy) => SubagentRun::Working,
        (StepsState::Missing, SummaryState::Missing) => SubagentRun::Gone,
        (StepsState::At { planner: false, .. }, _) => SubagentRun::Working,
        (StepsState::At { idx, planner: true }, SummaryState::Idle | SummaryState::Missing) => {
            SubagentRun::Idle {
                last_step: Some(idx),
            }
        }
        (StepsState::Missing, SummaryState::Idle) => SubagentRun::Idle { last_step: None },
    }
}

pub fn subagent_run(child: &str) -> SubagentRun {
    let Some(root) = antigravity_root() else {
        return SubagentRun::Gone;
    };
    subagent_run_in(&root, child)
}

fn steps_db(session: &str) -> Option<Connection> {
    if !is_conversation_id(session) {
        return None;
    }
    let db = antigravity_root()?.join(format!("conversations/{session}.db"));
    let conn = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    conn.busy_timeout(std::time::Duration::from_millis(100))
        .ok()?;
    Some(conn)
}

/// The index of the last step conversation `session` recorded, or -1 before its first.
pub fn last_step(session: &str) -> i64 {
    steps_db(session)
        .and_then(|conn| {
            conn.query_row("SELECT max(idx) FROM steps", [], |row| {
                row.get::<_, Option<i64>>(0)
            })
            .ok()
            .flatten()
        })
        .unwrap_or(-1)
}

/// The error that ended conversation `session`'s turn, when its last step after step `after`
/// is one. Antigravity answers such a turn as ended normally, its error said only as text.
pub fn turn_error(session: &str, after: i64) -> Option<String> {
    let conn = steps_db(session)?;
    let (kind, payload) = conn
        .query_row(
            "SELECT step_type, substr(step_payload, 1, 16384) FROM steps \
             WHERE idx > ?1 ORDER BY idx DESC LIMIT 1",
            [after],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
        .ok()?;
    (kind == ERROR_STEP).then(|| error_line(&String::from_utf8_lossy(&payload)))
}

/// The line of an error step's record that names the error, such as
/// `RESOURCE_EXHAUSTED (code 429): …`, among the binary fields around it.
fn error_line(payload: &str) -> String {
    let lines: Vec<&str> = payload
        .split(|c: char| c.is_control() || c == char::REPLACEMENT_CHARACTER)
        .map(str::trim)
        .filter(|line| line.len() > 8)
        .collect();
    let names_error = |line: &&&str| {
        line.contains(" (code ") || (line.contains("Error ") && line.contains(", Message: "))
    };
    lines
        .iter()
        .find(names_error)
        .or_else(|| lines.iter().find(|line| line.contains("error")))
        .map(|line| (*line).to_owned())
        .unwrap_or_else(|| "Antigravity stopped this turn because of an error.".to_owned())
}

/// The folder a conversation ran in: the first of its workspaces, given as `file://` addresses.
fn workspace_folder(uris: &str) -> Option<String> {
    let uris: Vec<String> = serde_json::from_str(uris).ok()?;
    let path = uris.first()?.strip_prefix("file://")?;
    percent_decode(path).filter(|path| path.starts_with('/'))
}

fn folders<'a>(projects: &[&'a str]) -> HashMap<String, &'a str> {
    let mut folders = HashMap::new();
    for project in projects {
        folders.insert((*project).to_owned(), *project);
        if let Ok(resolved) = sikemux_process::files::real_path(project) {
            folders
                .entry(resolved.to_string_lossy().into_owned())
                .or_insert(*project);
        }
    }
    folders
}

/// The person's own conversations in any of these folders, or in any folder at all,
/// newest first. Subagents' conversations, stopped ones and ones never prompted are left out.
fn sessions_in(conn: &Connection, projects: Option<&[&str]>) -> Vec<Found> {
    let folders = projects.map(folders);
    if folders.as_ref().is_some_and(HashMap::is_empty) {
        return Vec::new();
    }
    let Ok(mut stmt) = conn.prepare(
        "SELECT conversation_id, \
         COALESCE(title, ''), \
         COALESCE(preview, ''), \
         CAST(COALESCE(strftime('%s', last_modified_time), 0) AS INTEGER), \
         workspace_uris \
         FROM conversation_summaries \
         WHERE parent_conversation_id = '' AND NOT killed AND step_count > 0 \
         ORDER BY last_modified_time DESC",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |row| {
        let id = row.get::<_, String>(0)?;
        let title = row.get::<_, String>(1)?;
        let preview = row.get::<_, String>(2)?;
        let title = condense(&title)
            .or_else(|| condense(&preview))
            .unwrap_or_else(|| id.chars().take(13).collect());
        Ok((
            row.get::<_, String>(4)?,
            AgentSession {
                id,
                title,
                mtime: row.get::<_, i64>(3).unwrap_or(0).max(0) as u64,
            },
        ))
    }) else {
        return Vec::new();
    };
    rows.filter_map(Result::ok)
        .filter_map(|(uris, session)| {
            let folder = workspace_folder(&uris)?;
            let project = match &folders {
                Some(folders) => (*folders.get(&folder)?).to_owned(),
                None => folder,
            };
            Some(Found {
                project,
                session,
                place: None,
                stamp: None,
            })
        })
        .collect()
}

pub struct Antigravity;

impl AgentOps for Antigravity {
    fn home(&self) -> Option<PathBuf> {
        antigravity_root()
    }

    fn sessions(&self, cwd: &str, _config_path: Option<&str>) -> Vec<AgentSession> {
        let Some(conn) = summaries_db() else {
            return Vec::new();
        };
        sessions_in(&conn, Some(&[cwd]))
            .into_iter()
            .take(400)
            .map(|found| found.session)
            .collect()
    }

    fn recent(&self, scan: &PageScan<'_>, _config_path: Option<&str>) -> Vec<Hit> {
        let Some(conn) = summaries_db() else {
            return Vec::new();
        };
        let projects: Option<Vec<&str>> = scan
            .projects()
            .map(|projects| projects.map(String::as_str).collect());
        let listed = sessions_in(&conn, projects.as_deref())
            .into_iter()
            .map(|found| Listed {
                at_ms: found.session.mtime * 1000,
                key: found.session.id.clone(),
                item: found,
            })
            .collect();
        scan.collect(listed, |found| Some(found.clone()))
    }

    fn session_places(&self, _cwd: &str, _config_path: Option<&str>) -> SessionPlaces {
        SessionPlaces {
            sessions: Vec::new(),
            listings: antigravity_root().into_iter().collect(),
        }
    }

    fn prose_stamp(&self, found: &Found) -> Option<FileStamp> {
        Some(FileStamp::at_secs(found.session.mtime))
    }

    fn terminal_tools<'a>(
        &'a self,
        _setup: &'a mut TerminalSetup<'_>,
    ) -> Pending<'a, Result<Vec<String>, String>> {
        Box::pin(ready(Ok(Vec::new())))
    }

    fn sign_in_status<'a>(
        &self,
        program: &'a Path,
        config_path: Option<&'a str>,
        providers: BTreeMap<String, String>,
    ) -> Pending<'a, AgentStatus> {
        Box::pin(crate::agent_accounts::status::antigravity_sign_in(
            program,
            config_path,
            providers,
        ))
    }

    fn seed_account(&self, home: &Path, directory: &Path) -> Result<(), String> {
        antigravity::seed(home, directory)
    }

    fn signed_in(&self, env: &BTreeMap<String, String>) -> Option<SignIn> {
        let account = antigravity::added_in(env).transpose()?;
        Some(match account.is_ok_and(|account| account.signed_in()) {
            true => SignIn::Account(named_account("antigravity", env)?.to_owned()),
            false => SignIn::SignedOut,
        })
    }

    fn account_sign_in(&self, config_path: Option<&str>, _remote: bool) -> Option<Vec<String>> {
        match antigravity::added(config_path).ok()? {
            Some(added) => Some(added.sign_in_args()),
            None => Some(["acp", "--login"].map(str::to_owned).to_vec()),
        }
    }

    fn usage<'a>(
        &self,
        program: &'a Path,
        config_path: Option<&'a str>,
    ) -> Option<Pending<'a, Result<crate::agent_accounts::usage::Usage, String>>> {
        Some(Box::pin(crate::agent_accounts::plan_limits::antigravity(
            program,
            config_path,
        )))
    }

    fn key_sign_in(&self, env: &BTreeMap<String, String>) -> Option<&'static str> {
        env.get("GEMINI_API_KEY")
            .is_some_and(|key| !key.trim().is_empty())
            .then_some("gemini-api-key")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_summaries(root: &Path, child: &str, status: &str, killed: bool, not_fully_idle: bool) {
        let conn = Connection::open(root.join("conversation_summaries.db")).expect("summaries db");
        conn.execute(
            "CREATE TABLE IF NOT EXISTS conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                status TEXT NOT NULL,
                killed INTEGER NOT NULL,
                not_fully_idle INTEGER NOT NULL
            )",
            [],
        )
        .expect("create summaries");
        conn.execute(
            "INSERT OR REPLACE INTO conversation_summaries (conversation_id, status, killed, not_fully_idle)
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![child, status, i64::from(killed), i64::from(not_fully_idle)],
        )
        .expect("insert summary");
    }

    fn write_steps(root: &Path, child: &str, rows: &[(i64, i64, i64)]) {
        let dir = root.join("conversations");
        std::fs::create_dir_all(&dir).expect("conversations dir");
        let conn = Connection::open(dir.join(format!("{child}.db"))).expect("steps db");
        conn.execute(
            "CREATE TABLE IF NOT EXISTS steps (
                idx INTEGER PRIMARY KEY,
                step_type INTEGER NOT NULL,
                status INTEGER NOT NULL
            )",
            [],
        )
        .expect("create steps");
        conn.execute("DELETE FROM steps", []).expect("clear steps");
        for &(idx, step_type, status) in rows {
            conn.execute(
                "INSERT INTO steps (idx, step_type, status) VALUES (?1, ?2, ?3)",
                [idx, step_type, status],
            )
            .expect("insert step");
        }
    }

    #[test]
    fn subagent_stays_working_when_summary_is_overwritten_idle_mid_run() {
        let temp = tempfile::tempdir().expect("tempdir");
        let child = "314e78d0-72a1-4bbd-a65f-67af89fdfefb";
        write_summaries(temp.path(), child, "CASCADE_RUN_STATUS_IDLE", false, false);

        write_steps(
            temp.path(),
            child,
            &[(48, 15, 3), (49, 132, 3), (50, 132, 3)],
        );
        assert_eq!(subagent_run_in(temp.path(), child), SubagentRun::Working);

        write_steps(
            temp.path(),
            child,
            &[(48, 15, 3), (49, 132, 3), (50, 132, 3), (51, 15, 8)],
        );
        assert_eq!(subagent_run_in(temp.path(), child), SubagentRun::Working);
    }

    #[test]
    fn subagent_finishes_only_at_done_planner_step_and_detects_cancel_or_error() {
        let temp = tempfile::tempdir().expect("tempdir");
        let child = "314e78d0-72a1-4bbd-a65f-67af89fdfefb";
        write_summaries(temp.path(), child, "CASCADE_RUN_STATUS_IDLE", false, false);

        write_steps(temp.path(), child, &[(85, 132, 3), (86, 15, 3)]);
        assert_eq!(
            subagent_run_in(temp.path(), child),
            SubagentRun::Idle {
                last_step: Some(86)
            }
        );

        write_summaries(temp.path(), child, "CASCADE_RUN_STATUS_IDLE", false, true);
        assert_eq!(subagent_run_in(temp.path(), child), SubagentRun::Working);

        write_summaries(temp.path(), child, "CASCADE_RUN_STATUS_IDLE", false, false);
        write_steps(temp.path(), child, &[(30, 132, 3), (31, 132, 6)]);
        assert_eq!(subagent_run_in(temp.path(), child), SubagentRun::Killed);

        write_steps(temp.path(), child, &[(10, 17, 3)]);
        assert_eq!(subagent_run_in(temp.path(), child), SubagentRun::Failed);
    }

    #[test]
    fn sessions_skip_agent_message_previews_when_title_is_empty() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                title TEXT,
                preview TEXT,
                last_modified_time TEXT,
                workspace_uris TEXT,
                parent_conversation_id TEXT,
                killed INTEGER,
                step_count INTEGER
            );",
        )
        .expect("create table");
        let insert = |id: &str, title: &str, preview: &str, at: &str| {
            conn.execute(
                "INSERT INTO conversation_summaries VALUES (?1, ?2, ?3, ?4, ?5, '', 0, 1)",
                rusqlite::params![id, title, preview, at, r#"["file:///repo"]"#],
            )
            .expect("insert row");
        };
        insert(
            "45c9d03f-9936-48a4-899b-73a74e83fcbf",
            "",
            r#"<agent-message from="@Chief" agent-id="agent-1" cli="antigravity" note="@Chief started you"#,
            "2026-11-30 13:14:21+00:00",
        );
        insert(
            "1f8a5a0b-0d2f-46bc-99c9-e5227d516d30",
            "Fixing Agent Message Leaks",
            r#"<agent-message from="@Chief" agent-id="agent-1" cli="antigravity" note="...">"#,
            "2026-11-30 13:13:00+00:00",
        );
        insert(
            "27707833-7c0b-4fab-b0e0-1e9b16ac2926",
            "",
            "Fix the sidebar width",
            "2026-11-30 13:12:00+00:00",
        );

        let found = sessions_in(&conn, Some(&["/repo"]));
        let titles: Vec<(&str, &str)> = found
            .iter()
            .map(|row| (row.session.id.as_str(), row.session.title.as_str()))
            .collect();
        assert_eq!(
            titles,
            vec![
                ("45c9d03f-9936-48a4-899b-73a74e83fcbf", "45c9d03f-9936"),
                (
                    "1f8a5a0b-0d2f-46bc-99c9-e5227d516d30",
                    "Fixing Agent Message Leaks",
                ),
                (
                    "27707833-7c0b-4fab-b0e0-1e9b16ac2926",
                    "Fix the sidebar width",
                ),
            ]
        );
    }
}
