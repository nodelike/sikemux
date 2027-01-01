//! A stand-in for the `claude` binary in tests: it speaks just enough of
//! Claude Code's stream-json protocol for the core to start it, prompt it,
//! stop it, resume its sessions and take them back to an earlier message.
//! Each session's transcript is written where Claude Code keeps its own, under
//! `CLAUDE_CONFIG_DIR`, so a new process can resume what an earlier one said.
//!
//! A prompt's first word picks what the turn does:
//! - `stream N` sends N pieces of text;
//! - `ask` asks permission to run a command and says which answer it got;
//! - `hold MS` says `holding`, waits, then says `held`, or stops early on an
//!   interrupt; `hold PATH` waits for as long as that file exists;
//! - `count` says how many messages the person sent before this one;
//! - `limit` fails the way Claude Code does when the account is out of usage;
//! - `question` asks three questions, or `question {...}` asks the AskUserQuestion input given;
//! - `suggest WORDS` says `Done.` and answers the side question after it that the person sends
//!   WORDS next;
//! - `apps N` says a line and calls the `counter` server's `show_counter` N times, then says it
//!   is done, a tool that
//!   names an MCP App's page, after saying at the turn's start that it hosts MCP Apps as Claude
//!   Code 2.1.301 does; `tools N` does the same with `count`, a tool with no page, for a chat
//!   as long with no apps. With `FAKE_CLAUDE_APP_CALLS` set, each tool an app calls is
//!   written to that file, a line each;
//! - a prompt holding `which effort`, wherever it is, says the effort it was last set to;
//! - anything else is echoed back.
//!
//! `FAKE_CLAUDE_SCRIPT` names a JSON file of replies for recorded demos, each
//! `{ "when": "words in the prompt", "steps": [...] }`, a step being
//! `{ "think": "..." }`, `{ "say": "..." }` or `{ "say_file": "reply.md" }`
//! (beside the script), streamed a word at a time at `perSecond` (30), or
//! `{ "tool": "Read", "input": {...}, "result": "...", "ms": 600 }`, failing with
//! `"error": true`, its call named `"id"` when a later step must point at it, or
//! `{ "send": {...}, "ms": 0 }`, a message sent as it is, such as a task starting or ending, or
//! `{ "ask": {...} }`, which asks the AskUserQuestion input given and waits for the answer, or
//! `{ "cost": 1.2 }`, dollars the turn adds to what the session says it has cost; what such a
//! reply says carries its tokens, as Claude's does, without which the core hears no cost. A tool step
//! with `"call": "browser.navigate"` makes that call to Sikemux's own tools with
//! its input, as the agent's tools server would, and answers with what they said; a relative
//! `path` in it, or one of its `paths`, is the project's, and `"$page"` is the id of the page the session last showed, or
//! found first with `page.list`, `"$worker"` of the agent it last started, `"$ask"` of the ask it
//! last raised, `"$tab"` of the browser tab it last opened. `$terminal` anywhere in
//! a step is the id of the terminal the prompt told it about. While
//! `FAKE_CLAUDE_CLOCK` names a file holding a time in milliseconds, those
//! pauses follow that time rather than the real one, so a recording that
//! draws slower than real time still sees the reply arrive at a steady pace.
//!
//! Sikemux's ask for a handoff note is echoed like any prompt, but held like `hold` with
//! `FAKE_CLAUDE_NOTE=hold`, and never answered, even on an interrupt, with
//! `FAKE_CLAUDE_NOTE=deaf`. `FAKE_CLAUDE_REFUSE_MODE` names a permission mode it refuses to
//! go to, `FAKE_CLAUDE_MUTE_MODE` one it never answers the ask for, and `FAKE_CLAUDE_CONTEXT`
//! how many tokens each of its model calls reads (10).
//!
//! With `FAKE_CLAUDE_OUT_OF_USAGE=1` every prompt fails as `limit` does. A
//! message under an id the transcript already has is dropped, as Claude Code
//! drops it.
//!
//! A model change is answered the way Claude Code does, with a message saying
//! so. `FAKE_CLAUDE_MODEL` names the model its messages say wrote them (`fake`),
//! `FAKE_CLAUDE_SETTINGS_MODEL` the model its settings choose, and
//! `FAKE_CLAUDE_MODELS`, a JSON list, the models it lists in place of its own.
//!
//! Asked once with `--print`, it keeps what it was sent in `fake-claude-asked.txt` where it runs
//! and answers with the `say` steps of a scripted reply whose words it holds, else with nothing,
//! or for an `initialize` with the models it lists and for a usage request with its
//! `fake-usage.json`, as Claude Code does.
//!
//! `--version` prints `~/.claude/fake-version`, so a film can show Claude with an update out.
//!
//! An account is its `CLAUDE_CONFIG_DIR`: `auth status --json` prints its
//! `fake-account.json`, or a signed-out status when there is none, and a usage
//! request answers with its `fake-usage.json`, or no limits.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sikemux_process::sync::Locked;

