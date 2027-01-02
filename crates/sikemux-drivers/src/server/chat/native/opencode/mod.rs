//! OpenCode, spoken to over the HTTP API and event stream of an `opencode serve` of the chat's
//! own. OpenCode's events come out as the session updates the other agents send for the same
//! work, translated as OpenCode's own ACP front translates them.

mod options;
mod state;
mod tools;
mod v1_events;

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::sync::Locked;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::agent_catalog::AgentKind;
use crate::launch::PermissionMode;
use crate::server::chat::prompt::command_parts;
use crate::sessions::for_agent::context_text;
use crate::sessions::opencode_server::{
    new_password, ready_url, server_env, start_gate, Client, Refused, READY_WAIT, SERVE_ARGS,
};
use sikemux_wire::protocol::ChatLaunch;

use super::super::Respond;
use super::file_link;
use super::mcp_calls::as_mcp_call;
use super::parts::{parts, Part};
use super::process::{self, Lines, Process, Reading, Reads, Released, Writer};
use super::servers;
use super::session::{Backend, Opened, Prompt, Sink, Steered};
use options::{model_ref, read_ref, BUILD, EFFORT_ID, MODE_ID};
pub use options::{read_options, Catalog};
use state::{DialogStep, Effect, Session};

/// What answers OpenCode on a permission it asked for.
#[derive(Serialize, Deserialize)]
pub struct Asked {
    session: String,
    id: String,
}

/// Reads what the server prints after the line saying where it listens, which is nothing the
/// chat needs, so its output never fills.
struct Quiet;

impl Reads for Quiet {
    type Nudge = ();
    type Message = Value;

    fn message(&mut self, _message: Value) {}

    fn closed(&mut self) {}
}

/// What the chat's loop, the event reader and the answers to the person share.
#[derive(Clone)]
struct Driver {
    client: Client,
    sink: Sink,
    session: Arc<Mutex<Session>>,
    servers: Arc<[String]>,
    shape: Shape,
}

impl Driver {
    fn session_id(&self) -> String {
        self.session.locked().id.clone()
    }

    fn path(&self, rest: &str) -> String {
        format!("/api/session/{}{rest}", self.session_id())
    }

    /// OpenCode took `prompt` as the message `sent`, kept for going back to before it.
    fn sent(&self, prompt: &Prompt, sent: &Value) {
        if let (Some(ours), Some(theirs)) = (&prompt.message_id, sent["id"].as_str()) {
            let mut session = self.session.locked();
            session.messages.insert(ours.clone(), theirs.to_owned());
        }
    }

    fn handle(&self, event: &Value) {
        let effects = self.session.locked().handle(event);
        self.apply(effects);
    }

    fn apply(&self, effects: Vec<Effect>) {
        let session = self.session_id();
        for effect in effects {
            match effect {
                Effect::Update(mut update) => {
                    as_mcp_call(&mut update, &self.servers);
                    self.sink.update(&session, update);
                }
                Effect::In(child, mut update) => {
                    as_mcp_call(&mut update, &self.servers);
                    self.sink.update(&child, update);
                }
                Effect::End(turn, end) => self.sink.end_turn(turn, end),
                Effect::WorkStarted => self.sink.work_started(),
                Effect::WorkEnded(reason) => self.sink.work_ended(reason),
                Effect::Ask {
                    session,
                    request,
                    id,
                } => {
                    let reply = Asked { session, id };
                    self.sink.ask(request, reply, |reply| self.responder(reply));
                }
                Effect::Question {
                    session,
                    form,
                    input,
                } => self.put_question(session, form, &input),
                Effect::Dialog { id, session, field } => self.put_dialog(id, session, &field),
                Effect::DialogSettled(id) => self.sink.withdraw_dialogs(Some(&id)),
                Effect::CancelForm { session, form } => self.cancel_form(session, form, None),
                Effect::Compacted => self.sink.compacted(0),
                Effect::CompactionOver => self.sink.compaction_over(),
                Effect::Settled(id) => self.sink.withdraw_permission(&id),
                Effect::Called(context) => self.sink.called(context),
                Effect::Selected => {}
            }
        }
    }

    /// Puts OpenCode's form to the person as the ask tool's questions, and tells OpenCode what
    /// Sikemux said in place of the answer, which reaches it later as a message.
    fn put_question(&self, session: String, form: String, input: &Value) {
        let told = self.sink.question(input);
        self.cancel_form(session, form, Some(told));
    }

    /// Puts an OpenCode runtime form field to the person as a docked dialog whose reply goes back
    /// to OpenCode's form endpoint instead of the chat transcript.
    fn put_dialog(&self, id: String, session: String, field: &tools::FormField) {
        let asked = self
            .sink
            .ask_dialog(id.clone(), &field.header, &field.prompt, field.choices());
        if let Err(error) = asked {
            eprintln!("sikemux core: OpenCode's form was not put to the person: {error}");
            self.session.locked().dialogs.remove(&id);
            self.cancel_form(session, id, None);
        }
    }

