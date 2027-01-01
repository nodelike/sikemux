use std::path::{Path, PathBuf};

use serde_json::Value;
use sikemux_calls::chat::QueuedMessageParams;
use sikemux_calls::chat_find::FindAnswer;
use sikemux_calls::chat_find::FindParams;
use sikemux_calls::workspace::AgentPatch;
use sikemux_grid::{Frame, Lines};
use sikemux_view::changed::Topic;
use sikemux_view::chat::{ChatPage, RestoredPart, ToolDetail};
use sikemux_view::device::DeviceView;
use sikemux_wire::protocol::{
    CallId, ChatAttachment, ChatContext, ChatMark, DeviceAccess, NetworkChange, NoticeGoal,
    PermissionMode, RemoteStatus, SessionId, TerminalSpawn, WindowAnswer, WindowCall,
};
use sikemux_wire::pty::shell_protocol::{PtyShellMetadataEvent, ShellMetadataSnapshot};
use sikemux_wire::terminal::{FindOptions, FindResult, GridPoint, TerminalInput};
use tokio::sync::{mpsc, oneshot};

use super::target::{CallError, Method, Part};
use crate::hosts::Place;
use crate::reads::Read;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartPhase {
    Stopping,
    ForceStopping,
    Starting,
}

pub enum Update {
    Connected(String),
    View(Place, Box<DeviceView>),
    Read(Place, Read, Value),
    Refused(Place, Read, String),
    /// An answer for the one window that asked.
    ForWindow(u64, Box<Update>),
    FocusAgent(String),
    Failed(String),
    Terminal(Place, SessionId, Screenful),
    Lost(String),
    /// Core stopped on purpose (e.g. `sikemux stop`), so reconnect waits for `Ask::StartCore` or an external core.
    Stopped,
    /// Core PID holds the socket without answering; user can terminate and restart via `Ask::StartCore`.
    Stuck(u32),
    /// Progress while stopping and restarting a stuck core.
    Restarting(u32, RestartPhase),
    /// Stopping or restarting a stuck core did not finish; user can retry.
    RestartFailed(u32, String),
    ShutDown,
    Remote(Box<RemoteStatus>),
    RemoteError(String),
    TerminalExited(SessionId, Option<u32>),
    Notice {
        title: String,
        body: String,
        agent: String,
        goal: Option<NoticeGoal>,
        ask: Option<String>,
    },
    AccountDevice {
        key: String,
        name: String,
    },
    Chat(String, ChatNews),
    WindowCall(CallId, WindowCall),
    Changed {
        place: Place,
        topic: Topic,
        project: Option<String>,
        paths: Option<Vec<String>>,
    },
    HostReach(String, bool),
    HostHome(String, String),
    HostsUnavailable(String),
    OnNetwork(String),
    Network(NetworkChange),
}

/// A wire [`ChatAttachment`] already decoded off the GPUI main thread.
pub enum ChatAttached {
    Live {
        view: Result<Box<sikemux_view::chat::ChatView>, String>,
        mark: ChatMark,
    },
    Resumed {
        changes: Result<Vec<crate::chat::changes::Changed>, String>,
        mark: ChatMark,
    },
    Missing,
}

impl ChatAttached {
    pub fn from_wire(attachment: ChatAttachment) -> Self {
        match attachment {
            ChatAttachment::Live { view, mark } => Self::Live {
                view: serde_json::from_value(view).map_err(|error| error.to_string()),
                mark,
            },
            ChatAttachment::Resumed { changes, mark } => Self::Resumed {
                changes: crate::chat::changes::read(changes),
                mark,
            },
            ChatAttachment::Missing => Self::Missing,
        }
    }
}

pub enum ChatNews {
    Attached(ChatAttached),
    AttachFailed,
    Arrived(ChatAttached),
    Taken(Option<ChatAttached>),
    Changes {
        seq: u64,
        changes: Result<Vec<crate::chat::changes::Changed>, String>,
    },
    Page(Option<ChatPage>),
    Later(ChatPage),
    Around(ChatPage),
    Latest(ChatPage),
    Found {
        asked: u64,
        found: FindAnswer,
    },
    Detail {
        tool: String,
        detail: ToolDetail,
    },
    LeftOut {
        message: String,
        parts: Vec<RestoredPart>,
    },
    Refused {
        error: String,
        text: String,
        transient: bool,
    },
    Replied {
        request: String,
        error: Option<String>,
        transient: bool,
    },
    TaskStopped {
        task: String,
        error: Option<String>,
        transient: bool,
    },
    MoveFailed {
        error: String,
    },
    ModeSettled {
        generation: u64,
        mode: PermissionMode,
        error: Option<String>,
    },
}

pub enum Screenful {
    Frame(Frame),
    Lines(Lines),
    LinesFailed { start: u64 },
    Copied(String),
    Found(FindResult),
    Shell(ShellMetadataSnapshot),
    ShellChanged(PtyShellMetadataEvent<SessionId>),
    Missing,
}