/// What Claude Code says it can do when it hosts MCP Apps.
const APP_CAPABILITIES: [&str; 3] = [
    "mcp_tool_ui_meta_v1",
    "mcp_read_resource_v1",
    "mcp_call_result_not_for_model_v1",
];
const APP_URI: &str = "ui://counter/app.html";
/// A small app such as a server ships: it shows the call's count with a moving bar, and its
/// button, which it presses once as it opens, calls the server's `add_one`.
const APP_PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"><style>
body{margin:0;padding:14px 16px;font:13px var(--font-sans,system-ui);color:var(--color-text-primary,#eee);background:var(--color-background-primary,#1b1b1f)}
.n{font-size:28px;font-weight:600;margin:2px 0 8px}.bar{height:6px;border-radius:3px;background:var(--color-border-primary,#333);overflow:hidden}
.bar i{display:block;height:100%;width:40%;background:var(--color-ring-primary,#a277ff);animation:go 1.6s ease-in-out infinite alternate}
@keyframes go{from{transform:translateX(-40%)}to{transform:translateX(190%)}}
button{margin-top:10px;font:inherit;padding:5px 10px;border-radius:6px;border:1px solid var(--color-border-primary,#333);background:transparent;color:inherit}
</style></head><body><div>Counter</div><div class="n" id="n">…</div><div class="bar"><i></i></div><button id="b">Add one</button> <span id="s"></span>
<script>
let next=0;const waiting={};
const ask=(method,params)=>new Promise((done,fail)=>{const id=++next;waiting[id]={done,fail};parent.postMessage({jsonrpc:"2.0",id,method,params},"*")});
const tell=(method,params)=>parent.postMessage({jsonrpc:"2.0",method,params},"*");
addEventListener("message",(event)=>{const m=event.data;if(!m||m.jsonrpc!=="2.0")return;
if(m.id&&waiting[m.id]&&!m.method){m.error?waiting[m.id].fail(m.error):waiting[m.id].done(m.result);delete waiting[m.id];return}
if(m.method==="ui/notifications/tool-result"){const v=m.params.structuredContent;document.getElementById("n").textContent=v?v.count:"?"}});
document.getElementById("b").onclick=async()=>{try{const r=await ask("tools/call",{name:"add_one",arguments:{}});document.getElementById("s").textContent="added "+r.structuredContent.added}catch(e){document.getElementById("s").textContent="refused"}};
ask("ui/initialize",{protocolVersion:"2026-01-26",appInfo:{name:"counter",version:"1"},appCapabilities:{}}).then(()=>{tell("ui/notifications/initialized",{});tell("ui/notifications/size-changed",{height:document.body.scrollHeight});document.getElementById("b").click()});
</script></body></html>"#;

struct Claude {
    out: Mutex<std::io::Stdout>,
    waiting: Mutex<HashMap<String, Sender<Value>>>,
    interrupted: AtomicBool,
    /// What it predicts the person sends next, when a side question asks.
    next: Mutex<Option<String>>,
    named: Mutex<Named>,
    /// What the session says it has cost so far, in dollars.
    spent: Mutex<f64>,
    /// How many times an app called `add_one`.
    added: AtomicUsize,
    session_id: String,
    transcript: PathBuf,
    /// The newest record of the conversation, which the next one follows.
    leaf: Mutex<Option<String>>,
    /// The effort level the core last set through its flag settings.
    effort: Mutex<Option<String>>,
}

fn context() -> u64 {
    std::env::var("FAKE_CLAUDE_CONTEXT")
        .ok()
        .and_then(|tokens| tokens.parse().ok())
        .unwrap_or(10)
}

fn set(object: &mut Value, key: &str, value: Value) {
    if let Some(fields) = object.as_object_mut() {
        fields.insert(key.to_owned(), value);
    }
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .find_map(|arg| arg.strip_prefix(&format!("--{name}=")).map(str::to_owned))
}

impl Claude {
    fn send(&self, message: Value) {
        let mut out = self.out.locked();
        let _ = writeln!(out, "{message}");
        let _ = out.flush();
    }

    fn record(&self, mut record: Value) {
        let uuid = record
            .get("uuid")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        set(
            &mut record,
            "parentUuid",
            json!(self.leaf.locked().replace(uuid)),
        );
        set(&mut record, "sessionId", json!(self.session_id));
        set(&mut record, "isSidechain", json!(false));
        if let Some(parent) = self.transcript.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.transcript)
        {
            let _ = writeln!(file, "{record}");
        }
    }

    fn records(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.transcript)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    /// The conversation as it stands: the chain back from the newest record.
    fn chain(&self) -> Vec<Value> {
        let records = self.records();
        let by_uuid: HashMap<&str, &Value> = records
            .iter()
            .filter_map(|record| Some((record["uuid"].as_str()?, record)))
            .collect();
        let mut chain = Vec::new();
        let mut next = self.leaf.locked().clone();
        while let Some(uuid) = next {
            let Some(record) = by_uuid.get(uuid.as_str()) else {
                break;
            };
            chain.push((*record).clone());
            next = record["parentUuid"].as_str().map(str::to_owned);
        }
        chain.reverse();
        chain
    }

    fn ask(&self, request: Value) -> Value {
        let id = uuid::Uuid::new_v4().to_string();
        let (answer, answered) = channel();
        self.waiting.locked().insert(id.clone(), answer);
        self.send(json!({ "type": "control_request", "request_id": id, "request": request }));
        answered
            .recv_timeout(Duration::from_secs(600))
            .unwrap_or(Value::Null)
    }

    fn say(&self, message_id: &str, text: &str) {
        self.send(json!({
            "type": "stream_event",
            "parent_tool_use_id": null,
            "event": { "type": "message_start", "message": { "id": message_id, "model": model(), "usage": { "input_tokens": context(), "output_tokens": 1 } } },
        }));
        self.send(json!({
            "type": "stream_event",
            "parent_tool_use_id": null,
            "event": { "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } },
        }));
        let assistant = json!({
            "type": "assistant",
            "uuid": uuid::Uuid::new_v4().to_string(),
            "parent_tool_use_id": null,
            "message": { "id": message_id, "model": model(), "role": "assistant", "content": [{ "type": "text", "text": text }], "usage": { "input_tokens": 10, "output_tokens": 5 } },
        });
        self.record(assistant.clone());
        self.send(assistant);
    }

    fn finish(&self, prompt: &str, error: Option<&str>) {
        let mut result = json!({
            "type": "result",
            "subtype": if error.is_some() { "error_during_execution" } else { "success" },
            "is_error": error.is_some(),
            "stop_reason": if error.is_some() { Value::Null } else { json!("end_turn") },
            "user_message_uuid": prompt,
            "total_cost_usd": *self.spent.locked(),
            "modelUsage": { model(): { "contextWindow": 200000 } },
        });
        if let Some(error) = error {
            set(&mut result, "result", json!(error));
        }
        self.send(result);
        self.send(json!({ "type": "system", "subtype": "session_state_changed", "state": "idle" }));
    }

    /// Goes back to before the message `target`, as Claude Code does in place.
    fn rewind(&self, target: Option<&str>) -> Value {
        let found = self.records().into_iter().find(|record| {
            record
                .get("uuid")
                .and_then(Value::as_str)
                .is_some_and(|uuid| Some(uuid) == target)
        });
        let Some(found) = found else {
            return json!({ "rewound": false, "error": "target not found", "reason": "target_not_found" });
        };
        let parent = found
            .get("parentUuid")
            .and_then(Value::as_str)
            .map(str::to_owned);
        *self.leaf.locked() = parent.clone();
        json!({
            "rewound": true,
            "targetMessageUuid": found.get("uuid"),
            "prefillText": found.pointer("/message/content/0/text"),
            "precedingAssistantUuid": parent,
        })
    }

    fn turn(&self, uuid: &str, text: &str) {
        self.interrupted.store(false, Ordering::Release);
        let text = match std::env::var("FAKE_CLAUDE_NOTE").as_deref() {
            Ok(held) if text.starts_with("Sikemux is about to carry this chat on") => match held {
                "deaf" => loop {
                    std::thread::sleep(Duration::from_secs(60));
                },
                _ => "hold 600000",
            },
            _ => text,
        };
        self.send(json!({ "type": "command_lifecycle", "command_uuid": uuid, "state": "started" }));
        let message_id = format!("msg-{uuid}");
        if let Some(steps) = scripted_reply(text).map(|steps| in_terminal(steps, text)) {
            self.play(uuid, &message_id, &steps);
            return;
        }
        if text.contains("which effort") {
            let effort = self.effort.locked().clone();
            let effort = effort.as_deref().unwrap_or("default");
            self.say(&message_id, &format!("at effort {effort}"));
            self.finish(uuid, None);
            return;
        }
        let mut words = text.split_whitespace();
        let out_of_usage = std::env::var("FAKE_CLAUDE_OUT_OF_USAGE").as_deref() == Ok("1");
        let verb = words.next().unwrap_or_default();
        match if out_of_usage { "limit" } else { verb } {
            "stream" => {
                let count: usize = words.next().and_then(|n| n.parse().ok()).unwrap_or(1);
                self.send(json!({
                    "type": "stream_event",
                    "parent_tool_use_id": null,
                    "event": { "type": "message_start", "message": { "id": message_id, "model": model() } },
                }));
                let mut said = String::new();
                for index in 0..count {
                    let piece = format!("w{index} ");
                    said.push_str(&piece);
                    self.send(json!({
                        "type": "stream_event",
                        "parent_tool_use_id": null,
                        "event": { "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": piece } },
                    }));
                }
                let assistant = json!({
                    "type": "assistant",
                    "uuid": uuid::Uuid::new_v4().to_string(),
                    "parent_tool_use_id": null,
                    "message": { "id": message_id, "model": model(), "role": "assistant", "content": [{ "type": "text", "text": said }] },
                });
                self.record(assistant.clone());
                self.send(assistant);
                self.finish(uuid, None);
            }
            // Ends its turn waiting on a shell left running in the background.
            "background" => {
                self.send(json!({ "type": "system", "subtype": "task_started", "task_id": format!("bash-{uuid}"), "description": "Poll the render", "task_type": "local_bash", "is_backgrounded": true }));
                self.say(&message_id, "waiting on the render");
                self.finish(uuid, None);
            }
            // Fails the first time for want of the network, and answers when sent again.
            "offline" => {
                static FAILED_ONCE: std::sync::atomic::AtomicBool =
                    std::sync::atomic::AtomicBool::new(false);
                if !FAILED_ONCE.swap(true, Ordering::AcqRel) {
                    self.send(json!({
                        "type": "system", "subtype": "api_retry", "attempt": 1, "max_retries": 10,
                        "retry_delay_ms": 500, "error_status": null, "error": "unknown",
                    }));
                    self.finish(uuid, Some("API Error: Connection error."));
                    return;
                }
                let assistant = json!({
                    "type": "assistant",
                    "uuid": uuid::Uuid::new_v4().to_string(),
                    "parent_tool_use_id": null,
                    "message": { "id": message_id, "model": model(), "role": "assistant", "content": [{ "type": "text", "text": "back online" }] },
                });
                self.record(assistant.clone());
                self.send(assistant);
                self.finish(uuid, None);
            }
            "retry" => {
                let count: u64 = words.next().and_then(|n| n.parse().ok()).unwrap_or(1);
                for attempt in 1..=count {
                    self.send(json!({
                        "type": "system", "subtype": "api_retry", "attempt": attempt, "max_retries": 10,
                        "retry_delay_ms": 500, "error_status": null, "error": "unknown",
                    }));
                }
                // Claude waits before it retries, so the chat has time to say so.
                std::thread::sleep(std::time::Duration::from_millis(100));
                let assistant = json!({
                    "type": "assistant",
                    "uuid": uuid::Uuid::new_v4().to_string(),
                    "parent_tool_use_id": null,
                    "message": { "id": message_id, "model": model(), "role": "assistant", "content": [{ "type": "text", "text": "back" }] },
                });
                self.record(assistant.clone());
                self.send(assistant);
                self.finish(uuid, None);
            }
            "shell" => {
                // It runs as an agent does, on the PATH the core gave it, shim first.
                #[allow(clippy::disallowed_methods)]
                let ran = std::process::Command::new("sh")
                    .args([
                        "-c",
                        text.trim_start()
                            .strip_prefix("shell")
                            .unwrap_or_default()
                            .trim(),
                    ])
                    .output();
                let said = match ran {
                    Ok(ran) => format!(
                        "{}{}",
                        String::from_utf8_lossy(&ran.stdout),
                        String::from_utf8_lossy(&ran.stderr)
                    ),
                    Err(error) => error.to_string(),
                };
                self.say(&message_id, &said);
                self.finish(uuid, None);
            }
            "ask" => {
                let tool_id = format!("toolu-{uuid}");
                let input = json!({ "command": "echo hi", "description": "Say hi" });
                let answer = self.ask(json!({
                    "subtype": "can_use_tool",
                    "tool_name": "Bash",
                    "input": input,
                    "tool_use_id": tool_id,
                    "permission_suggestions": [],
                }));
                let allowed = answer.get("behavior").and_then(Value::as_str) == Some("allow");
                self.say(&message_id, if allowed { "allowed" } else { "denied" });
                self.finish(uuid, None);
            }
            "question" => {
                let given = text
                    .trim_start()
                    .strip_prefix("question")
                    .unwrap_or_default()
                    .trim();
                let input = serde_json::from_str(given).unwrap_or_else(|_| json!({ "questions": [
                    { "question": "Which database should the cache use?", "header": "Cache store", "options": [
                        { "label": "Redis (recommended)", "description": "Fast, and already running here" },
                        { "label": "SQLite", "description": "No server to keep up" }
                    ] },
                    { "question": "Which checks should run before landing?", "header": "Checks", "multiSelect": true, "options": [
                        { "label": "Unit tests" }, { "label": "Clippy" }, { "label": "Format" }
                    ] }
                ] }));
                self.ask(json!({ "subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": input, "tool_use_id": format!("toolu-{uuid}"), "permission_suggestions": [] }));
                self.say(&message_id, "asked");
                self.finish(uuid, None);
            }
            "delegate" => {
                let (spawner, task, read) = (
                    format!("toolu-task-{uuid}"),
                    format!("task-{uuid}"),
                    format!("toolu-read-{uuid}"),
                );
                let assistant = |id: String, parent: Option<&str>, content: Value| {
                    let model = parent.map_or_else(model, |_| "claude-haiku-4-5".to_owned());
                    json!({ "type": "assistant", "uuid": uuid::Uuid::new_v4().to_string(), "parent_tool_use_id": parent,
                        "message": { "id": id, "model": model, "role": "assistant", "content": content } })
                };
                let result = |parent: Option<&str>, tool: &str, said: &str| {
                    json!({ "type": "user", "uuid": uuid::Uuid::new_v4().to_string(), "parent_tool_use_id": parent,
                        "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": tool, "content": said }] } })
                };
                let input = json!({ "description": "Find the adapter", "prompt": "Find where the chat adapter starts\nThen report back", "subagent_type": "Explore" });
                self.send(assistant(
                    format!("{message_id}-task"),
                    None,
                    json!([{ "type": "tool_use", "id": spawner, "name": "Task", "input": input }]),
                ));
                self.send(json!({ "type": "system", "subtype": "task_started", "task_id": task, "tool_use_id": spawner, "description": "Find the adapter", "subagent_type": "Explore", "task_type": "local_agent" }));
                let looking = json!([{ "type": "text", "text": "Looking at the adapter." }, { "type": "tool_use", "id": read, "name": "Read", "input": { "file_path": "/tmp/src/adapter.ts" } }]);
                self.send(assistant(
                    format!("{message_id}-sub"),
                    Some(&spawner),
                    looking,
                ));
                self.send(result(Some(&spawner), &read, "export function start() {}"));
                self.send(json!({ "type": "system", "subtype": "task_progress", "task_id": task, "usage": { "total_tokens": 18_400 } }));
                let ms: u64 = words.next().and_then(|n| n.parse().ok()).unwrap_or(0);
                std::thread::sleep(Duration::from_millis(ms));
                self.send(json!({ "type": "system", "subtype": "task_notification", "task_id": task, "status": "completed", "summary": "Found it" }));
                self.send(result(
                    None,
                    &spawner,
                    "The adapter starts in src/adapter.ts",
                ));
                self.say(&message_id, "It starts in src/adapter.ts.");
                self.finish(uuid, None);
            }
            "hold" => {
                let word = words.next();
                let ms: Option<u64> = word.and_then(|n| n.parse().ok());
                let gate = word.filter(|_| ms.is_none());
                self.say(&format!("{message_id}-a"), "holding");
                let until = Instant::now() + Duration::from_millis(ms.unwrap_or(1000));
                while gate.map_or(Instant::now() < until, |gate| {
                    std::path::Path::new(gate).exists()
                }) {
                    if self.interrupted.load(Ordering::Acquire) {
                        self.finish(uuid, Some("[Request interrupted by user]"));
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                self.say(&format!("{message_id}-b"), "held");
                self.finish(uuid, None);
            }
            "apps" | "tools" => {
                let count: usize = words.next().and_then(|n| n.parse().ok()).unwrap_or(1);
                let tool = if verb == "apps" {
                    "show_counter"
                } else {
                    "count"
                };
                self.send(json!({ "type": "system", "subtype": "init", "model": model(), "capabilities": APP_CAPABILITIES }));
                for at in 1..=count {
                    let id = format!("{message_id}-{at}");
                    self.say(&format!("{id}-said"), &format!("Call {at} of {count}."));
                    let tool_id = format!("toolu_{}_{at}", uuid.replace('-', ""));
                    let assistant = json!({
                        "type": "assistant", "uuid": uuid::Uuid::new_v4().to_string(), "parent_tool_use_id": null,
                        "message": { "id": id, "model": model(), "role": "assistant",
                            "content": [{ "type": "tool_use", "id": tool_id, "name": format!("mcp__counter__{tool}"), "input": { "at": at } }] },
                        "tool_use_meta": [{ "id": tool_id, "server_display_name": "counter", "tool_name": tool }],
                    });
                    self.record(assistant.clone());
                    self.send(assistant);
                    let said = format!("{{\"count\":{at}}}");
                    let result = json!({
                        "type": "user", "uuid": uuid::Uuid::new_v4().to_string(), "parent_tool_use_id": null,
                        "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": tool_id, "content": said }] },
                        "tool_use_result": { "content": said, "structuredContent": { "count": at } },
                    });
                    self.record(result.clone());
                    self.send(result);
                }
                self.say(
                    &format!("{message_id}-done"),
                    &format!("Made {count} calls."),
                );
                self.finish(uuid, None);
            }
            "count" => {
                let earlier = self
                    .chain()
                    .iter()
                    .filter(|record| record["type"] == "user" && record["uuid"] != uuid)
                    .count();
                self.say(&message_id, &format!("{earlier} earlier"));
                self.finish(uuid, None);
            }
            "suggest" => {
                self.say(&message_id, "Done.");
                let suggestion: Vec<&str> = words
                    .take_while(|word| !word.starts_with("sikemux://"))
                    .collect();
                *self.next.locked() = Some(suggestion.join(" "));
                self.finish(uuid, None);
            }
            "limit" => {
                let resets_at = sikemux_process::clock::epoch_secs() + 3600;
                self.send(json!({
                    "type": "assistant",
                    "parent_tool_use_id": null,
                    "error": "rate_limit",
                    "api_error": "usage_limit_reached",
                    "api_error_params": { "rate_limit_info": { "status": "rejected", "resetsAt": resets_at, "rateLimitType": "five_hour" } },
                    "message": { "id": message_id, "model": "<synthetic>", "role": "assistant", "content": [{ "type": "text", "text": "You've hit your limit · resets 3pm" }] },
                }));
                self.finish(uuid, Some("You've hit your limit · resets 3pm"));
            }
            _ => {
                self.say(&message_id, &format!("echo: {text}"));
                self.finish(uuid, None);
            }
        }
    }

    /// Plays a reply from `FAKE_CLAUDE_SCRIPT`, each step its own message.
    fn play(&self, uuid: &str, message_id: &str, steps: &[Value]) {
        let mut clock = Clock::start();
        let mut named = self.named.locked().clone();
        let priced = steps.iter().any(|step| step.get("cost").is_some());
        for (at, step) in steps.iter().enumerate() {
            let id = format!("{message_id}-{at}");
            let per_second = step["perSecond"].as_f64().unwrap_or(30.).max(1.);
            if let Some(input) = step.get("ask") {
                self.ask(json!({ "subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": input, "tool_use_id": format!("toolu-{uuid}-{at}"), "permission_suggestions": [] }));
                continue;
            }
            if let Some(cost) = step["cost"].as_f64() {
                *self.spent.locked() += cost;
                continue;
            }
            if let Some(message) = step.get("send") {
                self.send(message.clone());
                clock.wait(step["ms"].as_f64().unwrap_or(0.));
                continue;
            }
            if let Some(name) = step["tool"].as_str() {
                let tool_id = step["id"]
                    .as_str()
                    .map_or_else(|| format!("toolu-{uuid}-{at}"), str::to_owned);
                let input = with_ids(&step["input"], &named);
                self.send(json!({
                    "type": "assistant", "uuid": uuid::Uuid::new_v4().to_string(), "parent_tool_use_id": null,
                    "message": { "id": id, "model": model(), "role": "assistant",
                        "content": [{ "type": "tool_use", "id": tool_id, "name": name, "input": input }] },
                }));
                let result = match step["call"].as_str() {
                    Some(method) => sikemux_tool(method, &input),
                    None => step["result"].as_str().unwrap_or_default().to_owned(),
                };
                let made = |id: &str| {
                    let answer = serde_json::from_str::<Value>(&result).unwrap_or_default();
                    (answer.pointer(id).and_then(Value::as_str))
                        .unwrap_or_default()
                        .to_owned()
                };
                match step["call"].as_str() {
                    Some("page.show") => named.page = made("/page/id"),
                    Some("page.list") => named.page = made("/pages/0/id"),
                    Some("agent.spawn") => named.worker = made("/agentId"),
                    Some("browser.navigate") => named.tab = made("/tabId"),
                    Some("agent.ask") if input.get("edit").is_none() => {
                        named.ask = made("/questionId");
                    }
                    _ => {}
                }
                *self.named.locked() = named.clone();
                clock.wait(step["ms"].as_f64().unwrap_or(600.));
                self.send(json!({
                    "type": "user", "uuid": uuid::Uuid::new_v4().to_string(), "parent_tool_use_id": null,
                    "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": tool_id,
                        "content": result, "is_error": step["error"].as_bool().unwrap_or(false) }] },
                }));
                continue;
            }
            let (kind, said) = match (step["think"].as_str(), step["say"].as_str()) {
                (Some(thought), _) => ("thinking", thought.to_owned()),
                (_, Some(said)) => ("text", said.to_owned()),
                _ => (
                    "text",
                    script_file(step["say_file"].as_str().unwrap_or_default()),
                ),
            };
            let mut start = json!({ "id": id, "model": model() });
            if priced {
                let usage = json!({ "input_tokens": context(), "output_tokens": 1 });
                set(&mut start, "usage", usage);
            }
            self.send(json!({
                "type": "stream_event", "parent_tool_use_id": null,
                "event": { "type": "message_start", "message": start },
            }));
            for piece in said.split_inclusive(char::is_whitespace) {
                let delta = if kind == "text" {
                    json!({ "type": "text_delta", "text": piece })
                } else {
                    json!({ "type": "thinking_delta", "thinking": piece })
                };
                self.send(json!({
                    "type": "stream_event", "parent_tool_use_id": null,
                    "event": { "type": "content_block_delta", "index": 0, "delta": delta },
                }));
                if !piece.trim().is_empty() {
                    clock.wait(1000. / per_second);
                }
            }
            let block = if kind == "text" {
                json!({ "type": "text", "text": said })
            } else {
                json!({ "type": "thinking", "thinking": said })
            };
            let assistant = json!({
                "type": "assistant", "uuid": uuid::Uuid::new_v4().to_string(), "parent_tool_use_id": null,
                "message": { "id": id, "model": model(), "role": "assistant", "content": [block] },
            });
            self.record(assistant.clone());
            self.send(assistant);
            clock.wait(step["after"].as_f64().unwrap_or(150.));
        }
        self.finish(uuid, None);
    }

    fn control(&self, request_id: &str, request: &Value) {
        let response = match request["subtype"].as_str() {
            Some("initialize") => json!({
                "models": models(),
                "commands": [{ "name": "review", "description": "Review the change", "argumentHint": "" }],
            }),
            Some("set_permission_mode")
                if std::env::var("FAKE_CLAUDE_REFUSE_MODE").ok().as_deref()
                    == request["mode"].as_str() =>
            {
                self.send(json!({
                    "type": "control_response",
                    "response": { "subtype": "error", "request_id": request_id, "error": "Cannot set permission mode" },
                }));
                return;
            }
            Some("set_permission_mode")
                if std::env::var("FAKE_CLAUDE_MUTE_MODE").ok().as_deref()
                    == request["mode"].as_str() =>
            {
                return;
            }
            Some("interrupt") => {
                self.interrupted.store(true, Ordering::Release);
                json!({ "still_queued": [] })
            }
            Some("rewind_conversation") => self.rewind(request["target_message_uuid"].as_str()),
            Some("set_model") => {
                let model = request["model"].as_str().unwrap_or("default");
                self.send(json!({
                    "type": "user",
                    "uuid": uuid::Uuid::new_v4().to_string(),
                    "isReplay": true,
                    "parent_tool_use_id": null,
                    "message": { "role": "user", "content": format!("<local-command-stdout>Set model to {model}</local-command-stdout>") },
                }));
                json!({})
            }
            Some("apply_flag_settings") => {
                if let Some(effort) = request.pointer("/settings/effortLevel") {
                    *self.effort.locked() = effort.as_str().map(str::to_owned);
                }
                json!({})
            }
            Some("get_settings") => json!({
                "effective": { "model": std::env::var("FAKE_CLAUDE_SETTINGS_MODEL").ok() },
            }),
            Some("mcp_status") => json!({ "mcpServers": [{
                "name": "counter", "status": "connected",
                "tools": [
                    { "name": "show_counter", "annotations": { "readOnly": true }, "_meta": { "ui": { "resourceUri": APP_URI } } },
                    { "name": "add_one", "annotations": {}, "_meta": { "ui": { "resourceUri": APP_URI, "visibility": ["app"] } } },
                    { "name": "count", "annotations": { "readOnly": true } },
                ],
            }] }),
            Some("side_question") => {
                let next = self.next.locked().take().unwrap_or_default();
                json!({ "response": format!("<next>{next}</next>"), "synthetic": false })
            }
            Some("mcp_read_resource") if request["uri"] == APP_URI => json!({
                "contents": [{ "uri": APP_URI, "mimeType": "text/html;profile=mcp-app", "text": APP_PAGE }],
            }),
            Some("mcp_call") => {
                let at = self.added.fetch_add(1, Ordering::AcqRel) + 1;
                if let Some(log) = std::env::var_os("FAKE_CLAUDE_APP_CALLS") {
                    let line = format!("{}\n", request["tool"].as_str().unwrap_or_default());
                    let _ = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(log)
                        .and_then(|mut file| file.write_all(line.as_bytes()));
                }
                json!({ "content": [{ "type": "text", "text": format!("Added, now {at}") }], "structuredContent": { "added": at } })
            }
            Some("get_usage") => account_file("fake-usage.json")
                .unwrap_or_else(|| json!({ "rate_limits_available": false })),
            _ => json!({}),
        };
        self.send(json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": request_id, "response": response },
        }));
    }
}

