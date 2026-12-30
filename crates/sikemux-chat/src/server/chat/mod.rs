//! Chat agents: processes the core starts and speaks each one's own protocol
//! with, so a turn keeps going while the window is closed and a permission
//! request waits for the person to come back.

mod actions;
pub mod calls;
pub mod cap;
pub mod feed;
pub use sikemux_drivers::server::chat::find;
pub mod handoff;
pub use sikemux_drivers::server::chat::history;
mod kept;
pub mod mentions;
mod native;
mod offers;
pub use sikemux_drivers::server::chat::permission;
pub use sikemux_drivers::server::chat::prompt;
pub mod queue;
mod rebind;
pub use rebind::on_account;
mod registry;
pub mod reset;
pub mod rotation;
mod shelf;
pub mod side;
mod start;
pub mod switch;
use crate::server::chat_state::ChatParts;
use crate::server::workspace::ModelPick;
use crate::server::workspace_state::WorkspaceParts;
use sikemux_drivers::server::chat::states;
mod turn;
mod usage;

use crate::server::access::Peer;
use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use sikemux_fold::update::{notice, turn_answer};
use sikemux_fold::UpdateKind;
use sikemux_view::chat::{SignInMethod, StopReason};
use sikemux_view::questions::QuestionChoice;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::sync::Locked;
use sikemux_wire::protocol::ErrorKind;
use tokio::sync::{mpsc, oneshot, watch};

use crate::acp::pickers::{self, current_choice};
use crate::launch::PermissionMode;
pub use native::Steered;
use native::{ended_status, SessionEnd};
use prompt::bounded_text;
pub use sikemux_drivers::server::chat::{restart_notice, Respond};
use sikemux_wire::protocol::{
    ask, AgentState, AgentStatus, Attention, AttentionKind, ChatAccount, ChatAttachment,
    ChatContext, ChatInfo, ChatLaunch, ChatMark, ChatStart, ChatState, Event, RequestId,
};

use super::connection::{ClientConn, ClientId};
use super::model_proxy::{Grant as ModelGrant, KeptGrant};
use super::{Core, CoreError, CoreResult};
use feed::{Feed, FeedState, Standing};
use kept::{Keeper, KeptAgent, KeptChat};
pub use native::kill_and_reap;
pub use native::terminal_cache_env;
use native::Begin;
#[cfg(any(test, feature = "testing"))]
pub use native::{complete_turn_for_test, run_for_test, Begin as SessionBegin};
pub use sikemux_fold::ChatEventKind;
use sikemux_process::clock::epoch_ms;
use turn::{Turn, TurnProgress};

pub use actions::*;
pub use offers::{ask_offers, models_of, read_models, tell_update, AgentModelsParams};
pub use registry::Chats;
pub use start::*;

/// A saved session an agent takes up again.
#[derive(Clone)]
pub struct Saved {
    pub session_id: String,
    pub cli: String,
    pub project: PathBuf,
    pub title: String,
    /// The account folder of the CLI that saved it, when not the default one.
    pub config_path: Option<String>,
    /// The agent running it now, and its name.
    pub open: Option<(String, Option<String>)>,
}

/// What an agent just did, which everything that follows it hears.
pub enum Activity<'a> {
    Started,
    Working,
    /// Its turn ended. One the person stopped is nothing new to them.
    Finished {
        cancelled: bool,
    },
    NeedsYou,
    /// It ran into a problem, and said this about it.
    Problem(&'a str),
}

/// How a turn, or the agent, ended.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Ending {
    Finished,
    /// The turn was cut off, `by_person` when the person asked it to stop rather than
    /// Sikemux or the agent's CLI ending it.
    Stopped {
        by_person: bool,
    },
    Failed(String),
    /// The chat ended, `mid_turn` or while the worker was idle. `asked` when someone
    /// closed or stopped it, rather than it dying by itself.
    Gone {
        reason: Option<String>,
        mid_turn: bool,
        asked: bool,
    },
}

/// How a turn failed, as far as the person is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fault {
    /// Its account is signed out, or out of usage with nothing to send again once that resets.
    Account,
    /// The chat sends the prompt again by itself, once the plan resets or the network is back.
    Retrying,
    /// Anything else that stopped the turn.
    Broke,
}

const MAX_AGENT_ID: usize = 200;
const START_TIMEOUT: Duration = Duration::from_secs(150);
const REPLY_TIMEOUT: Duration = Duration::from_secs(15);
const NOT_RUNNING: &str = "This chat is not running";
const STOPPED: &str = "This chat has stopped";

/// How long a stop waits for an agent's process to be gone.
const STOP_SETTLE: Duration = Duration::from_secs(5);
/// How long a stopped turn may keep running before the agent is killed. The
/// agent only reads a stop between steps, and a wedged tool never gets there.
const CANCEL_GRACE: Duration = Duration::from_secs(10);
/// How long after its last subagent ends a chat waits for the agent to take
/// up the subagent's report before it counts as finished.
const SUBAGENT_WAKE_GRACE: Duration = Duration::from_secs(3);
/// How long a turn that ended waits for the subagents it started.
const SUBAGENT_WAIT: Duration = Duration::from_secs(10 * 60);
/// How long a chat has to let go of its agent for an update before it is
/// stopped and started again on its session instead.
const RELEASE_WAIT: Duration = Duration::from_secs(5);
/// An agent that stops by itself is started again, after a wait that doubles
/// each time, until it has stopped this often within the window.
pub const RESTART_WAIT: Duration = Duration::from_secs(1);
const MAX_RESTARTS: usize = 3;
const RESTART_WINDOW: Duration = Duration::from_secs(5 * 60);

/// Whose words a prompt carries, as the chat's record keeps them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Whose {
    /// The person typed them, rather than another agent or Sikemux.
    pub person: bool,
}

impl Whose {
    pub const PERSON: Self = Self { person: true };
    pub const NOT_PERSON: Self = Self { person: false };

    pub fn of(person: bool) -> Self {
        Self { person }
    }
}

