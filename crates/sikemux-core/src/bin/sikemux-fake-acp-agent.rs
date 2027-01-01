//! A stand-in chat agent for tests: it speaks just enough of the Agent Client
//! Protocol over stdio for the core to start it, prompt it, stop it and load
//! its sessions. Each session's turns are written to `FAKE_ACP_DIR`, so a new
//! process can load a session an earlier one ran.
//!
//! A prompt's first word picks what the turn does:
//! - `stream N` sends N pieces of text;
//! - `ask` asks permission and says which answer it got;
//! - `hold MS` says `holding`, waits, then says `held`, or stops early on a
//!   cancel; `hold PATH` waits for as long as that file exists;
//! - `plan` sets out a plan of three steps, one done, one under way, one to do;
//! - `exit CODE` ends the process at once;
//! - `who` says which account the process runs as;
//! - `run COMMAND` runs a shell command in the session's folder, as a tool
//!   call, and says what it printed;
//! - `tool METHOD JSON` calls one of Sikemux's agent tools, as the agent, and
//!   says the answer, or the prompt's lines after it when it has more;
//! - `show JSON` shows a page with Sikemux's page_show tool, as a tool call
//!   whose output is the tool's answer, so the reply carries the page, and
//!   says the answer;
//! - anything else is echoed back.
//!
//! A message wrapped as one from another agent is read from its first line
//! inside the wrapping.
//!
//! `FAKE_ACP_SCRIPT` names a JSON file of replies for recorded demos, in the
//! shape of `sikemux-fake-claude`'s `FAKE_CLAUDE_SCRIPT`: the first reply whose
//! `when` words the prompt holds plays its `think`, `say`, `say_file` and `tool`
//! steps, a tool step's `kind` being its ACP kind (`other`) and its `content`,
//! when given, standing in for its `result`, and a `plan` step setting out its
//! ACP plan entries. An `agy_error` step ends the turn the way Antigravity does
//! when Google refuses it: the error goes in the conversation's own database
//! under `HOME`, with the page in `verify_at` for the person to open.
//!
//! `FAKE_ACP_MODELS`, a JSON list of `{ "value", "name" }`, are the models it
//! offers in place of `fast` and `slow`.
//!
//! The account is `FAKE_ACP_ACCOUNT`. An account named in `FAKE_ACP_LIMITED`
//! has run out of usage, and every turn on it fails the way Claude's adapter
//! reports that, until the Unix time in milliseconds `FAKE_ACP_RESETS_AT`
//! names, which the failure gives when set. When `FAKE_ACP_SIGN_IN` names a
//! file, the process reads who is signed in from it once, as it starts, and
//! refuses every prompt while nobody was. With `FAKE_ACP_STRICT_LOAD` set, loading a session that never
//! saved a turn fails the way Claude's adapter does. While the file
//! `FAKE_ACP_START_GATE` names exists, the agent does not finish starting. With
//! `FAKE_ACP_ENV_DIR` set, it writes the environment it was started with to
//! `<pid>.env` there, one `NAME=value` a line.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sikemux_process::sync::Locked;

#[derive(Clone, Default)]
struct Session {
    cwd: Option<PathBuf>,
    /// The file naming the tool endpoint Sikemux handed the session.
    endpoint: Option<PathBuf>,
}

impl From<&Value> for Session {
    /// The session a `session/new` or `session/load` with these params starts.
    fn from(params: &Value) -> Self {
        let endpoint = params
            .get("mcpServers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .flat_map(|server| server["env"].as_array().cloned().unwrap_or_default())
            .find(|variable| variable["name"] == "SIKEMUX_CLI_ENDPOINT")
            .and_then(|variable| variable.get("value")?.as_str().map(PathBuf::from));
        Self {
            cwd: params.get("cwd").and_then(Value::as_str).map(PathBuf::from),
            endpoint,
        }
    }
}

struct Agent {
    out: Mutex<std::io::Stdout>,
    sessions: Mutex<HashMap<String, Session>>,
    waiting: Mutex<HashMap<String, Sender<Value>>>,
    cancelled: AtomicBool,
    next_request: AtomicU64,
    model: Mutex<String>,
    account: String,
    signed_in: AtomicBool,
}

impl Agent {
    fn send(&self, message: Value) {
        let mut out = self.out.locked();
        let _ = writeln!(out, "{message}");
        let _ = out.flush();
    }