    fn reply_form(&self, session: String, form: String, answer: Value) {
        let path = format!("/api/session/{session}/form/{form}/reply");
        let client = self.client.clone();
        sikemux_base::runtime::spawn_task(async move {
            if let Err(error) = client.post(&path, json!({ "answer": answer })).await {
                eprintln!("sikemux core: OpenCode did not take the form reply: {error}");
            }
        });
    }

    fn cancel_form(&self, session: String, form: String, message: Option<String>) {
        let path = match message {
            Some(told) => {
                let encoded: String =
                    url::form_urlencoded::byte_serialize(told.as_bytes()).collect();
                format!("/api/session/{session}/form/{form}?message={encoded}")
            }
            None => format!("/api/session/{session}/form/{form}"),
        };
        let client = self.client.clone();
        sikemux_base::runtime::spawn_task(async move {
            if let Err(error) = client.delete(&path).await {
                eprintln!("sikemux core: OpenCode did not take the note on its question: {error}");
            }
        });
    }

    fn responder(&self, reply: Asked) -> Respond {
        let client = self.client.clone();
        Box::new(move |chosen| {
            let decision = match chosen.as_deref() {
                Some("once") => "once",
                Some("always") => "always",
                _ => "reject",
            };
            sikemux_base::runtime::spawn_task(async move {
                let path = format!(
                    "/api/session/{}/permission/{}/reply",
                    reply.session, reply.id
                );
                if let Err(error) = client.post(&path, json!({ "decision": decision })).await {
                    eprintln!("sikemux core: OpenCode did not take the person's answer: {error}");
                }
            });
        })
    }

    async fn follow(&self) -> Result<JoinHandle<()>, String> {
        let (events, heard) = mpsc::unbounded_channel();
        self.client.follow(events).await?;
        Ok(self.watch(heard))
    }

    fn watch(&self, mut heard: mpsc::UnboundedReceiver<Value>) -> JoinHandle<()> {
        let driver = self.clone();
        sikemux_base::runtime::spawn_task(async move {
            loop {
                while let Some(event) = heard.recv().await {
                    driver.handle(&event);
                }
                match driver.reconnect(&[200, 1000, 2000]).await {
                    Some(next) => heard = next,
                    None => {
                        driver
                            .sink
                            .broke("OpenCode's event stream disconnected".to_owned());
                        return;
                    }
                }
            }
        })
    }

    async fn reconnect(&self, delays_ms: &[u64]) -> Option<mpsc::UnboundedReceiver<Value>> {
        for &delay_ms in delays_ms {
            if delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            }
            let (events, heard) = mpsc::unbounded_channel();
            if self.client.follow(events).await.is_ok() {
                self.catch_up().await;
                return Some(heard);
            }
        }
        None
    }

    /// What happened in the session while nobody was following it, read from its log.
    async fn catch_up(&self) {
        let after = self.session.locked().seq;
        let path = format!(
            "/api/experimental/session/{}/log?after={after}",
            self.session_id()
        );
        match self.client.get(&path).await {
            Ok(Value::Array(events)) => events.iter().for_each(|event| self.handle(event)),
            Ok(_) => {}
            Err(error) => {
                eprintln!("sikemux core: OpenCode's session log could not be read: {error}")
            }
        }
    }
}

/// What a chat on OpenCode keeps across a hand-over to another core.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    url: String,
    password: String,
    catalog: Catalog,
    model: String,
    effort: Option<String>,
    mode: String,
    commands: Vec<String>,
    permission_mode: PermissionMode,
    session: Session,
    shape: Shape,
}

struct EventTask(JoinHandle<()>);

impl Drop for EventTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub struct Opencode {
    process: Process,
    reading: Reading<Quiet>,
    driver: Driver,
    catalog: Catalog,
    model: String,
    effort: Option<String>,
    mode: String,
    commands: Vec<String>,
    permission_mode: PermissionMode,
    events: EventTask,
}

fn refused(error: Refused) -> String {
    error.message
}

const UNABLE_TO_READ_ATTACHMENT: &str = "Unable to read attachment: ";
const ATTACHMENT_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

async fn prompt_refused(error: Refused) -> String {
    explain_unreadable_attachment(&error.message)
        .await
        .unwrap_or(error.message)
}

fn unreadable_attachment_path(message: &str) -> Option<std::path::PathBuf> {
    let uri = message.strip_prefix(UNABLE_TO_READ_ATTACHMENT)?.trim();
    let url = url::Url::parse(uri).ok()?;
    if url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    url.to_file_path().ok()
}

async fn explain_unreadable_attachment(message: &str) -> Option<String> {
    let path = unreadable_attachment_path(message)?;
    let probe_path = path.clone();
    let error = tokio::time::timeout(
        ATTACHMENT_PROBE_TIMEOUT,
        tokio::task::spawn_blocking(move || probe_read_error(&probe_path)),
    )
    .await
    .ok()?
    .ok()??;
    explain_unreadable_path(&path, error)
}

