//! Codex, spoken to over its app server: JSON-RPC, one message per line, on
//! `codex app-server`'s standard input and output. Every thread item comes out
//! as the session updates the other agents send for the same work.

mod approvals;
mod commands;
mod config;
mod history;
mod items;
mod notifications;
mod running;
mod state;
mod subagents;

use sikemux_fold::UpdateKind;
use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::sync::Locked;

use crate::acp::pickers;
use crate::launch::PermissionMode;
use sikemux_wire::protocol::ChatLaunch;

use super::super::feed::Reach;
use super::super::Respond;
use super::file_link;
use super::models::Models;
use super::parts::{parts, picture, Part};
use super::pending::{Answered, Purpose};
use super::predict;
use super::process::{Lines, Process, Reading, Released, Writer};
use super::rpc::Rpc;
use super::rpc_driver::{self, RpcAgent};
use super::servers;
use super::session::{self, Backend, Opened, Prompt, Sink, Steered};
use crate::sessions::for_agent::context_text;
use approvals::Question;
use commands::Command;
use running::Left;
use state::{user_input_told, Reply, Session};

type Driver = rpc_driver::Driver<Session>;

impl RpcAgent for Session {
    type Reply = Asked;

    const TURN_ENDED: &'static [&'static str] = &["no active turn", "expected active turn"];

    fn addressed(id: &str) -> Value {
        json!({ "threadId": id })
    }

    fn turn_id_in(answer: &Value) -> Option<&str> {
        answer
            .get("turn")
            .and_then(|turn| turn.get("id"))
            .and_then(Value::as_str)
    }

    fn carry_out(driver: &Driver, own: state::Own) {
        match own {
            state::Own::WatchReconnect {
                turn_id,
                generation,
                after,
            } => {
                let watch_driver = driver.clone();
                let handle = sikemux_base::runtime::spawn_task(async move {
                    tokio::time::sleep(after).await;
                    let effects = watch_driver
                        .session
                        .locked()
                        .reconnect_timed_out(&turn_id, generation);
                    if !effects.is_empty() {
                        watch_driver.apply(effects);
                    }
                })
                .abort_handle();
                driver.session.locked().set_watchdog(generation, handle);
            }
        }
    }

    fn notification(driver: &Driver, method: &str, params: Value) {
        if method == "account/rateLimits/updated" {
            driver
                .sink
                .plan_limits(crate::agent_accounts::usage::codex_live(&params));
            return;
        }
        let effects = driver.session.locked().handle(method, &params);
        driver.apply(effects);
    }

    fn request(driver: &Driver, id: Value, method: &str, params: &Value) {
        let reply = driver.session.locked().question(method, params);
        match reply {
            Reply::Answer(answer) => driver.rpc.respond(id, answer),
            Reply::PutQuestion => {
                let told = driver.sink.question(params);
                driver.rpc.respond(id, user_input_told(params, &told));
            }
            Reply::Refuse => driver
                .rpc
                .refuse(id, &format!("Sikemux does not handle {method}")),
            Reply::Ask(question) => {
                let reply = Asked { id, question };
                let request = reply.question.request.clone();
                driver
                    .sink
                    .ask(request, reply, |reply| driver.responder(reply));
            }
        }
    }

    fn end_left_running(driver: &Driver, turn_id: &str) {
        let left = driver.session.locked().running.interrupted(turn_id);
        for left in left {
            match left {
                Left::Command(params) => drop(
                    driver
                        .rpc
                        .start("thread/backgroundTerminals/terminate", params),
                ),
                Left::Subagent(turn, params) => drop(driver.rpc.send_for(
                    "turn/interrupt",
                    params,
                    Purpose::Interrupt(turn),
                )),
            }
        }
    }

    fn purpose_answered(_: &Driver, _: Purpose, _: Answered) {}

    fn decide(driver: &Driver, reply: Asked, chosen: Option<String>) {
        let Asked { id, question } = reply;
        if let Some(call) = question
            .resumes
            .as_ref()
            .filter(|_| question.allows(chosen.as_deref()))
        {
            let session = question
                .request
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            driver.sink.update(
                session,
                json!({ "sessionUpdate": UpdateKind::ToolCallUpdate, "toolCallId": call, "status": "in_progress" }),
            );
        }
        driver.rpc.respond(id, question.answer(chosen.as_deref()));
    }
}

#[derive(Serialize, Deserialize)]
pub struct Asked {
    id: Value,
    question: Question,
}

/// What a Codex chat knows of its session, as it hands it to a core that
/// takes it over.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    thread_id: String,
    cwd: String,
    models: Models,
    model: String,
    effort: Option<String>,
    /// The faster tier turns run on, or none for the model's usual speed.
    speed: Option<String>,
    mode: PermissionMode,
    account: Value,
    servers: Vec<String>,
}

pub struct Codex {
    process: Process,
    driver: Driver,
    reading: Reading<Driver>,
    kept: Kept,
}