    fn reply(&self, id: &Value, result: Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn update(&self, session_id: &str, update: Value) {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": session_id, "update": update },
        }));
    }

    fn say(&self, session_id: &str, kind: &str, text: &str) {
        self.update(
            session_id,
            json!({ "sessionUpdate": kind, "content": { "type": "text", "text": text } }),
        );
    }

    fn ask(&self, params: Value) -> Value {
        let id = format!("fake-{}", self.next_request.fetch_add(1, Ordering::Relaxed));
        let (answer, answered) = channel();
        self.waiting.locked().insert(id.clone(), answer);
        self.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/request_permission",
            "params": params,
        }));
        answered.recv().unwrap_or(Value::Null)
    }

    fn config(&self) -> Value {
        let current = self.model.locked().clone();
        json!([{
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": current,
            "options": models(),
        }])
    }
}

fn models() -> Value {
    std::env::var("FAKE_ACP_MODELS")
        .ok()
        .and_then(|models| serde_json::from_str(&models).ok())
        .unwrap_or_else(|| {
            json!([
                { "value": "fast", "name": "Fast" },
                { "value": "slow", "name": "Slow" },
            ])
        })
}

/// The steps of the first reply in `FAKE_ACP_SCRIPT` whose words `prompt` holds.
fn scripted_reply(prompt: &str) -> Option<Vec<Value>> {
    let script: Value =
        serde_json::from_slice(&std::fs::read(std::env::var_os("FAKE_ACP_SCRIPT")?).ok()?).ok()?;
    let prompt = prompt.to_lowercase();
    script.as_array()?.iter().find_map(|reply| {
        let when = reply["when"].as_str()?.to_lowercase();
        prompt
            .contains(&when)
            .then(|| reply["steps"].as_array().cloned())
            .flatten()
    })
}

/// Waits `ms`, or less when the turn is cancelled, and says whether it was.
fn wait_unless_cancelled(agent: &Agent, ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        if agent.cancelled.swap(false, Ordering::AcqRel) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn play(agent: &Agent, session_id: &str, text: &str, steps: &[Value]) -> &'static str {
    let mut said = String::new();
    let mut reason = "end_turn";
    for (at, step) in steps.iter().enumerate() {
        if let Some(title) = step["tool"].as_str() {
            let id = format!("{session_id}-{at}");
            agent.update(
                session_id,
                json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": title,
                    "kind": step["kind"].as_str().unwrap_or("other"), "status": "in_progress",
                    "rawInput": step["input"] }),
            );
            if wait_unless_cancelled(agent, step["ms"].as_u64().unwrap_or(600)) {
                reason = "cancelled";
                break;
            }
            let status = if step["error"].as_bool() == Some(true) {
                "failed"
            } else {
                "completed"
            };
            let result = step["result"].as_str().unwrap_or_default();
            let content = step.get("content").cloned().unwrap_or_else(
                || json!([{ "type": "content", "content": { "type": "text", "text": result } }]),
            );
            agent.update(
                session_id,
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": status,
                    "content": content }),
            );
            continue;
        }
        if let Some(entries) = step.get("plan") {
            agent.update(
                session_id,
                json!({ "sessionUpdate": "plan", "entries": entries }),
            );
            continue;
        }
        if let Some(said) = step["agy_error"].as_str() {
            if let Err(error) = record_agy_error(session_id, said, step["verify_at"].as_str()) {
                eprintln!("could not record the Antigravity error: {error}");
            }
            break;
        }
        let (kind, words) = match (step["think"].as_str(), step["say"].as_str()) {
            (Some(thought), _) => ("agent_thought_chunk", thought.to_owned()),
            (_, Some(words)) => ("agent_message_chunk", words.to_owned()),
            _ => (
                "agent_message_chunk",
                script_file(step["say_file"].as_str().unwrap_or_default()),
            ),
        };
        let per_second = step["perSecond"].as_f64().unwrap_or(30.).max(1.);
        for piece in words.split_inclusive(char::is_whitespace) {
            agent.say(session_id, kind, piece);
            if kind == "agent_message_chunk" {
                said.push_str(piece);
            }
            if !piece.trim().is_empty() {
                std::thread::sleep(Duration::from_secs_f64(1. / per_second));
            }
        }
    }
    record(session_id, "user", text);
    record(session_id, "agent", &said);
    reason
}