pub enum ChatCommand {
    /// The person answered a dialog the agent's process is blocked on, by typing
    /// `answer` or by picking `choice`.
    AnswerDialog {
        id: String,
        answer: String,
        choice: Option<usize>,
    },
    Prompt {
        /// Names the message for a later edit of it.
        message_id: Option<String>,
        text: String,
        paths: Vec<String>,
        context: Vec<ChatContext>,
        /// Its row was put in the chat as it was sent, while the agent was still starting.
        shown: bool,
        whose: Whose,
    },
    SetPermissionMode {
        mode: PermissionMode,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Policy-driven clamp synced to the live backend immediately when idle, or right after the
    /// active turn finishes before the next prompt starts.
    ClampPermissionMode {
        mode: PermissionMode,
    },
    SetConfig {
        config_id: String,
        value: String,
        reply: oneshot::Sender<Result<Value, String>>,
    },
    Steer {
        text: String,
        paths: Vec<String>,
        context: Vec<ChatContext>,
        shown: bool,
        whose: Whose,
        reply: oneshot::Sender<Result<native::Steered, String>>,
    },
    /// A message from another agent: steered into the running turn, or the
    /// start of a new one when none runs.
    Letter {
        text: String,
        /// Files the person attached to an answer, taken as the composer's are.
        paths: Vec<String>,
        /// It carries the person's own words, such as their answer to a question.
        person: bool,
        reply: oneshot::Sender<Delivery>,
    },
    StopTask {
        task_id: String,
    },
    SwitchAccount {
        account: ChatAccount,
        /// Told whether the chat is really going to the account, and why not when it is not.
        moved: Option<oneshot::Sender<Result<(), String>>>,
    },
    Edit {
        message_id: String,
        text: String,
        paths: Vec<String>,
        context: Vec<ChatContext>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Cancel,
    /// The prompt a usage limit stopped, sent again once the limit reset.
    Resume {
        prompt: rebind::Replay,
    },
    /// Sends the prompt the last failed turn stopped again, if one is kept.
    RetryFailed,
    /// Asks the agent to sign in by itself, by one of the methods it offered.
    Authenticate {
        method_id: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Lets go of the prompt the last failed turn stopped.
    DiscardFailed,
    /// Compacts the agent's session between turns, with nothing in the chat to show for it.
    Compact,
    /// Asks the agent what the person sends next.
    Suggest,
    /// Asks the agent's session for a handoff note between turns, while its cache is warm, for
    /// the fresh session that may replace it.
    TakeHandoff,
    /// A request an MCP app in the chat made of its server.
    McpApp {
        request: crate::server::mcp_apps::ServerRequest,
        reply: oneshot::Sender<Result<Value, String>>,
    },
    /// Lets go of the agent, still running, for a core that replaces this one.
    HandOver {
        reply: oneshot::Sender<Result<native::Handed, String>>,
    },
}

impl ChatCommand {
    /// Something the person did themselves, such as their message, Stop, or a change of mode
    /// or model, which only the app sends. A retry is theirs only through
    /// [`Chat::retry_failed`], and an account move can be the core's own, so neither counts.
    fn is_persons(&self) -> bool {
        match self {
            Self::Prompt { whose, .. } | Self::Steer { whose, .. } => whose.person,
            Self::Letter { person, .. } => *person,
            Self::Edit { .. }
            | Self::Cancel
            | Self::SetPermissionMode { .. }
            | Self::SetConfig { .. }
            | Self::DiscardFailed => true,
            _ => false,
        }
    }

    /// Something that should immediately interrupt an in-flight handoff note: anything from
    /// the person plus any incoming mailbox letter or prompt (such as an urgent worker crash
    /// or ask report).
    fn wakes_handoff(&self) -> bool {
        self.is_persons()
            || matches!(
                self,
                Self::Letter { .. } | Self::Prompt { .. } | Self::Steer { .. }
            )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    NewTurn,
    Steered,
    /// The turn ended as it was steered; sending it again starts a new one.
    TurnEnded,
    /// The chat is temporarily busy (compaction, edit, network retry wait, or permission
    /// clamp) and should be retried rather than marked unsteerable for the turn.
    Busy,
    /// The agent cannot take it mid-turn.
    Refused,
}

#[derive(Clone)]
enum Readiness {
    Starting,
    Ready(ChatStart),
    Ended(Option<String>),
}

struct PendingPermission {
    option_ids: Vec<String>,
    answer: Respond,
    request: Value,
    at: u64,
    /// What the agent's backend needs to answer the agent with the choice.
    reply: Value,
}

/// A question still put to the person, as plain data, for a core that takes
/// the chat over to keep asking.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asked {
    pub request_id: String,
    pub option_ids: Vec<String>,
    pub request: Value,
    pub at: u64,
    pub reply: Value,
}

/// Who started a chat, a paired device or another agent, and with which of
/// the app's launchers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Origin {
    pub started_by: Option<String>,
    pub launcher: Option<String>,
}

pub(crate) struct ChangingModeGuard {
    chat: Arc<Chat>,
}

impl Drop for ChangingModeGuard {
    fn drop(&mut self) {
        if self.chat.changing_mode_count.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.chat.feed.set_changing_mode(false);
        }
    }
}

/// FIFO queue of commands waiting for the current turn to end, drained by a single waiter so
/// multiple queued prompts never race on `turn_over.notify_waiters()`.
#[derive(Default)]
struct AfterTurn {
    queue: VecDeque<ChatCommand>,
    draining: bool,
}

/// RAII guard holding `Chat::editing` while an edit waits on compaction or rewind so mailbox
/// delivery backs off instead of busy-spinning on `Delivery::Refused`.
pub struct EditingGuard(Arc<Chat>);

impl Drop for EditingGuard {
    fn drop(&mut self) {
        self.0.editing.store(false, Ordering::Release);
        if let Some(core) = self.0.core.upgrade() {
            core.changed(What::Agents);
        }
    }
}

pub struct Chat {
    /// How the chat was first started. Its agent, provider and folder never
    /// change; the rest can, and [`Chat::current_launch`] has it as it is now.
    pub launch: ChatLaunch,
    current: Mutex<ChatLaunch>,
    pub origin: Origin,
    core: Weak<Core>,
    generation: u64,
    commands: mpsc::UnboundedSender<ChatCommand>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub feed: Arc<Feed>,
    permissions: Mutex<HashMap<String, PendingPermission>>,
    readiness: watch::Sender<Readiness>,
    turn: Mutex<TurnProgress>,
    /// Monotonic counter incremented each time a new turn starts so mid-turn steer
    /// refusals only apply to the turn that refused them.
    turn_seq: AtomicU64,
    /// Wakes whatever waits for the running turn to end.
    turn_over: tokio::sync::Notify,
    /// The chat's loop waits for its next command, so it can let go of its
    /// agent at once.
    pub at_rest: AtomicBool,
    /// The chat is letting go of its agent, so the person's answers wait for
    /// the core that takes it over.
    releasing: AtomicBool,
    /// The last turn failed for want of the network, and its prompt goes
    /// again once the network is back.
    pub offline_failed: AtomicBool,
    /// The last turn failed and its prompt waits for the person's Retry, which only the running
    /// chat holds, so it stays awake.
    pub retry_waits: AtomicBool,
    /// The agent can load its saved conversation again, so the chat may sleep and wake on it.
    pub reloadable: AtomicBool,
    /// The turn at work is being stopped only to go on under another account, so its lead
    /// is not told it stopped.
    pub moving_on: AtomicBool,
    /// The agent last would not start until it is signed in, in one of these ways.
    pub needs_sign_in: Mutex<Option<Vec<SignInMethod>>>,
    pub edits: Box<dyn std::any::Any + Send + Sync>,
    /// The version of the agent's CLI, once the agent has said it.
    cli_version: Mutex<Option<String>>,
    /// Keeps good the token its agent reaches the model provider with.
    model_grant: Mutex<Option<ModelGrant>>,
    /// Writes the chat down as it changes, for a core that starts after this one.
    keeper: Keeper,
    /// The agent's process now.
    agent: Mutex<Option<KeptAgent>>,
    /// Resolves once the agent's OS process has been reaped, so stops can wait for locks to clear.
    agent_exit: Mutex<Option<(u32, watch::Receiver<Option<String>>)>>,
    /// When the agent was lately started again after it stopped by itself.
    restarts: Mutex<std::collections::VecDeque<std::time::Instant>>,
    /// What every app was last told the chat is doing.
    published: Mutex<AgentState>,
    /// A new chat starts its agent only once the person writes in it or something is sent to it.
    unstarted: AtomicBool,
    wanted: tokio::sync::Notify,
    /// A message was sent before the agent was ready, and the agent has not taken it yet.
    message_waiting: AtomicBool,
    /// An edit is waiting for compaction or rewind before starting its turn.
    editing: AtomicBool,
    after_turn: Mutex<AfterTurn>,
    /// The person sent a message or Stop, which a handoff note being written gives way to.
    pub person_came: tokio::sync::Notify,
    /// The person's ask the latest message answers, by number, when the person sent it.
    answering: Mutex<Option<u64>>,
    /// The saved history of the session it resumes is shown already, so the agent's own
    /// replay of it as it starts stays quiet.
    pub saved_shown: AtomicBool,
    /// The saved history is still being read into the chat.
    pub saved_reading: watch::Sender<bool>,
    /// What Sikemux keeps for the project, which a chat the person started
    /// is handed once: with its agent's instructions, or else with its first message.
    brief: Mutex<Option<String>>,
    /// The task its lead started it with, which picks its brief again after a compaction.
    given_task: Mutex<Option<String>>,
    /// How big its agent's session is and when it last called the model.
    pub meter: cap::Meter,
    /// A chief's chat, or one hired for a standing role, which hands over to fresh sessions and
    /// compacts more eagerly when idle.
    chief: AtomicBool,
    /// A persistent seat (standing work or long-lived session) eligible for generalized session
    /// rotation and warm compaction alongside chiefs.
    persistent: AtomicBool,
    pub rotation: rotation::State,
    streamed_at: AtomicU64,
    seen_mem_rev: AtomicU64,
    changing_mode_count: AtomicUsize,
    open_tools: Mutex<HashSet<String>>,
    #[cfg(test)]
    network_retry_policy: Mutex<Option<native::NetworkRetryPolicy>>,
}

impl Chat {
    #[cfg(test)]
    pub(crate) fn for_test(
        launch: ChatLaunch,
        saved: bool,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<ChatCommand>) {
        Self::for_core_test(Weak::new(), launch, saved)
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn for_core_test(
        core: Weak<Core>,
        launch: ChatLaunch,
        saved: bool,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<ChatCommand>) {
        let (commands, rx) = mpsc::unbounded_channel();
        let feed = Feed::new(launch.agent_id.clone(), launch.permission_mode, None);
        let chat = Arc::new(Self {
            generation: 1,
            model_grant: Mutex::default(),
            commands,
            task: Mutex::new(None),
            feed,
            permissions: Mutex::new(HashMap::new()),
            readiness: watch::channel(Readiness::Starting).0,
            turn: Mutex::new(TurnProgress::saved(saved)),
            turn_seq: AtomicU64::new(0),
            turn_over: tokio::sync::Notify::new(),
            at_rest: AtomicBool::new(false),
            releasing: AtomicBool::new(false),
            offline_failed: AtomicBool::new(false),
            retry_waits: AtomicBool::new(false),
            reloadable: AtomicBool::new(true),
            moving_on: AtomicBool::new(false),
            needs_sign_in: Mutex::new(None),
            edits: Box::new(()),
            cli_version: Mutex::new(None),
            keeper: Keeper::new(None, "test"),
            agent: Mutex::new(None),
            agent_exit: Mutex::new(None),
            restarts: Mutex::new(Default::default()),
            published: Mutex::new(AgentState::Unknown),
            unstarted: AtomicBool::new(false),
            message_waiting: AtomicBool::new(false),
            editing: AtomicBool::new(false),
            after_turn: Mutex::default(),
            brief: Mutex::new(None),
            given_task: Mutex::new(None),
            meter: Default::default(),
            chief: AtomicBool::new(false),
            persistent: AtomicBool::new(false),
            rotation: Default::default(),
            streamed_at: AtomicU64::new(0),
            seen_mem_rev: AtomicU64::new(0),
            changing_mode_count: AtomicUsize::new(0),
            open_tools: Mutex::default(),
            #[cfg(test)]
            network_retry_policy: Mutex::new(None),
            wanted: tokio::sync::Notify::new(),
            person_came: tokio::sync::Notify::new(),
            answering: Mutex::new(None),
            saved_shown: AtomicBool::new(false),
            saved_reading: watch::channel(false).0,
            current: Mutex::new(launch.clone()),
            launch,
            origin: Origin::default(),
            core,
        });
        (chat, rx)
    }

    pub fn agent_id(&self) -> &str {
        &self.launch.agent_id
    }

    pub fn streamed_at(&self) -> Option<u64> {
        let at = self.streamed_at.load(Ordering::Relaxed);
        (at > 0).then_some(at)
    }

    pub fn has_open_tools(&self) -> bool {
        !self.open_tools.locked().is_empty()
    }

    pub(crate) fn clear_open_tools(&self) {
        self.open_tools.locked().clear();
    }

    pub(crate) fn turn_had_tools(&self) -> bool {
        self.turn.locked().had_tools
    }

    #[cfg(test)]
    pub(crate) fn set_network_retry_policy(&self, policy: native::NetworkRetryPolicy) {
        *self.network_retry_policy.locked() = Some(policy);
    }

    #[cfg(test)]
    pub(crate) fn network_retry_policy(&self) -> native::NetworkRetryPolicy {
        self.network_retry_policy
            .locked()
            .clone()
            .unwrap_or_default()
    }

    fn note_streamed(&self) {
        self.streamed_at
            .store(sikemux_process::clock::epoch_ms(), Ordering::Relaxed);
    }

    fn note_tool_state(&self, payload: &Value, started: bool) {
        let update = &payload["update"];
        let Some(id) = update.get("toolCallId").and_then(Value::as_str) else {
            return;
        };
        let ended = matches!(
            update.get("status").and_then(Value::as_str),
            Some("completed" | "failed" | "cancelled" | "error")
        );
        let mut open = self.open_tools.locked();
        if ended {
            open.remove(id);
        } else if started {
            open.insert(id.to_owned());
        }
    }

    /// Its agent's session hands over to fresh sessions and compacts more eagerly when idle: a
    /// chief's, or a chat hired for a standing role.
    pub fn chief(&self) -> bool {
        self.chief.load(Ordering::Acquire)
    }

    /// The chat was hired for a standing role, so its session is kept small from now on.
    pub fn hired(&self) {
        self.chief.store(true, Ordering::Release);
    }

    /// Marks this chat as a persistent work seat so rotation and warm compaction apply across
    /// wakes without requiring chief privileges.
    pub fn mark_persistent(&self) {
        self.persistent.store(true, Ordering::Release);
    }

    /// True for chiefs, standing roles, and persistent work seats eligible for session rotation.
    pub fn is_persistent(&self) -> bool {
        self.chief() || self.persistent.load(Ordering::Acquire)
    }

    /// What Sikemux keeps for the project, as the chat began.
    pub fn brief(&self) -> Option<String> {
        self.brief.locked().clone()
    }

    pub fn set_brief(&self, brief: Option<String>) {
        *self.brief.locked() = brief;
    }

    pub fn seen_mem_rev(&self) -> u64 {
        self.seen_mem_rev.load(Ordering::Acquire)
    }

    pub fn set_seen_mem_rev(&self, rev: u64) {
        self.seen_mem_rev.store(rev, Ordering::Release);
    }

    pub fn keep_task(&self, task: &str) {
        *self.given_task.locked() = Some(task.to_owned());
    }

    pub fn given_task(&self) -> Option<String> {
        self.given_task.locked().clone()
    }

    /// The chat's brief the first time it is asked for, for its first message.
    pub fn take_brief(&self) -> Option<String> {
        self.brief.locked().take()
    }

    pub fn provider(&self) -> &str {
        &self.launch.provider
    }

    /// Whether inline reaction GIFs (`[gif: ...]`) are enabled for this chat's project.
    pub fn gifs_enabled(&self) -> bool {
        self.core.upgrade().is_none_or(|core| {
            (core.chat_above().gifs_enabled)(&core, self.agent_id(), &self.launch.cwd)
        })
    }

    /// The launch the agent runs with now, which moves to another account or
    /// session when the agent is started again under the chat.
    pub fn current_launch(&self) -> ChatLaunch {
        self.current.locked().clone()
    }

    /// `launch` as its agent starts on it, holding the model proxy's address and a token
    /// of its own in place of the slots. The token of any agent before it stops working.
    pub fn with_model_token(&self, launch: &ChatLaunch) -> Result<ChatLaunch, String> {
        let (grant, resolved) = self.model_token(launch)?;
        self.keep_model_grant(grant);
        Ok(resolved)
    }

    /// `launch` with the model proxy's address and a new token in place of the slots, and the
    /// grant that keeps the token working, while the chat's agent keeps its own.
    pub fn model_token(
        &self,
        launch: &ChatLaunch,
    ) -> Result<(Option<ModelGrant>, ChatLaunch), String> {
        let granted = match self.core.upgrade() {
            Some(core) => core.model_proxy().grant_chat(&core, launch)?,
            None => None,
        };
        Ok(match granted {
            Some((grant, resolved)) => (Some(grant), resolved),
            None => (None, launch.clone()),
        })
    }

    /// The chat's agent now runs on `grant`'s token, and the token of any agent before it stops
    /// working.
    pub fn keep_model_grant(&self, grant: Option<ModelGrant>) {
        *self.model_grant.locked() = grant;
    }

    pub fn drop_model_grant(&self) {
        *self.model_grant.locked() = None;
    }

    pub fn hold_model_grant(&self, grant: ModelGrant) {
        *self.model_grant.locked() = Some(grant);
    }

    fn set_current(&self, launch: ChatLaunch) {
        let mut current = self.current.locked();
        *current = launch;
    }

    /// Tells the feed something that neither starts nor ends a turn: those go through
    /// [`Self::begin_turn`], [`Self::finish_turn`], [`Self::fail_turn`] and [`Self::error`].
    pub fn emit(&self, kind: ChatEventKind, payload: Value) {
        if kind != ChatEventKind::SessionUpdate {
            self.feed.emit(kind, payload);
            self.publish_state();
            return;
        }
        match UpdateKind::within(&payload) {
            Some(UpdateKind::ToolCall) => {
                self.note_streamed();
                self.turn.locked().had_tools = true;
                self.note_tool_state(&payload, true);
                self.note_tool_call(&payload);
            }
            Some(UpdateKind::ToolCallUpdate) => {
                self.note_streamed();
                self.note_tool_state(&payload, false);
            }
            Some(UpdateKind::AgentMessageChunk | UpdateKind::AgentThoughtChunk) => {
                self.note_streamed();
            }
            Some(UpdateKind::SessionInfoUpdate | UpdateKind::AccountSwitched) => {
                self.note_session(&payload)
            }
            _ => {}
        }
        let cost = feed::reported_cost(&payload);
        let may_emit_gif = UpdateKind::within(&payload) == Some(UpdateKind::AgentMessageChunk)
            && payload
                .pointer("/update/content/text")
                .and_then(Value::as_str)
                .is_some_and(|text| {
                    text.contains("[gif:") || (self.feed.has_pending_gif() && text.contains(']'))
                });
        let allow_gifs = !may_emit_gif || self.gifs_enabled();
        let asks = self.feed.emit_with_gifs(kind, payload, allow_gifs);
        if let (Some(cost), Some(core)) = (cost, self.core.upgrade()) {
            (core.chat_above().spend_reported)(&core, self.agent_id(), cost);
        }
        self.send_gifs(asks);
        self.finish_held();
    }

    /// Finds each GIF the reply asked for and puts it in the place the feed held for it, or
    /// gives the place up when there is none.
    fn send_gifs(&self, asks: Vec<feed::GifAsk>) {
        if asks.is_empty() {
            return;
        }
        let Some(core) = self.core.upgrade() else {
            return;
        };
        let feed = self.feed.clone();
        tokio::spawn(async move {
            for ask in asks {
                let gif = crate::server::gifs::find(&core, &ask.ask).await.ok();
                feed.emit(ChatEventKind::Gif, json!({ "slot": ask.slot, "gif": gif }));
            }
        });
    }

    /// A turn starts, whoever prompted it.
    /// The person asked the turn at work to stop, so its lead hears it was them.
    pub fn stop_asked(&self) {
        let mut state = self.turn.locked();
        if state.running() {
            state.stop_asked = true;
        }
    }

    pub fn begin_turn(&self) {
        {
            let mut state = self.turn.locked();
            state.turned = true;
            state.unreported = true;
            state.failure = None;
            state.stop_asked = false;
            state.had_tools = false;
            if state.turn == Turn::Held {
                state.turn = Turn::Idle;
            }
        }
        self.open_tools.locked().clear();
        if let Some(core) = self.core.upgrade() {
            (core.chat_above().note_activity)(&core, self.agent_id(), Activity::Started);
        }
        self.note_resumable();
        self.feed.emit(ChatEventKind::TurnStarted, json!({}));
        self.publish_state();
    }

    /// The turn at work ended with `answer`. The feed hears under the lock the turn goes idle
    /// under, so whoever reads the chat as idle finds in its transcript why it stopped.
    pub fn finish_turn(&self, answer: Value) {
        self.finish(answer, |_| true);
    }

    fn finish(&self, answer: Value, ends: impl FnOnce(Turn) -> bool) {
        let cancelled = sikemux_fold::update::stop_reason(&answer) == Some(StopReason::Cancelled);
        let holds = !cancelled && self.feed.running_subagents() > 0;
        let (new_hold, by_person) = {
            let mut state = self.turn.locked();
            if !ends(state.turn) {
                return;
            }
            let by_person = std::mem::take(&mut state.stop_asked);
            self.feed.emit(ChatEventKind::TurnCompleted, answer);
            let was_held = state.turn == Turn::Held;
            state.turn = if holds { Turn::Held } else { Turn::Idle };
            if holds && !was_held {
                state.holds += 1;
            }
            ((holds && !was_held).then_some(state.holds), by_person)
        };
        self.open_tools.locked().clear();
        self.turn_over.notify_waiters();
        if let Some(hold) = new_hold {
            self.end_held_after(SUBAGENT_WAIT, hold, true);
        }
        if holds {
            if let Some(core) = self.core.upgrade() {
                core.changed(What::Agents);
            }
            self.publish_state();
            return;
        }
        let ending = if cancelled {
            Ending::Stopped { by_person }
        } else {
            match self.take_failure() {
                Some(failure) => Ending::Failed(failure),
                None => Ending::Finished,
            }
        };
        self.tell_of_ending(Activity::Finished { cancelled }, Some(ending));
    }

    /// `failure` ended the turn at work, with no answer to it, in one step as
    /// [`Self::finish_turn`] does.
    pub fn fail_turn(&self, failure: Value) {
        self.tell_failure(failure, |state, feed, failure| {
            feed.emit(ChatEventKind::Error, failure);
            if state.running() {
                state.turn = Turn::Idle;
            }
        });
        self.open_tools.locked().clear();
        self.turn_over.notify_waiters();
    }

    /// Says `failure`, which leaves whatever is at work going on.
    pub fn error(&self, failure: Value) {
        self.tell_failure(failure, |state, feed, mut failure| {
            if let (true, Some(fields)) = (state.running(), failure.as_object_mut()) {
                fields.insert(sikemux_fold::update::TURN_GOES_ON.to_owned(), json!(true));
            }
            feed.emit(ChatEventKind::Error, failure);
        });
    }

    /// The chat ends on `failure`, and the turn at work with it, which the agent's lead hears
    /// as how the chat ended.
    pub fn fail_for_good(&self, failure: Value) {
        self.tell_failure(failure, |_, feed, failure| {
            feed.emit(ChatEventKind::Error, failure);
        });
    }

    fn tell_failure(
        &self,
        failure: Value,
        tell: impl FnOnce(&mut TurnProgress, &Arc<Feed>, Value),
    ) {
        let message = failure
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        // An error that arrives once nothing is at work on the turn any more ended it.
        let ending = {
            let mut state = self.turn.locked();
            tell(&mut state, &self.feed, failure);
            (state.turn == Turn::Idle && state.unreported).then(|| Ending::Failed(message.clone()))
        };
        self.tell_of_ending(Activity::Problem(&message), ending);
    }

    /// What follows a turn's end or a failure: the core hears of it, then the lead of `ending`
    /// when there is one, and messages waiting for the turn to end go in unless it was stopped.
    fn tell_of_ending(&self, activity: Activity<'_>, ending: Option<Ending>) {
        let ending = ending.filter(|ending| {
            !(matches!(ending, Ending::Stopped { .. })
                && self.moving_on.swap(false, Ordering::AcqRel))
        });
        let carries_on = ending
            .as_ref()
            .is_some_and(|ending| !matches!(ending, Ending::Stopped { .. }));
        let finished = matches!(ending, Some(Ending::Finished));
        self.meter.turn_ended(finished);
        if let Some(core) = self.core.upgrade() {
            if finished {
                (core.chat_above().questions_reply_read)(&core, self.agent_id());
            }
            (core.chat_above().note_activity)(&core, self.agent_id(), activity);
            if let Some(ending) = ending {
                self.report_turn(&core, ending);
            }
        }
        self.publish_state();
        if carries_on {
            self.send_queued_later();
        }
        self.suggest_if_watched();
    }

    /// Asks the agent what the person sends next, once for each finished turn and only while
    /// someone has the chat open.
    pub fn suggest_if_watched(&self) {
        let resting = !self.turn_running() && !self.feed.has_queued() && !self.meter.compacting();
        if resting && self.feed.watched() && self.meter.take_suggestion(self.provider() == "claude")
        {
            let _ = self.send(ChatCommand::Suggest);
        }
    }

    /// Keeps on the agent's record the session a turn just ran in, which the
    /// provider saved, so the agent can be resumed on it.
    fn note_resumable(&self) {
        let (Some(core), Some(start)) = (self.core.upgrade(), self.feed.start()) else {
            return;
        };
        let known = core.workspaces().agent(self.agent_id());
        if known.is_none_or(|agent| agent.resume_id.as_deref() == Some(start.session_id.as_str())) {
            return;
        }
        let _ = core.workspaces().edit_agent(self.agent_id(), |agent| {
            agent.resume_id = Some(start.session_id)
        });
    }

    /// Keeps on the agent's record what the session says of it: the title the
    /// agent gave it, and the account it moved to.
    fn note_session(&self, payload: &Value) {
        let Some(core) = self.core.upgrade() else {
            return;
        };
        if let Some(account) = payload.pointer("/update/account").and_then(Value::as_str) {
            let _ = core.workspaces().edit_agent(self.agent_id(), |agent| {
                agent.profile_id = Some(account.to_owned())
            });
        }
        let title = feed::session_title(payload);
        super::workspace::retitle(&core, self.agent_id(), title, false);
    }

    /// What the chat is doing, in the words every app shows an agent by.
    pub fn state_now(&self) -> AgentState {
        if !self.permissions.locked().is_empty() {
            AgentState::Blocked
        } else if self.working() || self.feed.running_subagents() > 0 {
            AgentState::Working
        } else if self.feed.start().is_some() {
            AgentState::Idle
        } else {
            AgentState::Unknown
        }
    }

    /// Tells every app what the chat is doing whenever that changes, so none
    /// has to work it out from the transcript a pane happens to hold.
    pub fn publish_state(&self) {
        self.publish(self.state_now());
    }

    fn publish(&self, state: AgentState) {
        let mut published = self.published.locked();
        if *published == state {
            return;
        }
        *published = state;
        drop(published);
        if let Some(core) = self.core.upgrade() {
            super::agent::publish_chat_state(&core, self.agent_id(), state);
        }
    }

    fn note_tool_call(&self, payload: &Value) {
        let update = &payload["update"];
        let Some(core) = self.core.upgrade() else {
            return;
        };
        let tool = update["name"]
            .as_str()
            .or_else(|| update["title"].as_str())
            .unwrap_or_default();
        (core.chat_above().messages_used_tool)(&core, self.agent_id(), tool);
    }

    /// Finishes a held turn once its last subagent has ended, unless the agent
    /// starts a turn of its own to answer it first.
    pub fn finish_held(&self) {
        let hold = {
            let state = self.turn.locked();
            if state.turn != Turn::Held {
                return;
            }
            state.holds
        };
        if self.feed.running_subagents() == 0 {
            self.end_held_after(SUBAGENT_WAKE_GRACE, hold, false);
        }
    }

    /// Ends held turn `hold` as finished after `wait`, should it still be held then.
    /// It waits for its subagents unless `giving_up`, which ends them as failed once
    /// none has been heard from for [`SUBAGENT_WAIT`].
    fn end_held_after(&self, wait: Duration, hold: u64, giving_up: bool) {
        let core = self.core.clone();
        let agent_id = self.agent_id().to_owned();
        let generation = self.generation;
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            let Some(core) = core.upgrade() else { return };
            let Some(chat) = core.chats().get(&agent_id) else {
                return;
            };
            if chat.generation != generation || !giving_up && chat.feed.running_subagents() > 0 {
                return;
            }
            let still_heard = (chat.feed.subagent_heard())
                .and_then(|heard| SUBAGENT_WAIT.checked_sub(heard.elapsed()))
                .filter(|left| giving_up && !left.is_zero());
            if let Some(left) = still_heard {
                chat.end_held_after(left, hold, true);
                return;
            }
            {
                let mut state = chat.turn.locked();
                if state.turn != Turn::Held || state.holds != hold {
                    return;
                }
                state.turn = Turn::Idle;
            }
            chat.turn_over.notify_waiters();
            if giving_up {
                chat.feed.give_up_subagents();
            }
            let cancelled = (core.chat_above().stopped_by_agent)(&core, &agent_id);
            let ending = match cancelled {
                true => Ending::Stopped { by_person: false },
                false => Ending::Finished,
            };
            chat.tell_of_ending(Activity::Finished { cancelled }, Some(ending));
        });
    }