/// The models Codex offers, asked of a short-lived app server with no thread.
pub async fn read_options(
    command: sikemux_process::command::AsyncCommand,
) -> Result<Value, String> {
    let params = json!({ "cursor": null, "limit": null, "includeHidden": false });
    let listed = crate::agent_accounts::usage::codex_ask_with_timeout(
        command,
        "model/list",
        params,
        "models",
        crate::agent_accounts::usage::MODEL_LOOKUP_TIMEOUT,
    )
    .await?;
    let models = config::models(
        listed
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    );
    let model = models.default_model().ok_or("Codex named no models")?;
    let effort = models.effort_for(&model, None);
    Ok(models.options("Codex", &model, effort.as_deref()))
}

async fn list_models(rpc: &Rpc) -> Result<Models, String> {
    let pages = rpc
        .pages(
            "model/list",
            |cursor| json!({ "cursor": cursor, "limit": null, "includeHidden": false }),
        )
        .await?;
    Ok(config::models(data(pages)))
}

async fn list_turns(rpc: &Rpc, thread_id: &str) -> Result<Vec<Value>, String> {
    let pages = rpc
        .pages("thread/turns/list", |cursor| {
            json!({
                "threadId": thread_id,
                "cursor": cursor,
                "itemsView": "full",
                "sortDirection": "asc",
            })
        })
        .await?;
    Ok(data(pages))
}

/// Whether Codex refused to resume a thread because it has no such thread any more.
fn thread_gone(error: &str) -> bool {
    let error = error.to_lowercase();
    error.contains("thread")
        && [
            "not found",
            "unknown thread",
            "no such thread",
            "does not exist",
            "missing thread",
            "no rollout",
        ]
        .iter()
        .any(|said| error.contains(said))
}

/// Whether Codex refused to resume a thread because another process still holds its writer lock.
fn thread_active_writer(error: &str) -> bool {
    let error = error.to_lowercase();
    error.contains("already has an active writer") || error.contains("thread-store conflict")
}

/// Waits between `thread/resume` retries while a previous Codex process releases its writer lock.
const RESUME_LOCK_DELAYS: &[std::time::Duration] = &[
    std::time::Duration::from_millis(150),
    std::time::Duration::from_millis(300),
    std::time::Duration::from_millis(600),
    std::time::Duration::from_millis(1000),
    std::time::Duration::from_millis(1500),
];

async fn resume_thread(
    rpc: &Rpc,
    params: &Value,
    delays: &[std::time::Duration],
) -> Result<Value, String> {
    let mut attempt = 0;
    loop {
        match rpc.request("thread/resume", params.clone()).await {
            Ok(opened) => return Ok(opened),
            Err(error) if thread_active_writer(&error) => {
                let Some(&wait) = delays.get(attempt) else {
                    return Err(error);
                };
                attempt += 1;
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
            }
            Err(error) => return Err(error),
        }
    }
}

async fn turns_page(
    rpc: &Rpc,
    thread_id: &str,
    cursor: &Value,
) -> Result<(Vec<Value>, Option<String>), String> {
    let mut page = rpc
        .request(
            "thread/turns/list",
            json!({
                "threadId": thread_id,
                "cursor": cursor,
                "itemsView": "full",
                "sortDirection": "desc",
            }),
        )
        .await?;
    let mut listed = match page.get_mut("data").map(Value::take) {
        Some(Value::Array(listed)) => listed,
        _ => Vec::new(),
    };
    listed.reverse();
    let next = page
        .get("nextCursor")
        .and_then(Value::as_str)
        .filter(|next| cursor != *next)
        .map(str::to_owned);
    Ok((listed, next))
}

fn block_on<T: Send + 'static>(
    handle: &tokio::runtime::Handle,
    future: impl std::future::Future<Output = T> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    handle.spawn(async move {
        let _ = tx.send(future.await);
    });
    let wait = || {
        rx.recv()
            .map_err(|_| "The chat closed while loading earlier turns".to_owned())
    };
    match tokio::runtime::Handle::try_current() {
        Ok(current) if current.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(wait)
        }
        _ => wait(),
    }
}

/// The turns of `thread_id` after `latest`, oldest first, read from the newest back; none when
/// the thread no longer holds `latest`.
async fn turns_since(rpc: &Rpc, thread_id: &str, latest: &str) -> Result<Vec<Value>, String> {
    let mut newer = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let mut page = rpc
            .request(
                "thread/turns/list",
                json!({
                    "threadId": thread_id,
                    "cursor": cursor,
                    "itemsView": "full",
                    "sortDirection": "desc",
                }),
            )
            .await?;
        let listed = match page.get_mut("data").map(Value::take) {
            Some(Value::Array(listed)) => listed,
            _ => Vec::new(),
        };
        for turn in listed {
            if turn.get("id").is_some_and(|id| id == latest) {
                newer.reverse();
                return Ok(newer);
            }
            newer.push(turn);
        }
        match page
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|next| cursor != *next)
        {
            Some(next) => cursor = next.into(),
            None => return Ok(Vec::new()),
        }
    }
}