/// One length-delimited protobuf field.
fn proto_field(field: u64, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for mut number in [field << 3 | 2, bytes.len() as u64] {
        while number >= 0x80 {
            out.push((number & 0x7f) as u8 | 0x80);
            number >>= 7;
        }
        out.push(number as u8);
    }
    out.extend_from_slice(bytes);
    out
}

/// Adds the error step agy leaves as the last of a turn Google refused.
fn record_agy_error(
    session_id: &str,
    said: &str,
    verify_at: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    const ERROR_STEP: i64 = 17;
    let mut detail = proto_field(9, said.as_bytes());
    if let Some(url) = verify_at {
        let info =
            json!({ "reason": "VALIDATION_REQUIRED", "metadata": { "validation_url": url } });
        detail.extend(proto_field(10, info.to_string().as_bytes()));
    }
    let payload = proto_field(24, &proto_field(3, &detail));
    let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    let folder = PathBuf::from(home).join(".gemini/antigravity-cli/conversations");
    std::fs::create_dir_all(&folder)?;
    let steps = rusqlite::Connection::open(folder.join(format!("{session_id}.db")))?;
    steps.execute_batch(
        "CREATE TABLE IF NOT EXISTS steps \
         (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB, step_payload BLOB)",
    )?;
    steps.execute(
        "INSERT INTO steps (step_type, step_payload) VALUES (?1, ?2)",
        rusqlite::params![ERROR_STEP, payload],
    )?;
    Ok(())
}

/// A file named beside `FAKE_ACP_SCRIPT`.
fn script_file(name: &str) -> String {
    std::env::var_os("FAKE_ACP_SCRIPT")
        .map(PathBuf::from)
        .and_then(|script| std::fs::read_to_string(script.with_file_name(name)).ok())
        .unwrap_or_default()
}

fn history_file(session_id: &str) -> Option<PathBuf> {
    let directory = std::env::var_os("FAKE_ACP_DIR")?;
    Some(PathBuf::from(directory).join(format!("{session_id}.jsonl")))
}

fn record(session_id: &str, role: &str, text: &str) {
    let Some(path) = history_file(session_id) else {
        return;
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{}", json!({ "role": role, "text": text }));
    }
}

fn replay_history(agent: &Agent, session_id: &str) {
    let Some(contents) =
        history_file(session_id).and_then(|path| std::fs::read_to_string(path).ok())
    else {
        return;
    };
    for line in contents.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let kind = if entry.get("role").and_then(Value::as_str) == Some("user") {
            "user_message_chunk"
        } else {
            "agent_message_chunk"
        };
        agent.say(
            session_id,
            kind,
            entry
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
    }
}

fn prompt_text(params: &Value) -> String {
    params["prompt"]
        .as_array()
        .and_then(|blocks| blocks.iter().find_map(|block| block["text"].as_str()))
        .unwrap_or_default()
        .to_owned()
}