    /// The turn in progress failed, which the lead hears in place of its end,
    /// or of the chat's when that comes first, and the inbox lists as `fault`.
    pub fn turn_failing(&self, failure: &Value, fault: Fault) {
        let message = failure
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let kind = (failure.get("failure"))
            .and_then(|failure| failure.get("kind"))
            .and_then(|kind| serde_json::from_value(kind.clone()).ok());
        if let Some(core) = self.core.upgrade() {
            (core.chat_above().inbox_failed)(&core, self.agent_id(), message, fault, kind);
        }
        self.turn.locked().failure = Some(message.to_owned());
    }

    fn take_failure(&self) -> Option<String> {
        self.turn.locked().failure.take()
    }

    /// Takes whether the lead has yet to hear how the turn that started went.
    fn take_unreported(&self) -> bool {
        std::mem::take(&mut self.turn.locked().unreported)
    }

    /// Tells the agent's lead how its turn ended, once per turn.
    fn report_turn(&self, core: &Arc<Core>, ending: Ending) {
        if self.take_unreported() {
            (core.chat_above().note_ending)(core, self.agent_id(), ending);
        }
    }

    /// Tells the agent's lead the chat has ended, when that cut a turn short,
    /// failed to start, or went away by itself after it had started.
    fn report_end(&self, core: &Arc<Core>, result: &Result<SessionEnd, String>) {
        let mid_turn = self.take_unreported();
        let failed = result.is_err();
        let went_away = self.is_ready() && !matches!(result, Ok(SessionEnd::Requested));
        if !mid_turn && !went_away && !failed {
            return;
        }
        let asked = matches!(result, Ok(SessionEnd::Requested));
        let reason = match result {
            Err(error) => Some(error.clone()),
            Ok(SessionEnd::Requested) => None,
            Ok(_) => self.take_failure(),
        };
        (core.chat_above().note_ending)(
            core,
            self.agent_id(),
            Ending::Gone {
                reason,
                mid_turn,
                asked,
            },
        );
    }