/// What each page listed, in order.
fn data(pages: Vec<Value>) -> Vec<Value> {
    pages
        .into_iter()
        .flat_map(|mut page| match page.get_mut("data").map(Value::take) {
            Some(Value::Array(listed)) => listed,
            _ => Vec::new(),
        })
        .collect()
}

/// The turns of every subagent thread a history started, and theirs.
async fn subagent_histories(rpc: &Rpc, turns: &[Value]) -> HashMap<String, Vec<Value>> {
    let read = |thread: String| async move {
        list_turns(rpc, &thread).await.unwrap_or_else(|error| {
            eprintln!("sikemux core: Codex subagent history {thread} could not be read: {error}");
            Vec::new()
        })
    };
    session::subagent_histories(
        history::subagent_threads(turns),
        read,
        history::subagent_threads,
    )
    .await
}

/// Codex's input for the prompt, with attached pictures handed over as
/// pictures when the model reads them.
fn input(parts: Vec<Part>, images: bool) -> Vec<Value> {
    let text = |text: String| json!({ "type": "text", "text": text, "text_elements": [] });
    parts
        .into_iter()
        .map(|part| match part {
            Part::Text(said) => text(said),
            Part::File { name, uri } => match picture(&uri).filter(|_| images) {
                Some(path) => json!({ "type": "localImage", "path": path }),
                None => text(file_link(Some(&name), &uri)),
            },
            Part::Context { uri, text: body } => text(format!(
                "{}\n{}",
                file_link(None, &uri),
                context_text(&uri, &body)
            )),
        })
        .collect()
}

impl Codex {
    fn options(&self) -> Value {
        let kept = &self.kept;
        let mut options = kept
            .models
            .options("Codex", &kept.model, kept.effort.as_deref());
        if let (Some(rows), Some(speed)) = (
            options.as_array_mut(),
            kept.models.speed_option(&kept.model, kept.speed.as_deref()),
        ) {
            rows.push(speed);
        }
        options
    }

    fn prompt_input(&self, prompt: &Prompt) -> Result<Vec<Value>, String> {
        Ok(input(
            parts(prompt)?,
            self.kept.models.takes_images(&self.kept.model),
        ))
    }

    async fn send_turn(
        &self,
        turn: u64,
        prompt: &Prompt,
        method: &str,
        params: Value,
    ) -> Result<(), String> {
        self.driver
            .send_turn(turn, prompt, None, method, params)
            .await
    }

    async fn command(&self, turn: u64, prompt: &Prompt, command: Command) -> Result<(), String> {
        let rpc = &self.driver.rpc;
        let thread = json!(self.kept.thread_id);
        match command {
            Command::Compact => {
                return self
                    .send_turn(
                        turn,
                        prompt,
                        "thread/compact/start",
                        json!({ "threadId": thread }),
                    )
                    .await;
            }
            Command::Review(target) => {
                let params = json!({ "threadId": thread, "target": target, "delivery": "inline" });
                return self.send_turn(turn, prompt, "review/start", params).await;
            }
            Command::Rename(name) => {
                rpc.request(
                    "thread/name/set",
                    json!({ "threadId": thread, "name": name }),
                )
                .await?;
            }
            Command::Skills => {
                let skills = rpc
                    .request("skills/list", json!({ "cwds": [self.kept.cwd] }))
                    .await?;
                self.driver.say(&commands::skills_text(&skills));
            }
            Command::Mcp => {
                let statuses = rpc
                    .request("mcpServerStatus/list", json!({ "threadId": thread }))
                    .await?;
                let statuses = statuses
                    .get("data")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                self.driver
                    .say(&commands::servers_text(&statuses, &self.kept.servers));
            }
            Command::Status => {
                let token_usage = self.driver.session.locked().token_usage.clone();
                self.driver.say(&commands::status_text(&commands::Status {
                    model: &self.kept.model,
                    cwd: &self.kept.cwd,
                    approval: config::approval_policy(self.kept.mode),
                    sandbox: config::sandbox_name(self.kept.mode),
                    account: &self.kept.account,
                    session: &self.kept.thread_id,
                    token_usage: token_usage.as_ref(),
                }));
            }
            Command::Usage(text) => self.driver.say(&text),
        }
        self.driver.answered(turn);
        Ok(())
    }