fn probe_read_error(path: &std::path::Path) -> Option<std::io::Error> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::read_dir(path).err(),
        Ok(meta) if meta.is_file() => std::fs::File::open(path).err(),
        Ok(_) => None,
        Err(error) => {
            #[cfg(target_os = "macos")]
            if error.raw_os_error() != Some(libc::EPERM) {
                if let Some(parent_err) = path
                    .parent()
                    .and_then(|parent| std::fs::read_dir(parent).err())
                    .filter(|err| err.raw_os_error() == Some(libc::EPERM))
                {
                    return Some(parent_err);
                }
            }
            Some(error)
        }
    }
}

fn explain_unreadable_path(path: &std::path::Path, error: std::io::Error) -> Option<String> {
    #[cfg(target_os = "macos")]
    if error.raw_os_error() == Some(libc::EPERM) {
        return Some(format!(
            "macOS does not let Sikemux read {}. Turn on Sikemux Core in System Settings > \
             Privacy & Security > Files and Folders, or add it under Full Disk Access, then \
             try again. If it is already on, run `sikemux restart` in a terminal.",
            path.display()
        ));
    }
    if error.kind() == std::io::ErrorKind::NotFound {
        return Some(format!(
            "The attached file could not be read because it no longer exists: {}",
            path.display()
        ));
    }
    None
}

/// The session's permission rules for a chat in `mode` on an agent whose own rules are `agent`.
/// OpenCode applies a session's rules after its agent's, and the last matching rule wins. YOLO
/// turns every ask into an allow and keeps what the agent denies. Normal asks before commands
/// and edits, placed after the agent's catch-all so the narrower rules after it, such as the
/// person's own, still decide.
fn rules(mode: PermissionMode, agent: &[Value]) -> Value {
    let rules: Vec<Value> = match mode {
        PermissionMode::Bypass => std::iter::once(
            json!({ "action": "*", "resource": "*", "effect": "allow" }),
        )
        .chain(agent.iter().map(|rule| match rule["effect"] == "ask" {
            true => {
                json!({ "action": rule["action"], "resource": rule["resource"], "effect": "allow" })
            }
            false => rule.clone(),
        }))
        .collect(),
        PermissionMode::WorkspaceWrite | PermissionMode::Auto => {
            let catch_all = agent
                .iter()
                .position(|rule| rule["action"] == "*" && rule["resource"] == "*")
                .map_or(0, |at| at + 1);
            let (base, narrower) = agent.split_at(catch_all);
            base.iter()
                .cloned()
                .chain([
                    json!({ "action": "shell", "resource": "*", "effect": "ask" }),
                    json!({ "action": "edit", "resource": "*", "effect": "ask" }),
                    json!({ "action": "sikemux-tools_wait", "resource": "*", "effect": "ask" }),
                    json!({ "action": "sikemux-tools_call", "resource": "*", "effect": "ask" }),
                    json!({ "action": "sikemux-tools_process_start", "resource": "*", "effect": "ask" }),
                    json!({ "action": "sikemux-tools_wait_schedule", "resource": "*", "effect": "ask" }),
                ])
                .chain(narrower.iter().cloned())
                .collect()
        }
    };
    Value::Array(rules)
}

/// Each tool server the chat hands its agent, as OpenCode registers one for a folder.
fn tool_configs(launch: &ChatLaunch) -> Vec<(String, Value)> {
    use agent_client_protocol::schema::v1::McpServer;
    servers::tool_servers(launch)
        .into_iter()
        .filter_map(|server| match server {
            McpServer::Stdio(stdio) => {
                let mut command = vec![stdio.command.to_string_lossy().into_owned()];
                command.extend(stdio.args);
                Some((
                    stdio.name,
                    json!({
                        "type": "local",
                        "command": command,
                        "environment": servers::variables(&stdio.env),
                    }),
                ))
            }
            McpServer::Http(http) => Some((
                http.name,
                json!({
                    "type": "remote",
                    "url": http.url,
                    "headers": servers::headers(&http.headers),
                    "oauth": false,
                }),
            )),
            _ => None,
        })
        .collect()
}

fn server_names(launch: &ChatLaunch) -> Arc<[String]> {
    launch
        .mcp_servers
        .iter()
        .filter_map(|server| server["name"].as_str().map(str::to_owned))
        .collect()
}

const COMPACT: &str = "compact";

/// The commands the chat offers: OpenCode's own, after `/compact`, which it runs by a route of
/// its own rather than listing.
fn offered_commands(commands: &[Value]) -> Value {
    let compact =
        json!({ "name": COMPACT, "description": "Summarize the conversation to free up context." });
    let own = commands.iter().filter_map(|command| {
        Some(json!({
            "name": command["name"].as_str()?,
            "description": command["description"].as_str().unwrap_or_default(),
        }))
    });
    json!({
        "sessionUpdate": "available_commands_update",
        "availableCommands": std::iter::once(compact).chain(own).collect::<Vec<_>>(),
    })
}

