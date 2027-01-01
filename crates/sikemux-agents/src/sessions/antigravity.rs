use std::collections::{BTreeMap, HashMap};
use std::future::ready;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, OpenFlags};
use sikemux_process::paths::home;
use sikemux_process::sync::Locked as _;

use super::grok::percent_decode;
use super::recent::{Found, Hit, Listed, PageScan};
use super::{condense, AgentSession, FileStamp};
use crate::agent_accounts::antigravity;
use crate::agent_accounts::sign_in::SignIn;
use crate::agent_accounts::status::{advertised_name, AgentStatus};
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
const USER_INPUT_STEP: i64 = 14;
const PLANNER_STEP: i64 = 15;

/// The step Antigravity records when an error ends a turn.
const ERROR_STEP: i64 = 17;
const CHECKPOINT_STEP: i64 = 23;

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

/// What ended a turn in error: the error's own line, and the page Google asks the person to open
/// when it wants to confirm the account is theirs before it answers again.
#[derive(Debug, PartialEq)]
pub struct TurnError {
    pub said: String,
    pub verify_at: Option<String>,
    /// Google had already accepted the request and streamed the whole answer when its stream
    /// ended in the error, so the request was sound and none of the answer's tool calls ran.
    pub after_answer: bool,
    /// An earlier planner step in this turn received a Google `ResponseID`, so the session
    /// and model were already accepted mid-turn before this error.
    pub had_response_id: bool,
    /// At least one tool step executed in this turn before the error step.
    pub ran_tools: bool,
}

/// Post-turn log inspection for an Antigravity conversation after step `after`.
#[derive(Debug, PartialEq)]
pub struct TurnLog {
    pub error: Option<TurnError>,
    pub compacted: bool,
    pub last_step: i64,
}

/// Inspects conversation `session`'s steps after `after` in a single read, capturing both
/// any trailing error step and whether `agy` ran an unrequested mid-turn `CHECKPOINT` step.
pub fn turn_log(session: &str, after: i64) -> Option<TurnLog> {
    Some(turn_log_in(&steps_db(session)?, after))
}

fn turn_log_in(conn: &Connection, after: i64) -> TurnLog {
    let last_step = conn
        .query_row("SELECT max(idx) FROM steps", [], |row| {
            row.get::<_, Option<i64>>(0)
        })
        .ok()
        .flatten()
        .unwrap_or(-1);
    let compacted = conn
        .query_row(
            "SELECT 1 FROM steps WHERE idx > ?1 AND step_type = ?2 LIMIT 1",
            [after, CHECKPOINT_STEP],
            |_| Ok(true),
        )
        .unwrap_or(false);
    let error = turn_error_in(conn, after);
    TurnLog {
        error,
        compacted,
        last_step,
    }
}

/// The error that ended conversation `session`'s turn, when its last step after step `after`
/// is one. Antigravity answers such a turn as ended normally, its error said only as text.
pub fn turn_error(session: &str, after: i64) -> Option<TurnError> {
    turn_error_in(&steps_db(session)?, after)
}

fn turn_error_in(conn: &Connection, after: i64) -> Option<TurnError> {
    let (idx, kind, payload) = conn
        .query_row(
            "SELECT idx, step_type, substr(step_payload, 1, 65536) FROM steps \
             WHERE idx > ?1 ORDER BY idx DESC LIMIT 1",
            [after],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            },
        )
        .ok()?;
    if kind != ERROR_STEP {
        return None;
    }
    let mut after_answer = false;
    let mut had_response_id = false;
    let mut ran_tools = false;
    if let Ok(mut stmt) = conn.prepare(
        "SELECT idx, step_type, metadata FROM steps WHERE idx > ?1 AND idx < ?2 ORDER BY idx ASC",
    ) {
        if let Ok(rows) = stmt.query_map([after, idx], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<Vec<u8>>>(2)?,
            ))
        }) {
            for (step_idx, step_type, metadata) in rows.flatten() {
                if step_type == PLANNER_STEP {
                    if let Some(metadata) = metadata.as_deref() {
                        if has_response_id(metadata) {
                            had_response_id = true;
                        }
                        if step_idx == idx - 1 && streamed_answer(metadata) {
                            after_answer = true;
                        }
                    }
                } else if !matches!(step_type, USER_INPUT_STEP | ERROR_STEP | CHECKPOINT_STEP) {
                    ran_tools = true;
                }
            }
        }
    }
    Some(TurnError {
        said: error_line(&payload),
        verify_at: verify_url(&payload),
        after_answer,
        had_response_id,
        ran_tools,
    })
}