/// Every block of the prompt as text: what a turn said, and what came with it.
fn prompt_all(params: &Value) -> String {
    (params["prompt"].as_array().into_iter().flatten())
        .map(|block| {
            block["text"]
                .as_str()
                .or_else(|| block.pointer("/resource/text").and_then(Value::as_str))
                .map_or_else(|| block.to_string(), str::to_owned)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn run_command(session: &Session, command: &str) -> String {
    let mut shell = sikemux_process::user_environment::command("/bin/sh");
    shell.args(["-c", command]);
    if let Some(cwd) = &session.cwd {
        shell.current_dir(cwd);
    }
    match shell.output() {
        Ok(output) => format!(
            "ran with status {}: {}{}",
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error) => format!("did not run: {error}"),
    }
}

fn call_tool(session: &Session, method: &str, params: &str) -> String {
    match tool_answer(session, method, params) {
        Ok(answer) => format!("tool answered: {answer}"),
        Err(error) => format!("tool failed: {error}"),
    }
}

fn tool_answer(session: &Session, method: &str, params: &str) -> Result<String, String> {
    use sikemux_core::cli::auth::new_nonce;
    use sikemux_core::cli::protocol::{
        CliClientCommand, CliClientHello, CliEndpointDescriptor, CliServerResponse, HarnessRequest,
        CLI_PROTOCOL_VERSION,
    };
    let call = || -> Result<String, String> {
        let endpoint = session.endpoint.as_ref().ok_or("no tool endpoint")?;
        let descriptor: CliEndpointDescriptor =
            serde_json::from_slice(&std::fs::read(endpoint).map_err(|error| error.to_string())?)
                .map_err(|error| error.to_string())?;
        let params: Value = serde_json::from_str(params).map_err(|error| error.to_string())?;
        let stream = std::net::TcpStream::connect(("127.0.0.1", descriptor.port))
            .map_err(|error| error.to_string())?;
        let mut reader = std::io::BufReader::new(stream);
        let mut send = |message: Value| -> Result<CliServerResponse, String> {
            let mut line = serde_json::to_vec(&message).map_err(|error| error.to_string())?;
            line.push(b'\n');
            reader
                .get_mut()
                .write_all(&line)
                .map_err(|error| error.to_string())?;
            let mut answer = String::new();
            reader
                .read_line(&mut answer)
                .map_err(|error| error.to_string())?;
            serde_json::from_str(&answer).map_err(|error| error.to_string())
        };
        let hello = CliClientHello::Hello {
            protocol: CLI_PROTOCOL_VERSION,
            nonce: new_nonce(),
        };
        send(serde_json::to_value(hello).map_err(|error| error.to_string())?)?;
        let command = CliClientCommand::Harness {
            protocol: CLI_PROTOCOL_VERSION,
            token: descriptor.token,
            tools_token: None,
            request: HarnessRequest {
                id: format!("fake-{}", std::process::id()),
                project: session
                    .cwd
                    .as_ref()
                    .map(|cwd| cwd.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                agent_id: None,
                method: method.to_owned(),
                params,
            },
        };
        match send(serde_json::to_value(command).map_err(|error| error.to_string())?)? {
            CliServerResponse::Result { value } => Ok(value.to_string()),
            CliServerResponse::Error { message } => Err(message),
            other => Err(format!("{other:?}")),
        }
    };
    call()
}

/// The line of `text` that says what to do: its first, or the first inside
/// a message from another agent.
fn command_line(text: &str) -> &str {
    let mut lines = text.lines().map(str::trim);
    match lines.next() {
        Some(first) if first.starts_with('<') => lines.next().unwrap_or(text),
        _ => text,
    }
}

fn run_turn(agent: &Agent, session_id: &str, text: &str) -> &'static str {
    let session = agent
        .sessions
        .locked()
        .get(session_id)
        .cloned()
        .unwrap_or_default();
    let line = command_line(text);
    let mut words = line.split_whitespace();
    let command = words.next().unwrap_or_default();
    let first_word = words.next();
    let argument = first_word.and_then(|word| word.parse::<u64>().ok());
    let mut said = String::new();
    let mut say = |piece: &str| {
        agent.say(session_id, "agent_message_chunk", piece);
        said.push_str(piece);
    };
    let stop_reason = match command {
        "stream" => {
            for index in 0..argument.unwrap_or(3) {
                say(&format!("w{index} "));
                std::thread::sleep(Duration::from_millis(2));
            }
            "end_turn"
        }
        "ask" => {
            let answer = agent.ask(json!({
                "sessionId": session_id,
                "toolCall": { "toolCallId": "call-1", "title": "Touch a file" },
                "options": [
                    { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "deny", "name": "Deny", "kind": "reject_once" },
                ],
            }));
            let outcome = answer
                .pointer("/outcome/optionId")
                .and_then(Value::as_str)
                .unwrap_or("cancelled")
                .to_owned();
            say(&format!("answered {outcome}"));
            "end_turn"
        }
        "hold" => {
            say("holding ");
            let deadline = Instant::now() + Duration::from_millis(argument.unwrap_or(1_000));
            let gate = first_word.filter(|_| argument.is_none());
            let mut reason = "end_turn";
            while gate.map_or(Instant::now() < deadline, |gate| {
                std::path::Path::new(gate).exists()
            }) {
                if agent.cancelled.swap(false, Ordering::AcqRel) {
                    reason = "cancelled";
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            if reason == "end_turn" {
                say("held");
            }
            reason
        }
        // A turn shaped like real work: a thought, then a read, a command and an
        // edit, each started and finished, then an answer.
        "work" => {
            agent.say(
                session_id,
                "agent_thought_chunk",
                "Reading the test before changing anything.",
            );
            let printed: Vec<String> = (1..=14)
                .map(|n| format!("✓ src/app.test.ts > case {n}"))
                .chain(["3 passed".into()])
                .collect();
            let calls = [
                ("read-1", "read", "Read src/app.ts", json!([]), Value::Null),
                (
                    "run-1",
                    "execute",
                    "pnpm test src/app",
                    json!([{ "type": "content", "content": { "type": "text", "text": "3 passed" } }]),
                    json!({ "output": printed.join("\n") }),
                ),
                (
                    "edit-1",
                    "edit",
                    "Edit src/app.ts",
                    json!([{ "type": "diff", "path": "/tmp/src/app.ts", "oldText": "a\nb\n", "newText": "a\nc\nd\n" }]),
                    Value::Null,
                ),
            ];
            for (id, kind, title, content, raw_output) in calls {
                agent.update(
                    session_id,
                    json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": kind, "status": "in_progress" }),
                );
                std::thread::sleep(Duration::from_millis(argument.unwrap_or(300)));
                agent.update(
                    session_id,
                    json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed", "content": content, "rawOutput": raw_output }),
                );
            }
            say("Done. The test reads the file once now.");
            "end_turn"
        }
        "plan" => {
            agent.update(
                session_id,
                json!({ "sessionUpdate": "plan", "entries": [
                    { "content": "Read the code", "priority": "high", "status": "completed" },
                    { "content": "Fix the bug", "priority": "high", "status": "in_progress" },
                    { "content": "Run the tests", "priority": "medium", "status": "pending" },
                ] }),
            );
            say("planned");
            "end_turn"
        }
        "exit" => std::process::exit(argument.unwrap_or(1) as i32),
        "who" => {
            say(&format!("account {}", agent.account));
            "end_turn"
        }
        "run" => {
            let command = line.trim_start().trim_start_matches("run").trim();
            agent.update(
                session_id,
                json!({ "sessionUpdate": "tool_call", "toolCallId": "run-1", "title": command, "kind": "execute", "status": "in_progress" }),
            );
            let output = run_command(&session, command);
            agent.update(
                session_id,
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": "run-1", "status": "completed" }),
            );
            say(&output);
            "end_turn"
        }
        "edit" => {
            let path = line.trim_start().trim_start_matches("edit").trim();
            let id = format!("edit-{path}");
            agent.update(
                session_id,
                json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": format!("Edit {path}"), "kind": "edit", "status": "in_progress" }),
            );
            let written = std::fs::write(path, "edited\n");
            agent.update(
                session_id,
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed", "content": [{ "type": "diff", "path": path, "oldText": "", "newText": "edited\n" }] }),
            );
            say(&format!("edited: {written:?}"));
            "end_turn"
        }
        "show" => {
            let params = line.trim_start().trim_start_matches("show").trim();
            agent.update(
                session_id,
                json!({ "sessionUpdate": "tool_call", "toolCallId": "show-1", "title": "mcp__sikemux-tools__page_show", "kind": "other", "status": "in_progress" }),
            );
            let (status, output, said) = match tool_answer(&session, "page.show", params) {
                Ok(answer) => (
                    "completed",
                    answer.clone(),
                    format!("tool answered: {answer}"),
                ),
                Err(error) => ("failed", error.clone(), format!("tool failed: {error}")),
            };
            agent.update(
                session_id,
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": "show-1", "status": status, "rawOutput": output }),
            );
            say(&said);
            "end_turn"
        }
        // A row for one of our tools called with these arguments, without calling it.
        "call" => {
            let rest = line.trim_start().trim_start_matches("call").trim();
            let (tool, input) = rest.split_once(' ').unwrap_or((rest, "{}"));
            let input: Value = serde_json::from_str(input).unwrap_or_default();
            let title = format!("mcp__sikemux-tools__{tool}");
            let id = format!(
                "call-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            );
            agent.update(
                session_id,
                json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": "other", "status": "in_progress", "rawInput": input }),
            );
            agent.update(
                session_id,
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed" }),
            );
            say("called");
            "end_turn"
        }
        "tool" => {
            let rest = line.trim_start().trim_start_matches("tool").trim();
            let (method, params) = rest.split_once(' ').unwrap_or((rest, "{}"));
            let (params, then) = params.split_once('\n').unwrap_or((params, ""));
            let answer = call_tool(&session, method, params.trim());
            match then.trim() {
                "" => say(&answer),
                then => say(then),
            }
            "end_turn"
        }
        _ => {
            say(&format!("echo: {text}"));
            "end_turn"
        }
    };
    record(session_id, "user", text);
    record(session_id, "agent", &said);
    stop_reason
}

fn handle(agent: &Arc<Agent>, message: Value, sessions: &AtomicU64) {
    let id = message.get("id").cloned();
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        // An answer to a request this agent sent.
        if let Some(key) = id.as_ref().and_then(Value::as_str) {
            let waiter = agent.waiting.locked().remove(key);
            if let Some(waiter) = waiter {
                let _ = waiter.send(message.get("result").cloned().unwrap_or(Value::Null));
            }
        }
        return;
    };
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    match (method, id) {
        ("initialize", Some(id)) => {
            if let Some(gate) = std::env::var_os("FAKE_ACP_START_GATE") {
                while std::path::Path::new(&gate).exists() {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            let mut answer = json!({
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": true,
                    "promptCapabilities": { "embeddedContext": true },
                },
            });
            let terminal_auth = params
                .pointer("/clientCapabilities/auth/terminal")
                .and_then(Value::as_bool);
            if let (Some(true), Some(answer)) = (terminal_auth, answer.as_object_mut()) {
                answer.insert("authMethods".into(), json!([
                    { "type": "terminal", "id": "fake-login", "name": "Log in", "args": ["login"] },
                    { "id": "fake-key", "name": "API key", "description": "Use a key from the environment" },
                    { "id": "elsewhere", "name": "Elsewhere", "_meta": { "terminal-auth": { "command": "/bin/elsewhere", "args": [] } } },
                ]));
            }
            agent.reply(&id, answer);
        }
        ("session/new", Some(id)) => {
            let session_id = format!(
                "fake-{}-{}",
                std::process::id(),
                sessions.fetch_add(1, Ordering::Relaxed)
            );
            agent
                .sessions
                .locked()
                .insert(session_id.clone(), Session::from(&params));
            agent.reply(
                &id,
                json!({ "sessionId": session_id, "configOptions": agent.config() }),
            );
        }
        ("session/load", Some(id))
            if std::env::var_os("FAKE_ACP_STRICT_LOAD").is_some()
                && !history_file(
                    params
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                )
                .is_some_and(|path| path.exists()) =>
        {
            agent.send(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32002, "message": "Resource not found", "data": { "uri": params.get("sessionId") } },
            }));
        }
        ("session/load", Some(id)) => {
            let session_id = params
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            agent
                .sessions
                .locked()
                .insert(session_id.clone(), Session::from(&params));
            replay_history(agent, &session_id);
            agent.reply(&id, json!({ "configOptions": agent.config() }));
        }
        ("authenticate", Some(id))
            if params.get("methodId").and_then(Value::as_str) == Some("fake-key") =>
        {
            agent.signed_in.store(true, Ordering::Relaxed);
            agent.reply(&id, json!({}));
        }
        ("session/prompt", Some(id)) if !agent.signed_in.load(Ordering::Relaxed) => {
            agent.send(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32000, "message": "Authentication required" },
            }))
        }
        ("session/prompt", Some(id)) if limited(&agent.account) => {
            let session_id = params
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            record(&session_id, "user", &prompt_text(&params));
            agent.reply(
                &id,
                json!({
                    "stopReason": "end_turn",
                    "_meta": { "jetbrains": { "air": { "version": 1, "sessionFailure": {
                        "id": "turn:error",
                        "revision": 1,
                        "category": "limit",
                        "severity": "error",
                        "title": format!("{} hit its usage limit", agent.account),
                        "actions": [],
                        "resetsAt": resets_at(),
                    } } } },
                }),
            );
        }
        ("session/prompt", Some(id)) => {
            let agent = agent.clone();
            std::thread::spawn(move || {
                let session_id = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                agent.cancelled.store(false, Ordering::Release);
                let text = prompt_text(&params);
                let stop_reason = match (text.trim(), scripted_reply(&text)) {
                    ("context" | "/context", _) => {
                        agent.say(&session_id, "agent_message_chunk", &prompt_all(&params));
                        "end_turn"
                    }
                    (_, Some(steps)) => play(&agent, &session_id, &text, &steps),
                    _ => run_turn(&agent, &session_id, &text),
                };
                agent.reply(&id, json!({ "stopReason": stop_reason }));
            });
        }
        ("session/cancel", None) => agent.cancelled.store(true, Ordering::Release),
        ("session/set_config_option", Some(id)) => {
            if params.get("configId").and_then(Value::as_str) == Some("model") {
                if let Some(value) = params.get("value").and_then(Value::as_str) {
                    *agent.model.locked() = value.to_owned();
                }
            }

            agent.reply(&id, json!({ "configOptions": agent.config() }));
        }
        ("session/set_mode", Some(id)) => agent.reply(&id, json!({})),
        (_, Some(id)) => agent.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("{method} is not faked") },
        })),
        (_, None) => {}
    }
}

