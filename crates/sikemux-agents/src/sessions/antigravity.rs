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

fn oauth_access_token_in(base: &Path) -> Option<String> {
    let candidates = [
        base.join("antigravity-cli/antigravity-oauth-token"),
        base.join("antigravity-acp/antigravity-oauth-token"),
        base.join("antigravity-acp/acp_token.json"),
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if let Some(token) = token_from_json(&doc) {
                    return Some(token);
                }
            }
        }
    }
    None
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

async fn oauth_access_token(config_path: Option<&str>) -> Option<String> {
    if let Some(folder) = config_path.map(str::trim).filter(|path| !path.is_empty()) {
        let dir = sikemux_process::paths::account_dir(folder);
        return tokio::task::spawn_blocking(move || oauth_access_token_in(&dir))
            .await
            .ok()
            .flatten();
    }
    let default_base = home()?.join(".gemini");
    if let Some(token) = tokio::task::spawn_blocking(move || oauth_access_token_in(&default_base))
        .await
        .ok()
        .flatten()
    {
        return Some(token);
    }
    #[cfg(target_os = "macos")]
    {
        for account in ["antigravity", "antigravity-acp"] {
            let mut cmd = sikemux_process::command::Command::into_async(
                sikemux_process::user_environment::command("/usr/bin/security"),
            );
            cmd.args(["find-generic-password", "-w", "-s", "gemini", "-a", account]);
            if let Ok(output) = cmd.output().await {
                if output.status.success() {
                    if let Ok(raw) = String::from_utf8(output.stdout) {
                        if let Some(decoded) = decode_go_keyring_secret(&raw) {
                            if let Ok(doc) = serde_json::from_str::<serde_json::Value>(&decoded) {
                                if let Some(token) = token_from_json(&doc) {
                                    return Some(token);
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

    fn pb_varint(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let mut byte = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if v == 0 {
                break;
            }
        }
    }

    fn pb_bytes(field: u64, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        pb_varint(&mut out, (field << 3) | 2);
        pb_varint(&mut out, data.len() as u64);
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn error_line_decodes_protobuf_without_leaking_length_or_trailing_fields() {
        let invalid_arg = "INVALID_ARGUMENT (code 400): Request contains an invalid argument.";
        assert_eq!(invalid_arg.len(), 0x42); // ASCII 'B'

        let mut detail = Vec::new();
        detail.extend(pb_bytes(1, b"Agent execution terminated due to error."));
        detail.extend(pb_bytes(2, invalid_arg.as_bytes()));
        detail.extend(pb_bytes(6, b"53b6d24a-dba4-4a5b-b938-b7285b2e3e22-700"));
        detail.extend(pb_bytes(9, invalid_arg.as_bytes()));
        let payload = pb_bytes(24, &pb_bytes(3, &detail));
        assert_eq!(error_line(&payload), invalid_arg);

        let model_out = "model output error: model output must contain either output text or tool calls, these cannot both be empty, please try again";
        assert_eq!(model_out.len(), 0x7c); // ASCII '|'
        let mut model_detail = Vec::new();
        model_detail.extend(pb_bytes(1, b"Model produced invalid output."));
        model_detail.extend(pb_bytes(2, model_out.as_bytes()));
        let model_payload = pb_bytes(24, &pb_bytes(3, &model_detail));
        assert_eq!(error_line(&model_payload), model_out);

        let unavailable = "API error (attempt 1): transport error (Unavailable, HTTP 503): No capacity available for model gemini-4-neon-high on the server: UNAVAILABLE (code 503): No capacity available for model gemini-4-neon-high on the server";
        let mut unavail_detail = Vec::new();
        unavail_detail.extend(pb_bytes(2, unavailable.as_bytes()));
        unavail_detail.extend(pb_bytes(
            6,
            b"da672788-b814-499d-b8bd-40a496961d3f-16530-2010",
        ));
        let unavail_payload = pb_bytes(24, &pb_bytes(3, &unavail_detail));
        assert_eq!(error_line(&unavail_payload), unavailable);

        // Truncated after field 2 (e.g. a huge stack trace in field 3 cut off at the SQLite read cap).
        let mut truncated_detail = pb_bytes(2, invalid_arg.as_bytes());
        truncated_detail.extend(pb_bytes(3, &[b'x'; 200]));
        let mut truncated_payload = pb_bytes(24, &pb_bytes(3, &truncated_detail));
        truncated_payload.truncate(truncated_payload.len() - 100);
        assert_eq!(error_line(&truncated_payload), invalid_arg);

        // Fallback when Antigravity changes outer field numbers still skips wire framing.
        let fallback_payload = pb_bytes(30, &pb_bytes(5, invalid_arg.as_bytes()));
        assert_eq!(error_line(&fallback_payload), invalid_arg);
    }

    #[test]
    fn a_verification_required_error_keeps_googles_verify_link() {
        let said = "PERMISSION_DENIED (code 403): Verify your account to continue.";
        let url = "https://accounts.google.com/v3/signin/continue?plt=REDACTED&continue=https://developers.google.com/gemini-code-assist/auth/auth_success_gemini&sarp=1&scc=1&flowName=GlifWebSignIn&authuser";
        let info = format!(
            r#"{{"@type":"type.googleapis.com/google.rpc.ErrorInfo", "reason":"VALIDATION_REQUIRED", "domain":"cloudcode-pa.googleapis.com", "metadata":{{"validation_error_message":"Verify your account to continue.", "validation_learn_more_url":"https://support.google.com/accounts?p=al_alert", "validation_url":"{url}", "validation_url_link_text":"Verify your account"}}}}"#
        );
        let help = format!(
            r#"{{"@type":"type.googleapis.com/google.rpc.Help", "links":[{{"description":"Verify your account", "url":"{url}"}}]}}"#
        );
        let mut detail = Vec::new();
        detail.extend(pb_bytes(1, b"Verification Required"));
        detail.extend(pb_bytes(2, said.as_bytes()));
        detail.extend(pb_bytes(
            3,
            b"HTTP 403 Forbidden\nSherlog: \nTraceID: 0x40a43060192fcd54",
        ));
        detail.extend(pb_bytes(9, said.as_bytes()));
        detail.extend(pb_bytes(10, info.as_bytes()));
        detail.extend(pb_bytes(10, help.as_bytes()));
        let payload = pb_bytes(24, &pb_bytes(3, &detail));

        assert_eq!(error_line(&payload), said);
        assert_eq!(verify_url(&payload).as_deref(), Some(url));

        let other = pb_bytes(24, &pb_bytes(3, &pb_bytes(10, help.as_bytes())));
        assert_eq!(verify_url(&other), None);
    }

    #[test]
    fn verify_url_rejects_non_accounts_google_hosts_and_preserves_query_params() {
        let valid = "https://accounts.google.com/v3/signin/continue?plt=REDACTED&continue=https://developers.google.com/gemini-code-assist/auth/auth_success_gemini&sarp=1&scc=1&flowName=GlifWebSignIn&authuser";
        assert_eq!(valid_verify_url(valid).as_deref(), Some(valid));
        assert_eq!(
            valid_verify_url("https://accounts.google.com/signin/continue?sarp=1&authuser=0")
                .as_deref(),
            Some("https://accounts.google.com/signin/continue?sarp=1&authuser=0")
        );

        for rejected in [
            "",
            "http://accounts.google.com/v3/signin/continue?plt=x",
            "https://evil.example/v3/signin/continue?plt=x",
            "https://accounts.google.com.evil.example/v3/signin/continue?plt=x",
            "https://evil@accounts.google.com/v3/signin/continue?plt=x",
            "https://accounts.google.com:8443/v3/signin/continue?plt=x",
            "https://accounts.google.com/",
            "https://accounts.google.com",
            "https://accounts.google.com/v3/signin/continue?plt=x#frag",
            "https://accounts.google.com/v3/signin/continue?plt=x\u{0007}",
            "https://accounts.google.com/v3/signin/continue?plt=x y",
        ] {
            assert_eq!(valid_verify_url(rejected), None, "must reject {rejected:?}");
        }

        let spoofed_info = r#"{"reason":"VALIDATION_REQUIRED","metadata":{"validation_url":"https://accounts.google.com.evil.example/signin?plt=1"}}"#;
        let spoofed_payload = pb_bytes(24, &pb_bytes(3, &pb_bytes(10, spoofed_info.as_bytes())));
        assert_eq!(verify_url(&spoofed_payload), None);
    }

    #[tokio::test]
    async fn load_code_assist_fallback_recovers_valid_url_and_rejects_untrusted_hosts() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();

        let valid_url = "https://accounts.google.com/v3/signin/continue?plt=RECOVERED&authuser";
        let valid_body = serde_json::json!({
            "ineligibleTiers": [{
                "reasonCode": "VALIDATION_REQUIRED",
                "validationUrl": valid_url
            }]
        })
        .to_string();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let body_clone = valid_body.clone();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut buf = [0u8; 2048];
            let n = socket.read(&mut buf).await.expect("read");
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            assert!(
                req.contains("authorization: Bearer ya29.test-token")
                    || req.contains("Authorization: Bearer ya29.test-token"),
                "{req}"
            );
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body_clone.len(),
                body_clone
            );
            socket.write_all(reply.as_bytes()).await.expect("write");
        });

        let endpoint = format!("http://{addr}/v1internal:loadCodeAssist");
        let recovered = load_code_assist_verify_url_at(
            &endpoint,
            "ya29.test-token",
            std::time::Duration::from_secs(2),
        )
        .await;
        server.await.expect("server");
        assert_eq!(recovered.as_deref(), Some(valid_url));

        let untrusted = serde_json::json!({
            "ineligibleTiers": [{
                "reasonCode": "VALIDATION_REQUIRED",
                "validationUrl": "https://evil.example/signin"
            }]
        });
        assert_eq!(parse_load_code_assist_verify_url(&untrusted), None);

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("antigravity-cli")).expect("mkdir");
        std::fs::create_dir_all(dir.path().join("antigravity-acp")).expect("mkdir");
        std::fs::write(
            dir.path().join("antigravity-cli/antigravity-oauth-token"),
            r#"{"token":{"access_token":"expired"}}"#,
        )
        .expect("write expired");
        std::fs::write(
            dir.path().join("antigravity-acp/acp_token.json"),
            r#"{"access_token":"ya29.fallback"}"#,
        )
        .expect("write fallback");
        assert_eq!(
            oauth_access_token_in(dir.path()).as_deref(),
            Some("ya29.fallback")
        );
        std::fs::write(
            dir.path().join("antigravity-cli/antigravity-oauth-token"),
            r#"{"token":{"access_token":"ya29.primary"}}"#,
        )
        .expect("write primary");
        assert_eq!(
            oauth_access_token_in(dir.path()).as_deref(),
            Some("ya29.primary")
        );

        use base64::Engine as _;
        let encoded = format!(
            "go-keyring-base64:{}",
            base64::engine::general_purpose::STANDARD
                .encode(r#"{"token":{"access_token":"ya29.kc"}}"#)
        );
        assert_eq!(
            decode_go_keyring_secret(&encoded).as_deref(),
            Some(r#"{"token":{"access_token":"ya29.kc"}}"#)
        );
    }

    fn write_turn(conn: &Connection, rows: &[(i64, i64, &[u8], &[u8])]) {
        conn.execute(
            "CREATE TABLE IF NOT EXISTS steps (
                idx INTEGER PRIMARY KEY,
                step_type INTEGER NOT NULL,
                metadata BLOB,
                step_payload BLOB
            )",
            [],
        )
        .expect("create steps");
        conn.execute("DELETE FROM steps", []).expect("clear steps");
        for &(idx, step_type, metadata, payload) in rows {
            conn.execute(
                "INSERT INTO steps (idx, step_type, metadata, step_payload) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![idx, step_type, metadata, payload],
            )
            .expect("insert step");
        }
    }

    /// Steps 8554 and 8555 of the chat that failed on 2026-12-09 at 13:24:46 UTC: Google streamed
    /// a 5,578-token answer with six tool calls, then ended the stream in a 400.
    #[test]
    fn a_400_after_google_streamed_the_answer_reads_as_a_dropped_answer() {
        let metadata = include_bytes!("testdata/antigravity-dropped-answer-metadata.bin");
        let error = include_bytes!("testdata/antigravity-dropped-answer-error.bin");
        let conn = Connection::open_in_memory().expect("db");

        write_turn(
            &conn,
            &[
                (8553, 14, b"", b""),
                (8554, PLANNER_STEP, metadata, b""),
                (8555, ERROR_STEP, b"", error),
            ],
        );
        let dropped = turn_error_in(&conn, 8553).expect("error step");
        assert_eq!(
            dropped.said,
            "INVALID_ARGUMENT (code 400): Request contains an invalid argument."
        );
        assert!(dropped.after_answer);

        let refused_before_answering = pb_bytes(9, &pb_bytes(8, &pb_bytes(1, b"sessionID")));
        write_turn(
            &conn,
            &[
                (8553, 14, b"", b""),
                (8554, PLANNER_STEP, &refused_before_answering, b""),
                (8555, ERROR_STEP, b"", error),
            ],
        );
        assert!(!turn_error_in(&conn, 8553).expect("error step").after_answer);

        write_turn(
            &conn,
            &[(8553, 14, b"", b""), (8555, ERROR_STEP, b"", error)],
        );
        let pre_gen = turn_error_in(&conn, 8553).expect("error step");
        assert!(!pre_gen.after_answer);
        assert!(!pre_gen.had_response_id);
        assert!(!pre_gen.ran_tools);

        // Mid-turn 404 after an earlier planner step succeeded with a response_id and ran a tool.
        let not_found_text = "NOT_FOUND (code 404): Requested entity was not found.";
        let not_found_error = pb_bytes(24, &pb_bytes(3, &pb_bytes(2, not_found_text.as_bytes())));
        write_turn(
            &conn,
            &[
                (9000, USER_INPUT_STEP, b"", b""),
                (9001, PLANNER_STEP, metadata, b""),
                (9002, 132, b"", b""),
                (9003, PLANNER_STEP, &refused_before_answering, b""),
                (9004, ERROR_STEP, b"", &not_found_error),
            ],
        );
        let mid_turn_404 = turn_error_in(&conn, 8999).expect("mid-turn 404");
        assert_eq!(mid_turn_404.said, not_found_text);
        assert!(!mid_turn_404.after_answer);
        assert!(mid_turn_404.had_response_id);
        assert!(mid_turn_404.ran_tools);
    }
}