fn planner_usage_flags(metadata: &[u8]) -> (bool, u64) {
    let mut pos = 0;
    while let Some((field, value)) = next_proto_field(metadata, &mut pos) {
        let (9, ProtoValue::Bytes(usage, true)) = (field, value) else {
            continue;
        };
        let (mut response_id, mut output_tokens) = (false, 0);
        let mut usage_pos = 0;
        while let Some((field, value)) = next_proto_field(usage, &mut usage_pos) {
            match (field, value) {
                (7, ProtoValue::Bytes(id, true)) => response_id |= !id.is_empty(),
                (3, ProtoValue::Varint(tokens)) => output_tokens = tokens,
                _ => {}
            }
        }
        return (response_id, output_tokens);
    }
    (false, 0)
}

fn has_response_id(metadata: &[u8]) -> bool {
    planner_usage_flags(metadata).0
}

/// Whether a planner step's metadata holds Google's response id (`usage` field 9 -> 7) and
/// output tokens (9 -> 3), which Google gives only to a request it accepted and answered.
fn streamed_answer(metadata: &[u8]) -> bool {
    let (response_id, output_tokens) = planner_usage_flags(metadata);
    response_id && output_tokens > 0
}

/// Extracts the error message from an Antigravity `ERROR_STEP` protobuf payload without
/// leaking protobuf field tags or length prefixes (e.g. `0x42` = `'B'` for a 66-byte string).
fn error_line(payload: &[u8]) -> String {
    if let Some(message) = error_detail_message(payload) {
        return message;
    }
    let mut strings = Vec::new();
    collect_proto_strings(payload, 0, &mut strings);
    let names_error = |line: &&String| {
        line.contains(" (code ") || (line.contains("Error ") && line.contains(", Message: "))
    };
    strings
        .iter()
        .find(names_error)
        .or_else(|| strings.iter().find(|line| line.contains("error")))
        .cloned()
        .unwrap_or_else(|| "Antigravity stopped this turn because of an error.".to_owned())
}

const LOAD_CODE_ASSIST_URL: &str = "https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist";
const LOAD_CODE_ASSIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
const MAX_VERIFY_URL_LEN: usize = 4_096;

/// Accepts only Google's account verification origin (`https://accounts.google.com/...`),
/// preserving query parameters such as `&authuser` while rejecting other hosts, userinfo,
/// custom ports, fragments, and control characters.
pub fn valid_verify_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_VERIFY_URL_LEN
        || trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("accounts.google.com")
        || parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
        || !parsed.path().starts_with('/')
        || parsed.path().len() <= 1
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn valid_account_email(email: &str) -> Option<&str> {
    let trimmed = email.trim();
    if trimmed.is_empty()
        || trimmed.len() > 254
        || !trimmed.contains('@')
        || trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    Some(trimmed)
}