pub enum TerminalAsk {
    Attach,
    Detach,
    Input(TerminalInput),
    Ack(u32),
    Resize(u16, u16),
    Lines {
        start: u64,
        count: u32,
    },
    Copy(Option<(GridPoint, GridPoint)>),
    Find {
        query: String,
        options: FindOptions,
        from: Option<GridPoint>,
        backwards: bool,
        inclusive: bool,
    },
    Clear,
    Text {
        range: Option<(GridPoint, GridPoint)>,
        reply: oneshot::Sender<String>,
    },
    ResetModes,
    Kill,
}

#[derive(Clone)]
pub struct Watch {
    pub(super) params: Value,
    folder: Option<String>,
    /// Incremented per watch replacement so stale in-flight replies are dropped.
    pub(super) generation: u64,
}

impl Watch {
    pub(super) fn new(params: Value, folder: Option<String>) -> Self {
        Self {
            params,
            folder,
            generation: 0,
        }
    }

    pub(super) fn moved_by(
        &self,
        read: Read,
        topic: Topic,
        project: Option<&str>,
        paths: Option<&[String]>,
    ) -> bool {
        if !read.topics().contains(&topic) {
            return false;
        }
        let folder = self
            .folder
            .as_deref()
            .filter(|_| matches!(topic, Topic::Git | Topic::CodeHost | Topic::Boards));
        let in_scope = match (folder, project) {
            (Some(folder), Some(project)) => {
                Path::new(folder).starts_with(project) || Path::new(project).starts_with(folder)
            }
            _ => true,
        };
        if !in_scope {
            return false;
        }
        if topic == Topic::Git {
            if let (Some(folder), Some(project), Some(paths)) = (folder, project, paths) {
                return paths_affect_folder(folder, project, paths, read == Read::GitProjectRepo);
            }
        }
        true
    }
}

fn relative_slash_path(base: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(base).ok()?;
    let mut parts = Vec::new();
    for component in rel.components() {
        parts.push(component.as_os_str().to_str()?);
    }
    Some(parts.join("/"))
}

fn is_structural_repo_path(path: &str) -> bool {
    if path == ".git" || path == ".git/config" || path.starts_with(".git/") {
        return true;
    }
    match path.split_once('/') {
        None => !path.starts_with('.'),
        Some((_, rest)) => rest == ".git" || rest == ".git/config",
    }
}

pub(crate) fn paths_affect_folder(
    folder: &str,
    project: &str,
    paths: &[String],
    structural_only: bool,
) -> bool {
    let (folder_path, project_path) = (Path::new(folder), Path::new(project));
    if folder_path == project_path {
        if !structural_only {
            return !paths.is_empty();
        }
        return paths.iter().any(|path| is_structural_repo_path(path));
    }
    if let Some(rel) = relative_slash_path(project_path, folder_path) {
        return paths.iter().any(|path| {
            if path == &rel
                || rel
                    .strip_prefix(path.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
            {
                return true;
            }
            let Some(inside) = path
                .strip_prefix(rel.as_str())
                .and_then(|rest| rest.strip_prefix('/'))
            else {
                return false;
            };
            !structural_only || is_structural_repo_path(inside)
        });
    }
    if let Some(rel) = relative_slash_path(folder_path, project_path) {
        if !structural_only {
            return !paths.is_empty();
        }
        if rel.contains('/') {
            return false;
        }
        return paths
            .iter()
            .any(|path| path == ".git" || path == ".git/config");
    }
    false
}

pub enum Detection {
    List,
    Reload,
    Explain(String),
}

/// One window's hold on a read. Each window watches its own projects, so two windows never
/// replace each other's answers. Without a window, every window hears the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Seat {
    pub window: Option<u64>,
    pub read: Read,
}

impl Seat {
    pub(super) fn hand(self, update: Update) -> Update {
        match self.window {
            Some(window) => Update::ForWindow(window, Box::new(update)),
            None => update,
        }
    }
}

/// The way into the core's loop, marked with the window that asks.
#[derive(Clone)]
pub struct Asks {
    sender: mpsc::UnboundedSender<Ask>,
    window: Option<u64>,
}

impl From<mpsc::UnboundedSender<Ask>> for Asks {
    fn from(sender: mpsc::UnboundedSender<Ask>) -> Self {
        Self {
            sender,
            window: None,
        }
    }
}

impl Asks {
    pub fn of_window(&self, window: u64) -> Self {
        Self {
            sender: self.sender.clone(),
            window: Some(window),
        }
    }

    pub fn seat(&self, read: Read) -> Seat {
        Seat {
            window: self.window,
            read,
        }
    }

    #[allow(clippy::result_large_err)]
    pub fn send(&self, ask: Ask) -> Result<(), mpsc::error::SendError<Ask>> {
        self.sender.send(ask)
    }
}

