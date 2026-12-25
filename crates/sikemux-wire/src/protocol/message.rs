use std::collections::HashMap;
use std::path::PathBuf;

use crate::pty::launch::{PtyContext, PtyDirectCommand};
use crate::pty::task::TaskSpawnRequest;
use crate::terminal::FindResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    ask, BuildChannel, BuildIdentity, CallId, ChatAttachment, ChatInfo, ChatStart, Event,
    RemoteStatus, RequestId, SessionId, SessionInfo, StreamId,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ClientMessage {
    Hello {
        protocol: String,
        version: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        newest: Option<u32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        compress: Vec<String>,
    },
    Request {
        request_id: RequestId,
        request: Request,
    },
    Ack {
        stream: StreamId,
        frame: u32,
    },
    WindowReply {
        call_id: CallId,
        answer: WindowAnswer,
    },
    WindowOpenClosed {
        call_id: CallId,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Request {
    Spawn(ask::Spawn),
    Resize(ask::Resize),
    Kill(ask::Kill),
    List,
    Attach(ask::Attach),
    Detach(ask::Detach),
    TerminalInput(ask::TerminalInput),
    TerminalLines(ask::TerminalLines),
    TerminalText(ask::TerminalText),
    TerminalFind(ask::TerminalFind),
    TerminalClear(ask::TerminalClear),
    ResetModes(ask::ResetModes),
    RegisterWindow,
    Shutdown(ask::Shutdown),
    AcpStart(ask::AcpStart),
    AcpAttach(ask::AcpAttach),
    AcpHistory(ask::AcpHistory),
    AcpDetach(ask::AcpDetach),
    AcpList,
    AcpWake(ask::AcpWake),
    AcpPrompt(ask::AcpPrompt),
    AcpEdit(ask::AcpEdit),
    AcpSteer(ask::AcpSteer),
    AttachFile(ask::AttachFile),
    Call(ask::Call),
    AcpCancel(ask::AcpCancel),
    AcpStopTask(ask::AcpStopTask),
    AcpPermissionReply(ask::AcpPermissionReply),
    AcpStop(ask::AcpStop),
    AcpSetPermissionMode(ask::AcpSetPermissionMode),
    AcpSetConfig(ask::AcpSetConfig),
    // phone-compat: 0.2.0
    AcpSwitchAccount(ask::AcpSwitchAccount),
    RemoteStatus,
    SetRemoteAccess(ask::SetRemoteAccess),
    SetDeviceAccess(ask::SetDeviceAccess),
    RevokeDevice(ask::RevokeDevice),
    Unpair,
    SetNotifications(ask::SetNotifications),
    ClearNotifications,
    SetForeground(ask::SetForeground),
    SignRegistration(ask::SignRegistration),
    SetOwner(ask::SetOwner),
    AnswerPairing(ask::AnswerPairing),
    AllowDevices(ask::AllowDevices),
    BackdropImage,
    PublishOnScreen(ask::PublishOnScreen),
    WatchView,
    FocusAgent(ask::FocusAgent),
    Host,
    StartChat(ask::StartChat),
    ResumeChat(ask::ResumeChat),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum WindowCall {
    Harness { request: Value },
    Open { request: Value },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum WindowAnswer {
    Value { value: Value },
    Error { message: String },
}

impl From<Result<Value, String>> for WindowAnswer {
    fn from(result: Result<Value, String>) -> Self {
        match result {
            Ok(value) => Self::Value { value },
            Err(message) => Self::Error { message },
        }
    }
}

impl From<WindowAnswer> for Result<Value, String> {
    fn from(answer: WindowAnswer) -> Self {
        match answer {
            WindowAnswer::Value { value } => Ok(value),
            WindowAnswer::Error { message } => Err(message),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchIdentity {
    pub version: String,
    pub cli_executable: Option<PathBuf>,
    pub cli_endpoint: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SpawnTarget {
    Terminal(TerminalSpawn),
    Task { request: TaskSpawnRequest },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSpawn {
    pub cols: u16,
    pub rows: u16,
    pub cwd: Option<String>,
    pub startup: Option<String>,
    pub direct_command: Option<PtyDirectCommand>,
    pub context: Option<PtyContext>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    pub continues: Option<Continuation>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Continuation {
    pub session: SessionId,
    pub note: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorKind {
    NotText,
    FileConflict,
    LanguageServerMissing,
    UnknownMethod,
    NotPending,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ServerMessage {
    HelloAck {
        protocol: String,
        version: u32,
        pid: u32,
        build: Box<BuildIdentity>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compress: Option<String>,
    },
    HelloRejected {
        protocol: String,
        version: u32,
        pid: u32,
        message: String,
    },
    Response {
        request_id: RequestId,
        response: Response,
    },
    Error {
        request_id: Option<RequestId>,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<ErrorKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<Value>,
    },
    Event {
        event: Event,
    },
    WindowCall {
        call_id: CallId,
        call: WindowCall,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Response {
    Spawned {
        id: SessionId,
    },
    Done,
    TerminalText {
        text: String,
    },
    Found {
        result: FindResult,
    },
    Sessions {
        sessions: Vec<SessionInfo>,
    },
    ChatStarted {
        start: Box<ChatStart>,
    },
    ChatAttached {
        attachment: Box<ChatAttachment>,
    },
    ChatHistory {
        page: Value,
    },
    Chats {
        chats: Vec<ChatInfo>,
    },
    Steered {
        outcome: String,
    },
    ChatConfig {
        value: Value,
    },
    Remote {
        status: Box<RemoteStatus>,
    },
    ChatBegun {
        agent_id: String,
        start: Box<ChatStart>,
    },
    Host {
        host: Value,
    },
    BackdropImage {
        data_url: Option<String>,
    },
    Registration {
        registration: Box<HostRegistration>,
    },
    Attached {
        path: PathBuf,
    },
    Called {
        result: Value,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostRegistration {
    pub key: String,
    pub name: String,
    pub channel: BuildChannel,
    pub signature: String,
}

// Compile-time hot-path wire envelope pins: cold large payloads stay boxed.
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<Response>() <= 80);
    assert!(std::mem::size_of::<ServerMessage>() <= 128);
    assert!(std::mem::size_of::<Request>() <= 128);
    assert!(std::mem::size_of::<ClientMessage>() <= 136);
};