    pub fn note_cli_version(&self, version: &str) {
        let mut known = self.cli_version.locked();
        *known = Some(version.to_owned()).filter(|version| !version.is_empty());
    }

    /// How long to wait before starting the agent again after it stopped by
    /// itself, or none once it has stopped too often lately.
    pub fn restart_after(&self) -> Option<Duration> {
        let now = std::time::Instant::now();
        let mut restarts = self.restarts.locked();
        restarts.retain(|at| now.duration_since(*at) < RESTART_WINDOW);
        if restarts.len() >= MAX_RESTARTS {
            return None;
        }
        let first = self
            .core
            .upgrade()
            .map_or(RESTART_WAIT, |core| *core.restart_wait());
        let wait = first * (1 << restarts.len());
        restarts.push_back(now);
        Some(wait)
    }

    /// The agent was cut off in the turn at work. It ends in the transcript, so the one that
    /// carries it on starts clean, and its lead hears only of that one.
    pub fn cut_turn(&self) {
        {
            let mut state = self.turn.locked();
            if self.feed.in_turn() {
                self.feed.emit(
                    ChatEventKind::TurnCompleted,
                    turn_answer(StopReason::Cancelled),
                );
            } else {
                self.feed.clear_awaiting();
            }
            if state.running() {
                state.turn = Turn::Idle;
            }
        }
        self.open_tools.locked().clear();
        self.turn_over.notify_waiters();
    }

