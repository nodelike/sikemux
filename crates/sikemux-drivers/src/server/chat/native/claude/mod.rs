//! Claude Code, driven over its stream-json control protocol: the protocol
//! Anthropic's own Agent SDK speaks to the `claude` binary.

mod apps;
mod config;
mod control;
mod failure;
mod messages;
mod permission;
mod reader;
mod replay;
#[cfg(test)]
mod rows;
mod tools;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::v1::McpServer;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::sync::Locked;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::acp::pickers;
use crate::agent_catalog::AgentKind;
use crate::launch::{claude_model, claude_windows, PermissionMode};
use crate::sessions::{self, roots::account_root};
use sikemux_wire::protocol::ChatLaunch;

use super::super::cap;
use super::super::feed::Reach;
use super::super::Respond;
use super::file_link;
use super::parts::{inline_picture, parts, Part};
use super::pending::{Purpose, STOPPED_BEFORE_ANSWERING};
use super::predict;
use super::process::{self, Lines, Process, Reading, Released, Writer};
use super::servers;
use super::session::{Backend, Opened, Prompt, Sink, Steered, Telling};
use crate::sessions::for_agent::context_text;
pub use config::{chosen_compact_window, saved_window, terminal_cache_env};
use control::Control;
use reader::{Asking, Reader, ReaderState, Shared, Turn};

/// Claude Code offers its claude.ai Artifact tools to any caller it does not know as the SDK,
/// which `CLAUDE_ENTRYPOINT` must not be; they cost about 13K tokens on every new chat.
const CLAUDE_AI_ARTIFACT_TOOLS: &str = "Artifact,ArtifactComments,ArtifactData,ArtifactCheck";

enum Start<'a> {
    New(&'a str),
    Resume(&'a str),
}

/// One run of the `claude` process. Dropping it stops the process.
struct Running {
    process: Process,
    control: Control,
    apps: apps::Apps,
    asking: Asking,
    reading: Reading<Reader>,
    task_stops: mpsc::UnboundedSender<reader::Nudge>,
}

/// What a Claude chat hands a core that takes it over.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeState {
    control: Vec<(String, Purpose)>,
    shared: Shared,
    reader: ReaderState,
    #[serde(flatten)]
    kept: Kept,
}

/// What a Claude chat knows of its session, as it hands it to a core that
/// takes it over.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    session_id: String,
    models: Vec<Value>,
    model: String,
    effort: String,
    fast: bool,
    /// What the person calls each message they sent, against the id Claude
    /// Code knows it by. An edited message is sent again under a new id.
    aliases: HashMap<String, String>,
}

pub struct Claude {
    launch: ChatLaunch,
    running: Running,
    shared: Arc<Mutex<Shared>>,
    kept: Kept,
    sink: Sink,
    /// The hushed turn's ask for a handoff note went to Claude, so it has a turn to stop.
    note_asked: bool,
}

/// The transcript Claude keeps of `session_id` for the account `launch` runs on.
fn transcript(launch: &ChatLaunch, session_id: &str) -> Option<PathBuf> {
    let root = account_root(AgentKind::Claude, None, &launch.env)?;
    let cwd = launch.cwd.to_string_lossy();
    sessions::transcript::find(AgentKind::Claude, &root, Some(&cwd), session_id)
}