/// Where a message's text and files go: OpenCode 1 takes them under `prompt`, later versions
/// at the top of the request.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum Shape {
    Nested,
    Flat,
}

impl Shape {
    fn of(version: Option<&str>) -> Self {
        let major = version.and_then(|version| version.split('.').next()?.parse::<u32>().ok());
        if major.is_some_and(|major| major < 2) {
            Self::Nested
        } else {
            Self::Flat
        }
    }
}

/// The person's message as OpenCode takes it: its text, and the files they attached.
fn prompt_body(prompt: &Prompt, shape: Shape) -> Result<Value, String> {
    let mut text = Vec::new();
    let mut files = Vec::new();
    for part in parts(prompt)? {
        match part {
            Part::Text(said) => text.push(said),
            Part::File { name, uri } => {
                text.push(file_link(Some(&name), &uri));
                files.push(json!({ "uri": uri, "name": name }));
            }
            Part::Context { uri, text: said } => text.push(format!(
                "{}\n{}",
                file_link(None, &uri),
                context_text(&uri, &said)
            )),
        }
    }
    let message = json!({ "text": text.join("\n"), "files": files });
    Ok(match shape {
        Shape::Nested => json!({ "prompt": message }),
        Shape::Flat => message,
    })
}

impl Opencode {
    fn options(&self) -> Value {
        self.catalog
            .rows(&self.model, self.effort.as_deref(), Some(&self.mode))
    }

    async fn register_tools(client: &Client, launch: &ChatLaunch) -> Result<(), String> {
        for (name, config) in tool_configs(launch) {
            let path = format!("/api/experimental/mcp/{}", servers::config_key(&name));
            client
                .put(&path, json!({ "config": config }))
                .await
                .map_err(|error| {
                    format!("OpenCode did not take the tool server {name}: {error}")
                })?;
        }
        Ok(())
    }

    /// Opens the chat's session: the one it resumes, with its history told the chat, or a new
    /// one on the model, effort and mode the chat starts with.
    async fn open(
        client: &Client,
        sink: &Sink,
        launch: &ChatLaunch,
        catalog: &Catalog,
        model: &str,
        effort: Option<&str>,
        mode: PermissionMode,
    ) -> Result<Value, String> {
        if let Some(existing) = &launch.resume_id {
            let path = format!("/api/session/{existing}");
            match client.get(&path).await {
                Ok(session) => {
                    let agent = session
                        .get("agent")
                        .and_then(Value::as_str)
                        .unwrap_or(BUILD);
                    let permissions =
                        json!({ "permissions": rules(mode, catalog.permissions(agent)) });
                    client.patch(&path, permissions).await.map_err(refused)?;
                    let (sink, launch, existing) = (sink.clone(), launch.clone(), existing.clone());
                    let _ = sikemux_base::runtime::spawn_blocking_detached(move || {
                        replay(&sink, &launch, &existing)
                    })
                    .await;
                    return Ok(session);
                }
                Err(error) if error.status == Some(404) => {}
                Err(error) => return Err(error.message),
            }
        }
        let mut body = json!({
            "location": { "directory": launch.cwd },
            "agent": BUILD,
            "permissions": rules(mode, catalog.permissions(BUILD)),
        });
        if let (Some(model), Some(body)) = (model_ref(model, effort), body.as_object_mut()) {
            body.insert("model".to_owned(), model);
        }
        if !catalog.offers_mode(BUILD) {
            body.as_object_mut().map(|body| body.remove("agent"));
        }
        client.post("/api/session", body).await.map_err(refused)
    }

    /// Puts the session on the model, effort and mode the chat picked.
    async fn select(&mut self) -> Result<(), String> {
        let model = model_ref(&self.model, self.effort.as_deref())
            .ok_or_else(|| format!("{} names no provider", self.model))?;
        self.driver
            .client
            .post(&self.driver.path("/model"), json!({ "model": model }))
            .await
            .map_err(refused)?;
        self.driver.session.locked().window = self.catalog.window(&self.model);
        Ok(())
    }

    /// Gives the session the permission rules for the chat's mode on the agent it runs.
    async fn put_rules(&self) -> Result<(), String> {
        let rules = rules(self.permission_mode, self.catalog.permissions(&self.mode));
        self.driver
            .client
            .patch(&self.driver.path(""), json!({ "permissions": rules }))
            .await
            .map(drop)
            .map_err(refused)
    }

    async fn read_commands(client: &Client) -> Result<Vec<Value>, String> {
        let listed = client.get("/api/command").await.map_err(refused)?;
        Ok(listed.as_array().cloned().unwrap_or_default())
    }