    /// Tells the chat what the resumed thread holds that it does not show yet: the whole of
    /// it, or for a chat whose history already holds it, only the turns past the one the
    /// history reaches.
    async fn replay_history(&self, thread: &Value) -> Result<(), String> {
        let rpc = &self.driver.rpc;
        let sink = &self.driver.sink;
        let thread_id = &self.kept.thread_id;
        let mut earlier_cursor = None;
        let turns = if sink.reloading() {
            self.driver.session.locked().turns.titled = true;
            let Some(Reach::Turn(latest)) = sink.reach(thread_id) else {
                return Ok(());
            };
            let turns = turns_since(rpc, thread_id, &latest).await?;
            if turns.is_empty() {
                return Ok(());
            }
            sink.loaded();
            turns
        } else {
            let (turns, next) = turns_page(rpc, thread_id, &Value::Null).await?;
            if next.is_some() {
                sink.leave_room();
            }
            let title = if next.is_some() {
                thread["name"]
                    .as_str()
                    .and_then(history::title)
                    .or_else(|| thread["preview"].as_str().and_then(history::title))
                    .or_else(|| history::thread_title(thread, &turns))
            } else {
                history::thread_title(thread, &turns)
            };
            if let Some(title) = title {
                sink.update(thread_id, sikemux_fold::update::session_title(&title));
                self.driver.session.locked().turns.titled = true;
            }
            earlier_cursor = next;
            turns
        };
        let children = subagent_histories(rpc, &turns).await;
        let mut out = Vec::new();
        history::replay(
            &self.kept.thread_id,
            &turns,
            &children,
            &items::read_file,
            &mut out,
        );
        for (session, update) in out {
            sink.update(&session, update);
        }
        self.driver
            .session
            .locked()
            .turns
            .message_turns
            .extend(history::message_turns(&turns));
        if let Some(latest) = turns.last().and_then(|turn| turn["id"].as_str()) {
            sink.reached(thread_id, Reach::Turn(latest.to_owned()));
        }
        if let Some(cursor) = earlier_cursor {
            let rpc = rpc.clone();
            let thread_id = thread_id.clone();
            let handle = tokio::runtime::Handle::current();
            let mut next_cursor = Some(cursor);
            sink.tell_earlier(Box::new(move || loop {
                let Some(cur) = next_cursor.take() else {
                    return Ok(None);
                };
                let rpc = rpc.clone();
                let id = thread_id.clone();
                let (turns, next, children) = block_on(&handle, async move {
                    let (turns, next) = turns_page(&rpc, &id, &Value::String(cur)).await?;
                    let children = subagent_histories(&rpc, &turns).await;
                    Ok::<_, String>((turns, next, children))
                })??;
                next_cursor = next;
                let mut out = Vec::new();
                history::replay(&thread_id, &turns, &children, &items::read_file, &mut out);
                if !out.is_empty() {
                    return Ok(Some(out));
                }
            }));
        }
        Ok(())
    }

    /// The turn the app's message `message_id` began, looked for in the thread's history from
    /// its newest turn back when this run of Codex did not see it.
    async fn turn_of(&self, message_id: &str) -> Result<String, String> {
        if let Some(turn) = self
            .driver
            .session
            .locked()
            .turns
            .message_turns
            .get(message_id)
        {
            return Ok(turn.clone());
        }
        let mut cursor = Value::Null;
        loop {
            let page = self
                .driver
                .rpc
                .request(
                    "thread/turns/list",
                    json!({
                        "threadId": self.kept.thread_id,
                        "cursor": cursor,
                        "itemsView": "full",
                        "sortDirection": "desc",
                    }),
                )
                .await?;
            let listed = page
                .get("data")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if listed.iter().any(|turn| turn["id"] == message_id) {
                return Ok(message_id.to_owned());
            }
            if let Some(turn) = history::message_turns(&listed).remove(message_id) {
                return Ok(turn);
            }
            match page
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|next| cursor != *next)
            {
                Some(next) => cursor = next.into(),
                None => return Ok(message_id.to_owned()),
            }
        }
    }

    async fn offer_commands(&self) {
        let skills = self
            .driver
            .rpc
            .request("skills/list", json!({ "cwds": [self.kept.cwd] }))
            .await
            .unwrap_or(Value::Null);
        self.driver.sink.update(
            &self.kept.thread_id,
            json!({
                "sessionUpdate": UpdateKind::AvailableCommandsUpdate,
                "availableCommands": commands::available(&skills),
            }),
        );
    }
}

impl Backend for Codex {
    type Reply = Asked;

    const INSTRUCTIONS: bool = true;

    const EFFORT_MID_TURN: bool = true;

    async fn compact(&mut self) -> Result<(), String> {
        Err("Codex cannot compact quietly".to_owned())
    }