fn limited(account: &str) -> bool {
    let reset = resets_at().is_some_and(|at| sikemux_process::clock::epoch_ms() >= at);
    !reset
        && std::env::var("FAKE_ACP_LIMITED")
            .unwrap_or_default()
            .split(',')
            .any(|limited| limited == account)
}

fn resets_at() -> Option<u64> {
    std::env::var("FAKE_ACP_RESETS_AT").ok()?.parse().ok()
}

fn main() {
    if let Some(dir) = std::env::var_os("FAKE_ACP_ENV_DIR") {
        let lines: String = std::env::vars()
            .map(|(name, value)| format!("{name}={value}\n"))
            .collect();
        let _ = std::fs::write(
            PathBuf::from(dir).join(format!("{}.env", std::process::id())),
            lines,
        );
    }
    let signed_in = match std::env::var_os("FAKE_ACP_SIGN_IN") {
        Some(path) => std::fs::read_to_string(path).is_ok_and(|who| !who.trim().is_empty()),
        None => true,
    };
    let agent = Arc::new(Agent {
        out: Mutex::new(std::io::stdout()),
        sessions: Mutex::new(HashMap::new()),
        waiting: Mutex::new(HashMap::new()),
        cancelled: AtomicBool::new(false),
        next_request: AtomicU64::new(1),
        model: Mutex::new("fast".into()),
        account: std::env::var("FAKE_ACP_ACCOUNT").unwrap_or_else(|_| "main".into()),
        signed_in: AtomicBool::new(signed_in),
    });
    let sessions = AtomicU64::new(1);
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else {
            break;
        };
        if let Ok(message) = serde_json::from_str::<Value>(&line) {
            handle(&agent, message, &sessions);
        }
    }
}