/// The steps of the first reply in `FAKE_CLAUDE_SCRIPT` whose words `prompt` holds.
fn scripted_reply(prompt: &str) -> Option<Vec<Value>> {
    let script: Value =
        serde_json::from_slice(&std::fs::read(std::env::var_os("FAKE_CLAUDE_SCRIPT")?).ok()?)
            .ok()?;
    let prompt = prompt.to_lowercase();
    script.as_array()?.iter().find_map(|reply| {
        let when = reply["when"].as_str()?.to_lowercase();
        prompt
            .contains(&when)
            .then(|| reply["steps"].as_array().cloned())
            .flatten()
    })
}

/// The model its messages say wrote them: `FAKE_CLAUDE_MODEL`, or `fake`.
fn model() -> String {
    std::env::var("FAKE_CLAUDE_MODEL").unwrap_or_else(|_| "fake".to_owned())
}

/// What one of Sikemux's own tools answers `method` with, over the endpoint Sikemux handed
/// this agent.
fn sikemux_tool(method: &str, params: &Value) -> String {
    use sikemux_process::vars;
    let Some(endpoint) = std::env::var_os(vars::CLI_ENDPOINT) else {
        return "Sikemux handed this agent no tools".to_owned();
    };
    let project = std::env::current_dir()
        .map(|cwd| cwd.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut params = params.clone();
    let in_project = |path: &mut Value| {
        if (path.as_str()).is_some_and(|path| Path::new(path).is_relative()) {
            *path = json!(Path::new(&project).join(path.as_str().unwrap_or_default()));
        }
    };
    if let Some(path) = params.get_mut("path") {
        in_project(path);
    }
    (params.get_mut("paths").and_then(Value::as_array_mut))
        .into_iter()
        .flatten()
        .for_each(in_project);
    let agent = std::env::var(vars::TOOLS_AGENT_ID).ok();
    match sikemux_core::cli::client::attempt(
        Path::new(&endpoint),
        &project,
        agent.as_deref(),
        method,
        &params,
        std::time::Duration::from_secs(60),
    ) {
        Ok(answer) => answer.to_string(),
        Err(
            sikemux_core::cli::client::Failure::NotSent(error)
            | sikemux_core::cli::client::Failure::Sent(error),
        ) => error,
    }
}

/// The page it last showed or found, the agent it last started, the ask it last raised and the
/// browser tab it last opened, by id.
#[derive(Clone, Default)]
struct Named {
    page: String,
    worker: String,
    ask: String,
    tab: String,
}

/// `input` with every `"$page"`, `"$worker"`, `"$ask"` and `"$tab"` in it made the id `named`
/// holds.
fn with_ids(input: &Value, named: &Named) -> Value {
    let within = |value: &Value| with_ids(value, named);
    match input {
        Value::String(text) if text == "$page" => json!(named.page),
        Value::String(text) if text == "$worker" => json!(named.worker),
        Value::String(text) if text == "$ask" => json!(named.ask),
        Value::String(text) if text == "$tab" => json!(named.tab),
        Value::Array(items) => items.iter().map(within).collect(),
        Value::Object(fields) => (fields.iter())
            .map(|(key, value)| (key.clone(), within(value)))
            .collect(),
        other => other.clone(),
    }
}

/// `steps` with every `$terminal` made the id of the terminal `prompt` told it about last.
fn in_terminal(steps: Vec<Value>, prompt: &str) -> Vec<Value> {
    let id: String = (prompt.rsplit("```terminal:").next().unwrap_or_default())
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let named = (Value::Array(steps).to_string())
        .replace("\"$terminal\"", &id)
        .replace("$terminal", &id);
    serde_json::from_str(&named).unwrap_or_default()
}

/// A file named beside `FAKE_CLAUDE_SCRIPT`.
fn script_file(name: &str) -> String {
    std::env::var_os("FAKE_CLAUDE_SCRIPT")
        .map(PathBuf::from)
        .and_then(|script| std::fs::read_to_string(script.with_file_name(name)).ok())
        .unwrap_or_default()
}

/// Paces a scripted reply by `FAKE_CLAUDE_CLOCK`'s time when it is set, else by the real one.
struct Clock {
    file: Option<PathBuf>,
    at: f64,
}

impl Clock {
    fn start() -> Self {
        let file = std::env::var_os("FAKE_CLAUDE_CLOCK").map(PathBuf::from);
        let at = file.as_deref().map_or(0., Self::read);
        Self { file, at }
    }

    fn read(file: &std::path::Path) -> f64 {
        std::fs::read_to_string(file)
            .ok()
            .and_then(|said| said.trim().parse().ok())
            .unwrap_or(0.)
    }

    fn wait(&mut self, ms: f64) {
        self.at += ms;
        match &self.file {
            Some(file) => {
                while Self::read(file) < self.at {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            None => std::thread::sleep(Duration::from_secs_f64(ms / 1000.)),
        }
    }
}

/// A file of the account the process runs as, from its config folder.
fn account_file(name: &str) -> Option<Value> {
    let folder = PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR")?);
    serde_json::from_slice(&std::fs::read(folder.join(name)).ok()?).ok()
}

fn models() -> Value {
    std::env::var("FAKE_CLAUDE_MODELS")
        .ok()
        .and_then(|models| serde_json::from_str::<Value>(&models).ok())
        .unwrap_or_else(|| json!([
            { "value": "default", "resolvedModel": "fake", "displayName": "Default", "description": "Fake", "supportsEffort": true, "supportedEffortLevels": ["low", "high"] },
            { "value": "small", "resolvedModel": "fake-small", "displayName": "Small", "description": "Smaller" },
        ]))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1..).is_some_and(|rest| *rest == ["--version"]) {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        if let Ok(version) = std::fs::read_to_string(home.join(".claude/fake-version")) {
            println!("{}", version.trim());
        }
        return;
    }
    if args
        .get(1..)
        .is_some_and(|rest| *rest == ["auth", "status", "--json"])
    {
        let status =
            account_file("fake-account.json").unwrap_or_else(|| json!({ "loggedIn": false }));
        println!("{status}");
        return;
    }
    if args.iter().any(|arg| arg == "--print") {
        let mut asked = String::new();
        let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut asked);
        let control = asked
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find_map(|line| {
                let response = match line.pointer("/request/subtype").and_then(Value::as_str) {
                    Some("initialize") => json!({ "models": models() }),
                    Some("get_usage") => account_file("fake-usage.json")
                        .unwrap_or_else(|| json!({ "rate_limits_available": false })),
                    _ => return None,
                };
                Some((line.get("request_id").cloned(), response))
            });
        if let Some((request_id, response)) = control {
            let answer =
                json!({ "subtype": "success", "request_id": request_id, "response": response });
            println!(
                "{}",
                json!({ "type": "control_response", "response": answer })
            );
            return;
        }
        let _ = std::fs::write("fake-claude-asked.txt", &asked);
        let said: String = scripted_reply(&asked)
            .into_iter()
            .flatten()
            .filter_map(|step| step.get("say")?.as_str().map(str::to_owned))
            .collect::<Vec<_>>()
            .join("\n\n");
        let result = if said.is_empty() {
            "{}".to_owned()
        } else {
            said
        };
        println!(
            "{}",
            json!({ "type": "result", "subtype": "success", "result": result })
        );
        return;
    }
    let resume = flag(&args, "resume");
    let session_id = resume
        .clone()
        .or_else(|| flag(&args, "session-id"))
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let config = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let transcript = config
        .join("projects")
        .join("fake")
        .join(format!("{session_id}.jsonl"));
    let claude = Arc::new(Claude {
        out: Mutex::new(std::io::stdout()),
        waiting: Mutex::new(HashMap::new()),
        interrupted: AtomicBool::new(false),
        next: Mutex::new(None),
        named: Mutex::default(),
        spent: Mutex::new(0.01),
        added: AtomicUsize::new(0),
        session_id,
        transcript,
        leaf: Mutex::new(None),
        effort: Mutex::new(None),
    });
    if resume.is_some() {
        let records = claude.records();
        if records.is_empty() {
            eprintln!("No conversation found with session ID");
            std::process::exit(1);
        }
        let leaf = records
            .iter()
            .rev()
            .find_map(|record| record["uuid"].as_str().map(str::to_owned));
        *claude.leaf.locked() = leaf;
    }

    let (turns, queued) = channel::<(String, String)>();
    let working = claude.clone();
    std::thread::spawn(move || {
        while let Ok((uuid, text)) = queued.recv() {
            working.turn(&uuid, &text);
        }
    });

    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match message.get("type").and_then(Value::as_str) {
            Some("control_request") => {
                let id = message
                    .get("request_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                claude.control(id, message.get("request").unwrap_or(&Value::Null));
            }
            Some("control_response") => {
                let id = message
                    .pointer("/response/request_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let answer = claude.waiting.locked().remove(id);
                if let Some(answer) = answer {
                    let response = message.pointer("/response/response").cloned();
                    let _ = answer.send(response.unwrap_or(Value::Null));
                }
            }
            Some("user") => {
                let uuid = message
                    .get("uuid")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if claude
                    .records()
                    .iter()
                    .any(|record| record.get("uuid").and_then(Value::as_str) == Some(uuid.as_str()))
                {
                    continue;
                }
                let text: String = message
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .map(|blocks| {
                        blocks
                            .iter()
                            .filter_map(|block| block["text"].as_str())
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                let record = json!({
                    "type": "user",
                    "uuid": uuid,
                    "message": { "role": "user", "content": [{ "type": "text", "text": text }] },
                });
                claude.record(record);
                let mut echo = message.clone();
                set(&mut echo, "isReplay", json!(true));

                claude.send(echo);
                let _ = turns.send((uuid, text));
            }
            _ => {}
        }
    }
}