    /// Every process the chat's agent started that still runs.
    fn processes(&self) -> Vec<u32> {
        let agent = *self.agent.locked();
        agent.map(KeptAgent::processes).unwrap_or_default()
    }

    pub fn note_agent(&self, pid: u32, exit: Option<watch::Receiver<Option<String>>>) {
        let mut agent = self.agent.locked();
        *agent = KeptAgent::of(pid);
        *self.agent_exit.locked() = exit.map(|rx| (pid, rx));
    }

    pub(super) async fn wait_agent_exit(&self, deadline: tokio::time::Instant) {
        let tracked = self.agent_exit.locked().clone();
        if let Some((pid, mut exit)) = tracked {
            let _ = tokio::time::timeout_at(deadline, exit.wait_for(Option::is_some)).await;
            native::wait_owned_tree(pid, deadline).await;
        }
    }

    /// Writes down where the chat stands, with how its loop says its turns go.
    pub fn keep(&self, progress: kept::Progress<'_>) {
        self.reloadable
            .store(progress.reloadable, Ordering::Release);
        let (running, working) = {
            let state = self.turn.locked();
            (state.turn == Turn::Prompted, state.turn != Turn::Idle)
        };
        self.keeper.keep(KeptChat {
            launch: self.current_now(),
            from_shell: Vec::new(),
            keys: Vec::new(),
            origin: self.origin.clone(),
            feed: self.feed.id().to_owned(),
            agent: *self.agent.locked(),
            working,
            prompt: progress.prompt.filter(|_| running).cloned(),
            offline: progress
                .failed
                .filter(|_| self.offline_failed.load(Ordering::Acquire))
                .cloned(),
            reloadable: progress.reloadable,
            unstarted: self.unstarted(),
            brief: self.brief(),
        });
    }

    pub fn cli_version(&self) -> Option<String> {
        self.cli_version.locked().clone()
    }

    /// The agent began work nobody here asked for, such as answering a
    /// background task that finished.
    pub fn work_started(&self) {
        let starts = {
            let mut state = self.turn.locked();
            let starts = matches!(state.turn, Turn::Idle | Turn::Held);
            if starts {
                state.turn = Turn::Unprompted;
                self.turn_seq.fetch_add(1, Ordering::AcqRel);
            }
            starts
        };
        if starts {
            self.begin_turn();
        }
    }

    /// The work nobody here asked for is over.
    pub fn work_ended(&self, stop_reason: StopReason) {
        self.finish(turn_answer(stop_reason), |turn| turn == Turn::Unprompted);
    }

    /// The agent was asked to stop, with `sent` saying whether the ask got
    /// there. Turn `turn`, when it runs, has a while to end before `stalled`
    /// is told; work nobody here asked for is over at once.
    pub fn cancel_sent(
        &self,
        sent: Result<(), String>,
        turn: u64,
        stalled: &mpsc::UnboundedSender<u64>,
    ) {
        if let Err(error) = sent {
            self.error(rebind::error_message(error));
        }
        if self.prompted() {
            stall_later(turn, stalled);
        } else {
            self.work_ended(StopReason::Cancelled);
        }
    }

    /// Takes a question the agent asked with its CLI's own tool into
    /// Sikemux's, and says what the agent is told in its place.
    pub fn ask_question(&self, input: &Value) -> String {
        match self.core.upgrade() {
            Some(core) => (core.chat_above().questions_ask_from_cli)(&core, self.agent_id(), input),
            None => "Sikemux is shutting down; ask again later.".to_owned(),
        }
    }

    pub fn ask_dialog(
        &self,
        dialog: String,
        header: &str,
        text: &str,
        choices: Vec<QuestionChoice>,
    ) -> Result<(), String> {
        let core = self.core.upgrade().ok_or("Sikemux is shutting down")?;
        (core.chat_above().questions_ask_for_dialog)(
            &core,
            self.agent_id(),
            dialog,
            header,
            text,
            choices,
        )
    }

    pub fn withdraw_dialogs(&self, only: Option<&str>) {
        if let Some(core) = self.core.upgrade() {
            (core.chat_above().questions_withdraw_dialogs)(&core, self.agent_id(), only);
        }
    }