/// Targets Google's verification link at the specific Antigravity account email so
/// multi-account browsers do not fall back to bare `&authuser` (`authuser=0`) and bounce to
/// `sessionexpired`. Wraps non-`AccountChooser` URLs through `accounts.google.com/AccountChooser`
/// (matching Google's own `loadCodeAssist` account links).
pub fn enrich_verify_url(raw: &str, email: Option<&str>) -> Option<String> {
    let valid = valid_verify_url(raw)?;
    let Some(email) = email.and_then(valid_account_email) else {
        return Some(valid);
    };
    let mut inner = url::Url::parse(&valid).ok()?;
    if inner.path().eq_ignore_ascii_case("/AccountChooser") {
        let pairs: Vec<(String, String)> = inner
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let has_email = pairs
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("email") && !v.trim().is_empty());
        if !has_email {
            inner.query_pairs_mut().clear();
            for (k, v) in pairs {
                if !k.eq_ignore_ascii_case("email") {
                    inner.query_pairs_mut().append_pair(&k, &v);
                }
            }
            inner.query_pairs_mut().append_pair("Email", email);
        }
        return valid_verify_url(inner.as_str()).or(Some(valid));
    }
    let pairs: Vec<(String, String)> = inner
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let mut replaced_authuser = false;
    inner.query_pairs_mut().clear();
    for (k, v) in pairs {
        if k.eq_ignore_ascii_case("authuser") {
            if !replaced_authuser {
                let value = if v.trim().is_empty() {
                    email
                } else {
                    v.as_str()
                };
                inner.query_pairs_mut().append_pair(&k, value);
                replaced_authuser = true;
            }
        } else {
            inner.query_pairs_mut().append_pair(&k, &v);
        }
    }
    if !replaced_authuser {
        inner.query_pairs_mut().append_pair("authuser", email);
    }
    let mut chooser = url::Url::parse("https://accounts.google.com/AccountChooser").ok()?;
    chooser
        .query_pairs_mut()
        .append_pair("Email", email)
        .append_pair("continue", inner.as_str());
    valid_verify_url(chooser.as_str())
        .or_else(|| valid_verify_url(inner.as_str()))
        .or(Some(valid))
}

/// `validation_url` of the `google.rpc.ErrorInfo` Google sends with reason `VALIDATION_REQUIRED`,
/// kept in the error's `details` (field 10) as JSON.
fn verify_url(payload: &[u8]) -> Option<String> {
    error_fields(payload)
        .into_iter()
        .filter(|(field, _)| *field == 10)
        .find_map(|(_, detail)| {
            let info: serde_json::Value = serde_json::from_slice(detail).ok()?;
            if info.get("reason")?.as_str()? != "VALIDATION_REQUIRED" {
                return None;
            }
            let url = info.pointer("/metadata/validation_url")?.as_str()?;
            valid_verify_url(url)
        })
}

pub fn parse_load_code_assist_verify_url(reply: &serde_json::Value) -> Option<String> {
    reply
        .get("ineligibleTiers")?
        .as_array()?
        .iter()
        .find_map(|tier| {
            let url = tier.get("validationUrl")?.as_str()?;
            valid_verify_url(url)
        })
}

/// Queries Google's `loadCodeAssist` endpoint with a bounded 3s timeout using the chat's local
/// Antigravity OAuth token to recover `ineligibleTiers[].validationUrl` when an error step
/// emits a bare 403 `Verify your account to continue` without a `validation_url`.
pub async fn load_code_assist_verify_url(config_path: Option<&str>) -> Option<String> {
    let config_path = config_path.map(str::to_owned);
    tokio::time::timeout(LOAD_CODE_ASSIST_TIMEOUT, async move {
        let token = oauth_access_token(config_path.as_deref()).await?;
        load_code_assist_verify_url_at(LOAD_CODE_ASSIST_URL, &token, LOAD_CODE_ASSIST_TIMEOUT).await
    })
    .await
    .ok()
    .flatten()
}

async fn load_code_assist_verify_url_at(
    endpoint: &str,
    token: &str,
    timeout: std::time::Duration,
) -> Option<String> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = crate::http::shared(&CLIENT, || {
        crate::http::builder().timeout(LOAD_CODE_ASSIST_TIMEOUT)
    })
    .ok()?;
    let response = client
        .post(endpoint)
        .bearer_auth(token)
        .json(&serde_json::json!({
            "metadata": { "ideType": "ANTIGRAVITY", "pluginType": "GEMINI" }
        }))
        .timeout(timeout)
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let reply = response.json::<serde_json::Value>().await.ok()?;
    parse_load_code_assist_verify_url(&reply)
}

fn valid_oauth_token(value: Option<&serde_json::Value>) -> Option<String> {
    value
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty() && *token != "expired")
        .map(str::to_owned)
}

fn token_from_json(doc: &serde_json::Value) -> Option<String> {
    valid_oauth_token(doc.pointer("/token/access_token"))
        .or_else(|| valid_oauth_token(doc.get("token")))
        .or_else(|| valid_oauth_token(doc.get("access_token")))
}