pub enum Ask {
    Watch(Seat, Watch),
    Unwatch(Seat),
    /// Lets go of every read a closed window watched.
    WindowClosed(u64),
    Call(Method),
    Answer {
        seat: Seat,
        params: Value,
    },
    Request(Method, oneshot::Sender<Result<Value, CallError>>),
    On(String, Box<Ask>),
    Stream {
        stream: u64,
        method: Method,
        parts: mpsc::UnboundedSender<Part>,
    },
    Terminal(SessionId, TerminalAsk),
    Chat(ChatAsk),
    Detection {
        detection: Detection,
        reply: oneshot::Sender<Result<Value, String>>,
    },
    RegisterWindow,
    OnScreen {
        agent_ids: Vec<String>,
        focused: bool,
    },
    AnswerWindow(CallId, WindowAnswer),
    WindowOpenClosed(CallId),
    StartChat(NewChat),
    Shutdown,
    StartCore,
    Remote(RemoteAsk),
    Spawn {
        spawn: Box<TerminalSpawn>,
        started: oneshot::Sender<Result<SessionId, String>>,
    },
}

pub struct NewChat {
    pub(super) launcher: String,
    pub(super) project: String,
    pub(super) mode: Option<PermissionMode>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) started: Option<oneshot::Sender<String>>,
    pub(super) by_person: bool,
}

pub enum RemoteAsk {
    Status,
    Enable(bool),
    Access {
        device: String,
        access: DeviceAccess,
    },
    Revoke(String),
    Answer {
        id: String,
        allow: bool,
        access: DeviceAccess,
    },
    Allow(Vec<sikemux_wire::protocol::AllowedDevice>),
}

pub enum ChatAsk {
    Attach {
        agent: String,
        since: Option<ChatMark>,
    },
    Restart {
        agent: String,
        held: bool,
    },
    Move {
        agent: String,
        patch: AgentPatch,
    },
    Detach {
        agent: String,
    },
    History {
        agent: String,
        feed: String,
        before: u64,
        turns: u32,
    },
    Later {
        agent: String,
        feed: String,
        after: u64,
    },
    Latest {
        agent: String,
        feed: String,
    },
    Around {
        agent: String,
        feed: String,
        around: u64,
    },
    Find {
        agent: String,
        params: FindParams,
        asked: u64,
    },
    Prompt {
        agent: String,
        text: String,
        paths: Vec<String>,
        context: Vec<ChatContext>,
        attach: bool,
    },
    Steer {
        agent: String,
        ids: Vec<String>,
        message: Option<QueuedMessageParams>,
        attach: bool,
    },
    Keep {
        agent: String,
        name: String,
        mime: String,
        bytes: Vec<u8>,
        kept: oneshot::Sender<Result<PathBuf, String>>,
    },
    Cancel {
        agent: String,
    },
    Edit {
        agent: String,
        message: String,
        text: String,
        paths: Vec<String>,
    },
    Permission {
        agent: String,
        request: String,
        option: Option<String>,
    },
    Mode {
        agent: String,
        mode: PermissionMode,
        generation: u64,
    },
    Config {
        agent: String,
        config: String,
        value: String,
    },
    StopTask {
        agent: String,
        task: String,
    },
    Detail {
        agent: String,
        tool: String,
    },
    LeftOut {
        agent: String,
        message: String,
    },
}

impl ChatAsk {
    pub fn agent(&self) -> &str {
        match self {
            ChatAsk::Attach { agent, .. }
            | ChatAsk::Restart { agent, .. }
            | ChatAsk::Move { agent, .. }
            | ChatAsk::Detach { agent }
            | ChatAsk::History { agent, .. }
            | ChatAsk::Later { agent, .. }
            | ChatAsk::Latest { agent, .. }
            | ChatAsk::Around { agent, .. }
            | ChatAsk::Find { agent, .. }
            | ChatAsk::Prompt { agent, .. }
            | ChatAsk::Steer { agent, .. }
            | ChatAsk::Keep { agent, .. }
            | ChatAsk::Cancel { agent }
            | ChatAsk::Edit { agent, .. }
            | ChatAsk::Permission { agent, .. }
            | ChatAsk::Mode { agent, .. }
            | ChatAsk::Config { agent, .. }
            | ChatAsk::StopTask { agent, .. }
            | ChatAsk::Detail { agent, .. }
            | ChatAsk::LeftOut { agent, .. } => agent,
        }
    }

    /// Agent id whose pending permission-mode switch must settle before this request hits the wire.
    pub(super) fn mode_barrier_agent(&self) -> Option<&str> {
        match self {
            ChatAsk::Prompt { agent, .. }
            | ChatAsk::Edit { agent, .. }
            | ChatAsk::Steer { agent, .. }
            | ChatAsk::Restart { agent, .. }
            | ChatAsk::Move { agent, .. } => Some(agent.as_str()),
            _ => None,
        }
    }
}

pub struct Link {
    pub updates: mpsc::UnboundedReceiver<Update>,
    pub asks: Asks,
}