    /// Where the person's message goes: `/compact` and OpenCode's own commands have routes of
    /// their own, and anything else is a prompt.
    fn request(&self, prompt: &Prompt) -> Result<(&'static str, Value), String> {
        match command_parts(&prompt.text) {
            Some((name, _)) if name.eq_ignore_ascii_case(COMPACT) => Ok(("/compact", json!({}))),
            Some((name, rest)) if self.commands.iter().any(|command| command == name) => {
                Ok(("/command", json!({ "name": name, "text": rest })))
            }
            _ => Ok(("/prompt", prompt_body(prompt, self.driver.shape)?)),
        }
    }
}

/// Tells the chat the saved session it takes up again, as OpenCode would replay it.
fn replay(sink: &Sink, launch: &ChatLaunch, session: &str) {
    let names = server_names(launch);
    let Ok(history) = crate::sessions::history(AgentKind::Opencode, session, &launch.cwd) else {
        return;
    };
    for mut update in history {
        if !crate::server::chat::prompt::drop_for_agent(&mut update) {
            continue;
        }
        as_mcp_call(&mut update, &names);
        sink.update(session, update);
    }
}

/// Shows a saved session before OpenCode starts, as it would replay it.
pub fn replay_saved(
    launch: &ChatLaunch,
    session: &str,
    sink: &super::session::Telling,
) -> Result<(), String> {
    let names = server_names(launch);
    for mut update in crate::sessions::history(AgentKind::Opencode, session, &launch.cwd)? {
        if !crate::server::chat::prompt::drop_for_agent(&mut update) {
            continue;
        }
        as_mcp_call(&mut update, &names);
        sink.update(session, update);
    }
    Ok(())
}

async fn ready(process: &Process, lines: &mut Lines) -> Result<String, String> {
    let started = tokio::time::timeout(READY_WAIT, async {
        tokio::select! {
            biased;
            url = lines.next_with(|line| ready_url(std::str::from_utf8(line).ok()?)) => {
                match url {
                    Some(url) => Ok(url),
                    None => {
                        let error = process.exit_or("OpenCode's server stopped".to_owned()).await;
                        Err(process.start_error(error))
                    }
                }
            }
            exited = process.exited() => Err(process.start_error(exited)),
        }
    })
    .await;
    match started {
        Ok(result) => result,
        Err(_) => Err(process.start_error("OpenCode's server did not start in time".to_owned())),
    }
}

impl Backend for Opencode {
    type Reply = Asked;

    fn supports_compact(&self) -> bool {
        true
    }