fn email_from_json(doc: &serde_json::Value) -> Option<String> {
    [
        doc.get("id_token_email"),
        doc.pointer("/token/id_token_email"),
        doc.get("email"),
        doc.pointer("/user/email"),
    ]
    .into_iter()
    .flatten()
    .filter_map(serde_json::Value::as_str)
    .find_map(valid_account_email)
    .map(str::to_owned)
}

fn oauth_field_in(
    base: &Path,
    extract: fn(&serde_json::Value) -> Option<String>,
) -> Option<String> {
    let candidates = [
        base.join("antigravity-cli/antigravity-oauth-token"),
        base.join("antigravity-acp/antigravity-oauth-token"),
        base.join("antigravity-acp/acp_token.json"),
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if let Some(value) = extract(&doc) {
                    return Some(value);
                }
            }
        }
    }
    None
}

#[cfg(test)]
fn oauth_access_token_in(base: &Path) -> Option<String> {
    oauth_field_in(base, token_from_json)
}

#[cfg(test)]
fn oauth_account_email_in(base: &Path) -> Option<String> {
    oauth_field_in(base, email_from_json)
}

#[cfg(any(target_os = "macos", test))]
fn decode_go_keyring_secret(raw: &str) -> Option<String> {
    use base64::Engine as _;

    const PREFIX: &str = "go-keyring-base64:";
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return None;
    }
    let decode_b64 = |encoded: &str| {
        base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
    };
    if let Some(encoded) = trimmed.strip_prefix(PREFIX) {
        return decode_b64(encoded);
    }
    if trimmed.starts_with('{') {
        return Some(trimmed.to_owned());
    }
    if let Ok(bytes) = hex::decode(trimmed) {
        if let Ok(decoded) = String::from_utf8(bytes) {
            let decoded = decoded.trim_end_matches(['\r', '\n']);
            if let Some(encoded) = decoded.strip_prefix(PREFIX) {
                return decode_b64(encoded);
            }
            if decoded.starts_with('{') {
                return Some(decoded.to_owned());
            }
        }
    }
    None
}