/// The models Claude offers, and the efforts `model` takes, from its answer to `initialize`
/// with no session saved.
pub async fn read_options(
    command: sikemux_process::command::AsyncCommand,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<Value, String> {
    const ASKED: &str = "sikemux-options";
    let request = json!({
        "type": "control_request",
        "request_id": ASKED,
        "request": { "subtype": "initialize", "hooks": {} },
    });
    let said = crate::agent_accounts::usage::ask_with_timeout(
        "claude",
        "model lookup",
        command,
        crate::agent_accounts::usage::CLAUDE_STREAM_ARGS,
        &format!("{request}\n"),
        crate::agent_accounts::usage::MODEL_LOOKUP_TIMEOUT,
    )
    .await?;
    let models = crate::agent_accounts::usage::control_answer(&said, ASKED)
        .and_then(|answer| answer.get("models")?.as_array().cloned())
        .ok_or("Claude named no models")?;
    let model = model.filter(|model| config::offers_model(&models, model));
    Ok(config::options(
        &models,
        model.unwrap_or(config::DEFAULT),
        effort.unwrap_or(config::DEFAULT),
        false,
    ))
}

/// Tells `sink` what the saved chat of `session_id` holds that the chat does not show yet: the
/// whole of it, or for a chat whose history already holds it, only what Claude wrote past the
/// point the history reaches.
pub fn replay_saved(launch: &ChatLaunch, session_id: &str, sink: &Telling) -> Result<(), String> {
    let Some(path) = transcript(launch, session_id) else {
        return Ok(());
    };
    let mut unread = None;
    let (records, reach) = if sink.reloading() {
        let Some(Reach::Bytes(from)) = sink.reach(session_id) else {
            return Ok(());
        };
        let (records, reach) = replay::read_since(&path, from)?;
        if !records.is_empty() {
            sink.loaded();
        }
        (records, reach)
    } else {
        let (newest, len) = replay::read_newest(&path, NEWEST_BYTES)?;
        let (records, older) = match newest.before {
            Some(_) => match replay::from_turn_start(newest.records) {
                (from, older) if from.is_empty() => (older, Vec::new()),
                cut => cut,
            },
            None => (newest.records, Vec::new()),
        };
        if newest.before.is_some() || !older.is_empty() {
            sink.leave_room();
            unread = Some(Unread {
                path: path.clone(),
                session_id: session_id.to_owned(),
                cwd: launch.cwd.clone(),
                start: newest.start,
                before: newest.before,
                pending: older,
                window: NEWEST_BYTES * 2,
            });
        }
        (records, len)
    };
    let records = replay::with_subagents(&path, records);
    for (session, update) in replay::replay(&records, session_id, &launch.cwd) {
        sink.update(&session, update);
    }
    sink.reached(session_id, Reach::Bytes(reach));
    if let Some(mut unread) = unread {
        sink.tell_earlier(Box::new(move || unread.next()));
    }
    Ok(())
}

/// How much of the end of a saved chat is read when a chat opens on one it never ran. What
/// came before is read as a client pages back to it, in parts that grow up to
/// [`MAX_EARLIER_BYTES`].
const NEWEST_BYTES: u64 = 8 * 1024 * 1024;
const MAX_EARLIER_BYTES: u64 = 64 * 1024 * 1024;

/// What a chat opened on a saved session has not read of it yet: the transcript before the
/// bytes from `start` on, whose active branch goes on from the message `before`, and the
/// messages read already that wait for the start of their turn.
struct Unread {
    path: PathBuf,
    session_id: String,
    cwd: PathBuf,
    start: u64,
    before: Option<String>,
    pending: Vec<Value>,
    window: u64,
}

impl Unread {
    /// The updates of the next part back, from the start of a turn, or none once the whole
    /// transcript has been read.
    fn next(&mut self) -> Result<Option<Vec<(String, Value)>>, String> {
        loop {
            let records = match self.before.clone() {
                Some(before) => {
                    let stretch =
                        replay::read_before(&self.path, self.start, &before, self.window)?;
                    self.window = (self.window * 2).min(MAX_EARLIER_BYTES);
                    self.start = stretch.start;
                    self.before = stretch.before;
                    let mut records = stretch.records;
                    records.append(&mut self.pending);
                    if self.before.is_some() {
                        let (from, older) = replay::from_turn_start(records);
                        self.pending = older;
                        from
                    } else {
                        records
                    }
                }
                None if self.pending.is_empty() => return Ok(None),
                None => std::mem::take(&mut self.pending),
            };
            if records.is_empty() {
                continue;
            }
            let records = replay::with_subagents(&self.path, records);
            let mut updates = replay::replay(&records, &self.session_id, &self.cwd);
            for (_, update) in &mut updates {
                super::session::slim(update);
            }
            return Ok(Some(updates));
        }
    }
}

/// The model the saved chat of `session_id` last ran on, read from the newest part of it.
fn saved_model(launch: &ChatLaunch, session_id: &str) -> Option<String> {
    let path = transcript(launch, session_id)?;
    replay::newest(&path, replay::resumed_model)
        .inspect_err(|error| eprintln!("sikemux core: Claude's saved model was not read: {error}"))
        .ok()
        .flatten()
}

/// The chat's tool servers as Claude Code's `--mcp-config` file.
fn mcp_config(tools: &[McpServer]) -> Option<String> {
    let tools: serde_json::Map<String, Value> = tools
        .iter()
        .filter_map(|server| {
            let (name, config) = match server {
                McpServer::Http(http) => (
                    &http.name,
                    json!({ "type": "http", "url": http.url, "headers": servers::headers(&http.headers) }),
                ),
                McpServer::Sse(sse) => (
                    &sse.name,
                    json!({ "type": "sse", "url": sse.url, "headers": servers::headers(&sse.headers) }),
                ),
                McpServer::Stdio(stdio) => (
                    &stdio.name,
                    json!({
                        "type": "stdio",
                        "command": stdio.command,
                        "args": stdio.args,
                        "env": servers::variables(&stdio.env),
                    }),
                ),
                _ => return None,
            };
            Some((name.clone(), config))
        })
        .collect();
    (!tools.is_empty()).then(|| json!({ "mcpServers": tools }).to_string())
}

/// The largest picture handed to Claude as itself: the API takes ten megabytes
/// of one once it is base64, and Claude Code shrinks it before sending.
const MAX_IMAGE_BYTES: u64 = 7 * 1024 * 1024;

/// What the person wrote, as the content of a Claude user message. Files go
/// as links, each picture followed by the picture itself so Claude sees it
/// without reading the file, and handed-over text follows the message.
fn content(prompt: &Prompt) -> Result<Vec<Value>, String> {
    let text = |text: String| json!({ "type": "text", "text": text });
    let mut content = Vec::new();
    let mut handed = Vec::new();
    for part in parts(prompt)? {
        match part {
            Part::Text(said) => content.push(text(said)),
            Part::File { name, uri } => {
                content.push(text(file_link(Some(&name), &uri)));
                if let Some((media_type, data)) = inline_picture(&uri, MAX_IMAGE_BYTES) {
                    content.push(json!({
                        "type": "image",
                        "source": { "type": "base64", "media_type": media_type, "data": data },
                    }));
                }
            }
            Part::Context { uri, text: body } => {
                content.push(text(file_link(None, &uri)));
                handed.push(text(format!("\n{}", context_text(&uri, &body))));
            }
        }
    }
    content.extend(handed);
    Ok(content)
}

fn user_message(uuid: &str, content: Vec<Value>, priority: Option<&str>) -> Value {
    let mut message = json!({
        "type": "user",
        "session_id": "",
        "message": { "role": "user", "content": content },
        "parent_tool_use_id": null,
        "uuid": uuid,
    });
    if let (Some(priority), Some(fields)) = (priority, message.as_object_mut()) {
        fields.insert("priority".to_owned(), json!(priority));
    }
    message
}

/// Writes the prompt Sikemux adds to a file Claude reads once as it starts,
/// rather than putting it on the command line, where a `pkill -f` pattern
/// matching words in it would stop the agent. Removed when dropped.
fn prompt_file(prompt: &str) -> Result<tempfile::TempPath, String> {
    let mut file = tempfile::Builder::new()
        .prefix("sikemux-prompt-")
        .suffix(".md")
        .tempfile()
        .map_err(|error| {
            format!("Claude did not start: its prompt could not be written: {error}")
        })?;
    std::io::Write::write_all(&mut file, prompt.as_bytes()).map_err(|error| {
        format!("Claude did not start: its prompt could not be written: {error}")
    })?;
    Ok(file.into_temp_path())
}

fn effective_autocompact_model(
    model: Option<&str>,
    account: Option<&std::path::Path>,
) -> Option<String> {
    model.map(str::to_owned).or_else(|| {
        let config_path = account.and_then(|root| root.to_str());
        crate::agent_accounts::defaults::configured_default_model("claude", config_path)
    })
}

/// The full id behind a short name such as `opus`, which is what the person's settings and the
/// learned windows go by. A name not run on the account yet stays as it is.
fn full_model(picked: &str, account: Option<&std::path::Path>) -> String {
    account
        .and_then(|account| claude_windows::named(account, picked))
        .unwrap_or_else(|| picked.to_owned())
}

impl Claude {
    async fn spawn(
        launch: &ChatLaunch,
        sink: &Sink,
        shared: &Arc<Mutex<Shared>>,
        session_id: &str,
        start: Start<'_>,
        model: Option<&str>,
        brief: Option<&str>,
    ) -> Result<(Running, Value), String> {
        let mode = config::permission_mode(launch.permission_mode);
        let mut args: Vec<String> = [
            "--output-format",
            "stream-json",
            "--verbose",
            "--input-format",
            "stream-json",
            "--permission-prompt-tool",
            "stdio",
            "--include-partial-messages",
            "--replay-user-messages",
            "--setting-sources=user,project,local",
            "--allow-dangerously-skip-permissions",
            "--thinking-display",
            "summarized",
            "--disallowedTools",
            CLAUDE_AI_ARTIFACT_TOOLS,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        args.extend(["--permission-mode".to_owned(), mode.to_owned()]);
        let rotates = sink.rotates();
        shared.locked().tool_hook = rotates;
        let account = account_root(AgentKind::Claude, None, &launch.env);
        let picked = effective_autocompact_model(model, account.as_deref())
            .unwrap_or_else(|| config::DEFAULT.to_owned());
        let routed = launch.model_provider.is_some();
        let autocompact_model = Some(match routed {
            true => picked.clone(),
            false => full_model(&picked, account.as_deref()),
        });
        shared.locked().picked = (!routed).then_some(picked);
        let learned_size = autocompact_model.as_deref().and_then(|model| {
            if claude_model::names_long_window(model) {
                Some(claude_model::LONG_WINDOW)
            } else {
                account
                    .as_deref()
                    .and_then(|root| claude_windows::of(root, model))
            }
        });
        let chosen_window = config::chosen_compact_window(
            account.as_deref(),
            &launch.env,
            autocompact_model.as_deref(),
        );
        if chosen_window.is_none() {
            args.extend([
                "--autocompact".to_owned(),
                format!(
                    "{}k",
                    cap::claude_compact_window(autocompact_model.as_deref(), learned_size) / 1000
                ),
            ]);
        }
        if let Some(model) = model {
            args.extend(["--model".to_owned(), model.to_owned()]);
        }
        let tools = servers::tool_servers(launch);
        let sikemux_lines: &[&str] = if servers::offers_sikemux_tools(&tools) {
            crate::server::gestures::prompt_lines(sink.gifs_enabled())
        } else {
            &[]
        };
        let appended: Vec<&str> = sikemux_lines.iter().copied().chain(brief).collect();
        let _prompt_file = if appended.is_empty() {
            None
        } else {
            let file = prompt_file(&appended.join("\n\n"))?;
            args.extend([
                "--append-system-prompt-file".to_owned(),
                file.to_string_lossy().into_owned(),
            ]);
            Some(file)
        };
        if let Some(config) = mcp_config(&tools) {
            args.extend(["--mcp-config".to_owned(), config]);
        }
        let spawned_worker = sink.spawned_worker();
        if spawned_worker {
            if let Some(settings) = config::worker_disabled_plugins(account.as_deref()) {
                args.extend(["--settings".to_owned(), settings]);
            }
        }
        match start {
            Start::New(id) => args.push(format!("--session-id={id}")),
            Start::Resume(id) => args.push(format!("--resume={id}")),
        }
        let mut env: Vec<(String, String)> = [
            sikemux_process::vars::CLAUDE_ENTRYPOINT,
            ("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1"),
        ]
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .into();
        if !launch.env.contains_key("BASH_MAX_OUTPUT_LENGTH")
            && sikemux_process::user_environment::var("BASH_MAX_OUTPUT_LENGTH").is_none()
        {
            env.push((
                "BASH_MAX_OUTPUT_LENGTH".to_owned(),
                config::BASH_MAX_OUTPUT_CHARS.to_string(),
            ));
        }
        if spawned_worker {
            for (key, value) in [
                ("ENABLE_CLAUDEAI_MCP_SERVERS", "false"),
                ("CLAUDE_CODE_SKIP_PLUGIN_MCP_SERVERS", "1"),
            ] {
                if !launch.env.contains_key(key)
                    && sikemux_process::user_environment::var(key).is_none()
                {
                    env.push((key.to_owned(), value.to_owned()));
                }
            }
        }
        let (process, writer, lines) = Process::spawn(launch, args, env)?;
        let control = Control::new(writer);
        let apps = apps::Apps::default();
        let mut reader = Reader::new(
            sink.clone(),
            control.clone(),
            launch.cwd.clone(),
            session_id.to_owned(),
            shared.clone(),
            apps.clone(),
        );
        reader.on_account(account);
        reader.chose_window(chosen_window);
        reader.launched_with(autocompact_model.as_deref());
        let asking = reader.asking();
        let (reading, task_stops) = Reading::start(reader, lines);
        apps.nudges(task_stops.clone());
        let running = Running {
            process,
            control: control.clone(),
            apps,
            asking,
            reading,
            task_stops,
        };
        let initialized = tokio::select! {
            biased;
            answer = control.request(json!({
                "subtype": "initialize",
                "hooks": cap::claude_hooks(rotates),
                "forwardSubagentText": true,
                "perTaskStopAffordance": true,
            })) => match answer {
                Err(error) if control.is_closed() && error.contains(STOPPED_BEFORE_ANSWERING) => {
                    Err(running.process.exit_or(error).await)
                }
                other => other,
            },
            ended = running.process.exited() => Err(ended),
        };
        match initialized {
            Ok(response) => Ok((running, response)),
            Err(error) => Err(format!(
                "Claude did not start: {}",
                running.process.start_error(error)
            )),
        }
    }

    fn writer(&self) -> &Writer {
        self.running.control.writer()
    }

    /// Asks Claude for a short name for a new chat from its first message with words enough to
    /// name it by, as Claude Code names its own, while that turn runs.
    fn name_chat(&self, description: String) {
        let _ = self.running.control.send_for(
            json!({ "subtype": "generate_session_title", "description": description, "persist": true }),
            Purpose::Title,
        );
    }

    fn options(&self) -> Value {
        config::options(
            &self.kept.models,
            &self.kept.model,
            &self.kept.effort,
            self.kept.fast,
        )
    }

    /// Claude Code's Agent SDK runs fast only when the flag settings ask for it, whatever the
    /// person's own settings say.
    async fn apply_fast(&self) -> Result<(), String> {
        self.running
            .control
            .request(json!({ "subtype": "apply_flag_settings", "settings": { "fastMode": self.kept.fast } }))
            .await
            .map(drop)
    }

    async fn apply_effort(&self) -> Result<(), String> {
        let level = if self.kept.effort == config::DEFAULT {
            Value::Null
        } else {
            json!(self.kept.effort)
        };
        self.running
            .control
            .request(
                json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": level } }),
            )
            .await
            .map(drop)
    }

    /// The id Claude Code gets for the prompt's message. One already sent, before an edit or
    /// by an earlier run of the session, gets a fresh one, since Claude Code drops a message
    /// under an id its transcript already has.
    fn uuid_for(&mut self, prompt: &Prompt) -> String {
        let Some(message_id) = prompt.message_id.as_deref() else {
            return Uuid::new_v4().to_string();
        };
        let used = prompt.resent
            || self.kept.aliases.contains_key(message_id)
            || self.shared.locked().sent.contains(message_id);
        let uuid = if used || Uuid::parse_str(message_id).is_err() {
            Uuid::new_v4().to_string()
        } else {
            message_id.to_owned()
        };
        self.kept
            .aliases
            .insert(message_id.to_owned(), uuid.clone());
        uuid
    }

    fn inject(&self, prompt: Prompt) -> Result<Steered, String> {
        let content = content(&prompt)?;

        let uuid = Uuid::new_v4().to_string();
        {
            let mut shared = self.shared.locked();
            if shared.turn.is_none() {
                return Ok(Steered::PromptRequired);
            }
            shared.note_sent(uuid.clone());
            if let Some(turn) = shared.turn.as_mut() {
                turn.messages.insert(uuid.clone());
                turn.waiting.insert(uuid.clone());
                if prompt.letter {
                    turn.letters.insert(uuid.clone(), prompt.text);
                }
            }
        }
        // Claude Code takes it in after the turn's next tool call, or once the turn ends.
        self.writer()
            .send(&user_message(&uuid, content, Some("next")))?;
        Ok(Steered::Injected)
    }
}

impl Backend for Claude {
    type Reply = reader::Asked;

    const INSTRUCTIONS: bool = true;

    const EFFORT_MID_TURN: bool = true;

    fn supports_handoff(&self) -> bool {
        self.shared.locked().tool_hook
    }

    fn supports_compact(&self) -> bool {
        true
    }

    async fn start(
        launch: &ChatLaunch,
        brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        let mode = config::permission_mode(launch.permission_mode);
        let shared = Arc::new(Mutex::new(Shared {
            mode: mode.to_owned(),
            untitled: launch.resume_id.is_none().then(String::new),
            ..Shared::default()
        }));
        let mut session_id = launch
            .resume_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        // Claude takes a moment to start, so the saved chat is read and
        // replayed while it does.
        let replaying = launch.resume_id.is_some().then(|| {
            let (launch, id, sink) = (launch.clone(), session_id.clone(), sink.clone());
            tokio::task::spawn_blocking(move || replay_saved(&launch, &id, sink.telling()))
        });
        let start = match launch.resume_id.as_deref() {
            Some(id) => Start::Resume(id),
            None => Start::New(&session_id),
        };
        let routed = launch.model_provider.is_some();
        // A picked "default" is Claude's own default model, which only `--model default` gets:
        // without it Claude runs the model the person's settings name instead.
        let wanted = launch
            .model
            .clone()
            .filter(|model| !(routed && model == config::DEFAULT));
        let mut lost = false;
        let (running, initialized) = match Self::spawn(
            launch,
            &sink,
            &shared,
            &session_id,
            start,
            wanted.as_deref(),
            brief,
        )
        .await
        {
            Ok(started) => started,
            Err(error) if launch.resume_id.is_some() && failure::session_gone(&error) => {
                lost = true;
                session_id = Uuid::new_v4().to_string();
                Self::spawn(
                    launch,
                    &sink,
                    &shared,
                    &session_id,
                    Start::New(&session_id),
                    wanted.as_deref(),
                    brief,
                )
                .await?
            }
            Err(error) => return Err(error),
        };
        if let Some(replaying) = replaying {
            if lost {
                let _ = replaying.await;
            } else {
                replaying.await.map_err(|error| error.to_string())??;
            }
        }
        let mut models: Vec<Value> = initialized
            .get("models")
            .and_then(Value::as_array)
            .filter(|_| !routed)
            .cloned()
            .unwrap_or_default();
        if let Some(wanted) = wanted.as_deref().filter(|_| routed) {
            config::provider_model(&mut models, wanted);
        }
        // A resumed chat goes on with the model it last ran, unless the person chose one;
        // without either it runs what the person's Claude settings name, and the pickers say so.
        let settings = running
            .control
            .request(json!({ "subtype": "get_settings" }))
            .await
            .ok()
            .and_then(|settings| settings.get("effective").cloned())
            .unwrap_or(Value::Null);
        let account = account_root(AgentKind::Claude, None, &launch.env);
        let window = |model: &str| {
            account
                .as_deref()
                .and_then(|account| claude_windows::of(account, model))
        };
        let settings_model = settings.get("model").and_then(Value::as_str);
        let from_settings =
            settings_model.and_then(|named| config::named_model(&mut models, named, window));
        let launched_long = wanted
            .as_deref()
            .or(settings_model)
            .is_some_and(claude_model::names_long_window);
        let chosen = wanted.map(|model| {
            config::named_model(&mut models, &model, window).unwrap_or_else(|| {
                config::provider_model(&mut models, &model);
                model
            })
        });
        let saved_resumed = match (&chosen, launch.resume_id.as_ref().filter(|_| !lost)) {
            (None, Some(id)) => {
                let (launch, id) = (launch.clone(), id.clone());
                tokio::task::spawn_blocking(move || saved_model(&launch, &id))
                    .await
                    .ok()
                    .flatten()
            }
            _ => None,
        };
        let resumed = saved_resumed
            .as_deref()
            .and_then(|resolved| config::row_for_resolved(&models, resolved));
        let switch_to = resumed.clone().filter(|_| chosen.is_none());
        if !routed && chosen.is_none() && switch_to.is_none() {
            let env_model = launch
                .env
                .get("ANTHROPIC_MODEL")
                .is_some_and(|value| !value.is_empty())
                || settings
                    .pointer("/env/ANTHROPIC_MODEL")
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.is_empty())
                || sikemux_process::user_environment::var("ANTHROPIC_MODEL")
                    .is_some_and(|value| !value.is_empty());
            if env_model || saved_resumed.is_some() {
                shared.locked().picked = None;
            } else if let Some(named) = settings_model {
                shared.locked().picked = Some(named.to_owned());
            } else if settings.is_object() {
                shared.locked().picked = Some(config::DEFAULT.to_owned());
            }
        }
        shared.locked().long_picked = launched_long && switch_to.is_none();
        let model = chosen
            .or(resumed)
            .or(from_settings)
            .unwrap_or_else(|| config::DEFAULT.to_owned());
        let levels = config::effort_levels(&models, &model);
        let chosen_effort = launch
            .effort
            .clone()
            .filter(|effort| levels.contains(effort));
        let apply_effort = chosen_effort.is_some();
        let effort = chosen_effort
            .or_else(|| {
                settings
                    .get("effortLevel")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .filter(|effort| levels.contains(effort))
            })
            .unwrap_or_else(|| config::DEFAULT.to_owned());
        let mut flag_settings = config::cache_lifetimes(&settings, &launch.env, routed);
        if let Some(limit) = config::bash_output_limit(&settings, &launch.env) {
            flag_settings.insert("bashOutputMaxChars".into(), json!(limit));
        }
        if sink.spawned_worker() {
            if let Some(commands) = initialized.get("commands").and_then(Value::as_array) {
                let overrides = config::worker_skill_overrides(commands);
                if !overrides.is_empty() {
                    flag_settings.insert("skillOverrides".into(), Value::Object(overrides));
                }
            }
        }
        let fast = settings.get("fastMode") == Some(&json!(true))
            && settings.get("fastModePerSessionOptIn") != Some(&json!(true));
        let claude = Self {
            launch: launch.clone(),
            running,
            shared,
            sink: sink.clone(),
            note_asked: false,
            kept: Kept {
                session_id: session_id.clone(),
                models,
                model,
                effort,
                fast,
                aliases: HashMap::new(),
            },
        };
        if let Some(model) = switch_to {
            claude
                .running
                .control
                .request(json!({ "subtype": "set_model", "model": model }))
                .await?;
            claude.shared.locked().picked = (!routed).then_some(model);
        }
        if apply_effort {
            let level = if claude.kept.effort == config::DEFAULT {
                Value::Null
            } else {
                json!(claude.kept.effort)
            };
            flag_settings.insert("effortLevel".into(), level);
        }
        if fast {
            flag_settings.insert("fastMode".into(), json!(true));
        }
        if !flag_settings.is_empty() {
            let applied = claude
                .running
                .control
                .request(json!({ "subtype": "apply_flag_settings", "settings": flag_settings }))
                .await;
            if apply_effort || fast {
                applied?;
            }
        }
        let _ = claude.running.control.send_for(
            json!({ "subtype": "get_context_usage", "detail": "summary" }),
            Purpose::Usage,
        );
        if lost {
            sink.loaded();
            sink.update(
                &session_id,
                super::super::restart_notice(
                    "Claude no longer had this conversation",
                    "It started a new one. The chat above stays, but Claude does not remember it.",
                ),
            );
        }
        if let Some(commands) = initialized.get("commands") {
            sink.update(&session_id, reader::available_commands(commands));
        }
        let setup = json!({ "configOptions": claude.options() });
        Ok((
            claude,
            Opened {
                session_id,
                capabilities: Opened::native_capabilities(),
                setup,
            },
        ))
    }

    async fn prompt(&mut self, turn: u64, prompt: Prompt) -> Result<(), String> {
        let content = content(&prompt)?;
        let uuid = self.uuid_for(&prompt);
        let first = {
            let mut shared = self.shared.locked();
            shared.note_sent(uuid.clone());
            shared.turn = Some(Turn {
                number: turn,
                messages: HashSet::from([uuid.clone()]),
                waiting: HashSet::new(),
                letters: HashMap::new(),
                cancelled: false,
                failure: None,
            });
            shared.untitled.is_some()
        };
        let sent = self.writer().send(&user_message(&uuid, content, None));
        if sent.is_err() {
            self.shared.locked().turn = None;
        } else if let Some(description) = (first && !prompt.letter)
            .then(|| title_description(&prompt.text))
            .flatten()
        {
            self.shared.locked().untitled = None;
            self.name_chat(description);
        }
        sent
    }

    fn steer(
        &mut self,
        prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        std::future::ready(self.inject(prompt))
    }

    fn mcp_app(
        &mut self,
        request: crate::server::mcp_apps::ServerRequest,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send + 'static {
        let (apps, control) = (self.running.apps.clone(), self.running.control.clone());
        async move { apps.serve(&control, request).await }
    }

    async fn cancel(&mut self) -> Result<(), String> {
        // A handoff note's turn stays hushed until it has stopped; its end puts the mode back.
        let hidden = {
            let mut shared = self.shared.locked();
            shared.hushed || shared.quiet.take().is_some()
        };
        let running = match self.shared.locked().turn.as_mut() {
            Some(turn) => {
                turn.cancelled = true;
                true
            }
            None => false,
        };
        if !running && !hidden {
            return Ok(());
        }
        self.running
            .control
            .request(json!({ "subtype": "interrupt", "cancel_queued": true }))
            .await
            .map(drop)
    }

    async fn set_permission_mode(&mut self, mode: PermissionMode) -> Result<(), String> {
        let mode = config::permission_mode(mode);
        self.running
            .control
            .request(json!({ "subtype": "set_permission_mode", "mode": mode }))
            .await?;
        self.shared.locked().mode = mode.to_owned();
        Ok(())
    }

    async fn set_config(&mut self, config_id: &str, value: &str) -> Result<Value, String> {
        match config_id {
            "model" => {
                if self.launch.model_provider.is_some() {
                    config::provider_model(&mut self.kept.models, value);
                }
                if !config::offers_model(&self.kept.models, value) {
                    return Err(format!("Invalid value for config option model: {value}"));
                }
                self.running
                    .control
                    .request(json!({ "subtype": "set_model", "model": value }))
                    .await?;
                self.kept.model = value.to_owned();
                {
                    let mut shared = self.shared.locked();
                    shared.long_picked = claude_model::names_long_window(value);
                    shared.picked =
                        (self.launch.model_provider.is_none()).then(|| value.to_owned());
                }
                let levels = config::effort_levels(&self.kept.models, value);
                if self.kept.effort != config::DEFAULT && !levels.contains(&self.kept.effort) {
                    self.kept.effort = config::DEFAULT.to_owned();
                    self.apply_effort().await?;
                }
            }
            "effort" => {
                let levels = config::effort_levels(&self.kept.models, &self.kept.model);
                if value != config::DEFAULT && !levels.iter().any(|level| level == value) {
                    return Err(format!("Invalid value for config option effort: {value}"));
                }
                self.kept.effort = value.to_owned();
                self.apply_effort().await?;
            }
            "speed" => {
                let fast = match value {
                    config::FAST if config::supports_fast(&self.kept.models, &self.kept.model) => {
                        true
                    }
                    pickers::STANDARD => false,
                    _ => return Err(format!("Invalid value for config option speed: {value}")),
                };
                self.kept.fast = fast;
                self.apply_fast().await?;
            }
            _ => return Err(format!("Unknown config option: {config_id}")),
        }
        Ok(self.options())
    }

    async fn compact(&mut self) -> Result<(), String> {
        let uuid = Uuid::new_v4().to_string();
        {
            let mut shared = self.shared.locked();
            if shared.turn.is_some() {
                return Err("the chat is working".to_owned());
            }
            if shared.quiet.is_some() {
                return Ok(());
            }
            shared.note_sent(uuid.clone());
            shared.quiet = Some(uuid.clone());
        }
        let command = json!({ "type": "text", "text": format!("/compact {}", cap::IDLE_FOCUS) });
        self.writer()
            .send(&user_message(&uuid, vec![command], None))
            .inspect_err(|_| self.shared.locked().quiet = None)
    }

    /// Claude Code's own suggestions drop one-word ones and stop near a usage limit, so it is
    /// asked as a side question instead. Usage credits are not spent on it.
    fn suggest(&mut self) {
        let shared = self.shared.locked();
        if shared.on_credits {
            return;
        }
        let _ = self.running.control.send_for(
            json!({ "subtype": "side_question", "question": predict::QUESTION }),
            Purpose::Suggestion(shared.turns_ended),
        );
    }

    async fn handoff(&mut self) -> Result<String, String> {
        const WAIT: std::time::Duration = std::time::Duration::from_secs(120);
        const LOOK: std::time::Duration = std::time::Duration::from_millis(200);
        let uuid = Uuid::new_v4().to_string();
        {
            let mut shared = self.shared.locked();
            if !shared.tool_hook {
                return Err("Claude started before rotation was on, so its tools would run".into());
            }
            if shared.turn.is_some() || shared.quiet.is_some() {
                return Err("Claude is at work".to_owned());
            }
            shared.note_sent(uuid.clone());
            shared.quiet = Some(uuid.clone());
            shared.hushed = true;
            shared.handed = None;
        }
        self.note_asked = false;
        let unhush = |shared: &Arc<Mutex<Shared>>| {
            let mut shared = shared.locked();
            shared.quiet = None;
            shared.hushed = false;
        };
        // The tool hook refuses every tool while hushed; this mode also refuses, without asking,
        // any tool the person's settings do not already allow, should the hook not be asked.
        match self.running.control.set_mode("dontAsk").await {
            Some(Ok(())) => {}
            Some(Err(error)) => {
                unhush(&self.shared);
                return Err(error);
            }
            None => {
                unhush(&self.shared);
                let mode = self.shared.locked().mode.clone();
                let shared = Arc::downgrade(&self.shared);
                (self.running.control).restore_mode(mode, self.sink.clone(), shared);
                return Err("Claude did not answer the ask to refuse tools".to_owned());
            }
        }
        let ask = json!({ "type": "text", "text": super::super::rotation::HANDOFF_ASK });
        if let Err(error) = self.writer().send(&user_message(&uuid, vec![ask], None)) {
            unhush(&self.shared);
            let mode = self.shared.locked().mode.clone();
            let shared = Arc::downgrade(&self.shared);
            (self.running.control).restore_mode(mode, self.sink.clone(), shared);
            return Err(error);
        }
        self.note_asked = true;
        let written = tokio::time::timeout(WAIT, async {
            loop {
                if let Some(note) = self.shared.locked().handed.take() {
                    return note;
                }
                tokio::time::sleep(LOOK).await;
            }
        })
        .await;
        if written.is_err() {
            self.end_handoff().await;
        }
        written.map_err(|_| "Claude wrote no handoff note in time".to_owned())
    }

    async fn end_handoff(&mut self) {
        const GRACE: std::time::Duration = std::time::Duration::from_secs(15);
        const LOOK: std::time::Duration = std::time::Duration::from_millis(200);
        if !self.shared.locked().hushed {
            return;
        }
        if !self.note_asked {
            let mode = {
                let mut shared = self.shared.locked();
                shared.quiet = None;
                shared.hushed = false;
                shared.mode.clone()
            };
            let shared = Arc::downgrade(&self.shared);
            (self.running.control).restore_mode(mode, self.sink.clone(), shared);
            return;
        }
        // Still hushed, so what the stopped turn says late never reaches the chat.
        let control = self.running.control.clone();
        tokio::spawn(async move {
            let interrupt = json!({ "subtype": "interrupt", "cancel_queued": true });
            let _ = control.request(interrupt).await;
        });
        let ended = tokio::time::timeout(GRACE, async {
            while self.shared.locked().hushed {
                tokio::time::sleep(LOOK).await;
            }
        })
        .await;
        if ended.is_err() {
            self.sink
                .broke("Claude did not stop writing its handoff note".to_owned());
        }
    }

    async fn stop_task(&mut self, task_id: &str) -> Result<(), String> {
        self.running
            .control
            .request(json!({ "subtype": "stop_task", "task_id": task_id }))
            .await?;
        let _ = self
            .running
            .task_stops
            .send(reader::Nudge::TaskStopped(task_id.to_owned()));
        Ok(())
    }

    async fn rewind(&mut self, message_id: &str) -> Result<Option<String>, String> {
        let uuid = self
            .kept
            .aliases
            .get(message_id)
            .cloned()
            .unwrap_or_else(|| message_id.to_owned());
        let path = transcript(&self.launch, &self.kept.session_id)
            .ok_or("Claude has not saved this chat yet")?;
        // Claude Code refuses to drop turns it thinks the person has not seen.
        let newest = replay::newest(&path, |records| {
            records
                .iter()
                .rev()
                .filter(|record| record.get("type").and_then(Value::as_str) == Some("user"))
                .find_map(|record| {
                    record
                        .get("uuid")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
        })?;
        let mut request = json!({
            "subtype": "rewind_conversation",
            "target_message_uuid": uuid,
            "interrupt_if_running": true,
        });
        if let (Some(newest), Some(fields)) = (newest, request.as_object_mut()) {
            fields.insert("last_seen_user_message_uuid".to_owned(), json!(newest));
        }
        let rewound = self.running.control.request(request).await?;
        if rewound.get("rewound").and_then(Value::as_bool) == Some(true) {
            return Ok(None);
        }
        Err(match rewound.get("reason").and_then(Value::as_str) {
            Some("target_not_found") => "That message is no longer part of this chat".into(),
            _ => format!(
                "Claude could not go back to that message: {}",
                rewound
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("it gave no reason")
            ),
        })
    }

    async fn closed(&self) -> String {
        self.running.process.ended().await
    }

    fn reach(&self) -> Option<Reach> {
        let path = transcript(&self.launch, &self.kept.session_id)?;
        Some(Reach::Bytes(std::fs::metadata(path).ok()?.len()))
    }

    fn pid(&self) -> u32 {
        self.running.process.pid()
    }

    fn exit_watch(&self) -> Option<tokio::sync::watch::Receiver<Option<String>>> {
        Some(self.running.process.exit_watch())
    }

    async fn stop(self) {
        let Self {
            running,
            launch: _,
            shared: _,
            kept: _,
            sink: _,
            note_asked: _,
        } = self;
        let Running {
            process,
            control,
            asking: _,
            apps: _,
            reading,
            task_stops: _,
        } = running;
        drop(reading);
        drop(control);
        process.stop().await;
    }

    async fn release(self) -> Result<(Value, Released), String> {
        let Self {
            launch: _,
            running,
            shared: _,
            kept,
            sink: _,
            note_asked: _,
        } = self;
        let Running {
            process,
            control,
            asking: _,
            apps: _,
            reading,
            task_stops: _,
        } = running;
        process::hand_over(process, reading, "Claude", |reader| {
            let (reader, shared) = reader.into_state();
            let shared = std::mem::take(&mut *shared.locked());
            ClaudeState {
                control: control.state(),
                shared,
                reader,
                kept,
            }
        })
        .await
    }

    fn adopt(
        launch: &ChatLaunch,
        sink: Sink,
        state: Value,
        (process, writer, lines): (Process, Writer, Lines),
    ) -> Result<Self, String> {
        let state: ClaudeState =
            serde_json::from_value(state).map_err(|error| error.to_string())?;
        let control = Control::restored(writer, state.control);
        let shared = Arc::new(Mutex::new(state.shared));
        let apps = apps::Apps::default();
        let reader = Reader::restored(
            sink.clone(),
            control.clone(),
            shared.clone(),
            apps.clone(),
            state.reader,
        );
        let asking = reader.asking();
        let (reading, task_stops) = Reading::start(reader, lines);
        apps.nudges(task_stops.clone());
        Ok(Self {
            launch: launch.clone(),
            running: Running {
                process,
                control,
                apps,
                asking,
                reading,
                task_stops,
            },
            shared,
            kept: state.kept,
            sink,
            note_asked: false,
        })
    }

    fn responder(&self, reply: reader::Asked) -> Respond {
        self.running.asking.responder(reply)
    }
}

/// What Claude is asked to name a chat from: the words of a message without the tags that stand
/// for its pictures, when there are enough of them.
fn title_description(text: &str) -> Option<String> {
    let words = super::super::feed::without_image_tags(text);
    if sikemux_fold::is_envelope_title(&words) {
        return None;
    }
    let description: String = words.trim().chars().take(1_000).collect();
    (description.chars().count() >= 10).then_some(description)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_servers_become_claudes_mcp_config() {
        let config = mcp_config(&[
            serde_json::from_value(json!({ "name": "sikemux-tools", "command": "/bin/tools", "args": ["--x"], "env": [{ "name": "K", "value": "v" }] })).unwrap(),
            serde_json::from_value(json!({ "type": "http", "name": "web", "url": "https://x", "headers": [] })).unwrap(),
        ])
        .unwrap();
        let config: Value = serde_json::from_str(&config).unwrap();
        assert_eq!(
            config["mcpServers"]["sikemux-tools"]["command"],
            "/bin/tools"
        );
        assert_eq!(config["mcpServers"]["sikemux-tools"]["env"]["K"], "v");
        assert_eq!(config["mcpServers"]["web"]["type"], "http");
        assert_eq!(mcp_config(&[]), None);
    }

    #[test]
    fn a_picture_alone_leaves_the_chat_to_be_named_by_a_later_message() {
        assert_eq!(title_description("[Image #1]"), None);
        assert_eq!(title_description("  [Image #1] [Image #2] "), None);
        assert_eq!(
            title_description("[Image #1] why is this row untitled").as_deref(),
            Some("why is this row untitled")
        );
    }

    #[cfg(unix)]
    const ATTACHED: (&str, &str) = ("/tmp/a.rs", "[@a.rs](file:///tmp/a.rs)");
    #[cfg(windows)]
    const ATTACHED: (&str, &str) = (r"C:\tmp\a.rs", "[@a.rs](file:///C:/tmp/a.rs)");

    #[test]
    fn files_go_as_links_and_handed_text_after_the_message() {
        let prompt = Prompt {
            message_id: None,
            text: "look".into(),
            paths: vec![ATTACHED.0.into()],
            context: vec![sikemux_wire::protocol::ChatContext {
                uri: "jira://X-1".into(),
                title: "X-1".into(),
                text: "the issue".into(),
            }],
            letter: false,
            resent: false,
        };
        let content = content(&prompt).unwrap();
        let texts: Vec<&str> = content
            .iter()
            .map(|block| block["text"].as_str().unwrap())
            .collect();
        assert_eq!(texts[0], "look");
        assert!(texts.contains(&ATTACHED.1));
        assert!(texts
            .last()
            .unwrap()
            .contains("<context ref=\"jira://X-1\">"));
    }

    #[test]
    fn autocompact_model_reads_accounts_configured_default_only_when_unset() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("settings.json"),
            r#"{"model":"claude-fable-5-2"}"#,
        )
        .unwrap();
        let resolved = effective_autocompact_model(None, Some(dir.path()));
        assert_eq!(resolved.as_deref(), Some("claude-fable-5-2"));
        assert_eq!(cap::claude_window(resolved.as_deref()), 283_000);
        assert_eq!(
            effective_autocompact_model(Some(config::DEFAULT), Some(dir.path())).as_deref(),
            Some(config::DEFAULT)
        );
        assert_eq!(
            effective_autocompact_model(Some("claude-opus-5-5"), Some(dir.path())).as_deref(),
            Some("claude-opus-5-5")
        );
    }

    #[test]
    fn missing_session_error_is_detected_without_false_positives() {
        assert!(failure::session_gone(
            "Claude did not start: The agent exited with status 1: No conversation found with session ID: 11111111-2222-3333-4444-555555555555"
        ));
        assert!(!failure::session_gone(
            "Claude did not start: Failed to authenticate: this login reached its time limit"
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn resume_falls_back_to_fresh_session_when_session_id_is_missing() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-claude.sh");
        let log = dir.path().join("args.log");
        std::fs::write(
            &script,
            format!(
                r#"#!/bin/sh
echo "$*" >> "{}"
for arg in "$@"; do
  case "$arg" in
    --resume=*)
      id="${{arg#--resume=}}"
      echo "No conversation found with session ID: $id" >&2
      exit 1
      ;;
  esac
done
while IFS= read -r line; do
  req_id=$(printf '%s\n' "$line" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
  subtype=$(printf '%s\n' "$line" | sed -n 's/.*"subtype":"\([^"]*\)".*/\1/p')
  if [ -n "$req_id" ]; then
    if [ "$subtype" = "initialize" ]; then
      printf '{{"type":"control_response","response":{{"subtype":"success","request_id":"%s","response":{{"models":[]}}}}}}\n' "$req_id"
    else
      printf '{{"type":"control_response","response":{{"subtype":"success","request_id":"%s","response":{{}}}}}}\n' "$req_id"
    fi
  fi
done
"#,
                log.display()
            ),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let dead_id = "11111111-2222-3333-4444-555555555555";
        let launch = ChatLaunch {
            agent_id: "worker-hinawa".into(),
            provider: "claude".into(),
            program: script.clone(),
            args: Vec::new(),
            cwd: dir.path().to_path_buf(),
            env: std::collections::BTreeMap::new(),
            mcp_servers: Vec::new(),
            resume_id: Some(dead_id.into()),
            permission_mode: crate::launch::PermissionMode::Auto,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };

        struct RecordingSink(Arc<Mutex<Vec<(String, Value)>>>);
        impl super::super::session::Told for RecordingSink {
            fn update(&self, session_id: &str, update: Value) {
                self.0.locked().push((session_id.to_owned(), update));
            }
            fn keep_app(&self, _: &str, _: &crate::server::mcp_apps::Record) -> Result<(), String> {
                Ok(())
            }
            fn reloading(&self) -> bool {
                false
            }
            fn hush(&self) {}
            fn loaded(&self) {}
            fn reach(&self, _: &str) -> Option<Reach> {
                None
            }
            fn leave_room(&self) {}
            fn tell_earlier(&self, _: crate::server::chat::feed::Earlier) {}
            fn reached(&self, _: &str, _: Reach) {}
            fn rotates(&self) -> bool {
                false
            }
            fn compaction_over(&self) {}
            fn keep_list(&self) -> String {
                String::new()
            }
            fn after_compaction(&self) -> Option<String> {
                None
            }
            fn called(&self, _: u64) {}
            fn compacted(&self, _: u64) {}
            fn session_used(
                &self,
                _: Vec<crate::server::activity_log::ModelCall>,
                _: Vec<crate::server::activity_log::Compaction>,
            ) {
            }
        }
        impl super::super::session::SinkPort for RecordingSink {
            fn has_answered(&self) -> bool {
                true
            }
            fn account_moved(&self) -> bool {
                false
            }
            fn running(&self) -> bool {
                false
            }
            fn cli_version(&self, _: &str) {}
            fn plan_limits(&self, _: Vec<crate::agent_accounts::usage::UsageWindow>) {}
            fn work_started(&self) {}
            fn work_ended(&self, _: sikemux_view::chat::StopReason) {}
            fn end_turn(&self, _: u64, _: super::super::session::TurnEnd) {}
            fn letter_unread(&self, _: String) {}
            fn question(&self, _: &Value) -> String {
                String::new()
            }
            fn ask_dialog(
                &self,
                _: String,
                _: &str,
                _: &str,
                _: Vec<sikemux_view::questions::QuestionChoice>,
            ) -> Result<(), String> {
                Ok(())
            }
            fn withdraw_dialogs(&self, _: Option<&str>) {}
            fn withdraw_permission(&self, _: &str) {}
            fn prompted(&self, _: &str, _: &[String], _: bool) {}
            fn error_text(&self, _: String) {}
            fn needs_sign_in(&self, _: Vec<sikemux_view::chat::SignInMethod>) {}
            fn broke(&self, _: String) {}
            fn approves(&self) -> bool {
                false
            }
            fn hold(&self, _: Value, _: Value, _: Respond) {}
            fn telling(&self) -> &Telling {
                self
            }
        }

        let updates = Arc::new(Mutex::new(Vec::new()));
        let sink = Sink::new(Arc::new(RecordingSink(updates.clone())));
        let (claude, opened) = Claude::start(&launch, None, sink)
            .await
            .expect("missing resume session falls back cleanly to a fresh session");

        assert_ne!(opened.session_id, dead_id);
        let logged = std::fs::read_to_string(&log).unwrap();
        assert!(logged.contains(&format!("--resume={dead_id}")));
        assert!(logged.contains(&format!("--session-id={}", opened.session_id)));
        assert!(updates.locked().iter().any(|(sid, update)| {
            sid == &opened.session_id
                && update
                    .to_string()
                    .contains("Claude no longer had this conversation")
        }));
        drop(claude);
    }
}