    async fn start(
        launch: &ChatLaunch,
        brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        let mode = launch.permission_mode;
        let (process, writer, lines) = Process::spawn(
            launch,
            ["app-server".to_owned()],
            Vec::<(String, String)>::new(),
        )?;
        let rpc = Rpc::new(writer, false);
        let driver = Driver::new(rpc.clone(), sink, Session::default());
        let (reading, _) = Reading::start(driver.clone(), lines);
        let failed = |error: String| process.start_error(error);

        let initialized = rpc
            .request("initialize", crate::sessions::codex::initialize_params())
            .await
            .map_err(failed)?;
        // Codex names itself as `<client>/<its version> (<system>) …`.
        let version = initialized
            .get("userAgent")
            .and_then(Value::as_str)
            .and_then(|agent| agent.split_once('/'))
            .and_then(|(_, rest)| rest.split_whitespace().next());
        if let Some(version) = version {
            driver.sink.cli_version(version);
        }
        rpc.notify("initialized", Value::Null).map_err(failed)?;
        if let Some(library) = launch.env.get(crate::skills::LIBRARY_ENV) {
            let added = rpc
                .request("skills/extraRoots/set", json!({ "extraRoots": [library] }))
                .await;
            if let Err(error) = added {
                eprintln!("Sikemux skills are unavailable to this Codex chat: {error}");
            }
        }
        let account = rpc
            .request("account/read", json!({ "refreshToken": false }))
            .await
            .map(|read| read.get("account").cloned().unwrap_or(Value::Null))
            .unwrap_or(Value::Null);
        let models = if launch.model_provider.is_some() {
            Models {
                listed: Vec::new(),
                takes_unlisted: true,
            }
        } else {
            list_models(&rpc).await.map_err(failed)?
        };

        let cwd = launch.cwd.to_string_lossy().into_owned();
        let read = rpc
            .request("config/read", json!({ "includeLayers": true, "cwd": cwd }))
            .await
            .ok();
        let configured = read
            .as_ref()
            .map(config::configured_servers)
            .unwrap_or_default();
        let tools = servers::tool_servers(launch);
        let sikemux_lines: &[&str] = if servers::offers_sikemux_tools(&tools) {
            crate::server::gestures::prompt_lines(driver.sink.gifs_enabled())
        } else {
            &[]
        };
        let lines: Vec<&str> = sikemux_lines.iter().copied().chain(brief).collect();
        let instructions = read
            .as_ref()
            .filter(|_| !lines.is_empty())
            .map(|read| config::developer_instructions(read, &lines.join("\n\n")));
        let session_config = config::session_config(&cwd, &tools, &configured);
        let servers: Vec<String> = session_config
            .get("mcp_servers")
            .and_then(Value::as_object)
            .map(|servers| servers.keys().cloned().collect())
            .unwrap_or_default();
        let start_thread = || {
            let mut params = json!({ "cwd": cwd, "config": session_config });
            if let (Some(instructions), Some(fields)) = (&instructions, params.as_object_mut()) {
                fields.insert(
                    "developerInstructions".to_owned(),
                    instructions.as_str().into(),
                );
            }
            rpc.request("thread/start", params)
        };
        let mut lost = false;
        let opened = match &launch.resume_id {
            Some(thread_id) => {
                let mut params = json!({ "threadId": thread_id, "cwd": cwd, "config": session_config, "excludeTurns": true });
                if let (Some(instructions), Some(fields)) = (&instructions, params.as_object_mut())
                {
                    fields.insert(
                        "developerInstructions".to_owned(),
                        instructions.as_str().into(),
                    );
                }
                let resumed = resume_thread(&rpc, &params, RESUME_LOCK_DELAYS).await;
                match resumed {
                    Err(error) if thread_gone(&error) => {
                        lost = true;
                        start_thread().await
                    }
                    resumed => resumed,
                }
            }
            None => start_thread().await,
        }
        .map_err(failed)?;
        let thread = opened.get("thread").unwrap_or(&Value::Null);
        let thread_id = thread["id"]
            .as_str()
            .ok_or("Codex opened a thread without an id")?
            .to_owned();
        {
            let mut session = driver.session.locked();
            *session = Session::new(thread_id.clone());
            session.base_url = config::base_url(read.as_ref(), &launch.env);
            session.turns.titled = thread["name"].as_str().and_then(history::title).is_some();
            session.starting_servers = servers.iter().cloned().collect();
        }

        let model = launch
            .model
            .clone()
            .filter(|model| models.offers(model))
            .or_else(|| {
                opened
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .or_else(|| models.default_model())
            .unwrap_or_default();
        let wanted = launch
            .effort
            .clone()
            .filter(|effort| models.supports_effort(&model, effort))
            .or_else(|| {
                opened
                    .get("reasoningEffort")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        let effort = models.effort_for(&model, wanted.as_deref());

        let codex = Self {
            process,
            driver,
            reading,
            kept: Kept {
                thread_id: thread_id.clone(),
                cwd,
                models,
                model,
                effort,
                speed: None,
                mode,
                account,
                servers,
            },
        };
        if lost {
            codex.driver.sink.loaded();
            codex.driver.sink.update(
                &codex.kept.thread_id,
                super::super::restart_notice(
                    "Codex no longer had this conversation",
                    "It started a new one. The chat above stays, but Codex does not remember it.",
                ),
            );
        } else if launch.resume_id.is_some() {
            codex.replay_history(thread).await?;
        }
        codex.offer_commands().await;
        let opened = Opened {
            session_id: thread_id,
            capabilities: Opened::native_capabilities(),
            setup: json!({
                "configOptions": codex.options(),
            }),
        };
        Ok((codex, opened))
    }

    async fn prompt(&mut self, turn: u64, prompt: Prompt) -> Result<(), String> {
        let input = self.prompt_input(&prompt)?;
        if let Some(command) = commands::parse(&prompt.text) {
            return self.command(turn, &prompt, command).await;
        }
        let summary = if self
            .kept
            .account
            .get("type")
            .is_some_and(|kind| kind == "apiKey")
            || !self.kept.models.reasons(&self.kept.model)
        {
            "none"
        } else {
            "auto"
        };
        let params = json!({
            "threadId": self.kept.thread_id,
            "input": input,
            "approvalPolicy": config::approval_policy(self.kept.mode),
            "approvalsReviewer": config::approvals_reviewer(self.kept.mode),
            "sandboxPolicy": config::sandbox_policy(self.kept.mode),
            "model": self.kept.model,
            "effort": self.kept.effort,
            "summary": summary,
            "serviceTier": self.kept.speed,
            "clientUserMessageId": prompt.message_id,
        });
        self.send_turn(turn, &prompt, "turn/start", params).await
    }

    fn steer(
        &mut self,
        prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        Driver::steered(
            self.driver
                .send_steer(&prompt, || self.prompt_input(&prompt)),
        )
    }

    async fn cancel(&mut self) -> Result<(), String> {
        self.driver.cancel();
        Ok(())
    }

    async fn set_permission_mode(&mut self, mode: PermissionMode) -> Result<(), String> {
        self.kept.mode = mode;
        Ok(())
    }

    async fn set_config(&mut self, config_id: &str, value: &str) -> Result<Value, String> {
        match config_id {
            "model" => {
                if !self.kept.models.offers(value) {
                    return Err(format!("Codex does not offer the model {value}"));
                }
                self.kept.model = value.to_owned();
                self.kept.effort = self
                    .kept
                    .models
                    .effort_for(value, self.kept.effort.as_deref());
                let speed = self.kept.speed.take();
                self.kept.speed = speed.filter(|speed| self.kept.models.offers_speed(value, speed));
            }
            "reasoning_effort" => {
                if !self.kept.models.supports_effort(&self.kept.model, value) {
                    return Err(format!(
                        "{} does not offer the effort {value}",
                        self.kept.model
                    ));
                }
                self.kept.effort = Some(value.to_owned());
            }
            "speed" => {
                self.kept.speed = match value {
                    pickers::STANDARD => None,
                    _ if self.kept.models.offers_speed(&self.kept.model, value) => {
                        Some(value.to_owned())
                    }
                    _ => {
                        return Err(format!(
                            "{} does not offer the speed {value}",
                            self.kept.model
                        ))
                    }
                };
            }
            _ => return Err(format!("Codex has no option {config_id}")),
        }
        Ok(self.options())
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Err("Codex has no background tasks to stop".into())
    }

    async fn rewind(&mut self, message_id: &str) -> Result<Option<String>, String> {
        let turn_id = self.turn_of(message_id).await?;
        self.driver
            .rpc
            .request(
                "thread/revert",
                json!({ "threadId": self.kept.thread_id, "beforeTurnId": turn_id }),
            )
            .await?;
        self.driver.session.locked().turns.rewound(&turn_id);
        Ok(None)
    }

    /// Codex releases without `thread/sample` refuse it, and nothing is shown.
    fn suggest(&mut self) {
        let Some(turn) = self.driver.session.locked().latest_turn.clone() else {
            return;
        };
        let driver = self.driver.clone();
        sikemux_base::runtime::spawn_task(async move {
            let thread = driver.session_id();
            let params = json!({
                "threadId": thread,
                "expectedTurnId": turn,
                "prompt": predict::QUESTION,
                "effort": "low",
            });
            let Ok(answer) = driver.rpc.request("thread/sample", params).await else {
                return;
            };
            if driver.session.locked().latest_turn.as_ref() != Some(&turn) {
                return;
            }
            let said = answer.get("text").and_then(Value::as_str);
            if let Some(message) = said.and_then(predict::message) {
                driver
                    .sink
                    .update(&thread, sikemux_fold::update::prompt_suggestion(message));
            }
        });
    }

    async fn closed(&self) -> String {
        self.process.ended().await
    }

    fn reach(&self) -> Option<Reach> {
        self.driver
            .session
            .locked()
            .latest_turn
            .clone()
            .map(Reach::Turn)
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
            driver,
            reading,
            kept: _,
        } = self;
        driver.session.locked().clear_reconnect();
        drop(reading);
        drop(driver);
        process.stop().await;
    }

    async fn release(self) -> Result<(Value, Released), String> {
        let Self {
            process,
            driver,
            reading,
            kept,
        } = self;
        driver.session.locked().clear_reconnect();
        Driver::release(process, reading, kept).await
    }

    fn adopt(
        _launch: &ChatLaunch,
        sink: Sink,
        state: Value,
        (process, writer, lines): (Process, Writer, Lines),
    ) -> Result<Self, String> {
        let (driver, reading, kept) = Driver::adopt(sink, state, writer, lines)?;
        Ok(Self {
            process,
            driver,
            reading,
            kept,
        })
    }

    fn responder(&self, reply: Asked) -> Respond {
        self.driver.responder(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    const PICTURE: (&str, &str) = ("file:///w/shot.PNG", "/w/shot.PNG");
    #[cfg(windows)]
    const PICTURE: (&str, &str) = ("file:///C:/w/shot.PNG", r"C:\w\shot.PNG");

    #[test]
    fn prompt_parts_become_codex_input() {
        let parts = || {
            vec![
                Part::Text("look".into()),
                Part::Context {
                    uri: "https://github.com/o/r/issues/1".into(),
                    text: "Issue".into(),
                },
                Part::File {
                    name: "a.txt".into(),
                    uri: "file:///w/a.txt".into(),
                },
                Part::File {
                    name: "shot.PNG".into(),
                    uri: PICTURE.0.into(),
                },
            ]
        };
        let said = input(parts(), true);
        assert_eq!(
            said[0],
            json!({ "type": "text", "text": "look", "text_elements": [] })
        );
        assert_eq!(
            said[1]["text"],
            "https://github.com/o/r/issues/1\n<context ref=\"https://github.com/o/r/issues/1\">\nIssue\n</context>"
        );
        assert_eq!(said[2]["text"], "[@a.txt](file:///w/a.txt)");
        assert_eq!(said[3], json!({ "type": "localImage", "path": PICTURE.1 }));
        assert_eq!(
            input(parts(), false)[3]["text"],
            format!("[@shot.PNG]({})", PICTURE.0)
        );
    }

    #[tokio::test]
    async fn reconnect_watchdog_aborts_silent_stuck_turn_and_cancels_on_progress() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        use sikemux_view::chat::{SignInMethod, StopReason};
        use sikemux_view::questions::QuestionChoice;

        use super::super::super::feed::{Earlier, Reach};
        use super::super::session::{SinkPort, Telling, Told, TurnEnd};
        use crate::acp::failure::FailureKind;
        use crate::agent_accounts::usage::UsageWindow;
        use crate::server::activity_log::{Compaction, ModelCall};

        struct DummyTold;
        impl Told for DummyTold {
            fn update(&self, _: &str, _: Value) {}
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
            fn tell_earlier(&self, _: Earlier) {}
            fn reached(&self, _: &str, _: Reach) {}
            fn rotates(&self) -> bool {
                false
            }
            fn spawned_worker(&self) -> bool {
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
            fn context_window(&self, _: u64) {}
            fn compacted(&self, _: u64) {}
            fn session_used(&self, _: Vec<ModelCall>, _: Vec<Compaction>) {}
        }

        struct RecordingPort {
            telling: DummyTold,
            ended: Mutex<Vec<(u64, TurnEnd)>>,
        }

        impl SinkPort for RecordingPort {
            fn has_answered(&self) -> bool {
                false
            }
            fn running(&self) -> bool {
                true
            }
            fn account_moved(&self) -> bool {
                false
            }
            fn cli_version(&self, _: &str) {}
            fn plan_limits(&self, _: Vec<UsageWindow>) {}
            fn work_started(&self) {}
            fn work_ended(&self, _: StopReason) {}
            fn end_turn(&self, turn: u64, end: TurnEnd) {
                self.ended.lock().unwrap().push((turn, end));
            }
            fn letter_unread(&self, _: String) {}
            fn question(&self, _: &Value) -> String {
                String::new()
            }
            fn ask_dialog(
                &self,
                _: String,
                _: &str,
                _: &str,
                _: Vec<QuestionChoice>,
            ) -> Result<(), String> {
                Ok(())
            }
            fn withdraw_dialogs(&self, _: Option<&str>) {}
            fn withdraw_permission(&self, _: &str) {}
            fn prompted(&self, _: &str, _: &[String], _: bool) {}
            fn error_text(&self, _: String) {}
            fn needs_sign_in(&self, _: Vec<SignInMethod>) {}
            fn broke(&self, _: String) {}
            fn approves(&self) -> bool {
                false
            }
            fn auto_mode(&self) -> bool {
                false
            }
            fn evaluate_auto(&self, _: Value, _: Value, respond: Respond) {
                respond(None);
            }
            fn hold(&self, _: Value, _: Value, respond: Respond) {
                respond(None);
            }
            fn telling(&self) -> &Telling {
                &self.telling
            }
        }

        let (writer, mut sent) = Writer::test_pipe();
        let port = Arc::new(RecordingPort {
            telling: DummyTold,
            ended: Mutex::new(Vec::new()),
        });
        let mut session = Session::new("thread".into());
        session.base_url = Some("http://127.0.0.1:10100/v1".into());
        session.reconnect_timeout = Duration::from_millis(40);
        session.turns.begin(1, Some("turn-stuck"), None, None);
        let driver = Driver::new(Rpc::new(writer, false), Sink::new(port.clone()), session);

        // Silent stuck reconnect must fire the watchdog and interrupt + fail the turn.
        Session::notification(
            &driver,
            "error",
            json!({
                "error": {
                    "message": "Reconnecting... 1/5",
                    "codexErrorInfo": { "responseStreamDisconnected": {} }
                },
                "willRetry": true,
                "threadId": "thread",
                "turnId": "turn-stuck",
            }),
        );

        let interrupt = tokio::time::timeout(Duration::from_secs(1), sent.recv())
            .await
            .expect("watchdog should send turn/interrupt")
            .expect("pipe should remain open");
        assert_eq!(interrupt["method"], "turn/interrupt");
        assert_eq!(interrupt["params"]["turnId"], "turn-stuck");

        {
            let ended = port.ended.lock().unwrap();
            assert_eq!(ended.len(), 1);
            match &ended[0] {
                (1, TurnEnd::Failed { failure, .. }) => {
                    assert_eq!(failure.kind, FailureKind::Other);
                    assert!(failure.title.contains("http://127.0.0.1:10100/v1"));
                    assert!(failure.title.contains("stuck reconnecting"));
                }
                _ => panic!("expected failed turn end"),
            }
        }

        // Progress before the watchdog expires cancels it so the turn stays alive.
        driver
            .session
            .locked()
            .turns
            .begin(2, Some("turn-ok"), None, None);
        Session::notification(
            &driver,
            "error",
            json!({
                "error": {
                    "message": "Reconnecting... 1/5",
                    "codexErrorInfo": { "responseStreamDisconnected": {} }
                },
                "willRetry": true,
                "threadId": "thread",
                "turnId": "turn-ok",
            }),
        );
        Session::notification(
            &driver,
            "item/agentMessage/delta",
            json!({
                "threadId": "thread",
                "turnId": "turn-ok",
                "itemId": "m1",
                "delta": "recovered",
            }),
        );
        tokio::time::sleep(Duration::from_millis(90)).await;
        assert!(tokio::time::timeout(Duration::from_millis(20), sent.recv())
            .await
            .is_err());
        assert_eq!(port.ended.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn resume_thread_retries_active_writer_conflict_until_lock_clears() {
        let (writer, mut sent) = Writer::test_pipe();
        let rpc = Rpc::new(writer, false);
        let responder = rpc.clone();
        let server = tokio::spawn(async move {
            for attempt in 0..3 {
                let req = sent.recv().await.expect("thread/resume request");
                assert_eq!(req["method"], "thread/resume");
                let id = req["id"].clone();
                if attempt < 2 {
                    responder.read(json!({
                        "id": id,
                        "error": {
                            "code": -32600,
                            "message": "thread 01a2b48b-fb60-79f3-8aa0-98e5e04a29c5 already has an active writer"
                        }
                    }));
                } else {
                    responder.read(json!({
                        "id": id,
                        "result": { "thread": { "id": "01a2b48b-fb60-79f3-8aa0-98e5e04a29c5" } }
                    }));
                }
            }
        });

        let delays = [
            std::time::Duration::from_millis(1),
            std::time::Duration::from_millis(1),
            std::time::Duration::from_millis(1),
        ];
        let opened = resume_thread(
            &rpc,
            &json!({ "threadId": "01a2b48b-fb60-79f3-8aa0-98e5e04a29c5" }),
            &delays,
        )
        .await
        .expect("should succeed once the previous writer exits");
        assert_eq!(
            opened["thread"]["id"],
            "01a2b48b-fb60-79f3-8aa0-98e5e04a29c5"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn resume_thread_does_not_retry_non_lock_errors_and_stops_after_budget() {
        let (writer, mut sent) = Writer::test_pipe();
        let rpc = Rpc::new(writer, false);
        let responder = rpc.clone();
        let server = tokio::spawn(async move {
            let req = sent.recv().await.expect("first request");
            responder.read(json!({
                "id": req["id"],
                "error": { "code": -32600, "message": "thread not found" }
            }));
            for _ in 0..2 {
                let req = sent.recv().await.expect("conflict request");
                responder.read(json!({
                    "id": req["id"],
                    "error": {
                        "code": -32600,
                        "message": "thread-store conflict: thread abc already has an active writer"
                    }
                }));
            }
        });

        let delays = [std::time::Duration::from_millis(1)];
        let err = resume_thread(&rpc, &json!({ "threadId": "missing" }), &delays)
            .await
            .expect_err("non-lock error should fail immediately");
        assert!(err.contains("thread not found"));

        let err = resume_thread(&rpc, &json!({ "threadId": "abc" }), &delays)
            .await
            .expect_err("persistent active writer should fail after budget");
        assert!(err.contains("already has an active writer"));
        server.await.unwrap();
    }
}
