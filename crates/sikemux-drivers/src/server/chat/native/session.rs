//! What a driver and the chat it runs for say to each other: the driver is a [`Backend`], and
//! tells the chat what its agent does through a [`Sink`].

use std::collections::HashMap;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use sikemux_view::chat::{SignInMethod, StopReason};
use sikemux_view::questions::QuestionChoice;
use sikemux_wire::protocol::{ChatContext, ChatLaunch};

use super::super::feed::{Earlier, Reach};
use super::super::{permission, Respond};
use super::process::{Lines, Process, Released, Writer};
use crate::acp::failure::{sounds_non_network, sounds_offline, Failure, FailureKind};
use crate::launch::PermissionMode;
use crate::server::activity_log::{Compaction, ModelCall};

/// What the person sent, for the agent to read in its own form.
#[derive(Clone)]
pub struct Prompt {
    pub message_id: Option<String>,
    pub text: String,
    pub paths: Vec<String>,
    pub context: Vec<ChatContext>,
    /// A message from another agent rather than the person.
    pub letter: bool,
    /// Sent before, to this agent or one that ran the session earlier, so its id may be taken.
    pub resent: bool,
}

/// The most of any one text an update carries. The chat shows only the first
/// few hundred lines of what a tool printed, and a long chat loaded again
/// would otherwise send all of it.
const MAX_TEXT: usize = 128 * 1024;
/// The largest picture an update carries, as base64. The chat keeps none
/// bigger.
const MAX_IMAGE: usize = 2 * 1024 * 1024;

