//! Reads what Claude Code writes on its output and emits fold session updates.

mod messages;
mod parse;
mod system;
mod tasks;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_process::sync::Locked;

use crate::acp::failure::Failure;
use crate::launch::{claude_model, claude_windows};
use crate::server::activity_log::{Compaction, ModelCall};

use super::super::super::cap;
use super::super::super::states::Held;
use super::super::super::Respond;
use super::super::process::Reads;
use super::super::session::Sink;
use super::apps::Apps;
use super::control::Control;
use super::messages::Message;
use super::permission;
use super::tools::TaskPlan;

pub(crate) use self::parse::available_commands;
use self::parse::default_window;

#[cfg(test)]
use self::parse::failure_of;
#[cfg(test)]
use super::super::super::feed;
#[cfg(test)]
use super::super::session::TurnEnd;
#[cfg(test)]
use crate::acp::failure::FailureKind;
#[cfg(test)]
use serde_json::json;
#[cfg(test)]
use sikemux_view::chat::StopReason;

#[derive(Serialize, Deserialize)]
pub struct Turn {
    pub number: u64,
    /// Every message sent into the turn; steered messages folded in share the prompt's result.
    pub messages: HashSet<String>,
    /// Steered messages queued by Claude Code whose own result is still pending.
    pub waiting: HashSet<String>,
    pub letters: HashMap<String, String>,
    pub cancelled: bool,
    pub failure: Option<Failure>,
}

const MAX_SENT: usize = 256;
pub(super) const MAX_COMPLETED_TOOLS: usize = 256;
pub(super) const MAX_COMPLETED_TASKS: usize = 128;
pub(super) const MAX_COMPLETED_SUBAGENTS: usize = 128;
pub(super) const MAX_FOREGROUND: usize = 64;

#[derive(Default, Serialize, Deserialize)]
pub struct Shared {
    pub turn: Option<Turn>,
    pub sent: HashSet<String>,
    #[serde(default)]
    pub sent_order: VecDeque<String>,
    pub mode: String,
    pub untitled: Option<String>,
    /// Core compaction runs on this message so the chat sees no turn for it.
    pub quiet: Option<String>,
    /// Hushed quiet turn requesting a handoff note; nothing it says reaches the chat.
    #[serde(default)]
    pub hushed: bool,
    pub handed: Option<String>,
    #[serde(default)]
    pub tool_hook: bool,
    #[serde(default)]
    pub long_picked: bool,
    /// The model name Claude was started on or switched to, until a turn says what it runs.
    #[serde(default)]
    pub picked: Option<String>,
    #[serde(default)]
    pub turns_ended: u64,
    #[serde(default)]
    pub on_credits: bool,
}