async fn oauth_field(
    config_path: Option<&str>,
    extract: fn(&serde_json::Value) -> Option<String>,
) -> Option<String> {
    if let Some(folder) = config_path.map(str::trim).filter(|path| !path.is_empty()) {
        let dir = sikemux_process::paths::account_dir(folder);
        return tokio::task::spawn_blocking(move || oauth_field_in(&dir, extract))
            .await
            .ok()
            .flatten();
    }
    let default_base = home()?.join(".gemini");
    if let Some(value) = tokio::task::spawn_blocking(move || oauth_field_in(&default_base, extract))
        .await
        .ok()
        .flatten()
    {
        return Some(value);
    }
    #[cfg(target_os = "macos")]
    {
        for account in ["antigravity", "antigravity-acp"] {
            let mut cmd = sikemux_process::command::Command::into_async(
                sikemux_process::user_environment::command("/usr/bin/security"),
            );
            cmd.args(["find-generic-password", "-w", "-s", "gemini", "-a", account])
                .kill_on_drop(true)
                .stdin(sikemux_process::command::Stdio::null())
                .stdout(sikemux_process::command::Stdio::piped())
                .stderr(sikemux_process::command::Stdio::null());
            if let Ok(Ok(output)) =
                tokio::time::timeout(LOAD_CODE_ASSIST_TIMEOUT, cmd.output()).await
            {
                if output.status.success() {
                    if let Ok(raw) = String::from_utf8(output.stdout) {
                        if let Some(decoded) = decode_go_keyring_secret(&raw) {
                            if let Ok(doc) = serde_json::from_str::<serde_json::Value>(&decoded) {
                                if let Some(value) = extract(&doc) {
                                    return Some(value);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

async fn oauth_access_token(config_path: Option<&str>) -> Option<String> {
    oauth_field(config_path, token_from_json).await
}

/// Reads the signed-in Google account email from the Antigravity profile's OAuth token store,
/// used to target `Verify account` URLs at the right Google session.
pub async fn oauth_account_email(config_path: Option<&str>) -> Option<String> {
    oauth_field(config_path, email_from_json).await
}

const USERINFO_URL: &str = "https://openidconnect.googleapis.com/v1/userinfo";

/// How long a sign-in Google gave no name for is not asked about again.
const NAMELESS_FOR: std::time::Duration = std::time::Duration::from_secs(10 * 60);

const MAX_KEPT_NAMES: usize = 64;

enum KeptName {
    Name(String),
    Nameless([u8; 32], std::time::Instant),
}

#[derive(Default)]
struct KeptNames {
    file: Option<PathBuf>,
    by_email: BTreeMap<String, KeptName>,
}

impl KeptNames {
    fn persisted(&self) -> BTreeMap<String, String> {
        self.by_email
            .iter()
            .filter_map(|(email, kept)| match kept {
                KeptName::Name(name) => Some((email.clone(), name.clone())),
                KeptName::Nameless(..) => None,
            })
            .collect()
    }

    fn insert(&mut self, key: String, kept: KeptName) {
        if !self.by_email.contains_key(&key) && self.by_email.len() >= MAX_KEPT_NAMES {
            self.by_email
                .retain(|_, value| matches!(value, KeptName::Name(_)));
            if self.by_email.len() >= MAX_KEPT_NAMES {
                if let Some(oldest) = self.by_email.keys().next().cloned() {
                    self.by_email.remove(&oldest);
                }
            }
        }
        self.by_email.insert(key, kept);
    }
}

#[derive(Default)]
struct NameStore {
    names: std::sync::Mutex<KeptNames>,
    /// Serializes disk reads/writes; always acquired before `names` (never while holding `names`).
    write: std::sync::Mutex<()>,
}

fn kept_names() -> &'static Arc<NameStore> {
    static NAMES: std::sync::OnceLock<Arc<NameStore>> = std::sync::OnceLock::new();
    NAMES.get_or_init(Default::default)
}

fn normalized_email(email: &str) -> String {
    email.trim().to_ascii_lowercase()
}

fn read_kept_names(file: &Path) -> BTreeMap<String, String> {
    let raw: BTreeMap<String, String> = std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    raw.into_iter()
        .filter_map(|(email, name)| {
            let email = valid_account_email(&email)?.to_ascii_lowercase();
            let name = advertised_name(&name)?;
            Some((email, name))
        })
        .take(MAX_KEPT_NAMES)
        .collect()
}

fn write_kept_names(file: &Path, persisted: &BTreeMap<String, String>) {
    let written = serde_json::to_vec(persisted)
        .map_err(std::io::Error::other)
        .and_then(|bytes| sikemux_process::files::write_atomic(file, &bytes, true));
    if let Err(error) = written {
        eprintln!("sikemux core: could not keep Antigravity account names: {error}");
    }
}

fn persist_kept_names(store: &NameStore) {
    let _write = store.write.locked();
    let snapshot = {
        let names = store.names.locked();
        names.file.clone().map(|file| (file, names.persisted()))
    };
    if let Some((file, persisted)) = snapshot {
        write_kept_names(&file, &persisted);
    }
}

fn load_names_in(store: &NameStore, file: PathBuf) {
    let _write = store.write.locked();
    let disk = read_kept_names(&file);
    let save_after = {
        let mut names = store.names.locked();
        let had_in_memory = names
            .by_email
            .values()
            .any(|kept| matches!(kept, KeptName::Name(_)));
        let mut merged = BTreeMap::new();
        for (email, name) in disk {
            merged.insert(email, KeptName::Name(name));
        }
        for (email, kept) in std::mem::take(&mut names.by_email) {
            match kept {
                KeptName::Name(name) => {
                    merged.insert(email, KeptName::Name(name));
                }
                KeptName::Nameless(hash, at) => {
                    merged.entry(email).or_insert(KeptName::Nameless(hash, at));
                }
            }
        }
        names.file = Some(file.clone());
        names.by_email = merged;
        had_in_memory.then(|| names.persisted())
    };
    if let Some(persisted) = save_after {
        write_kept_names(&file, &persisted);
    }
}

/// Keeps resolved Antigravity display names in `file` keyed by email, loading what an earlier
/// core saved so restarts show names immediately without touching the Keychain or network.
pub fn keep_names_in(file: PathBuf) {
    load_names_in(kept_names(), file);
}

fn cached_name_in(store: &NameStore, email: &str) -> Option<String> {
    let key = normalized_email(email);
    match store.names.locked().by_email.get(&key) {
        Some(KeptName::Name(name)) => Some(name.clone()),
        _ => None,
    }
}

/// The last display name Google reported for `email`, if already cached in memory or loaded from
/// disk. Never reads credentials or makes network calls.
pub(crate) fn cached_name(email: &str) -> Option<String> {
    cached_name_in(kept_names(), email)
}

async fn account_name_with<F, Fut>(
    store: &Arc<NameStore>,
    endpoint: &str,
    email: &str,
    read_token: F,
) -> Option<String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Option<String>>,
{
    if let Some(name) = cached_name_in(store, email) {
        return Some(name);
    }
    let token = read_token().await?;
    kept_name_in(store, endpoint, &token, email).await
}

/// The name Google gives for the account signed in as `email`, cached by email across restarts.
/// Only reads the local token store (or macOS Keychain for the default account) when no name is
/// cached yet.
pub(crate) async fn account_name(config_path: Option<&str>, email: &str) -> Option<String> {
    account_name_with(kept_names(), USERINFO_URL, email, || {
        oauth_access_token(config_path)
    })
    .await
}

/// `userinfo_name_at`, asked once for a name, and again for a missing one only after a while or
/// with a new token.
#[cfg(test)]
async fn kept_name_at(endpoint: &str, token: &str, email: &str) -> Option<String> {
    kept_name_in(kept_names(), endpoint, token, email).await
}

async fn kept_name_in(
    store: &Arc<NameStore>,
    endpoint: &str,
    token: &str,
    email: &str,
) -> Option<String> {
    use sha2::{Digest as _, Sha256};

    let key = normalized_email(email);
    let asked_with: [u8; 32] = Sha256::digest(token.as_bytes()).into();
    match store.names.locked().by_email.get(&key) {
        Some(KeptName::Name(name)) => return Some(name.clone()),
        Some(KeptName::Nameless(token, at))
            if *token == asked_with && at.elapsed() < NAMELESS_FOR =>
        {
            return None;
        }
        _ => {}
    }
    let name = userinfo_name_at(endpoint, token, email).await;
    let should_persist = {
        let mut names = store.names.locked();
        let kept = match &name {
            Some(name) => KeptName::Name(name.clone()),
            None => KeptName::Nameless(asked_with, std::time::Instant::now()),
        };
        names.insert(key, kept);
        name.is_some() && names.file.is_some()
    };
    if should_persist {
        let store = Arc::clone(store);
        let _ = tokio::task::spawn_blocking(move || persist_kept_names(&store)).await;
    }
    name
}

async fn userinfo_name_at(endpoint: &str, token: &str, email: &str) -> Option<String> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = crate::http::shared(&CLIENT, || {
        crate::http::builder().timeout(LOAD_CODE_ASSIST_TIMEOUT)
    })
    .ok()?;
    let response = client.get(endpoint).bearer_auth(token).send().await.ok()?;
    let reply: serde_json::Value = response.error_for_status().ok()?.json().await.ok()?;
    (reply.get("email")?.as_str()?)
        .eq_ignore_ascii_case(email)
        .then_some(())?;
    ["name", "given_name"]
        .into_iter()
        .filter_map(|field| reply.get(field).and_then(serde_json::Value::as_str))
        .find_map(advertised_name)
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    let mut shift = 0u32;
    while shift < 64 {
        let byte = *buf.get(*pos)?;
        *pos += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
    }
    None
}

enum ProtoValue<'a> {
    Bytes(&'a [u8], bool),
    Varint(u64),
    Other,
}

fn next_proto_field<'a>(buf: &'a [u8], pos: &mut usize) -> Option<(u64, ProtoValue<'a>)> {
    if *pos >= buf.len() {
        return None;
    }
    let tag = read_varint(buf, pos)?;
    let field = tag >> 3;
    if field == 0 {
        return None;
    }
    match tag & 7 {
        0 => Some((field, ProtoValue::Varint(read_varint(buf, pos)?))),
        1 => {
            *pos = pos.checked_add(8).filter(|&end| end <= buf.len())?;
            Some((field, ProtoValue::Other))
        }
        2 => {
            let len = usize::try_from(read_varint(buf, pos)?).ok()?;
            let start = *pos;
            let exact_end = start.checked_add(len);
            let complete = exact_end.is_some_and(|end| end <= buf.len());
            let end = exact_end.unwrap_or(buf.len()).min(buf.len());
            *pos = end;
            Some((field, ProtoValue::Bytes(buf.get(start..end)?, complete)))
        }
        5 => {
            *pos = pos.checked_add(4).filter(|&end| end <= buf.len())?;
            Some((field, ProtoValue::Other))
        }
        _ => None,
    }
}

/// The complete text fields of `CortexStep.error_message` (field 24) -> `error` (field 3).
fn error_fields(payload: &[u8]) -> Vec<(u64, &[u8])> {
    let mut fields = Vec::new();
    let mut pos = 0;
    while let Some((field, value)) = next_proto_field(payload, &mut pos) {
        let ProtoValue::Bytes(error_step, _) = value else {
            continue;
        };
        if field != 24 {
            continue;
        }
        let mut step_pos = 0;
        while let Some((inner_field, inner_value)) = next_proto_field(error_step, &mut step_pos) {
            let ProtoValue::Bytes(detail, _) = inner_value else {
                continue;
            };
            if inner_field != 3 {
                continue;
            }
            let mut detail_pos = 0;
            while let Some((field, value)) = next_proto_field(detail, &mut detail_pos) {
                if let ProtoValue::Bytes(bytes, true) = value {
                    fields.push((field, bytes));
                }
            }
        }
    }
    fields
}

/// `user_error_message` (field 9), else `full_error` (field 2), else `short_error` (field 1).
fn error_detail_message(payload: &[u8]) -> Option<String> {
    let fields = error_fields(payload);
    [9, 2, 1].into_iter().find_map(|wanted| {
        fields
            .iter()
            .filter(|(field, _)| *field == wanted)
            .filter_map(|(_, bytes)| std::str::from_utf8(bytes).ok())
            .map(str::trim)
            .find(|text| !text.is_empty())
            .map(str::to_owned)
    })
}

fn is_complete_proto_message(buf: &[u8]) -> bool {
    if buf.is_empty() {
        return false;
    }
    let mut pos = 0;
    let mut fields = 0usize;
    while pos < buf.len() {
        match next_proto_field(buf, &mut pos) {
            Some((_, ProtoValue::Bytes(_, false))) | None => return false,
            Some(_) => fields += 1,
        }
    }
    fields > 0
}

fn collect_proto_strings(buf: &[u8], depth: usize, out: &mut Vec<String>) {
    if depth > 4 {
        return;
    }
    let mut pos = 0;
    while let Some((_, value)) = next_proto_field(buf, &mut pos) {
        let ProtoValue::Bytes(chunk, complete) = value else {
            continue;
        };
        if !complete {
            collect_proto_strings(chunk, depth + 1, out);
            continue;
        }
        let before = out.len();
        if is_complete_proto_message(chunk) {
            collect_proto_strings(chunk, depth + 1, out);
        }
        if out.len() == before {
            if let Ok(text) = std::str::from_utf8(chunk) {
                let trimmed = text.trim();
                if trimmed.len() > 8
                    && trimmed
                        .chars()
                        .all(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
                {
                    out.push(trimmed.to_owned());
                }
            }
        }
    }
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

    fn chat_skills(
        &self,
        data_dir: &Path,
        _library: &Path,
        args: &mut Vec<String>,
        _env: &mut BTreeMap<String, String>,
    ) {
        args.extend(crate::launch::skills::skill_args(
            Some(data_dir),
            crate::launch::skills::antigravity_args,
        ));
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
            None => Some(vec!["login".to_owned()]),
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
#[path = "antigravity_tests.rs"]
mod tests;