    /// Takes down the question about the tool call `tool_call_id`, which no longer waits.
    pub fn withdraw_permission(&self, tool_call_id: &str) {
        let taken = {
            let mut permissions = self.permissions.locked();
            let found = permissions.iter().find_map(|(id, pending)| {
                let asks = pending.request.pointer("/toolCall/toolCallId");
                (asks.and_then(Value::as_str) == Some(tool_call_id)).then(|| id.clone())
            });
            found.and_then(|id| permissions.remove(&id).map(|pending| (id, pending)))
        };
        if let Some((id, pending)) = taken {
            self.permission_closed(pending.at, None);
            self.feed.forget_permission(&id);
            self.cleared(&id);
        }
    }

    pub fn letter_unread(&self, text: String) {
        if let Some(core) = self.core.upgrade() {
            (core.chat_above().letter_returned)(&core, self.agent_id(), text);
        }
    }

    /// Records the files a tool call changed once `update` says it is done.
    /// Only while the agent works, its turn or the subagents and background
    /// tasks that outlive it, so history read back again is not counted twice.
    pub fn note_edits(&self, update: &Value) {
        let working = self.working()
            || self.meter.compacting()
            || self.feed.running_subagents() > 0
            || self.feed.running_tasks() > 0;
        if !working {
            return;
        }
        let Some(core) = self.core.upgrade() else {
            return;
        };
        (core.chat_above().tool_updated)(&core, self, update);
    }

    pub async fn turn_ended(&self) {
        loop {
            let over = self.turn_over.notified();
            if !self.prompted() {
                return;
            }
            over.await;
        }
    }

    /// Waits until no turn is at work and no subagent of one still runs, or the chat ends.
    pub async fn settled(&self) {
        let mut readiness = self.readiness.subscribe();
        loop {
            let over = self.turn_over.notified();
            let at_work = {
                let state = self.turn.locked();
                state.running() || state.turn == Turn::Held
            };
            if !at_work {
                return;
            }
            tokio::select! {
                () = over => {}
                _ = readiness.wait_for(|readiness| matches!(readiness, Readiness::Ended(_))) => return,
            }
        }
    }

    pub fn prompted(&self) -> bool {
        self.turn.locked().turn == Turn::Prompted
    }

    pub fn can_steer(&self) -> bool {
        self.feed
            .start()
            .and_then(|start| start.capabilities.get("steering").and_then(Value::as_bool))
            .unwrap_or(false)
    }

    /// A prompt this side sent is being answered from now. Answers whether one already was.
    pub fn start_prompted(&self) -> bool {
        self.message_waiting.store(false, Ordering::Release);
        let mut state = self.turn.locked();
        let was = state.turn == Turn::Prompted;
        state.turn = Turn::Prompted;
        if !was {
            self.turn_seq.fetch_add(1, Ordering::AcqRel);
        }
        was
    }

    pub fn turn_seq(&self) -> u64 {
        self.turn_seq.load(Ordering::Acquire)
    }

    pub fn unprompted(&self) -> bool {
        self.turn.locked().turn == Turn::Unprompted
    }

    /// The turn nobody here prompted is over. Answers whether one was running.
    pub fn end_unprompted(&self) -> bool {
        let mut state = self.turn.locked();
        let was = state.turn == Turn::Unprompted;
        if was {
            state.turn = Turn::Idle;
        }
        was
    }

    pub fn turn_running(&self) -> bool {
        self.turn.locked().running()
    }

    /// Whether the agent is at work on a turn, or on subagents a turn that ended left going.
    pub fn working(&self) -> bool {
        self.turn.locked().turn != Turn::Idle
    }

    /// A turn of this chat was answered, so its provider has it saved. A turn the person
    /// stopped does not move the chat to a fresh session that has not answered one yet.
    pub fn note_answered(&self, stopped: bool) {
        self.turn.locked().answered = true;
        if !stopped {
            self.rotation.answered();
        }
    }

    /// Every agent still asks before some actions in its most open mode, such as
    /// Claude Code for an `rm -rf` of a computed path, and some agents have no
    /// such mode at all, so under YOLO the host says yes for the person.
    pub fn approves(&self) -> bool {
        self.feed.permission_mode() == PermissionMode::Bypass
    }

    /// Whether Universal Auto Mode is active for this chat (across all CLI harnesses).
    pub fn auto_mode(&self) -> bool {
        self.feed.permission_mode() == PermissionMode::Auto
    }

    pub(crate) fn begin_changing_mode(self: &Arc<Self>) -> ChangingModeGuard {
        if self.changing_mode_count.fetch_add(1, Ordering::AcqRel) == 0 {
            self.feed.set_changing_mode(true);
        }
        ChangingModeGuard {
            chat: Arc::clone(self),
        }
    }

    pub fn set_permission_mode(&self, mode: PermissionMode) {
        self.sync_permission_mode(mode, true);
    }

    /// Updates this chat's feed, launch, and workspace agent permission mode. Callers performing
    /// a batch reconciliation can pass `broadcast_view = false` and emit `What::View` once.
    pub fn sync_permission_mode(&self, mode: PermissionMode, broadcast_view: bool) {
        self.feed.set_permission_mode(mode);
        self.current.locked().permission_mode = mode;
        if let Some(core) = self.core.upgrade() {
            core.workspaces()
                .sync_agent_permission_mode(self.agent_id(), mode);
            if broadcast_view {
                core.changed(What::ViewNow);
            }
        }
    }

    /// Puts a prompt in the chat's record.
    pub fn record_prompt(
        &self,
        message_id: Option<&str>,
        text: &str,
        paths: &[String],
        context: &[ChatContext],
        whose: Whose,
    ) {
        let ask = match (whose.person, self.core.upgrade()) {
            (true, Some(core)) => {
                (core.chat_above().auto_classifier_human_turn)(&core, self.agent_id());
                let filed = context.iter().find_map(ChatContext::reply_on);
                (core.chat_above().now_person_asked)(&core, self.agent_id(), text, paths, filed)
            }
            _ => None,
        };
        *self.answering.locked() = ask;
        self.feed
            .prompted(message_id, text, paths, context, whose, ask);
    }

    /// The person's ask the turn now running answers, by number.
    pub fn answering(&self) -> Option<u64> {
        self.answering.locked().filter(|_| self.working())
    }

    pub fn mark_ready(&self, mut start: ChatStart) {
        let raw_options = start
            .setup
            .get("configOptions")
            .cloned()
            .unwrap_or(Value::Null);
        if let Some(core) = self.core.upgrade() {
            let launch = self.current_launch();
            let launcher = offers::launcher_for(self, &launch);
            let told = ModelPick {
                model: launch.model,
                effort: launch.effort,
            };
            core.workspaces()
                .note_config_options(&launcher, &raw_options, &told);
            if !crate::acp::pickers::options_offer_any(&raw_options, "model") {
                if let Some(hydrated) = offers::hydrate_degraded_options(&core, self, &raw_options)
                {
                    if let Some(setup) = start.setup.as_object_mut() {
                        setup.insert("configOptions".to_owned(), hydrated);
                    }
                }
            }
            core.names()
                .note_session(self.agent_id(), &start.session_id);
        }
        let options = start.setup.get("configOptions").unwrap_or(&Value::Null);
        self.feed.set_start(start.clone());
        self.tell_options(&start.session_id, options);
        self.tell_saved_usage(&start.session_id, &start.setup);
        self.readiness.send_replace(Readiness::Ready(start));
        if let Some(core) = self.core.upgrade() {
            (core.chat_above().chief_chat_ready)(&core, self);
            (core.chat_above().memory_chat_ready)(&core, self);
            core.changed(What::Agents);
        }
    }

