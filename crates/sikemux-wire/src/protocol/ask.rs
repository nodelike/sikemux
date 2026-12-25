use std::path::PathBuf;

use crate::terminal::{FindOptions, FindResult, GridPoint};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    AllowedDevice, ChatAccount, ChatAttachment, ChatContext, ChatInfo, ChatLaunch, ChatMark,
    ChatStart, DeviceAccess, HostRegistration, LaunchIdentity, NotifyPrefs, PermissionMode,
    Request, Response, SessionId, SessionInfo, SpawnTarget, StreamId,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Spawn {
    pub launch: LaunchIdentity,
    pub target: Box<SpawnTarget>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resize {
    pub id: SessionId,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Kill {
    pub id: SessionId,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attach {
    pub id: SessionId,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Detach {
    pub stream: StreamId,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalInput {
    pub id: SessionId,
    pub input: crate::terminal::TerminalInput,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalLines {
    pub id: SessionId,
    pub start: u64,
    pub count: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalText {
    pub id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<(GridPoint, GridPoint)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalFind {
    pub id: SessionId,
    pub query: String,
    #[serde(default)]
    pub options: FindOptions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<GridPoint>,
    #[serde(default)]
    pub backwards: bool,
    #[serde(default)]
    pub inclusive: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalClear {
    pub id: SessionId,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetModes {
    pub id: SessionId,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Shutdown {
    pub stop_all: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpStart {
    pub launch: Box<ChatLaunch>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpAttach {
    pub agent_id: String,
    pub since: Option<ChatMark>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpHistory {
    pub agent_id: String,
    pub feed: String,
    pub before: u64,
    pub turns: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpDetach {
    pub agent_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpWake {
    pub agent_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPrompt {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub text: String,
    pub paths: Vec<String>,
    pub context: Vec<ChatContext>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpEdit {
    pub agent_id: String,
    pub message_id: String,
    pub text: String,
    pub paths: Vec<String>,
    pub context: Vec<ChatContext>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSteer {
    pub agent_id: String,
    pub text: String,
    pub paths: Vec<String>,
    pub context: Vec<ChatContext>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachFile {
    pub agent_id: String,
    pub name: String,
    pub mime: String,
    pub data: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Call {
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpCancel {
    pub agent_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpStopTask {
    pub agent_id: String,
    pub task_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPermissionReply {
    pub agent_id: String,
    pub request_id: String,
    pub option_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpStop {
    pub agent_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSetPermissionMode {
    pub agent_id: String,
    pub mode: PermissionMode,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSetConfig {
    pub agent_id: String,
    pub config_id: String,
    pub value: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSwitchAccount {
    pub agent_id: String,
    pub account: ChatAccount,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetRemoteAccess {
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDeviceAccess {
    pub id: String,
    pub access: DeviceAccess,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevokeDevice {
    pub id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetNotifications {
    pub key_id: u32,
    pub key: String,
    pub prefs: NotifyPrefs,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetForeground {
    pub foreground: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignRegistration {
    pub nonce: String,
    pub user_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetOwner {
    pub owner: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnswerPairing {
    pub id: String,
    pub allow: bool,
    pub access: DeviceAccess,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllowDevices {
    pub devices: Vec<AllowedDevice>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishOnScreen {
    pub agent_ids: Vec<String>,
    pub focused: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FocusAgent {
    pub agent_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartChat {
    pub launcher: String,
    pub project: String,
    pub permission_mode: Option<PermissionMode>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeChat {
    pub recent: String,
    pub permission_mode: Option<PermissionMode>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

macro_rules! unit_requests {
    ($($request:ident),* $(,)?) => {$(
        #[derive(Clone, Copy, Debug)]
        pub struct $request;

        impl From<$request> for Request {
            fn from(_: $request) -> Self {
                Request::$request
            }
        }
    )*};
}

unit_requests! {
    List,
    RegisterWindow,
    AcpList,
    RemoteStatus,
    Unpair,
    ClearNotifications,
    BackdropImage,
    WatchView,
    Host,
}

macro_rules! requests {
    ($($request:ident),* $(,)?) => {$(
        impl From<$request> for Request {
            fn from(request: $request) -> Self {
                Request::$request(request)
            }
        }
    )*};
}

requests! {
    Spawn,
    Resize,
    Kill,
    Attach,
    Detach,
    TerminalInput,
    TerminalLines,
    TerminalText,
    TerminalFind,
    TerminalClear,
    ResetModes,
    Shutdown,
    AcpStart,
    AcpAttach,
    AcpHistory,
    AcpDetach,
    AcpWake,
    AcpPrompt,
    AcpEdit,
    AcpSteer,
    AttachFile,
    Call,
    AcpCancel,
    AcpStopTask,
    AcpPermissionReply,
    AcpStop,
    AcpSetPermissionMode,
    AcpSetConfig,
    AcpSwitchAccount,
    SetRemoteAccess,
    SetDeviceAccess,
    RevokeDevice,
    SetNotifications,
    SetForeground,
    SignRegistration,
    SetOwner,
    AnswerPairing,
    AllowDevices,
    PublishOnScreen,
    FocusAgent,
    StartChat,
    ResumeChat,
}

pub trait Ask: Into<Request> {
    type Answer;

    fn answer(response: Response) -> Option<Self::Answer>;

    fn reply(answer: Self::Answer) -> Response;
}

macro_rules! answers {
    (@one $request:ident -> $answer:ty { $value:tt => $response:ident { $($field:ident),* } { $($bind:tt)* } { $($build:tt)* } }) => {
        impl Ask for $request {
            type Answer = $answer;

            fn answer(response: Response) -> Option<$answer> {
                match response {
                    Response::$response { $($field),* } => {
                        $($bind)*
                        Some($value)
                    }
                    _ => None,
                }
            }

            fn reply($value: $answer) -> Response {
                Response::$response { $($build)* }
            }
        }
    };
    (@fields $request:ident -> $answer:ty { $value:tt => $response:ident } { $($fields:ident)* } { $($bind:tt)* } { $($build:tt)* } ) => {
        answers!(@one $request -> $answer { $value => $response { $($fields),* } { $($bind)* } { $($build)* } });
    };
    (@fields $request:ident -> $answer:ty { $value:tt => $response:ident } { $($fields:ident)* } { $($bind:tt)* } { $($build:tt)* } * $field:ident $(, $($rest:tt)*)?) => {
        answers!(@fields $request -> $answer { $value => $response } { $($fields)* $field } { $($bind)* let $field = *$field; } { $($build)* $field: Box::new($field), } $($($rest)*)?);
    };
    (@fields $request:ident -> $answer:ty { $value:tt => $response:ident } { $($fields:ident)* } { $($bind:tt)* } { $($build:tt)* } $field:ident $(, $($rest:tt)*)?) => {
        answers!(@fields $request -> $answer { $value => $response } { $($fields)* $field } { $($bind)* } { $($build)* $field, } $($($rest)*)?);
    };
    ($($request:ident -> $answer:ty { $value:tt => $response:ident { $($fields:tt)* } })*) => {$(
        answers!(@fields $request -> $answer { $value => $response } {} {} {} $($fields)*);
    )*};
}

macro_rules! done {
    ($($request:ident),* $(,)?) => {
        answers! { $($request -> () { () => Done {} })* }
    };
}
done! {
    Resize,
    Kill,
    Detach,
    TerminalInput,
    TerminalClear,
    ResetModes,
    RegisterWindow,
    Shutdown,
    AcpDetach,
    AcpWake,
    AcpPrompt,
    AcpEdit,
    AcpCancel,
    AcpStopTask,
    AcpPermissionReply,
    AcpStop,
    AcpSetPermissionMode,
    AcpSwitchAccount,
    Unpair,
    SetNotifications,
    ClearNotifications,
    SetForeground,
    PublishOnScreen,
    WatchView,
    FocusAgent,
}

answers! {
    Spawn -> SessionId { id => Spawned { id } }
    List -> Vec<SessionInfo> { sessions => Sessions { sessions } }
    TerminalText -> String { text => TerminalText { text } }
    TerminalFind -> FindResult { result => Found { result } }
    AcpStart -> ChatStart { start => ChatStarted { *start } }
    AcpAttach -> ChatAttachment { attachment => ChatAttached { *attachment } }
    AcpHistory -> Value { page => ChatHistory { page } }
    AcpList -> Vec<ChatInfo> { chats => Chats { chats } }
    AcpSteer -> String { outcome => Steered { outcome } }
    AcpSetConfig -> Value { value => ChatConfig { value } }
    AttachFile -> PathBuf { path => Attached { path } }
    Call -> Value { result => Called { result } }
    RemoteStatus -> Box<super::RemoteStatus> { status => Remote { status } }
    SetOwner -> Box<super::RemoteStatus> { status => Remote { status } }
    SetRemoteAccess -> Box<super::RemoteStatus> { status => Remote { status } }
    SetDeviceAccess -> Box<super::RemoteStatus> { status => Remote { status } }
    RevokeDevice -> Box<super::RemoteStatus> { status => Remote { status } }
    AnswerPairing -> Box<super::RemoteStatus> { status => Remote { status } }
    AllowDevices -> Box<super::RemoteStatus> { status => Remote { status } }
    SignRegistration -> HostRegistration { registration => Registration { *registration } }
    BackdropImage -> Option<String> { data_url => BackdropImage { data_url } }
    Host -> Value { host => Host { host } }
    StartChat -> (String, ChatStart) { (agent_id, start) => ChatBegun { agent_id, *start } }
    ResumeChat -> (String, ChatStart) { (agent_id, start) => ChatBegun { agent_id, *start } }
}