impl Shared {
    pub fn note_sent(&mut self, uuid: String) {
        if self.sent.insert(uuid.clone()) {
            self.sent_order.push_back(uuid);
        }
        let mut checked = 0;
        let limit = self.sent_order.len();
        while self.sent_order.len() > MAX_SENT && checked < limit {
            checked += 1;
            let Some(oldest) = self.sent_order.pop_front() else {
                break;
            };
            let pinned = self.turn.as_ref().is_some_and(|turn| {
                turn.messages.contains(&oldest) || turn.waiting.contains(&oldest)
            });
            if pinned {
                self.sent_order.push_back(oldest);
                continue;
            }
            self.sent.remove(&oldest);
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Tool {
    pub(super) name: String,
    pub(super) input: Value,
    pub(super) parent: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Child {
    pub(super) name: String,
    pub(super) parent: String,
    pub(super) ended: bool,
    pub(super) background: bool,
    pub(super) model: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Task {
    pub(super) name: String,
    pub(super) ended: bool,
    pub(super) agents: Option<Value>,
}

pub struct Reader {
    pub(super) sink: Sink,
    pub(super) control: Control,
    pub(super) shared: Arc<Mutex<Shared>>,
    pub(super) asking: Asking,
    pub(super) data: ReaderState,
    pub(super) apps: Apps,
    pub(super) reading_apps: usize,
    pub(super) held_back: VecDeque<Message>,
}

/// Serializable reader snapshot for handing a live Claude session across core restarts.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReaderState {
    pub(super) cwd: PathBuf,
    pub(super) session_id: String,
    pub(super) streamed: Vec<(u64, String, String)>,
    pub(super) stream_message_id: Option<String>,
    pub(super) tools: HashMap<String, Tool>,
    pub(super) shown: HashSet<String>,
    pub(super) children: HashMap<String, String>,
    pub(super) subagents: HashMap<String, Child>,
    pub(super) held: HashMap<String, Held<Value>>,
    pub(super) tasks: HashMap<String, Task>,
    /// Foreground shell tasks buffered in case Claude moves them to the background.
    pub(super) foreground: HashMap<String, Value>,
    #[serde(default)]
    pub(super) completed_tools: VecDeque<String>,
    #[serde(default)]
    pub(super) completed_tasks: VecDeque<String>,
    #[serde(default)]
    pub(super) completed_subagents: VecDeque<String>,
    pub(super) compaction: Option<String>,
    #[serde(default)]
    pub(super) told_no_size: bool,
    pub(super) offline_retries: bool,
    pub(super) task_plan: TaskPlan,
    pub(super) used: Option<u64>,
    pub(super) size: u64,
    #[serde(default)]
    pub(super) cost: Option<f64>,
    pub(super) model: Option<String>,
    #[serde(default = "default_window")]
    pub(super) window: u64,
    #[serde(default)]
    pub(super) account: Option<PathBuf>,
    /// The auto-compact window the person set for Claude Code, which Claude runs with.
    #[serde(default)]
    pub(super) chosen_window: Option<u64>,
    /// Where Claude last said it compacts, which `/autocompact` can move mid-chat.
    #[serde(default)]
    pub(super) compact_threshold: Option<u64>,
    #[serde(default)]
    pub(super) calls: Vec<ModelCall>,
    #[serde(default)]
    pub(super) compactions: Vec<Compaction>,
    #[serde(default)]
    pub(super) others_called: bool,
}

impl Reader {
    pub fn new(
        sink: Sink,
        control: Control,
        cwd: PathBuf,
        session_id: String,
        shared: Arc<Mutex<Shared>>,
        apps: Apps,
    ) -> Self {
        Self::restored(
            sink,
            control,
            shared,
            apps,
            ReaderState {
                cwd,
                session_id,
                streamed: Vec::new(),
                stream_message_id: None,
                tools: HashMap::new(),
                shown: HashSet::new(),
                children: HashMap::new(),
                subagents: HashMap::new(),
                held: HashMap::new(),
                tasks: HashMap::new(),
                foreground: HashMap::new(),
                completed_tools: VecDeque::new(),
                completed_tasks: VecDeque::new(),
                completed_subagents: VecDeque::new(),
                compaction: None,
                told_no_size: false,
                offline_retries: false,
                task_plan: TaskPlan::default(),
                used: None,
                size: 200_000,
                cost: None,
                model: None,
                window: cap::CLAUDE_WINDOW,
                account: None,
                chosen_window: None,
                compact_threshold: None,
                calls: Vec::new(),
                compactions: Vec::new(),
                others_called: false,
            },
        )
    }

    pub fn restored(
        sink: Sink,
        control: Control,
        shared: Arc<Mutex<Shared>>,
        apps: Apps,
        data: ReaderState,
    ) -> Self {
        Self {
            sink,
            asking: Asking {
                control: control.clone(),
                open: Arc::default(),
            },
            control,
            shared,
            data,
            apps,
            reading_apps: 0,
            held_back: VecDeque::new(),
        }
    }

    pub fn into_state(self) -> (ReaderState, Arc<Mutex<Shared>>) {
        (self.data, self.shared)
    }

    pub fn on_account(&mut self, account: Option<PathBuf>) {
        self.data.account = account;
    }

    pub fn chose_window(&mut self, window: Option<u64>) {
        self.data.chosen_window = window;
    }

    pub(super) fn compact_window(&self, model: Option<&str>, size: Option<u64>) -> u64 {
        self.data
            .chosen_window
            .unwrap_or_else(|| cap::claude_compact_window(model, size))
    }

    pub fn launched_with(&mut self, model: Option<&str>) {
        let learned = model.and_then(|model| {
            if claude_model::names_long_window(model) {
                Some(claude_model::LONG_WINDOW)
            } else {
                self.data
                    .account
                    .as_deref()
                    .and_then(|account| claude_windows::of(account, model))
            }
        });
        if let Some(size) = learned {
            self.data.size = self.data.size.max(size);
            self.sink.context_window(self.data.size);
        }
        self.data.window = self.compact_window(model, learned);
    }

    pub fn note_model(&mut self, model: &str) {
        if claude_model::names_long_window(model) {
            self.data.size = claude_model::LONG_WINDOW;
        } else if let Some(size) = self
            .data
            .account
            .as_deref()
            .and_then(|account| claude_windows::of(account, model))
        {
            self.data.size = self.data.size.max(size);
        }
        self.data.window = self.compact_window(Some(model), Some(self.data.size));
        self.sink.context_window(self.data.size);
    }

    pub fn asking(&self) -> Asking {
        self.asking.clone()
    }

    pub(super) fn turn_running(&self) -> bool {
        self.shared.locked().turn.is_some()
    }

    /// Routes an update to the chat or a subagent session, buffering until an unannounced child appears.
    pub(super) fn send(&mut self, parent: Option<&str>, update: Value) {
        if self.shared.locked().hushed {
            return;
        }
        let Some(parent) = parent else {
            self.sink.update(&self.data.session_id, update);
            return;
        };
        match self.data.children.get(parent) {
            Some(session)
                if self
                    .data
                    .subagents
                    .get(session)
                    .is_none_or(|child| child.ended) => {}
            Some(session) => self.sink.update(session, update),
            None => self
                .data
                .held
                .entry(parent.to_owned())
                .or_default()
                .push(update),
        }
    }

    /// Links a resumed subagent's `parent_tool_use_id` to its session when Claude uses a new call id.
    pub(super) fn link_child(&mut self, parent: Option<&str>, agent_id: Option<&str>) {
        let (Some(parent), Some(session)) = (parent, agent_id) else {
            return;
        };
        if self.data.children.contains_key(parent) {
            return;
        }
        let Some(child) = self.data.subagents.get(session) else {
            return;
        };
        let ended = child.ended;
        self.data
            .children
            .insert(parent.to_owned(), session.to_owned());
        let held = self.data.held.remove(parent).unwrap_or_default();
        if !ended {
            for update in held {
                self.sink.update(session, update);
            }
        }
    }

    pub(super) fn session_of(&self, parent: Option<&str>) -> String {
        parent
            .and_then(|parent| self.data.children.get(parent))
            .map_or_else(|| self.data.session_id.clone(), Clone::clone)
    }
}

pub enum Nudge {
    TaskStopped(String),
    AppRead,
}

impl Reads for Reader {
    type Nudge = Nudge;
    type Message = Message;

    /// Buffers follow-up messages while an MCP app page is being read, except control responses.
    fn message(&mut self, message: Message) {
        if self.reading_apps > 0 && !matches!(message, Message::ControlResponse { .. }) {
            self.held_back.push_back(message);
            return;
        }
        self.handle(message);
    }

    fn nudged(&mut self, nudge: Nudge) {
        match nudge {
            Nudge::TaskStopped(task_id) => self.task_stopped(&task_id),
            Nudge::AppRead => {
                self.reading_apps = self.reading_apps.saturating_sub(1);
                while self.reading_apps == 0 {
                    let Some(message) = self.held_back.pop_front() else {
                        break;
                    };
                    self.handle(message);
                }
            }
        }
    }

    fn closed(&mut self) {
        self.control.close();
        self.asking.close();
        self.sink.compaction_over();
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asked {
    pub(super) request_id: String,
    pub(super) tool_id: String,
    pub(super) input: Value,
    pub(super) request: Value,
}

#[derive(Clone)]
pub struct Asking {
    control: Control,
    open: Arc<Mutex<HashSet<String>>>,
}

impl Asking {
    pub fn responder(&self, reply: Asked) -> Respond {
        self.open.locked().insert(reply.request_id.clone());
        let asking = self.clone();
        Box::new(move |chosen| {
            let still_open = asking.open.locked().remove(&reply.request_id);
            if !still_open {
                return;
            }
            let answer = permission::answer(
                &reply.tool_id,
                &reply.input,
                &reply.request,
                chosen.as_deref(),
            );
            asking.control.respond(&reply.request_id, answer);
        })
    }

    pub(super) fn take_back(&self, id: &str) {
        let mut open = self.open.locked();
        open.remove(id);
    }

    fn close(&self) {
        let mut open = self.open.locked();
        open.clear();
    }
}

#[cfg(test)]
#[path = "reader_tests.rs"]
mod tests;