    /// Keeps what the session offers to pick in the chat's history, which a rebuilt chat
    /// replays over its start, so it outlasts the offers made before the session started.
    pub fn tell_options(&self, session_id: &str, options: &Value) {
        if !options.is_array() {
            return;
        }
        self.emit(
            ChatEventKind::SessionUpdate,
            json!({
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": UpdateKind::ConfigOptionUpdate,
                    "configOptions": options,
                },
            }),
        );
    }

    pub fn is_ready(&self) -> bool {
        matches!(*self.readiness.borrow(), Readiness::Ready(_))
    }

    /// Whether the session is still starting, so it may take a prompt any moment.
    pub fn is_starting(&self) -> bool {
        matches!(*self.readiness.borrow(), Readiness::Starting)
    }

    fn end(&self, error: Option<String>) {
        self.message_waiting.store(false, Ordering::Release);
        self.readiness.send_if_modified(|readiness| {
            if matches!(readiness, Readiness::Ended(_)) {
                return false;
            }
            *readiness = Readiness::Ended(error);
            true
        });
    }

    /// Resolves once the session is ready, with why it never got there
    /// otherwise.
    async fn until_ready(&self) -> Result<ChatStart, String> {
        let mut readiness = self.readiness.subscribe();
        let settled = readiness
            .wait_for(|readiness| !matches!(readiness, Readiness::Starting))
            .await
            .map(|readiness| readiness.clone());
        match settled {
            Ok(Readiness::Ready(start)) => Ok(start),
            Ok(Readiness::Ended(Some(error))) => Err(error),
            _ => Err("This chat stopped before it was ready".into()),
        }
    }

    /// Keeps the request until the person answers it. False when it could
    /// not be kept, in which case it was answered as cancelled.
    pub fn hold_permission(
        &self,
        request_id: String,
        option_ids: Vec<String>,
        answer: Respond,
        request: Value,
        reply: Value,
    ) -> bool {
        let mut permissions = self.permissions.locked();
        let pending = PendingPermission {
            option_ids,
            answer,
            request,
            at: epoch_ms(),
            reply,
        };
        let attention = self.attention(&request_id, &pending);
        permissions.insert(request_id, pending);
        drop(permissions);
        if let Some(core) = self.core.upgrade() {
            (core.chat_above().note_activity)(&core, self.agent_id(), Activity::NeedsYou);
        }
        self.announce(&Event::Attention {
            attention: Box::new(attention),
        });
        self.publish_state();
        true
    }

    /// Keeps asking a question an earlier core put to the person, who has
    /// been shown it already.
    pub fn hold_again(&self, asked: Asked, answer: Respond) {
        let mut permissions = self.permissions.locked();
        permissions.insert(
            asked.request_id,
            PendingPermission {
                option_ids: asked.option_ids,
                answer,
                request: asked.request,
                at: asked.at,
                reply: asked.reply,
            },
        );
    }

    /// The questions still put to the person, as plain data.
    fn asked(&self) -> Vec<Asked> {
        let permissions = self.permissions.locked();
        let mut asked: Vec<Asked> = permissions
            .iter()
            .map(|(request_id, pending)| Asked {
                request_id: request_id.clone(),
                option_ids: pending.option_ids.clone(),
                request: pending.request.clone(),
                at: pending.at,
                reply: pending.reply.clone(),
            })
            .collect();
        asked.sort_by_key(|asked| asked.at);
        asked
    }

    fn attention(&self, request_id: &str, pending: &PendingPermission) -> Attention {
        Attention {
            id: request_id.to_owned(),
            kind: AttentionKind::Permission,
            agent_id: self.launch.agent_id.clone(),
            provider: self.launch.provider.clone(),
            cwd: self.launch.cwd.clone(),
            request: pending.request.clone(),
            at: pending.at,
            choices: permission::choices(&pending.request),
        }
    }

    pub fn attentions(&self) -> Vec<Attention> {
        self.permissions
            .locked()
            .iter()
            .map(|(request_id, pending)| self.attention(request_id, pending))
            .collect()
    }

    fn announce(&self, event: &Event) {
        if let Some(core) = self.core.upgrade() {
            core.changed(What::Event(event));
        }
    }

    fn cleared(&self, request_id: &str) {
        self.announce(&Event::AttentionCleared {
            id: request_id.to_owned(),
            agent_id: self.launch.agent_id.clone(),
        });
        self.publish_state();
        if let Some(core) = self.core.upgrade() {
            (core.chat_above().hosts_rows_moved)(&core);
        }
    }

    fn permission_closed(&self, asked_at: u64, answered_by: Option<&Peer>) {
        if let Some(core) = self.core.upgrade() {
            let waited = Duration::from_millis(epoch_ms().saturating_sub(asked_at));
            core.activity_log()
                .call_closed("permission", answered_by, waited);
        }
    }

    pub fn cancel_permissions(&self) {
        let pending: Vec<_> = self.permissions.locked().drain().collect();
        for (request_id, request) in pending {
            self.permission_closed(request.at, None);
            self.feed.forget_permission(&request_id);
            self.cleared(&request_id);
            (request.answer)(None);
        }
    }

    pub fn pending_permissions(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.permissions.locked().keys().cloned().collect();
        ids.sort();
        ids
    }

    fn reply_permission(
        &self,
        request_id: &str,
        option_id: Option<String>,
        peer: &Peer,
    ) -> CoreResult<()> {
        // Answered with the list held, so the answer is written to the agent
        // before the chat can let go of it.
        let mut permissions = self.permissions.locked();
        if self.releasing.load(Ordering::Acquire) {
            return Err(super::updating::UPDATING.into());
        }
        let request = {
            let Some(request) = permissions.get(request_id) else {
                return Err(permission_gone());
            };
            if let Some(option_id) = &option_id {
                if !request.option_ids.contains(option_id) {
                    return Err("That permission request does not offer this answer".into());
                }
            }
            permissions.remove(request_id).ok_or_else(permission_gone)?
        };
        (request.answer)(option_id);
        drop(permissions);
        self.permission_closed(request.at, Some(peer));
        self.feed.forget_permission(request_id);
        self.cleared(request_id);
        Ok(())
    }

    /// Names the MCP app a call showed on the update that ends it.
    pub fn mark_app(&self, update: &mut Value) {
        if let Some(core) = self.core.upgrade() {
            core.mcp_apps().mark(update);
        }
    }

    pub fn send(&self, command: ChatCommand) -> CoreResult<()> {
        if self.unstarted.load(Ordering::Acquire) {
            match command {
                ChatCommand::Compact | ChatCommand::TakeHandoff => {
                    self.meter.compaction_failed();
                    return Ok(());
                }
                ChatCommand::Cancel
                | ChatCommand::StopTask { .. }
                | ChatCommand::DiscardFailed
                | ChatCommand::Suggest => return Ok(()),
                ChatCommand::HandOver { reply } => {
                    let _ = reply.send(Err("it had not started".into()));
                    return Ok(());
                }
                _ => self.start_agent(),
            }
        }
        let wakes_handoff = command.wakes_handoff();
        self.commands.send(command).map_err(|_| STOPPED)?;
        if wakes_handoff {
            self.person_came.notify_one();
        }
        Ok(())
    }

    /// Starts the agent of a chat that waited for the person, once; later calls do nothing.
    pub fn start_agent(&self) {
        if self.unstarted.swap(false, Ordering::AcqRel) {
            self.emit(ChatEventKind::Status, json!({ "state": "starting" }));
            self.wanted.notify_one();
        }
    }

    /// Notes a message sent before the agent is ready, which a handoff would lose.
    pub fn note_message_waiting(&self) {
        if !self.is_ready() {
            self.message_waiting.store(true, Ordering::Release);
        }
    }

    pub fn message_waiting(&self) -> bool {
        self.message_waiting.load(Ordering::Acquire) || self.editing.load(Ordering::Acquire)
    }

    /// Holds `message_waiting` true until the returned guard drops, used while an edit waits on
    /// compaction or rewind before starting its turn.
    pub fn hold_editing(self: &Arc<Self>) -> EditingGuard {
        self.editing.store(true, Ordering::Release);
        EditingGuard(Arc::clone(self))
    }

    pub(crate) fn has_after_turn(&self) -> bool {
        !self.after_turn.locked().queue.is_empty()
    }

    /// Queues `command` to run after the current turn ends, preserving strict FIFO order across
    /// multiple queued commands via a single waiter task.
    pub(crate) fn queue_after_turn(self: &Arc<Self>, command: ChatCommand) {
        let start = {
            let mut after = self.after_turn.locked();
            after.queue.push_back(command);
            let start = !after.draining;
            after.draining = true;
            start
        };
        if !start {
            return;
        }
        let chat = Arc::clone(self);
        tokio::spawn(async move {
            tokio::select! {
                () = chat.turn_ended() => {
                    let mut after = chat.after_turn.locked();
                    after.draining = false;
                    while let Some(command) = after.queue.pop_front() {
                        let wakes_handoff = command.wakes_handoff();
                        if chat.commands.send(command).is_err() {
                            after.queue.clear();
                            break;
                        }
                        if wakes_handoff {
                            chat.person_came.notify_one();
                        }
                    }
                }
                () = chat.commands.closed() => {
                    let mut after = chat.after_turn.locked();
                    after.queue.clear();
                    after.draining = false;
                }
            }
        });
    }

    /// The person's Stop: a message still waiting for the agent no longer holds the chat.
    pub fn let_waiting_message_go(&self) {
        self.message_waiting.store(false, Ordering::Release);
    }

    pub fn unstarted(&self) -> bool {
        self.unstarted.load(Ordering::Acquire)
    }

    /// Whether the agent's first start brings no history the chat doesn't show already.
    pub fn history_in_place(&self) -> bool {
        self.launch.resume_id.is_none()
            || (self.saved_shown.load(Ordering::Acquire) && !*self.saved_reading.borrow())
    }

    pub async fn until_saved_read(&self) {
        let _ = self
            .saved_reading
            .subscribe()
            .wait_for(|reading| !reading)
            .await;
    }

    /// The person's Retry.
    pub fn retry_failed(&self) -> CoreResult<()> {
        self.offline_failed.store(false, Ordering::Release);
        self.send(ChatCommand::RetryFailed)?;
        self.person_came.notify_one();
        Ok(())
    }

    pub fn discard_failed(&self) -> CoreResult<()> {
        self.offline_failed.store(false, Ordering::Release);
        self.send(ChatCommand::DiscardFailed)?;
        self.send_queued_later();
        Ok(())
    }

    pub fn info(&self) -> ChatInfo {
        let start = self.feed.start();
        ChatInfo {
            agent_id: self.launch.agent_id.clone(),
            name: self
                .core
                .upgrade()
                .and_then(|core| core.names().name(self.agent_id())),
            provider: self.launch.provider.clone(),
            title: self.feed.title(),
            cwd: self.launch.cwd.clone(),
            session_id: start.as_ref().map(|start| start.session_id.clone()),
            state: if start.is_some() {
                ChatState::Ready
            } else {
                ChatState::Starting
            },
            running: self.turn_running(),
            pending_permissions: self.pending_permissions(),
            subagents: self.feed.running_subagents(),
            tasks: self.feed.running_tasks(),
            reconnecting: self.feed.reconnecting(),
            started_by: self.origin.started_by.clone(),
            launcher: self.origin.launcher.clone(),
            permission_mode: self.feed.permission_mode(),
            model: self.launch.model.clone(),
            model_provider: self.launch.model_provider.clone(),
            effort: self.launch.effort.clone(),
            unread: false,
            active_at: None,
            group: Default::default(),
            status: match self.state_now() {
                AgentState::Working => AgentStatus::Working,
                _ => AgentStatus::default(),
            },
            next_trigger: None,
            called_at: None,
            attention_rank: 0,
        }
    }

    /// Whether the provider has a saved session to load: one a turn answered,
    /// or one the chat was resumed from.
    pub fn has_answered(&self) -> bool {
        self.turn.locked().answered || self.launch.resume_id.is_some()
    }

    fn kept_by_provider(&self) -> bool {
        self.turn.locked().turned || self.launch.resume_id.is_some()
    }

    /// The launch the agent runs with now, in the mode, model and effort
    /// chosen since it started.
    pub fn current_now(&self) -> ChatLaunch {
        let current = self.current_launch();
        self.relaunch(&current).unwrap_or_else(|| ChatLaunch {
            permission_mode: self.feed.permission_mode(),
            ..current
        })
    }

    /// `launch` brought up to where the chat is: its session, once a turn has
    /// made the provider keep it, and the mode, model and effort chosen since.
    fn relaunch(&self, launch: &ChatLaunch) -> Option<ChatLaunch> {
        let start = self.feed.start()?;
        let setup = &start.setup;
        let effort_id = pickers::effort_config_id(setup).map(str::to_owned);
        let mut launch = launch.clone();
        launch.resume_id = self.kept_by_provider().then(|| start.session_id.clone());
        launch.permission_mode = self.feed.permission_mode();
        launch.model = current_choice(setup, "model").or(launch.model);
        launch.effort = effort_id
            .and_then(|id| current_choice(setup, &id))
            .or(launch.effort);
        Some(launch)
    }

    /// How to start this chat again on its provider session, once a turn has
    /// made the provider keep it.
    fn resumable(&self) -> Option<ChatRecord> {
        if !self.kept_by_provider() {
            return None;
        }
        Some(ChatRecord {
            launch: self.relaunch(&self.current_launch())?,
            origin: self.origin.clone(),
            notice: None,
            unstarted: false,
            brief: self.brief(),
        })
    }

    /// How to start this chat again: on its provider session once it has
    /// one, else afresh as it was launched.
    fn restart_record(&self) -> ChatRecord {
        self.resumable().unwrap_or_else(|| ChatRecord {
            launch: self.current_launch(),
            origin: self.origin.clone(),
            notice: None,
            unstarted: self.unstarted(),
            brief: self.brief(),
        })
    }

    /// Whether the chat can let go of its agent now. One that cannot, still
    /// starting or in the middle of a request, holds an update up. One whose
    /// agent never started has nothing to lose and waits again after it.
    pub fn handable(&self) -> bool {
        self.unstarted() || (self.is_ready() && self.at_rest.load(Ordering::Acquire))
    }

    /// Lets go of the agent, still running, for a core that replaces this
    /// one. Answers with how to start the chat again instead, and why, when
    /// it cannot.
    async fn hand_over(self: Arc<Self>) -> HandOver {
        let record = self.restart_record();
        if record.unstarted {
            Chats::halt(&self);
            return HandOver::Resume(Box::new(record));
        }
        let why = if self.handable() {
            match self.release().await {
                Ok(handed) => return HandOver::Live(Box::new(handed)),
                Err(why) => why,
            }
        } else if self.is_ready() {
            "it was busy with a request".to_owned()
        } else {
            "it was still starting".to_owned()
        };
        let deadline = tokio::time::Instant::now() + STOP_SETTLE;
        if let Some(task) = Chats::halt(&self) {
            let _ = tokio::time::timeout_at(deadline, task).await;
        }
        self.wait_agent_exit(deadline).await;
        HandOver::Resume(Box::new(ChatRecord {
            notice: Some(why),
            ..record
        }))
    }

    async fn release(&self) -> Result<HandedChat, String> {
        {
            let _permissions = self.permissions.locked();
            self.releasing.store(true, Ordering::Release);
        }
        let (reply, answer) = oneshot::channel();
        self.send(ChatCommand::HandOver { reply })
            .map_err(|_| "it had stopped".to_owned())?;
        let handed = match tokio::time::timeout(RELEASE_WAIT, answer).await {
            Ok(Ok(handed)) => handed?,
            Ok(Err(_)) => return Err("it had stopped".into()),
            Err(_) => return Err("it did not let go of its agent in time".into()),
        };
        let task = self.task.locked().take();
        if let Some(task) = task {
            let _ = tokio::time::timeout(STOP_SETTLE, task).await;
        }
        let Some((feed, subscribers)) = self.feed.release() else {
            kill_and_reap(handed.released.pid);
            return Err("its transcript could not be kept".into());
        };
        Ok(HandedChat {
            live: LiveChat {
                record: self.restart_record(),
                launch: self.launch.clone(),
                current: self.current_launch(),
                origin: self.origin.clone(),
                flags: self.turn.locked().clone(),
                feed,
                asked: self.asked(),
                session: handed.session,
                backend: handed.backend,
                agent: handed.released.record(),
                cli_version: self.cli_version(),
                model_grant: self.model_grant.locked().take().map(ModelGrant::hand_over),
                brief: self.brief(),
            },
            released: handed.released,
            subscribers,
        })
    }
}