/// Cuts every text in `value` down to what the chat can show.
pub fn slim(value: &mut Value) {
    match value {
        Value::String(text) if text.len() > MAX_TEXT => {
            let mut end = MAX_TEXT;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push('…');
        }
        Value::Array(items) => items.iter_mut().for_each(slim),
        Value::Object(fields) => {
            let picture = fields.get("data").and_then(Value::as_str).map(str::len);
            if picture.is_some_and(|len| len > MAX_IMAGE) {
                fields.remove("data");
            }
            for (key, field) in fields.iter_mut() {
                if key != "data" {
                    slim(field);
                }
            }
        }
        _ => {}
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartReason {
    /// Model catalog was unhydrated (e.g. Antigravity starting during wake before DNS settled).
    Catalog { offline_if_repeated: bool },
    /// Required `sikemux-tools` MCP server failed to attach to this session; restart and reattach.
    MissingMcp,
}

pub enum TurnEnd {
    /// The `turn_completed` payload, such as `{"stopReason": "end_turn"}`.
    Completed(Value),
    /// The turn completed with side effects (or was cancelled), so do not replay it,
    /// but the underlying agent process is missing required MCP tools and must be
    /// silently rebound on the same session before the next turn.
    CompletedAndRebind(Value),
    /// The agent could not finish it, and said why.
    Failed {
        failure: Failure,
        response: Option<Value>,
    },
    /// Same as [`Self::Failed`], and the agent process also needs a silent rebind
    /// (e.g. missing `sikemux-tools` MCP attachment) before taking another turn.
    FailedAndRebind {
        failure: Failure,
        response: Option<Value>,
    },
    /// The vendor session rejected the prompt before running any tools (e.g. a poisoned
    /// Antigravity trajectory returning pre-generation 400 INVALID_ARGUMENT). The chat loop
    /// starts a fresh session once carrying text-only history and retries, or surfaces `failure`.
    PoisonedSession {
        failure: Failure,
        response: Option<Value>,
    },
    /// The agent failed before running any real tools (unhydrated model catalog or missing
    /// `sikemux-tools` MCP server). The chat loop waits `backoff`, restarts the agent on the
    /// same session once, and replays the prompt.
    RestartSession {
        failure: Failure,
        response: Option<Value>,
        backoff: std::time::Duration,
        reason: RestartReason,
    },
    /// The agent turned the prompt down with this error.
    Refused(String),
    /// The agent can take no more turns in this session, for this reason, and
    /// is started again.
    Broken(String),
}

impl TurnEnd {
    /// A failure or refusal whose words say the network was at fault reads as
    /// one, whichever agent it came from, so the prompt goes again once it is back.
    pub fn read_offline(self) -> Self {
        match self {
            Self::Failed { failure, response }
                if failure.kind == FailureKind::Other
                    && failure.verify_at.is_none()
                    && !sounds_non_network(&failure.title)
                    && failure
                        .details
                        .as_deref()
                        .is_none_or(|details| !sounds_non_network(details))
                    && (sounds_offline(&failure.title)
                        || failure.details.as_deref().is_some_and(sounds_offline)) =>
            {
                let raw = failure.details.unwrap_or(failure.title);
                Self::Failed {
                    failure: Failure::lost_connection(raw),
                    response,
                }
            }
            Self::FailedAndRebind { failure, response }
                if failure.kind == FailureKind::Other
                    && failure.verify_at.is_none()
                    && !sounds_non_network(&failure.title)
                    && failure
                        .details
                        .as_deref()
                        .is_none_or(|details| !sounds_non_network(details))
                    && (sounds_offline(&failure.title)
                        || failure.details.as_deref().is_some_and(sounds_offline)) =>
            {
                let raw = failure.details.unwrap_or(failure.title);
                Self::FailedAndRebind {
                    failure: Failure::lost_connection(raw),
                    response,
                }
            }
            Self::Refused(message) if !sounds_non_network(&message) && sounds_offline(&message) => {
                Self::Failed {
                    failure: Failure::lost_connection(message),
                    response: None,
                }
            }
            end => end,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Steered {
    Injected,
    /// The turn ended first, so it goes as a prompt instead.
    PromptRequired,
}

impl Steered {
    /// As ACP agents say it and as the phone's call answers it.
    pub fn word(self) -> &'static str {
        match self {
            Self::Injected => "injected",
            Self::PromptRequired => "promptRequired",
        }
    }
}

/// The session an agent opened, as the chat reads it.
pub struct Opened {
    pub session_id: String,
    pub capabilities: Value,
    pub setup: Value,
}

impl Opened {
    /// What the chat can do with an agent the core speaks to in that agent's own protocol.
    pub fn native_capabilities() -> Value {
        json!({
            "loadSession": true,
            "steering": true,
            "editing": true,
            "promptCapabilities": { "image": true, "embeddedContext": true },
        })
    }
}

/// One agent the core speaks to in its own protocol.
pub trait Backend: Sized + Send {
    /// What it needs kept with a question to answer the agent.
    type Reply: DeserializeOwned;

    /// The agent takes instructions of the core's own as it starts, so a
    /// chat's brief goes there rather than with its first message.
    const INSTRUCTIONS: bool = false;

    /// Whether this specific launch accepts system instructions at start.
    /// Defaults to [`Self::INSTRUCTIONS`]; shared drivers like ACP override per provider.
    fn supports_instructions(_launch: &ChatLaunch) -> bool {
        Self::INSTRUCTIONS
    }

    /// The agent takes a new effort while a turn runs, so the person need not stop it first.
    const EFFORT_MID_TURN: bool = false;

    /// Starts the agent and opens the chat's session, or loads the one it
    /// resumes, replaying its history through `sink`, with `brief` among its
    /// instructions when it takes them.
    fn start(
        launch: &ChatLaunch,
        brief: Option<&str>,
        sink: Sink,
    ) -> impl std::future::Future<Output = Result<(Self, Opened), String>> + Send;

    /// Sends a prompt that begins turn `turn`. How it ends is told to the
    /// sink.
    fn prompt(
        &mut self,
        turn: u64,
        prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send;

    /// Puts a message into the running turn. The answer is waited on apart
    /// from the chat's other commands, so a stop sent right after a steer is
    /// never held up behind it.
    fn steer(
        &mut self,
        prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static;

    fn cancel(&mut self) -> impl std::future::Future<Output = Result<(), String>> + Send;

    fn set_permission_mode(
        &mut self,
        mode: PermissionMode,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send;

    /// Whether the running agent process still needs a deferred restart to
    /// match the requested permission mode (e.g. startup-flag approval modes).
    fn needs_permission_sync(&self) -> bool {
        false
    }

    /// Applies any deferred permission-mode process restart before the next
    /// prompt or after rapid toggles settle.
    fn sync_permission_mode(
        &mut self,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send {
        std::future::ready(Ok(()))
    }

    /// Changes a session option, answering with the options as they now are.
    fn set_config(
        &mut self,
        config_id: &str,
        value: &str,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send;

    fn stop_task(
        &mut self,
        task_id: &str,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send;

    /// Whether this running session can write a quiet handoff note between turns.
    fn supports_handoff(&self) -> bool {
        false
    }

    /// Whether this running session can compact itself quietly between turns.
    fn supports_compact(&self) -> bool {
        false
    }

    /// Compacts the session between turns, with no turn in the chat to show for it.
    fn compact(&mut self) -> impl std::future::Future<Output = Result<(), String>> + Send {
        async { Err("this agent cannot compact quietly".to_owned()) }
    }

    /// Asks the agent, between turns and outside the conversation, what the person sends next,
    /// and shows its answer as the suggestion.
    fn suggest(&mut self) {}

    /// Asks the session between turns what a fresh one would need to know, with no turn in
    /// the chat to show for it, and answers with what it wrote.
    fn handoff(&mut self) -> impl std::future::Future<Output = Result<String, String>> + Send {
        async { Err("This agent writes no handoff note".to_owned()) }
    }

    /// Stops a handoff note still being written, and has the agent started again on its
    /// session when the note's turn does not end soon after.
    fn end_handoff(&mut self) -> impl std::future::Future<Output = ()> + Send {
        async {}
    }

    /// Passes a request an MCP app made on to its server, answering with what the server said.
    fn mcp_app(
        &mut self,
        _request: crate::server::mcp_apps::ServerRequest,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send + 'static {
        std::future::ready(Err("This agent cannot pass on an app's requests".to_owned()))
    }

    /// The person answered a dialog the agent is blocked on.
    fn answer_dialog(&mut self, _id: &str, _answer: String, _choice: Option<usize>) {}

    /// Asks the agent to sign in by itself, by `method_id`, one of the
    /// methods it offered.
    fn authenticate(
        &mut self,
        _method_id: &str,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send {
        async { Err("This agent signs in only through its own sign-in".to_string()) }
    }

    /// Takes the conversation back to before the person's message `message_id`,
    /// answering with the session it goes on in when that is a new one.
    fn rewind(
        &mut self,
        message_id: &str,
    ) -> impl std::future::Future<Output = Result<Option<String>, String>> + Send;

    /// Resolves once the agent is gone, with why.
    fn closed(&self) -> impl std::future::Future<Output = String> + Send;

    /// The agent's process, which leads its own process group.
    fn pid(&self) -> u32;

    /// A watch handle that resolves once the agent process has exited, so external stops can wait
    /// for OS locks to clear before a replacement resumes the same session.
    fn exit_watch(&self) -> Option<tokio::sync::watch::Receiver<Option<String>>> {
        None
    }

    /// Whether a new agent process can load this session, so the chat can go
    /// on in one after a sign-in or on another account.
    fn reloadable(&self) -> bool {
        true
    }

    /// How far into its own record of the session the agent has written, all of which the
    /// chat has been told.
    fn reach(&self) -> Option<Reach> {
        None
    }

    /// Stops the agent process and waits until it has exited, releasing any session locks
    /// before another process opens the same thread.
    fn stop(self) -> impl std::future::Future<Output = ()> + Send {
        async {}
    }

    /// Lets go of the agent without stopping it, answering with what a core
    /// that takes it up needs: this side's state as plain data, and the
    /// agent's process. On failure the agent is stopped.
    fn release(self)
        -> impl std::future::Future<Output = Result<(Value, Released), String>> + Send;

    /// Takes up an agent an earlier core released, from the state `release`
    /// answered.
    fn adopt(
        launch: &ChatLaunch,
        sink: Sink,
        state: Value,
        agent: (Process, Writer, Lines),
    ) -> Result<Self, String>;

    /// What answers the agent with the person's choice for a question whose
    /// backend data is `reply`.
    fn responder(&self, reply: Self::Reply) -> Respond;
}

/// How many subagents' histories a resumed chat reads.
const MAX_SUBAGENT_HISTORIES: usize = 64;

/// The histories of the subagents `first` names and of theirs, each read by
/// `read`, whose subagents `children` names.
pub async fn subagent_histories<F>(
    first: Vec<String>,
    read: impl Fn(String) -> F,
    children: impl Fn(&[Value]) -> Vec<String>,
) -> HashMap<String, Vec<Value>>
where
    F: std::future::Future<Output = Vec<Value>>,
{
    let mut histories = HashMap::new();
    let mut queue = first;
    while let Some(child) = queue.pop() {
        if histories.contains_key(&child) || histories.len() >= MAX_SUBAGENT_HISTORIES {
            continue;
        }
        let said = read(child.clone()).await;
        queue.extend(children(&said));
        histories.insert(child, said);
    }
    histories
}

/// What tells a chat a session's history, the one thing a chat's saved history needs shown
/// before its agent starts.
pub trait Told: Send + Sync {
    fn update(&self, session_id: &str, update: Value);

    /// Keeps the MCP app the call `id` showed, for the update that ends the call to name.
    fn keep_app(&self, id: &str, record: &crate::server::mcp_apps::Record) -> Result<(), String>;

    /// Whether this start loads the session again under a running chat.
    fn reloading(&self) -> bool;

    /// What the agent says until [`Telling::loaded`] is history the chat already shows.
    fn hush(&self);

    /// The session has loaded, so what the agent says from now on is new to
    /// the chat.
    fn loaded(&self);

    fn reach(&self, session: &str) -> Option<Reach>;

    fn leave_room(&self);

    fn tell_earlier(&self, earlier: Earlier);

    fn reached(&self, session: &str, reach: Reach);

    /// Whether the chat's session gives way to fresh ones, so it may be asked for a handoff note.
    fn rotates(&self) -> bool;

    fn spawned_worker(&self) -> bool {
        false
    }

    /// The core's own compaction has ended, done or not.
    fn compaction_over(&self);

    /// What the session's compaction is told to keep.
    fn keep_list(&self) -> String;

    /// What the session is told after its compaction.
    fn after_compaction(&self) -> Option<String>;

    /// The session called the model with `context` tokens.
    fn called(&self, context: u64);

    /// The session reported its active model context window in tokens.
    fn context_window(&self, _window: u64) {}

    /// The session was compacted down to `context` tokens.
    fn compacted(&self, context: u64);

    fn session_used(&self, calls: Vec<ModelCall>, compactions: Vec<Compaction>);
}

pub type Telling = dyn Told;

/// What the chat does for a driver's [`Sink`].
pub trait SinkPort: Send + Sync {
    /// Whether the provider has a saved session to load.
    fn has_answered(&self) -> bool;

    /// Whether the chat moved to another account its agent has not opened it on yet.
    fn account_moved(&self) -> bool;

    /// Whether a turn this side prompted is being answered.
    fn running(&self) -> bool;

    fn cli_version(&self, version: &str);

    /// Keeps the plan limits the agent reported as it worked as its account's reading.
    fn plan_limits(&self, live: Vec<crate::agent_accounts::usage::UsageWindow>);

    /// The agent began work nobody here asked for, such as answering a
    /// background task that finished.
    fn work_started(&self);

    fn work_ended(&self, stop_reason: StopReason);

    /// Settles turn `turn`, or hands a failure another account may fix to
    /// the chat's loop to decide on, with the turn still running.
    fn end_turn(&self, turn: u64, end: TurnEnd);

    /// A message from another agent went into the running turn but the agent
    /// dropped it unread, so it waits for the agent's next turn instead.
    fn letter_unread(&self, text: String);

    /// The agent asked a question with its CLI's own tool. Answers what it
    /// is told in place of the answer, which comes later as a message.
    fn question(&self, input: &Value) -> String;

    /// Puts to the person a dialog the agent is blocked on, whose answer comes
    /// back through [`Backend::answer_dialog`].
    fn ask_dialog(
        &self,
        dialog: String,
        header: &str,
        text: &str,
        choices: Vec<QuestionChoice>,
    ) -> Result<(), String>;

    fn withdraw_dialogs(&self, only: Option<&str>);

    fn withdraw_permission(&self, tool_call_id: &str);

    /// `text` went into the running turn; `person` when the person sent it.
    fn prompted(&self, text: &str, paths: &[String], person: bool);

    /// Says `message` in the chat as an error.
    fn error_text(&self, message: String);

    /// The agent would not open a session until it is signed in, in one of the ways it `offered`.
    fn needs_sign_in(&self, offered: Vec<SignInMethod>);

    /// The agent can no longer run as the chat shows it, so it is started again on its session.
    fn broke(&self, reason: String);

    /// Whether the chat answers what it may for the person, as under YOLO.
    fn approves(&self) -> bool;

    /// Whether the chat runs under Universal Auto Mode and should route tool permission
    /// requests through Sikemux's harness-agnostic Auto Mode classifier.
    fn auto_mode(&self) -> bool {
        false
    }

    /// Evaluates a permission request via Universal Auto Mode, falling back to holding for
    /// the person when no classifier callback is wired.
    fn evaluate_auto(&self, request: Value, kept: Value, respond: Respond) {
        self.hold(request, kept, respond);
    }

    /// Puts `request` to the person. `kept` is the reply as plain data, for a core that takes
    /// the chat over, and `respond` is told the chosen option's id, or none when cancelled.
    fn hold(&self, request: Value, kept: Value, respond: Respond);

    /// What it tells the chat of a session's history.
    fn telling(&self) -> &Telling;

    /// Sikemux's tool instructions when the agent drops MCP `initialize.instructions`.
    fn tool_instructions(&self) -> Option<&str> {
        None
    }

    /// Whether inline reaction GIFs (`[gif: ...]`) are enabled for this chat's project.
    fn gifs_enabled(&self) -> bool {
        true
    }
}

impl std::ops::Deref for dyn SinkPort {
    type Target = Telling;

    fn deref(&self) -> &Telling {
        self.telling()
    }
}

/// What an agent's reader tells the chat. Cheap to clone, and safe to use from any task.
#[derive(Clone)]
pub struct Sink(Arc<dyn SinkPort>);

impl std::ops::Deref for Sink {
    type Target = dyn SinkPort;

    fn deref(&self) -> &Self::Target {
        &*self.0
    }
}

impl Sink {
    pub fn new(port: Arc<dyn SinkPort>) -> Self {
        Self(port)
    }

    pub fn error(&self, message: impl std::fmt::Display) {
        self.error_text(message.to_string());
    }

    /// Asks the person to choose, unless the chat approves it for them. `reply` is what the
    /// agent's backend needs to answer with the choice; `responder` makes from it what is told
    /// the chosen option's id, or none when it was cancelled.
    pub fn ask<R: Serialize>(
        &self,
        request: Value,
        reply: R,
        responder: impl FnOnce(R) -> Respond,
    ) {
        if self.approves() {
            if let Some(option_id) = permission::approval(&request) {
                responder(reply)(Some(option_id));
                return;
            }
        }
        if self.auto_mode() {
            let kept = serde_json::to_value(&reply).unwrap_or(Value::Null);
            self.evaluate_auto(request, kept, responder(reply));
            return;
        }
        self.ask_person(request, reply, responder);
    }

    /// Like `ask`, for what only the person may answer, even under YOLO.
    pub fn ask_person<R: Serialize>(
        &self,
        request: Value,
        reply: R,
        responder: impl FnOnce(R) -> Respond,
    ) {
        let kept = serde_json::to_value(&reply).unwrap_or(Value::Null);
        self.hold(request, kept, responder(reply));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_texts_are_cut_and_pictures_kept_whole() {
        let long = "é".repeat(MAX_TEXT);
        let picture = "A".repeat(MAX_TEXT * 2);
        let mut update = json!({
            "rawOutput": long,
            "content": [{ "type": "image", "data": picture, "mimeType": "image/png" }],
            "huge": [{ "type": "image", "source": { "type": "base64", "data": "A".repeat(MAX_IMAGE + 1) } }],
        });
        slim(&mut update);
        let cut = update["rawOutput"].as_str().unwrap();
        assert!(cut.len() <= MAX_TEXT + '…'.len_utf8());
        assert!(cut.ends_with('…'));
        assert_eq!(
            update["content"][0]["data"].as_str().map(str::len),
            Some(MAX_TEXT * 2)
        );
        assert!(update["huge"][0]["source"].get("data").is_none());
    }

    #[test]
    fn sink_ask_routes_auto_mode_to_evaluate_auto_instead_of_hold() {
        use super::super::super::super::activity_log::{Compaction, ModelCall};
        use crate::agent_accounts::usage::UsageWindow;
        use crate::server::chat::feed::{Earlier, Reach};
        use std::sync::atomic::{AtomicBool, Ordering};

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

        struct AutoPort {
            telling: DummyTold,
            auto_enabled: bool,
            auto_called: AtomicBool,
            hold_called: AtomicBool,
        }

        impl SinkPort for AutoPort {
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
            fn end_turn(&self, _: u64, _: TurnEnd) {}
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
                self.auto_enabled
            }
            fn evaluate_auto(&self, request: Value, _kept: Value, respond: Respond) {
                self.auto_called.store(true, Ordering::Release);
                respond(permission::approval(&request));
            }
            fn hold(&self, _request: Value, _kept: Value, respond: Respond) {
                self.hold_called.store(true, Ordering::Release);
                respond(None);
            }
            fn telling(&self) -> &Telling {
                &self.telling
            }
        }

        let req = json!({
            "toolCall": { "title": "Run tests", "kind": "execute", "rawInput": { "command": "cargo test" } },
            "options": [{ "optionId": "allow_once", "kind": "allow_once" }]
        });

        let auto_port = Arc::new(AutoPort {
            telling: DummyTold,
            auto_enabled: true,
            auto_called: AtomicBool::new(false),
            hold_called: AtomicBool::new(false),
        });
        let sink = Sink::new(auto_port.clone());
        let answered = Arc::new(std::sync::Mutex::new(None));
        let answered_clone = answered.clone();
        sink.ask(req.clone(), "reply-token", move |_| {
            Box::new(move |opt| {
                *answered_clone.lock().unwrap() = opt;
            })
        });
        assert!(auto_port.auto_called.load(Ordering::Acquire));
        assert!(!auto_port.hold_called.load(Ordering::Acquire));
        assert_eq!(answered.lock().unwrap().as_deref(), Some("allow_once"));

        // When auto_mode is false (WorkspaceWrite), Sink::ask falls back to hold.
        let manual_port = Arc::new(AutoPort {
            telling: DummyTold,
            auto_enabled: false,
            auto_called: AtomicBool::new(false),
            hold_called: AtomicBool::new(false),
        });
        let manual_sink = Sink::new(manual_port.clone());
        manual_sink.ask(req, "reply-token", |_| Box::new(|_| {}));
        assert!(!manual_port.auto_called.load(Ordering::Acquire));
        assert!(manual_port.hold_called.load(Ordering::Acquire));
    }
}