    async fn start(
        launch: &ChatLaunch,
        _brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        let password = new_password();
        let gate = start_gate().await;
        let (mut process, _writer, mut lines) = Process::spawn(
            launch,
            SERVE_ARGS.map(str::to_owned),
            server_env(&password).map(|(key, value)| (key.to_owned(), value.to_owned())),
        )?;
        process.stop_gently(std::time::Duration::from_secs(2));
        let url = ready(&process, &mut lines).await?;
        drop(gate);
        let failed = |error: String| process.start_error(error);
        let client = Client::new(url, password, &launch.cwd);
        let routed = launch.model_provider.is_some();
        let (catalog, commands, shape) = tokio::select! {
            result = async {
                let catalog = Catalog::read(
                    &client,
                    launch.model.as_deref(),
                    launch.model_provider.as_deref(),
                )
                .await?;
                let ((), commands, version) = tokio::try_join!(
                    Self::register_tools(&client, launch),
                    Self::read_commands(&client),
                    async { Ok(client.version().await) },
                )?;
                Ok::<_, String>((catalog, commands, Shape::of(version.as_deref())))
            } => result.map_err(failed)?,
            exited = process.exited() => return Err(failed(exited)),
        };
        let model = match (routed, launch.model.as_deref()) {
            (true, Some(wanted)) => catalog.require_model(wanted).map_err(failed)?,
            _ => catalog.model(launch.model.as_deref()),
        };
        let effort = catalog.effort(&model, launch.effort.as_deref());
        let driver = Driver {
            client: client.clone(),
            sink: sink.clone(),
            session: Arc::new(Mutex::new(Session::new(String::new(), launch.cwd.clone()))),
            servers: server_names(launch),
            shape,
        };
        let events = EventTask(driver.follow().await.map_err(failed)?);
        let opened = Self::open(
            &client,
            &sink,
            launch,
            &catalog,
            &model,
            effort.as_deref(),
            launch.permission_mode,
        )
        .await
        .map_err(failed)?;
        let session_id = opened
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| failed("OpenCode opened a session without an id".to_owned()))?
            .to_owned();
        {
            let mut session = driver.session.locked();
            session.id = session_id.clone();
            session.cost = opened.get("cost").and_then(Value::as_f64).unwrap_or(0.0);
            session.titled = opened
                .get("title")
                .and_then(Value::as_str)
                .is_some_and(|title| !title.is_empty());
        }
        sink.withdraw_dialogs(None);
        sink.loaded();
        if launch
            .resume_id
            .as_deref()
            .is_some_and(|old| old != session_id)
            && !(sink.reloading() && !sink.has_answered())
        {
            sink.update(
                &session_id,
                super::super::restart_notice(
                    "OpenCode no longer had this conversation",
                    "It started a new one. The chat above stays, but OpenCode does not remember it.",
                ),
            );
        }
        sink.update(&session_id, offered_commands(&commands));
        let (reading, _) = Reading::start(Quiet, lines);
        let mode = opened
            .get("agent")
            .and_then(Value::as_str)
            .unwrap_or(BUILD)
            .to_owned();
        let mut opencode = Self {
            process,
            reading,
            driver,
            catalog,
            model: model.clone(),
            effort,
            mode,
            commands: commands
                .iter()
                .filter_map(|command| command["name"].as_str().map(str::to_owned))
                .collect(),
            permission_mode: launch.permission_mode,
            events,
        };
        let on = opened.get("model").and_then(read_ref);
        if on
            .as_ref()
            .map(|(on, effort)| (on.as_str(), effort.as_deref()))
            != Some((model.as_str(), opencode.effort.as_deref()))
        {
            if let Err(error) = opencode.select().await {
                eprintln!("sikemux core: OpenCode did not take the chat's model: {error}");
            }
        } else {
            opencode.driver.session.locked().window = opencode.catalog.window(&model);
        }
        let opened = Opened {
            session_id,
            capabilities: Opened::native_capabilities(),
            setup: json!({ "configOptions": opencode.options() }),
        };
        Ok((opencode, opened))
    }

    async fn prompt(&mut self, turn: u64, prompt: Prompt) -> Result<(), String> {
        let (route, body) = self.request(&prompt)?;
        let effects = self.driver.session.locked().send(turn);
        self.driver.apply(effects);
        let sent = self
            .driver
            .client
            .post(&self.driver.path(route), body)
            .await;
        match sent {
            Ok(sent) => self.driver.sent(&prompt, &sent),
            Err(error) => {
                let said = prompt_refused(error).await;
                let effects = self.driver.session.locked().refused(turn, said);
                self.driver.apply(effects);
            }
        }
        Ok(())
    }

    fn steer(
        &mut self,
        prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        let running = self.driver.session.locked().running();
        let body = prompt_body(&prompt, self.driver.shape);
        let driver = self.driver.clone();
        async move {
            if !running {
                return Ok(Steered::PromptRequired);
            }
            let mut body = body?;
            if let Some(body) = body.as_object_mut() {
                body.insert("delivery".to_owned(), json!("steer"));
                body.insert("resume".to_owned(), json!(false));
            }
            let sent = match driver.client.post(&driver.path("/prompt"), body).await {
                Ok(sent) => sent,
                Err(error) => return Err(prompt_refused(error).await),
            };
            driver.sent(&prompt, &sent);
            Ok(Steered::Injected)
        }
    }

    async fn cancel(&mut self) -> Result<(), String> {
        self.driver.session.locked().stop();
        self.driver
            .client
            .post(&self.driver.path("/interrupt"), json!({}))
            .await
            .map(drop)
            .map_err(refused)
    }

    async fn compact(&mut self) -> Result<(), String> {
        {
            let mut session = self.driver.session.locked();
            if session.running() {
                return Err("the chat is working".to_owned());
            }
            if session.compacting() {
                return Ok(());
            }
            session.compact_quietly();
        }
        self.driver
            .client
            .post(&self.driver.path("/compact"), json!({}))
            .await
            .map(drop)
            .map_err(refused)
            .inspect_err(|_| self.driver.session.locked().clear_quiet())
    }

    async fn set_permission_mode(&mut self, mode: PermissionMode) -> Result<(), String> {
        self.permission_mode = mode;
        self.put_rules().await
    }

    async fn set_config(&mut self, config_id: &str, value: &str) -> Result<Value, String> {
        match config_id {
            "model" => {
                self.effort = self.catalog.effort(value, self.effort.as_deref());
                self.model = value.to_owned();
                self.select().await?;
            }
            EFFORT_ID => {
                self.effort = Some(value.to_owned());
                self.select().await?;
            }
            MODE_ID => {
                self.driver
                    .client
                    .post(&self.driver.path("/agent"), json!({ "agent": value }))
                    .await
                    .map_err(refused)?;
                self.mode = value.to_owned();
                self.put_rules().await?;
            }
            _ => return Err(format!("OpenCode has no option {config_id}")),
        }
        Ok(self.options())
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Err("OpenCode runs no background task Sikemux can stop".to_owned())
    }

    /// OpenCode goes back by reverting the session to before the message, which also puts
    /// back the files its turns changed. A message replayed from history goes by OpenCode's id.
    async fn rewind(&mut self, message_id: &str) -> Result<Option<String>, String> {
        let message = {
            let session = self.driver.session.locked();
            session
                .messages
                .get(message_id)
                .cloned()
                .unwrap_or_else(|| message_id.to_owned())
        };
        let client = &self.driver.client;
        client
            .post(
                &self.driver.path("/revert/stage"),
                json!({ "messageID": message, "files": true }),
            )
            .await
            .map_err(refused)?;
        client
            .post(&self.driver.path("/revert/commit"), json!({}))
            .await
            .map(drop)
            .map_err(refused)?;
        Ok(None)
    }

    async fn closed(&self) -> String {
        self.process.ended().await
    }

    fn pid(&self) -> u32 {
        self.process.pid()
    }

    fn exit_watch(&self) -> Option<tokio::sync::watch::Receiver<Option<String>>> {
        Some(self.process.exit_watch())
    }

    async fn stop(self) {
        let Self {
            process,
            reading,
            driver,
            events,
            catalog: _,
            model: _,
            effort: _,
            mode: _,
            commands: _,
            permission_mode: _,
        } = self;
        driver.sink.withdraw_dialogs(None);
        drop(events);
        drop(reading);
        drop(driver);
        process.stop().await;
    }

    async fn release(self) -> Result<(Value, Released), String> {
        let Self {
            process,
            reading,
            driver,
            catalog,
            model,
            effort,
            mode,
            commands,
            permission_mode,
            events,
        } = self;
        drop(events);
        let session = std::mem::take(&mut *driver.session.locked());
        let client = driver.client;
        process::hand_over(process, reading, "OpenCode", |_| Kept {
            url: client.url().to_owned(),
            password: client.password().to_owned(),
            catalog,
            model,
            effort,
            mode,
            commands,
            permission_mode,
            session,
            shape: driver.shape,
        })
        .await
    }

    fn adopt(
        launch: &ChatLaunch,
        sink: Sink,
        state: Value,
        (process, _writer, lines): (Process, Writer, Lines),
    ) -> Result<Self, String> {
        let kept: Kept = serde_json::from_value(state).map_err(|error| error.to_string())?;
        let client = Client::new(kept.url, kept.password, &launch.cwd);
        let driver = Driver {
            client: client.clone(),
            sink,
            session: Arc::new(Mutex::new(kept.session)),
            servers: server_names(launch),
            shape: kept.shape,
        };
        let (reading, _) = Reading::start(Quiet, lines);
        let follower = driver.clone();
        let events = sikemux_base::runtime::spawn_task(async move {
            let Some(mut heard) = follower.reconnect(&[0, 500, 1500]).await else {
                follower
                    .sink
                    .broke("OpenCode's events could not be followed again".to_owned());
                return;
            };
            loop {
                while let Some(event) = heard.recv().await {
                    follower.handle(&event);
                }
                match follower.reconnect(&[200, 1000, 2000]).await {
                    Some(next) => heard = next,
                    None => {
                        follower
                            .sink
                            .broke("OpenCode's event stream disconnected".to_owned());
                        return;
                    }
                }
            }
        });
        Ok(Self {
            process,
            reading,
            driver,
            catalog: kept.catalog,
            model: kept.model,
            effort: kept.effort,
            mode: kept.mode,
            commands: kept.commands,
            permission_mode: kept.permission_mode,
            events: EventTask(events),
        })
    }

    fn answer_dialog(&mut self, id: &str, answer: String, choice: Option<usize>) {
        let step = self
            .driver
            .session
            .locked()
            .answer_dialog(id, &answer, choice);
        match step {
            Some(DialogStep::Next { session, field }) => {
                self.driver.put_dialog(id.to_owned(), session, &field);
            }
            Some(DialogStep::Reply { session, answer }) => {
                self.driver.reply_form(session, id.to_owned(), answer);
            }
            Some(DialogStep::Cancel { session }) => {
                self.driver.cancel_form(session, id.to_owned(), None);
            }
            None => {}
        }
    }

    fn responder(&self, reply: Asked) -> Respond {
        self.driver.responder(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str) -> Prompt {
        Prompt {
            message_id: None,
            text: text.to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            letter: false,
            resent: false,
        }
    }

    #[test]
    fn opencode_1_takes_the_message_under_prompt() {
        let shape = Shape::of(Some("1.18.19"));
        assert_eq!(shape, Shape::Nested);
        assert_eq!(
            prompt_body(&said("hi"), shape).unwrap(),
            json!({ "prompt": { "text": "hi", "files": [] } })
        );
    }

    #[test]
    fn later_or_unknown_versions_take_the_message_at_the_top() {
        assert_eq!(Shape::of(None), Shape::Flat);
        let shape = Shape::of(Some("2.5.1"));
        assert_eq!(shape, Shape::Flat);
        assert_eq!(
            prompt_body(&said("hi"), shape).unwrap(),
            json!({ "text": "hi", "files": [] })
        );
    }

    #[cfg(unix)]
    #[test]
    fn prompt_body_encodes_spaces_percent_narrow_nbsp_and_non_ascii_paths() {
        let paths = vec![
            "/Users/alex/Desktop/Screenshot 2026-12-28 at 23.11.56.png".to_owned(),
            "/Users/alex/Desktop/Screenshot 2026-12-28 at 11.11.56\u{202f}PM.png".to_owned(),
            "/Users/alex/Desktop/Screenshot%20literal.png".to_owned(),
            "/Users/alex/Desktop/café #1 ?v=2.png".to_owned(),
        ];
        let prompt = Prompt {
            paths: paths.clone(),
            ..said("look")
        };
        let body = prompt_body(&prompt, Shape::Flat).unwrap();
        let files = body["files"].as_array().unwrap();
        assert_eq!(files.len(), paths.len());
        assert_eq!(
            files[0]["uri"],
            "file:///Users/alex/Desktop/Screenshot%202026-12-28%20at%2023.11.56.png"
        );
        assert_eq!(
            files[1]["uri"],
            "file:///Users/alex/Desktop/Screenshot%202026-12-28%20at%2011.11.56%E2%80%AFPM.png"
        );
        assert_eq!(
            files[2]["uri"],
            "file:///Users/alex/Desktop/Screenshot%2520literal.png"
        );
        for (file, raw) in files.iter().zip(&paths) {
            let uri = file["uri"].as_str().unwrap();
            let decoded = url::Url::parse(uri).unwrap().to_file_path().unwrap();
            assert_eq!(decoded, std::path::PathBuf::from(raw));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn explain_unreadable_attachment_decodes_missing_file_urls() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "Screenshot 2026-12-28 at 23.11.56.png",
            "Screenshot 2026-12-28 at 11.11.56\u{202f}PM.png",
            "Screenshot%20literal.png",
            "café #1 ?v=2.png",
        ] {
            let missing = dir.path().join(name);
            let uri = url::Url::from_file_path(&missing).unwrap();
            let raw = format!("Unable to read attachment: {uri}");
            let explained = explain_unreadable_attachment(&raw).await.unwrap();
            assert!(
                explained.contains(&missing.display().to_string()),
                "expected decoded path {} in {explained}",
                missing.display()
            );
            assert!(explained.contains("no longer exists"));
        }
        // Malformed file:// URIs carrying unencoded ? or # must not probe a truncated path.
        let truncated = dir.path().join("truncated");
        let base_uri = url::Url::from_file_path(&truncated).unwrap();
        assert_eq!(
            explain_unreadable_attachment(&format!("Unable to read attachment: {base_uri}?v=2"))
                .await,
            None
        );
        assert_eq!(
            explain_unreadable_attachment(&format!("Unable to read attachment: {base_uri}#1"))
                .await,
            None
        );
        assert_eq!(
            explain_unreadable_attachment("Some other error").await,
            None
        );
        assert_eq!(
            explain_unreadable_attachment("Unable to read attachment: /raw/path.png").await,
            None
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn probe_read_error_skips_non_regular_fifo() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe.fifo");
        let c_path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: `c_path` is a valid NUL-terminated path for `mkfifo`.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);

        assert!(probe_read_error(&fifo).is_none());
        let uri = url::Url::from_file_path(&fifo).unwrap();
        assert_eq!(
            explain_unreadable_attachment(&format!("Unable to read attachment: {uri}")).await,
            None
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn explain_unreadable_path_guides_macos_tcc_on_eperm() {
        let path =
            std::path::Path::new("/Users/alex/Desktop/Screenshot 2026-12-28 at 23.11.56.png");
        let explained =
            explain_unreadable_path(path, std::io::Error::from_raw_os_error(libc::EPERM)).unwrap();
        assert!(explained.contains("Sikemux Core"));
        assert!(explained.contains("Files and Folders"));
        assert!(explained.contains(&path.display().to_string()));
    }

    #[test]
    fn opencode_permission_rules_gate_wait_and_call_in_non_bypass_modes() {
        let base = vec![json!({ "action": "*", "resource": "*", "effect": "allow" })];
        for mode in [PermissionMode::WorkspaceWrite, PermissionMode::Auto] {
            let list = rules(mode, &base);
            let arr = list.as_array().expect("rules array");
            for action in [
                "sikemux-tools_wait",
                "sikemux-tools_call",
                "sikemux-tools_process_start",
                "sikemux-tools_wait_schedule",
            ] {
                assert!(
                    arr.iter()
                        .any(|rule| { rule["action"] == action && rule["effect"] == "ask" }),
                    "{mode:?} must gate {action} with effect=ask: {list}"
                );
            }
        }
        let bypass = rules(PermissionMode::Bypass, &base);
        let arr = bypass.as_array().expect("bypass rules array");
        assert!(
            arr.iter().all(|rule| rule["effect"] != "ask"),
            "bypass mode must not keep ask rules: {bypass}"
        );
    }
}