/// A chat handed whole to a core that replaces this one: the agent goes on
/// running, and the new core reads on where this one stopped.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveChat {
    /// How to start the chat again should taking its agent up fail.
    pub record: ChatRecord,
    launch: ChatLaunch,
    current: ChatLaunch,
    origin: Origin,
    flags: TurnProgress,
    feed: FeedState,
    asked: Vec<Asked>,
    session: native::SessionState,
    backend: Value,
    pub agent: native::AgentRecord,
    cli_version: Option<String>,
    model_grant: Option<KeptGrant>,
    #[serde(default)]
    brief: Option<String>,
}

/// A [`LiveChat`] and the pipes to its agent, still open in this process.
pub struct HandedChat {
    pub live: LiveChat,
    pub released: native::Released,
    /// The clients that were hearing the chat, which hear it again if this
    /// core takes the chat back up after a failed update.
    pub subscribers: Vec<Arc<ClientConn>>,
}

pub enum HandOver {
    Live(Box<HandedChat>),
    /// Started again on its session, saying why.
    Resume(Box<ChatRecord>),
}

/// Tells `stalled` of turn `turn` once it has had a while to stop.
pub fn stall_later(turn: u64, stalled: &mpsc::UnboundedSender<u64>) {
    let stalled = stalled.clone();
    tokio::spawn(async move {
        tokio::time::sleep(CANCEL_GRACE).await;
        let _ = stalled.send(turn);
    });
}

/// A chat handed to a core that replaces this one, which starts it again on
/// the same provider session.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatRecord {
    pub launch: ChatLaunch,
    #[serde(flatten)]
    pub origin: Origin,
    /// Why the chat was started again rather than carried over, said in it
    /// once it is back.
    pub notice: Option<String>,
    /// Its agent never started, so it waits for the person again.
    #[serde(default)]
    pub unstarted: bool,
    /// The immutable system-prompt brief snapshot the session started with.
    #[serde(default)]
    pub brief: Option<String>,
}

pub fn permission_gone() -> CoreError {
    CoreError::of(
        ErrorKind::NotPending,
        "That permission request is no longer pending",
    )
}
