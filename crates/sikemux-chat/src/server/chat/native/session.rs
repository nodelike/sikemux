//! The part of a chat that is the same for every agent the core speaks to in
//! its own protocol: turns, permission requests, accounts and starting the
//! agent again under the chat.

use crate::server::chat_state::ChatParts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::VecDeque;
use std::ops::ControlFlow;
#[cfg(unix)]
use std::os::fd::OwnedFd;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::launch::PermissionMode;

use crate::acp::failure::{sounds_offline, Failure, FailureKind};
use crate::agent_accounts::sign_in::{self, SignIn};
use crate::server::chat::prompt::MAX_CONTEXT_ITEMS;
use crate::server::chat::Fault;

use super::SessionEnd;
use sikemux_fold::update::turn_answer;
use sikemux_fold::{ChatEventKind, UpdateKind};
use sikemux_process::sync::Locked;
use sikemux_view::chat::{
    ContextHandoff, HandoffSide, RotationReason, SessionRotation, SignInMethod, StopReason,
};
use sikemux_view::questions::QuestionChoice;
use sikemux_wire::protocol::{AgentState, ChatAccount, ChatContext, ChatLaunch, ChatStart};

use super::super::feed::{Earlier, Reach};
use super::super::kept::Progress;
use super::super::rebind::{
    error_message, next_account, on_account, switch_notice, switches_at_limit, Carried,
    NetworkRetryCarry, Outcome, Rebind, Replay,
};
#[cfg(unix)]
use super::super::Asked;
use super::super::{cap, handoff, offers, rotation};
use super::super::{reset, stall_later, Chat, ChatCommand, Delivery, Respond, Whose};
use super::process::Released;
#[cfg(unix)]
use super::process::{AgentRecord, Process};
use crate::server::activity_log::{Compaction, ModelCall};
pub use sikemux_drivers::server::chat::native::session::{
    slim, Backend, Opened, Prompt, RestartReason, Sink, SinkPort, Steered, Telling, Told, TurnEnd,
};
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;

type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Type-erased [`Backend`] so [`run`] and [`Running`] compile once rather than
/// once per driver (`Acp`, `Claude`, `Codex`, `Muse`, `Opencode`, `Pi`).
trait DynBackend: Send {
    fn prompt<'a>(&'a mut self, turn: u64, prompt: Prompt) -> BoxFut<'a, Result<(), String>>;
    fn steer(&mut self, prompt: Prompt) -> BoxFut<'static, Result<Steered, String>>;
    fn cancel<'a>(&'a mut self) -> BoxFut<'a, Result<(), String>>;
    fn set_permission_mode<'a>(
        &'a mut self,
        mode: PermissionMode,
    ) -> BoxFut<'a, Result<(), String>>;
    fn needs_permission_sync(&self) -> bool;
    fn sync_permission_mode<'a>(&'a mut self) -> BoxFut<'a, Result<(), String>>;
    fn set_config<'a>(
        &'a mut self,
        config_id: &'a str,
        value: &'a str,
    ) -> BoxFut<'a, Result<Value, String>>;
    fn stop_task<'a>(&'a mut self, task_id: &'a str) -> BoxFut<'a, Result<(), String>>;
    fn supports_handoff(&self) -> bool;
    fn supports_compact(&self) -> bool;
    fn compact<'a>(&'a mut self) -> BoxFut<'a, Result<(), String>>;
    fn suggest(&mut self);
    fn handoff<'a>(&'a mut self) -> BoxFut<'a, Result<String, String>>;
    fn end_handoff<'a>(&'a mut self) -> BoxFut<'a, ()>;
    fn mcp_app(
        &mut self,
        request: crate::server::mcp_apps::ServerRequest,
    ) -> BoxFut<'static, Result<Value, String>>;
    fn answer_dialog(&mut self, id: &str, answer: String, choice: Option<usize>);
    fn authenticate<'a>(&'a mut self, method_id: &'a str) -> BoxFut<'a, Result<(), String>>;
    fn rewind<'a>(&'a mut self, message_id: &'a str) -> BoxFut<'a, Result<Option<String>, String>>;
    fn closed<'a>(&'a self) -> BoxFut<'a, String>;
    fn pid(&self) -> u32;
    fn exit_watch(&self) -> Option<tokio::sync::watch::Receiver<Option<String>>>;
    fn reloadable(&self) -> bool;
    fn reach(&self) -> Option<Reach>;
    fn stop<'a>(self: Box<Self>) -> BoxFut<'a, ()>
    where
        Self: 'a;
    fn release<'a>(self: Box<Self>) -> BoxFut<'a, Result<(Value, Released), String>>
    where
        Self: 'a;
    fn responder_from_value(&self, reply: Value) -> Result<Respond, String>;
}

struct BoxedBackend<B>(B);

impl<B: Backend> DynBackend for BoxedBackend<B> {
    fn prompt<'a>(&'a mut self, turn: u64, prompt: Prompt) -> BoxFut<'a, Result<(), String>> {
        Box::pin(self.0.prompt(turn, prompt))
    }
    fn steer(&mut self, prompt: Prompt) -> BoxFut<'static, Result<Steered, String>> {
        Box::pin(self.0.steer(prompt))
    }
    fn cancel<'a>(&'a mut self) -> BoxFut<'a, Result<(), String>> {
        Box::pin(self.0.cancel())
    }
    fn set_permission_mode<'a>(
        &'a mut self,
        mode: PermissionMode,
    ) -> BoxFut<'a, Result<(), String>> {
        Box::pin(self.0.set_permission_mode(mode))
    }
    fn needs_permission_sync(&self) -> bool {
        self.0.needs_permission_sync()
    }
    fn sync_permission_mode<'a>(&'a mut self) -> BoxFut<'a, Result<(), String>> {
        Box::pin(self.0.sync_permission_mode())
    }
    fn set_config<'a>(
        &'a mut self,
        config_id: &'a str,
        value: &'a str,
    ) -> BoxFut<'a, Result<Value, String>> {
        Box::pin(self.0.set_config(config_id, value))
    }
    fn stop_task<'a>(&'a mut self, task_id: &'a str) -> BoxFut<'a, Result<(), String>> {
        Box::pin(self.0.stop_task(task_id))
    }
    fn supports_handoff(&self) -> bool {
        self.0.supports_handoff()
    }
    fn supports_compact(&self) -> bool {
        self.0.supports_compact()
    }
    fn compact<'a>(&'a mut self) -> BoxFut<'a, Result<(), String>> {
        Box::pin(self.0.compact())
    }
    fn suggest(&mut self) {
        self.0.suggest()
    }
    fn handoff<'a>(&'a mut self) -> BoxFut<'a, Result<String, String>> {
        Box::pin(self.0.handoff())
    }
    fn end_handoff<'a>(&'a mut self) -> BoxFut<'a, ()> {
        Box::pin(self.0.end_handoff())
    }
    fn mcp_app(
        &mut self,
        request: crate::server::mcp_apps::ServerRequest,
    ) -> BoxFut<'static, Result<Value, String>> {
        Box::pin(self.0.mcp_app(request))
    }
    fn answer_dialog(&mut self, id: &str, answer: String, choice: Option<usize>) {
        self.0.answer_dialog(id, answer, choice)
    }
    fn authenticate<'a>(&'a mut self, method_id: &'a str) -> BoxFut<'a, Result<(), String>> {
        Box::pin(self.0.authenticate(method_id))
    }
    fn rewind<'a>(&'a mut self, message_id: &'a str) -> BoxFut<'a, Result<Option<String>, String>> {
        Box::pin(self.0.rewind(message_id))
    }
    fn closed<'a>(&'a self) -> BoxFut<'a, String> {
        Box::pin(self.0.closed())
    }
    fn pid(&self) -> u32 {
        self.0.pid()
    }
    fn exit_watch(&self) -> Option<tokio::sync::watch::Receiver<Option<String>>> {
        self.0.exit_watch()
    }
    fn reloadable(&self) -> bool {
        self.0.reloadable()
    }
    fn reach(&self) -> Option<Reach> {
        self.0.reach()
    }
    fn stop<'a>(self: Box<Self>) -> BoxFut<'a, ()>
    where
        Self: 'a,
    {
        Box::pin(self.0.stop())
    }
    fn release<'a>(self: Box<Self>) -> BoxFut<'a, Result<(Value, Released), String>>
    where
        Self: 'a,
    {
        Box::pin(self.0.release())
    }
    fn responder_from_value(&self, reply: Value) -> Result<Respond, String> {
        serde_json::from_value::<B::Reply>(reply)
            .map(|reply| self.0.responder(reply))
            .map_err(|error| error.to_string())
    }
}

type StartedBackend<'b> = Result<(Box<dyn DynBackend + 'b>, Opened), String>;

trait BackendFactory<'b>: Send + Sync {
    fn supports_instructions(&self, launch: &ChatLaunch) -> bool;
    fn effort_mid_turn(&self) -> bool;
    fn start<'a>(
        &'a self,
        launch: &'a ChatLaunch,
        brief: Option<&'a str>,
        sink: Sink,
    ) -> BoxFut<'a, StartedBackend<'b>>
    where
        'b: 'a;
    #[cfg(unix)]
    fn adopt(
        &self,
        launch: &ChatLaunch,
        sink: Sink,
        state: Value,
        agent: (
            Process,
            sikemux_drivers::server::chat::native::process::Writer,
            sikemux_drivers::server::chat::native::process::Lines,
        ),
    ) -> Result<Box<dyn DynBackend + 'b>, String>;
}

struct Factory<B>(PhantomData<fn() -> B>);

impl<'b, B: Backend + 'b> BackendFactory<'b> for Factory<B> {
    fn supports_instructions(&self, launch: &ChatLaunch) -> bool {
        B::supports_instructions(launch)
    }
    fn effort_mid_turn(&self) -> bool {
        B::EFFORT_MID_TURN
    }
    fn start<'a>(
        &'a self,
        launch: &'a ChatLaunch,
        brief: Option<&'a str>,
        sink: Sink,
    ) -> BoxFut<'a, StartedBackend<'b>>
    where
        'b: 'a,
    {
        Box::pin(async move {
            let (backend, opened) = B::start(launch, brief, sink).await?;
            Ok((
                Box::new(BoxedBackend(backend)) as Box<dyn DynBackend + 'b>,
                opened,
            ))
        })
    }
    #[cfg(unix)]
    fn adopt(
        &self,
        launch: &ChatLaunch,
        sink: Sink,
        state: Value,
        agent: (
            Process,
            sikemux_drivers::server::chat::native::process::Writer,
            sikemux_drivers::server::chat::native::process::Lines,
        ),
    ) -> Result<Box<dyn DynBackend + 'b>, String> {
        let backend = B::adopt(launch, sink, state, agent)?;
        Ok(Box::new(BoxedBackend(backend)))
    }
}

impl From<&Replay> for Prompt {
    fn from(replay: &Replay) -> Self {
        Self {
            message_id: replay.message_id.clone(),
            text: replay.text.clone(),
            paths: replay.paths.clone(),
            context: replay.context.clone(),
            letter: false,
            resent: !replay.announce,
        }
    }
}

/// Pause before rebinding an Antigravity process after a mid-turn sign-in failure so
/// OAuth token refresh after a restart or wake has time to settle.
#[cfg(not(test))]
const SIGN_IN_REBIND_BACKOFF: std::time::Duration = std::time::Duration::from_secs(2);
#[cfg(test)]
const SIGN_IN_REBIND_BACKOFF: std::time::Duration = std::time::Duration::ZERO;

/// Where a chat's brief says it is from, when it goes with the first message.
const BRIEF_URI: &str = "sikemux://memory";

struct Settled {
    turn: u64,
    rebind: bool,
}

/// Capped exponential backoff schedule (seconds) for automatic retries after transient
/// network/transport drops, before giving up after [`NETWORK_RETRY_WINDOW`].
const NETWORK_RETRY_DELAYS_SECS: &[u64] = &[2, 4, 8, 15, 30];
const NETWORK_RETRY_WINDOW: std::time::Duration = std::time::Duration::from_secs(15 * 60);

#[derive(Clone, Debug)]
pub(crate) struct NetworkRetryPolicy {
    pub delays: Vec<std::time::Duration>,
    pub max_window: std::time::Duration,
    pub max_attempts: Option<u32>,
}

impl Default for NetworkRetryPolicy {
    fn default() -> Self {
        Self {
            delays: NETWORK_RETRY_DELAYS_SECS
                .iter()
                .map(|&secs| std::time::Duration::from_secs(secs))
                .collect(),
            max_window: NETWORK_RETRY_WINDOW,
            max_attempts: None,
        }
    }
}

impl NetworkRetryPolicy {
    fn exhausted(&self, started_at: std::time::Instant, attempts: u32) -> bool {
        if let Some(max) = self.max_attempts {
            if attempts >= max {
                return true;
            }
        }
        started_at.elapsed() >= self.max_window
    }

    fn delay_for(&self, attempt: u32) -> std::time::Duration {
        let base = self
            .delays
            .get(attempt.saturating_sub(1) as usize)
            .or_else(|| self.delays.last())
            .copied()
            .unwrap_or(std::time::Duration::from_secs(2));
        let cap = self.delays.last().copied().unwrap_or(base);
        if base < std::time::Duration::from_millis(100) {
            return base;
        }
        // +/-15% jitter capped at the max delay so retrying chats do not stampede together.
        let sample = i64::from(Uuid::new_v4().as_bytes()[0]) - 128;
        let base_ms = base.as_millis().min(u128::from(u64::MAX)) as i64;
        let cap_ms = cap.as_millis().min(u128::from(u64::MAX)) as i64;
        let jitter_ms = (base_ms * 15 * sample) / (100 * 128);
        let ms = (base_ms + jitter_ms).clamp(100, cap_ms.max(100)) as u64;
        std::time::Duration::from_millis(ms)
    }
}

struct ActiveNetworkRetry {
    started_at: std::time::Instant,
    attempts: u32,
    prompt: Replay,
    carried_on: bool,
}

struct PendingNetworkRetry {
    next_at: tokio::time::Instant,
    needs_catalog_rebind: bool,
}

/// Delay before running a deferred backend process restart for a permission
/// mode switch, so rapid toggles coalesce without spawning throwaway processes.
const PERMISSION_SYNC_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(350);

enum Woke {
    Command(Option<ChatCommand>),
    Closed(String),
    Broken(String),
    Failed(Failed),
    Stalled(u64),
    Settled(Settled),
    SyncPermissionMode,
    RetryNetwork,
}

struct RestartSession {
    backoff: std::time::Duration,
    reason: RestartReason,
}

/// A turn that failed in a way a new agent process or another account may fix.
pub struct Failed {
    turn: u64,
    failure: Failure,
    response: Option<Value>,
    poisoned_session: bool,
    restart_session: Option<RestartSession>,
    rebind_after: bool,
}

/// What tells a chat a session's history, the one thing a chat's saved history
/// needs shown before its agent starts.
#[derive(Clone)]
pub struct ChatTelling {
    chat: Arc<Chat>,
    /// Quiet while a session loaded under a running chat replays history the
    /// chat already shows.
    quiet: Arc<std::sync::atomic::AtomicBool>,
}

impl ChatTelling {
    pub fn new(chat: Arc<Chat>) -> Self {
        Self {
            chat,
            quiet: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}

impl Told for ChatTelling {
    fn update(&self, session_id: &str, mut update: Value) {
        // The commands an agent lists are what it offers now, never history it replays.
        if self.quiet.load(Ordering::Acquire)
            && UpdateKind::of(&update) != Some(UpdateKind::AvailableCommandsUpdate)
        {
            return;
        }
        self.chat.note_edits(&update);
        slim(&mut update);
        self.chat.mark_app(&mut update);
        self.chat.emit(
            ChatEventKind::SessionUpdate,
            json!({ "sessionId": session_id, "update": update }),
        );
    }

    fn keep_app(&self, id: &str, record: &crate::server::mcp_apps::Record) -> Result<(), String> {
        let core = self.chat.core.upgrade().ok_or("the core is stopping")?;
        core.mcp_apps().keep(id, record)
    }

    fn reloading(&self) -> bool {
        self.quiet.load(Ordering::Acquire)
    }

    fn hush(&self) {
        self.quiet.store(true, Ordering::Release);
    }

    fn loaded(&self) {
        self.quiet.store(false, Ordering::Release);
    }

    fn reach(&self, session: &str) -> Option<Reach> {
        self.chat.feed.reach(session)
    }

    fn leave_room(&self) {
        self.chat.feed.leave_room();
    }

    fn tell_earlier(&self, mut earlier: Earlier) {
        let chat = self.chat.clone();
        self.chat.feed.tell_earlier(Box::new(move || {
            let mut read = earlier()?;
            for (_, update) in read.iter_mut().flatten() {
                chat.mark_app(update);
            }
            Ok(read)
        }));
    }

    fn reached(&self, session: &str, reach: Reach) {
        self.chat.feed.reached(session, reach);
    }

    fn rotates(&self) -> bool {
        self.chat.is_persistent()
            && (self.chat.core.upgrade()).is_some_and(|core| super::super::rotation::on(&core))
    }

    fn spawned_worker(&self) -> bool {
        !self.chat.chief()
            && (self.chat.core.upgrade()).is_some_and(|core| {
                core.workspaces()
                    .agent(self.chat.agent_id())
                    .is_some_and(|agent| agent.lead.is_some())
            })
    }

    fn compaction_over(&self) {
        self.chat.meter.compaction_over();
    }

    fn keep_list(&self) -> String {
        match self.chat.core.upgrade() {
            Some(core) => cap::keep_list(&core, &self.chat),
            None => String::new(),
        }
    }

    fn after_compaction(&self) -> Option<String> {
        let core = self.chat.core.upgrade()?;
        self.chat.meter.mark_after_compaction_delivered();
        cap::after_compaction(&core, &self.chat)
    }

    fn called(&self, context: u64) {
        self.chat.meter.called(context);
    }

    fn context_window(&self, window: u64) {
        self.chat.meter.note_window(window);
    }

    fn compacted(&self, context: u64) {
        self.chat.meter.compacted(context);
        rotation::shrank(&self.chat);
    }

    fn session_used(&self, calls: Vec<ModelCall>, compactions: Vec<Compaction>) {
        if let Some(core) = self.chat.core.upgrade() {
            let project = core.workspaces().project_of(&self.chat.launch.cwd);
            core.activity_log()
                .session_used(self.chat.agent_id(), &project, calls, compactions);
        }
    }
}

/// What an agent's reader tells the chat. Cheap to clone, and safe to use
/// from any task.
#[derive(Clone)]
pub struct ChatSink {
    telling: ChatTelling,
    failed: mpsc::UnboundedSender<Failed>,
    broken: mpsc::UnboundedSender<String>,
    settled: mpsc::UnboundedSender<Settled>,
    account: Option<String>,
    tool_instructions: Option<String>,
}

impl std::ops::Deref for ChatSink {
    type Target = ChatTelling;

    fn deref(&self) -> &ChatTelling {
        &self.telling
    }
}

#[cfg(any(test, feature = "testing"))]
pub fn complete_turn_for_test(chat: Arc<Chat>, answer: Value) {
    let (failed, _) = mpsc::unbounded_channel();
    let (broken, _) = mpsc::unbounded_channel();
    let (settled, _) = mpsc::unbounded_channel();
    let sink = ChatSink {
        telling: ChatTelling::new(chat),
        failed,
        broken,
        settled,
        account: None,
        tool_instructions: None,
    };
    sink.end_turn(1, TurnEnd::Completed(answer));
}

impl SinkPort for ChatSink {
    fn has_answered(&self) -> bool {
        self.chat.has_answered()
    }

    fn running(&self) -> bool {
        self.chat.prompted()
    }

    fn account_moved(&self) -> bool {
        (self.chat.core.upgrade()).is_some_and(|core| core.workspaces().moved(self.chat.agent_id()))
    }

    fn cli_version(&self, version: &str) {
        self.chat.note_cli_version(version);
    }

    fn plan_limits(&self, live: Vec<crate::agent_accounts::usage::UsageWindow>) {
        if let Some(core) = self.chat.core.upgrade() {
            let provider = self.chat.provider();
            (core.chat_above().agent_accounts_note_live)(
                &core,
                provider,
                self.account.as_deref(),
                live,
            );
        }
    }

    fn work_started(&self) {
        self.chat.work_started();
    }

    fn work_ended(&self, stop_reason: StopReason) {
        self.chat.work_ended(stop_reason);
    }

    fn end_turn(&self, turn: u64, end: TurnEnd) {
        let end = end.read_offline();
        let chat = &self.chat;
        chat.cancel_permissions();
        let answer = match &end {
            TurnEnd::Completed(payload) | TurnEnd::CompletedAndRebind(payload) => Some(payload),
            TurnEnd::Failed { response, .. }
            | TurnEnd::FailedAndRebind { response, .. }
            | TurnEnd::PoisonedSession { response, .. }
            | TurnEnd::RestartSession { response, .. } => response.as_ref(),
            _ => None,
        };
        if let (Some(answer), Some(core)) = (answer, chat.core.upgrade()) {
            core.activity_log()
                .turn_answered(&chat.current_now(), answer);
        }
        let mut rebind_after = matches!(end, TurnEnd::CompletedAndRebind(_));
        match end {
            TurnEnd::Completed(payload) | TurnEnd::CompletedAndRebind(payload) => {
                chat.note_answered(
                    payload.get("stopReason") == Some(&json!(StopReason::Cancelled)),
                );
                chat.finish_turn(payload);
                if chat.launch.model_provider.is_none() {
                    if let Some(core) = chat.core.upgrade() {
                        let account = self.account.as_deref();
                        (core.chat_above().agent_accounts_turn_ended)(
                            &core,
                            chat.provider(),
                            account,
                            None,
                        );
                    }
                }
            }
            TurnEnd::Failed { failure, response } if failure.kind != FailureKind::Other => {
                chat.end_unprompted();
                let _ = self.failed.send(Failed {
                    turn,
                    failure,
                    response,
                    poisoned_session: false,
                    restart_session: None,
                    rebind_after: false,
                });
                return;
            }
            TurnEnd::FailedAndRebind { failure, response }
                if failure.kind != FailureKind::Other =>
            {
                chat.end_unprompted();
                let _ = self.failed.send(Failed {
                    turn,
                    failure,
                    response,
                    poisoned_session: false,
                    restart_session: None,
                    rebind_after: true,
                });
                return;
            }
            TurnEnd::PoisonedSession { failure, response } => {
                chat.end_unprompted();
                let _ = self.failed.send(Failed {
                    turn,
                    failure,
                    response,
                    poisoned_session: true,
                    restart_session: None,
                    rebind_after: false,
                });
                return;
            }
            TurnEnd::RestartSession {
                failure,
                response,
                backoff,
                reason,
            } => {
                chat.end_unprompted();
                let _ = self.failed.send(Failed {
                    turn,
                    failure,
                    response,
                    poisoned_session: false,
                    restart_session: Some(RestartSession { backoff, reason }),
                    rebind_after: false,
                });
                return;
            }
            TurnEnd::Failed { failure, response } => {
                let failure = failure.payload(self.account.as_deref());
                chat.turn_failing(&failure, Fault::Broke);
                chat.finish_turn(response.unwrap_or_else(|| turn_answer(StopReason::EndTurn)));
                chat.fail_turn(failure);
            }
            TurnEnd::FailedAndRebind { failure, response } => {
                rebind_after = true;
                let failure = failure.payload(self.account.as_deref());
                chat.turn_failing(&failure, Fault::Broke);
                chat.finish_turn(response.unwrap_or_else(|| turn_answer(StopReason::EndTurn)));
                chat.fail_turn(failure);
            }
            TurnEnd::Refused(message) => chat.fail_turn(error_message(message)),
            TurnEnd::Broken(reason) => {
                chat.cut_turn();
                let _ = self.settled.send(Settled {
                    turn,
                    rebind: false,
                });
                let _ = self.broken.send(reason);
                return;
            }
        }
        let _ = self.settled.send(Settled {
            turn,
            rebind: rebind_after,
        });
    }

    fn letter_unread(&self, text: String) {
        self.chat.letter_unread(text);
    }

    fn question(&self, input: &Value) -> String {
        self.chat.ask_question(input)
    }

    fn ask_dialog(
        &self,
        dialog: String,
        header: &str,
        text: &str,
        choices: Vec<QuestionChoice>,
    ) -> Result<(), String> {
        self.chat.ask_dialog(dialog, header, text, choices)
    }

    fn withdraw_dialogs(&self, only: Option<&str>) {
        self.chat.withdraw_dialogs(only);
    }

    fn withdraw_permission(&self, tool_call_id: &str) {
        self.chat.withdraw_permission(tool_call_id);
    }

    fn prompted(&self, text: &str, paths: &[String], person: bool) {
        self.chat
            .record_prompt(None, text, paths, &[], Whose::of(person));
    }

    fn error_text(&self, message: String) {
        self.chat.error(error_message(message));
    }

    fn broke(&self, reason: String) {
        let _ = self.broken.send(reason);
    }

    fn needs_sign_in(&self, offered: Vec<SignInMethod>) {
        *self.chat.needs_sign_in.locked() = Some(offered);
    }

    fn approves(&self) -> bool {
        self.chat.approves()
    }

    fn auto_mode(&self) -> bool {
        self.chat.auto_mode()
    }

    fn evaluate_auto(&self, request: Value, kept: Value, respond: Respond) {
        if let Some(core) = self.chat.core.upgrade() {
            (core.chat_above().evaluate_auto_permission)(
                &core,
                self.chat.agent_id(),
                request,
                kept,
                respond,
            );
        } else {
            self.hold(request, kept, respond);
        }
    }

    fn hold(&self, mut request: Value, kept: Value, respond: Respond) {
        let option_ids = request
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|option| Some(option.get("optionId")?.as_str()?.to_owned()))
            .collect();
        let request_id = Uuid::new_v4().to_string();
        if let Some(object) = request.as_object_mut() {
            object.insert("requestId".into(), Value::String(request_id.clone()));
        }
        if self
            .chat
            .hold_permission(request_id, option_ids, respond, request.clone(), kept)
        {
            self.chat.emit(ChatEventKind::PermissionRequest, request);
        }
    }

    fn telling(&self) -> &Telling {
        &self.telling
    }

    fn tool_instructions(&self) -> Option<&str> {
        self.tool_instructions.as_deref()
    }

    fn gifs_enabled(&self) -> bool {
        self.chat.gifs_enabled()
    }
}

/// Sends `command` to the chat's loop again once the running turn has ended.
/// How what starts a turn came: a prompt, whose words `whose` says they are and whose row
/// was put in the chat already when `shown`, or a message, carrying the person's own words
/// when `person`.
#[derive(Clone, Copy)]
enum Sent {
    Prompt { shown: bool, whose: Whose },
    Letter { person: bool },
}

fn after_turn(chat: Arc<Chat>, command: ChatCommand) {
    chat.queue_after_turn(command);
}

/// A chat's brief as context handed over with its first message, titled by its first line.
fn brief_context(brief: String) -> ChatContext {
    ChatContext {
        uri: BRIEF_URI.to_owned(),
        title: brief.lines().next().unwrap_or_default().to_owned(),
        text: brief,
    }
}

/// Where the chat's loop stands, as plain data, for a core that takes the
/// chat over.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionState {
    session_id: String,
    setup: Value,
    capabilities: Value,
    turn: u64,
    last_prompt: Option<Replay>,
    failed_prompt: Option<Replay>,
    exhausted: Vec<String>,
    signed_in_again: bool,
    #[serde(default)]
    poisoned_recovered: bool,
    #[serde(default)]
    catalog_restarted: bool,
    #[serde(default)]
    mcp_restarted: bool,
    #[serde(default)]
    rebind_for_mcp: bool,
    signed_in_at_start: Option<SignIn>,
    reloadable: bool,
    /// The turn asked to stop, which is given a while before the agent is
    /// taken to be stuck.
    stopping: Option<u64>,
    /// The account the chat moves to once its running turn has stopped.
    switching: Option<Switching>,
    /// Active transient-network auto-retry state for the turn in progress.
    #[serde(skip)]
    network_retry_active: Option<ActiveNetworkRetry>,
    /// Scheduled backoff wait before sending the next transient-network retry attempt.
    #[serde(skip)]
    network_retry_wait: Option<PendingNetworkRetry>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Switching {
    account: ChatAccount,
    /// The agent is told to carry on with the stopped turn, unless the person
    /// stopped it too.
    carry_on: bool,
}

/// A chat let go of by its loop.
pub struct Handed {
    pub session: SessionState,
    pub backend: Value,
    pub released: Released,
}

/// A chat another core let go of, to take up.
#[cfg(unix)]
pub struct Adopted {
    pub session: SessionState,
    pub backend: Value,
    pub agent: AgentRecord,
    pub pipes: [OwnedFd; 3],
    pub asked: Vec<Asked>,
}

/// How the chat's loop gets its agent.
pub enum Begin {
    /// Starts the agent, or starts it again under the chat. `notice` is said
    /// in the transcript once the agent is up.
    Start {
        rebind: Option<Box<Rebind>>,
        notice: Option<Value>,
    },
    #[cfg(unix)]
    Adopt(Box<Adopted>),
}

pub async fn run<B: Backend>(
    chat: Arc<Chat>,
    launch: ChatLaunch,
    commands: &mut mpsc::UnboundedReceiver<ChatCommand>,
    opening: Begin,
) -> Result<Outcome, String> {
    let factory = Factory::<B>(PhantomData);
    run_dyn(&factory, chat, launch, commands, opening).await
}

async fn run_dyn<'b>(
    factory: &'b dyn BackendFactory<'b>,
    chat: Arc<Chat>,
    launch: ChatLaunch,
    commands: &mut mpsc::UnboundedReceiver<ChatCommand>,
    opening: Begin,
) -> Result<Outcome, String> {
    chat.at_rest.store(false, Ordering::Release);
    let provider = launch.provider.clone();
    let (failed_tx, mut failed_rx) = mpsc::unbounded_channel::<Failed>();
    let (broken_tx, broken_rx) = mpsc::unbounded_channel::<String>();
    let (settled_tx, mut settled_rx) = mpsc::unbounded_channel::<Settled>();
    // The agent signs in as whoever owns the folder it runs in, so that folder names the
    // account its live limits and failures belong to, whatever the chat was labelled.
    let account = (chat.core.upgrade())
        .and_then(|core| {
            let folder = crate::launch::named_account(&provider, &launch.env);
            let book = core.workspaces().accounts().unwrap_or_default();
            Some(sikemux_agents::agent_accounts::account_in(&book, &provider, folder)?.id)
        })
        .or_else(|| launch.account.as_ref().map(|account| account.id.clone()));
    let tool_instructions = if matches!(
        crate::agent_catalog::AgentKind::from_name(&provider),
        Some(crate::agent_catalog::AgentKind::Antigravity | crate::agent_catalog::AgentKind::Muse)
    ) && launch.mcp_servers.iter().any(|server| {
        server.get("name").and_then(Value::as_str) == Some(crate::launch::tools::TOOLS_SERVER)
    }) {
        let instructions = match chat.core.upgrade() {
            Some(core) => {
                (core.chat_above().tool_instructions)(
                    &core,
                    &provider,
                    &launch.agent_id,
                    &launch.cwd,
                )
                .await
            }
            None => sikemux_corekit::cli::manifest::instructions_for_project(
                false,
                launch.cwd.ancestors().any(|dir| dir.join(".git").exists()),
            ),
        };
        Some(instructions)
    } else {
        None
    };
    let sink = |quiet: bool| {
        Sink::new(Arc::new(ChatSink {
            telling: ChatTelling {
                chat: chat.clone(),
                quiet: Arc::new(std::sync::atomic::AtomicBool::new(quiet)),
            },
            failed: failed_tx.clone(),
            broken: broken_tx.clone(),
            settled: settled_tx.clone(),
            account: account.clone(),
            tool_instructions: tool_instructions.clone(),
        }))
    };
    let (backend, state, replay) = match opening {
        Begin::Start { rebind, notice } => {
            let first = rebind.is_none();
            chat.emit(ChatEventKind::Status, json!({ "state": "starting" }));
            let signed_in_at_start = sign_in::signed_in(&provider, &launch.env);
            *chat.needs_sign_in.locked() = None;
            let Carried {
                replay,
                exhausted,
                signed_in_again,
                poisoned_recovered,
                catalog_restarted,
                mcp_restarted,
                network_retry,
                notice: carried,
                quiet_load,
            } = Carried::from(rebind);
            let sink = sink(quiet_load || chat.saved_shown.load(Ordering::Acquire));
            chat.emit(ChatEventKind::Status, json!({ "state": "initializing" }));
            // The move shows at once, not once the agent has started, which can take seconds.
            let (moved, carried): (Vec<Value>, Vec<Value>) = (carried.into_iter())
                .partition(|update| UpdateKind::of(update) == Some(UpdateKind::AccountSwitched));
            for update in moved {
                let session = launch.resume_id.as_deref().unwrap_or(chat.agent_id());
                chat.emit(
                    ChatEventKind::SessionUpdate,
                    json!({ "sessionId": session, "update": update }),
                );
            }
            chat.feed.hold();
            // With no history to come, a message sent while the agent starts shows at once.
            if first && chat.history_in_place() {
                chat.feed.let_out();
            }
            let supports_instructions = factory.supports_instructions(&launch);
            let brief = supports_instructions.then(|| chat.brief()).flatten();
            let start_rev = chat
                .core
                .upgrade()
                .map_or(0, |core| (core.chat_above().memory_revision)(&core));
            let reaching_provider = chat.with_model_token(&launch)?;
            let started = tokio::time::timeout(
                super::super::START_TIMEOUT,
                factory.start(&reaching_provider, brief.as_deref(), sink.clone()),
            )
            .await
            .unwrap_or_else(|_| {
                Err(format!(
                    "{provider} did not start within {} seconds",
                    super::super::START_TIMEOUT.as_secs()
                ))
            });
            chat.feed.let_out();
            let (backend, opened) = started?;
            let fresh_after_resume = launch
                .resume_id
                .as_deref()
                .is_some_and(|old| old != opened.session_id);
            if let Some(core) = chat.core.upgrade() {
                core.workspaces().note_moved(chat.agent_id(), false);
                if supports_instructions {
                    let pin_rev = match chat.seen_mem_rev() {
                        0 => {
                            chat.set_seen_mem_rev(start_rev);
                            start_rev
                        }
                        rev => rev,
                    };
                    core.chats().sessions.pin_brief(
                        chat.agent_id(),
                        &opened.session_id,
                        brief,
                        pin_rev,
                    );
                }
                if fresh_after_resume {
                    let _ = core
                        .workspaces()
                        .edit_agent(chat.agent_id(), |agent| agent.resume_id = None);
                }
                if poisoned_recovered && chat.has_answered() {
                    if let Some(context) = handoff::for_poisoned_recovery(&core, &chat) {
                        core.chats()
                            .handoffs
                            .carry(chat.agent_id(), context, &opened.session_id);
                    }
                } else if fresh_after_resume && chat.has_answered() {
                    if let Some(context) = handoff::for_fresh_session(&core, &chat) {
                        core.chats()
                            .handoffs
                            .carry(chat.agent_id(), context, &opened.session_id);
                    }
                }
            }
            sink.loaded();
            let replay = replay.or_else(|| reset::take_due(&chat));
            let network_retry_active = network_retry.and_then(|carry| {
                replay.as_ref().map(|prompt| ActiveNetworkRetry {
                    started_at: carry.started_at,
                    attempts: carry.attempts,
                    prompt: Replay {
                        announce: false,
                        ..prompt.clone()
                    },
                    carried_on: false,
                })
            });
            let state = SessionState {
                session_id: opened.session_id,
                setup: opened.setup,
                capabilities: opened.capabilities,
                turn: 0,
                last_prompt: None,
                failed_prompt: None,
                exhausted,
                signed_in_again,
                poisoned_recovered,
                catalog_restarted,
                mcp_restarted,
                rebind_for_mcp: false,
                signed_in_at_start,
                reloadable: backend.reloadable(),
                stopping: None,
                switching: None,
                network_retry_active,
                network_retry_wait: None,
            };
            // Running before it reads as ready, so no client sees a turn about to go on as over.
            if replay.is_some() {
                chat.start_prompted();
            }
            chat.note_agent(backend.pid(), backend.exit_watch());
            let start = state.start();
            let shown = (chat.core.upgrade())
                .filter(|_| first && launch.resume_id.is_none())
                .and_then(|core| offers::waiting_options(&core, &chat));
            chat.mark_ready(start.clone());
            let settled = shown.and_then(|shown| {
                let core = chat.core.upgrade()?;
                offers::settle_choices(&core, &chat, &shown, &state.setup)
            });
            chat.emit(ChatEventKind::Ready, json!(start));
            for update in carried.into_iter().chain(notice).chain(settled) {
                sink.update(&state.session_id, update);
            }
            (backend, state, replay)
        }
        #[cfg(unix)]
        Begin::Adopt(adopted) => {
            let Adopted {
                session,
                backend: kept,
                agent,
                pipes,
                asked,
            } = *adopted;
            let [stdin, stdout, stderr] = pipes;
            let adopted = Process::adopt(&launch, &agent, stdin, stdout, stderr)
                .inspect_err(|_| super::process::kill_and_reap(agent.pid))
                .and_then(|process| factory.adopt(&launch, sink(false), kept, process));
            match adopted {
                Ok(backend) => {
                    chat.note_agent(backend.pid(), backend.exit_watch());
                    for asked in asked {
                        match backend.responder_from_value(asked.reply.clone()) {
                            Ok(responder) => chat.hold_again(asked, responder),
                            Err(error) => eprintln!(
                                "sikemux core: a question handed over could not be read: {error}"
                            ),
                        }
                    }
                    chat.mark_ready(session.start());
                    chat.finish_held();
                    (backend, session, None)
                }
                Err(error) => return Ok(not_taken_over(&chat, &launch, &error)),
            }
        }
    };
    chat.retry_waits
        .store(state.failed_prompt.is_some(), Ordering::Release);

    let (stalled_tx, mut stalled_rx) = mpsc::unbounded_channel::<u64>();
    let telling = sink(false);
    let initial_pending_mode = {
        let feed_mode = chat.feed.permission_mode();
        (feed_mode < launch.permission_mode).then_some(feed_mode)
    };
    let mut running = Running {
        chat,
        launch: &launch,
        provider: &provider,
        factory,
        backend,
        state,
        stalled: stalled_tx,
        broken: broken_rx,
        sink: telling,
        pending_permission_mode: initial_pending_mode,
    };
    rotation::runs_on(&running.chat, running.footing());
    let mut deferred = VecDeque::new();
    let mut pending_permission_sync: Option<tokio::time::Instant> = None;
    let end = match running.opened(replay).await {
        ControlFlow::Break(end) => end,
        ControlFlow::Continue(()) => loop {
            if !running.chat.prompted() {
                if let ControlFlow::Break(end) = running.apply_pending_permission_mode(None).await {
                    break end;
                }
            }
            if !running.chat.prompted() && deferred.is_empty() && commands.is_empty() {
                running.ready_rotation(commands).await;
                if !running.chat.working()
                    && !running.chat.prompted()
                    && deferred.is_empty()
                    && commands.is_empty()
                {
                    running.compact_over_cap().await;
                }
            }
            let woke = if let Some(command) = deferred.pop_front() {
                Woke::Command(Some(command))
            } else {
                running.rest();
                // What the agent already said is taken in before the next command,
                // so a turn's failure or end is never cut off by letting go of the
                // agent.
                let retry_at = running
                    .state
                    .network_retry_wait
                    .as_ref()
                    .map(|wait| wait.next_at);
                let sync_at = pending_permission_sync.filter(|_| {
                    !running.chat.prompted()
                        && running.pending_permission_mode.is_none()
                        && running.backend.needs_permission_sync()
                });
                tokio::select! {
                    biased;
                    Some(reason) = running.broken.recv() => Woke::Broken(reason),
                    Some(failed) = failed_rx.recv() => Woke::Failed(failed),
                    Some(stalled) = stalled_rx.recv() => Woke::Stalled(stalled),
                    Some(settled) = settled_rx.recv() => Woke::Settled(settled),
                    reason = running.backend.closed() => Woke::Closed(reason),
                    command = commands.recv() => Woke::Command(command),
                    () = async {
                        match sync_at {
                            Some(at) => tokio::time::sleep_until(at).await,
                            None => std::future::pending().await,
                        }
                    } => Woke::SyncPermissionMode,
                    () = async {
                        match retry_at {
                            Some(at) => tokio::time::sleep_until(at).await,
                            None => std::future::pending().await,
                        }
                    } => Woke::RetryNetwork,
                }
            };
            running.chat.at_rest.store(false, Ordering::Release);
            let next = match woke {
                Woke::Command(Some(ChatCommand::SetPermissionMode { mut mode, reply })) => {
                    let mut replies = vec![reply];
                    while matches!(
                        deferred.front(),
                        Some(ChatCommand::SetPermissionMode { .. })
                    ) {
                        if let Some(ChatCommand::SetPermissionMode {
                            mode: newer,
                            reply: newer_reply,
                        }) = deferred.pop_front()
                        {
                            mode = newer;
                            replies.push(newer_reply);
                        }
                    }
                    if deferred.is_empty() {
                        while let Ok(queued) = commands.try_recv() {
                            match queued {
                                ChatCommand::SetPermissionMode {
                                    mode: newer,
                                    reply: newer_reply,
                                } => {
                                    mode = newer;
                                    replies.push(newer_reply);
                                }
                                other => {
                                    deferred.push_back(other);
                                    break;
                                }
                            }
                        }
                    }
                    let flow = running.set_permission_mode(mode, replies).await;
                    if flow.is_continue() {
                        pending_permission_sync = running
                            .backend
                            .needs_permission_sync()
                            .then(|| tokio::time::Instant::now() + PERMISSION_SYNC_DEBOUNCE);
                    }
                    flow
                }
                Woke::SyncPermissionMode => {
                    if !running.chat.prompted()
                        && running.pending_permission_mode.is_none()
                        && deferred.is_empty()
                        && commands.is_empty()
                    {
                        pending_permission_sync = None;
                        if running.current_mode_denied_by_policy() {
                            running
                                .enforce_clamped_mode(PermissionMode::WorkspaceWrite, None)
                                .await
                        } else {
                            if running.backend.needs_permission_sync() {
                                match running.backend.sync_permission_mode().await {
                                    Ok(()) => running.chat.note_agent(
                                        running.backend.pid(),
                                        running.backend.exit_watch(),
                                    ),
                                    Err(error) => {
                                        eprintln!(
                                            "sikemux core: deferred permission sync failed: {error}"
                                        );
                                    }
                                }
                            }
                            ControlFlow::Continue(())
                        }
                    } else {
                        ControlFlow::Continue(())
                    }
                }
                Woke::Command(Some(ChatCommand::HandOver { reply })) => {
                    return Ok(running.hand_over(reply).await);
                }
                Woke::Command(Some(ChatCommand::TakeHandoff)) => {
                    if running.chat.working()
                        || running.chat.prompted()
                        || running.chat.feed.has_queued()
                        || !deferred.is_empty()
                        || !commands.is_empty()
                    {
                        running.chat.meter.compaction_failed();
                    } else if running.backend.supports_handoff() {
                        match running.take_note(commands).await {
                            Ok(note) => {
                                running.chat.rotation.note_handoff(note);
                                running.chat.meter.compaction_over();
                            }
                            Err(error) => {
                                running.chat.meter.compaction_failed();
                                eprintln!("sikemux core: no handoff note was taken: {error}");
                            }
                        }
                    } else if running.backend.supports_compact() {
                        if let Err(error) = running.compact_backend().await {
                            running.chat.meter.compaction_failed();
                            eprintln!("sikemux core: an idle chat was not compacted: {error}");
                        }
                    } else {
                        running.chat.meter.compaction_failed();
                    }
                    ControlFlow::Continue(())
                }
                Woke::Command(Some(ChatCommand::Compact)) => {
                    if running.chat.working()
                        || running.chat.prompted()
                        || running.chat.feed.has_queued()
                        || !deferred.is_empty()
                        || !commands.is_empty()
                    {
                        running.chat.meter.compaction_failed();
                    } else if let Err(error) = running.compact_backend().await {
                        running.chat.meter.compaction_failed();
                        eprintln!("sikemux core: an idle chat was not compacted: {error}");
                    }
                    ControlFlow::Continue(())
                }
                Woke::Command(Some(command)) => {
                    running.command(command, commands, &mut deferred).await
                }
                Woke::Command(None) => ControlFlow::Break(Outcome::Ended(SessionEnd::Requested)),
                Woke::Closed(reason) => ControlFlow::Break(running.stopped(false, reason).await),
                Woke::Broken(reason) => ControlFlow::Break(running.stopped(true, reason).await),
                Woke::Failed(failed) => running.failed(failed).await,
                Woke::Settled(settled) => running.settled(settled),
                Woke::Stalled(stalled) => running.stalled(stalled).await,
                Woke::RetryNetwork => running.execute_network_retry(false).await,
            };
            if let ControlFlow::Break(end) = next {
                break end;
            }
        },
    };
    running.tell_reach();
    running.backend.stop().await;
    Ok(end)
}

/// A chat's loop while its agent runs, which takes what woke it one at a time.
struct Running<'a, 'b> {
    chat: Arc<Chat>,
    launch: &'a ChatLaunch,
    provider: &'a str,
    factory: &'b dyn BackendFactory<'b>,
    backend: Box<dyn DynBackend + 'b>,
    state: SessionState,
    stalled: mpsc::UnboundedSender<u64>,
    broken: mpsc::UnboundedReceiver<String>,
    /// Tells the chat what a fresh session under it says.
    sink: Sink,
    pending_permission_mode: Option<PermissionMode>,
}

enum Summarise {
    Ready,
    Cancelled,
    Ended,
    Stopped { broke: bool, reason: String },
}

impl<'a, 'b> Running<'a, 'b> {
    fn empty_antigravity_catalog(&self) -> bool {
        self.provider == "antigravity"
            && self.state.setup.get("configOptions").is_some()
            && !crate::acp::pickers::offers_any(&self.state.setup, "model")
    }

    /// Waits out a stop asked before this core took the chat over, and sends the prompt the
    /// agent was started again to carry on with.
    async fn opened(&mut self, replay: Option<Replay>) -> ControlFlow<Outcome> {
        if let Some(turn) = self.state.stopping.filter(|turn| *turn == self.state.turn) {
            if self.chat.prompted() {
                stall_later(turn, &self.stalled);
            }
        }
        if let Some(mut replay) = replay {
            if let ControlFlow::Break(outcome) = self
                .apply_pending_permission_mode(Some(replay.clone()))
                .await
            {
                return ControlFlow::Break(outcome);
            }
            if replay.announce {
                self.take_calm_reports(&mut replay);
                self.show(&replay);
            }
            if self.state.catalog_restarted && self.empty_antigravity_catalog() {
                if replay.announce {
                    self.chat.begin_turn();
                }
                self.state.last_prompt = Some(Replay {
                    announce: false,
                    ..replay
                });
                if self.schedule_network_retry(true) {
                    return ControlFlow::Continue(());
                }
                self.fail_network_permanently(
                    Failure::lost_connection(
                        "Antigravity could not load its model catalog while offline",
                    ),
                    None,
                );
                return ControlFlow::Continue(());
            }
            if !crate::server::chat::prompt::is_command(&replay.text) {
                self.rotate_if_due().await;
            }
            return self.send(replay).await;
        }
        if !self.chat.prompted() {
            return self.apply_pending_permission_mode(None).await;
        }
        ControlFlow::Continue(())
    }

    /// The session the chat runs on now, and its model and account.
    fn footing(&self) -> rotation::Footing {
        rotation::Footing {
            session: self.state.session_id.clone(),
            model: self
                .chat
                .relaunch(self.launch)
                .and_then(|launch| launch.model),
            account: self.chat.current_launch().account.map(|account| account.id),
        }
    }

    /// At rest after a turn, a session grown full writes its handoff note now, while its cache
    /// is warm; the fresh session starts with the next message. Once a fresh session has
    /// answered a message, the chat goes on in it.
    async fn ready_rotation(&mut self, commands: &mpsc::UnboundedReceiver<ChatCommand>) {
        if let Some(from) = self.chat.rotation.moved_on() {
            let start = self.state.start();
            if start.session_id != from {
                self.chat.mark_ready(start.clone());
                self.chat.emit(ChatEventKind::Ready, json!(start));
            }
        }
        let Some(core) = self.chat.core.upgrade() else {
            return;
        };
        let session = self.state.session_id.clone();
        if self.chat.state_now() != AgentState::Idle
            || !rotation::full_at_rest(&core, &self.chat, &session)
        {
            return;
        }
        let note = if self.backend.supports_handoff() {
            self.take_note(commands).await.ok()
        } else {
            None
        };
        rotation::readied(&self.chat, &session, note);
    }

    fn current_mode_denied_by_policy(&self) -> bool {
        let mode = self.chat.feed.permission_mode();
        self.chat.core.upgrade().is_some_and(|core| {
            (core.chat_above().enforce_permission_mode_switch)(&core, self.chat.agent_id(), mode)
                .is_err()
        })
    }

    async fn compact_backend(&mut self) -> Result<(), String> {
        if self.backend.needs_permission_sync() {
            if self.current_mode_denied_by_policy() {
                self.pending_permission_mode = Some(PermissionMode::WorkspaceWrite);
                if self.chat.feed.permission_mode() != PermissionMode::WorkspaceWrite {
                    self.chat
                        .set_permission_mode(PermissionMode::WorkspaceWrite);
                }
                return Err(
                    "Organization policy restricted this chat's permission mode.".to_owned(),
                );
            }
            self.backend.sync_permission_mode().await?;
            self.chat
                .note_agent(self.backend.pid(), self.backend.exit_watch());
        }
        self.backend.compact().await
    }

    /// Compacts an Antigravity chat that finished a turn at or past its cap while its
    /// prompt cache is still hot.
    async fn compact_over_cap(&mut self) {
        let Some(core) = self.chat.core.upgrade() else {
            return;
        };
        if !cap::compact_over_cap(&core, &self.chat, sikemux_process::clock::epoch_ms()) {
            return;
        }
        if let Err(error) = self.compact_backend().await {
            self.chat.meter.compaction_failed();
            eprintln!("sikemux core: an Antigravity chat over cap was not compacted: {error}");
        }
    }

    /// Takes the session's handoff note, unless the person sends a message or Stop first: the
    /// note is then stopped, and what they sent is taken next in its turn.
    async fn take_note(
        &mut self,
        commands: &mpsc::UnboundedReceiver<ChatCommand>,
    ) -> Result<String, String> {
        const PERSON_CAME: &str = "the person sent something first";
        // A wake left from what the person sent before is spent; anything of theirs still
        // waiting is in the queue.
        let _ = futures_util::FutureExt::now_or_never(self.chat.person_came.notified());
        if !commands.is_empty() {
            return Err(PERSON_CAME.to_owned());
        }
        tokio::select! {
            note = self.backend.handoff() => note,
            () = self.chat.person_came.notified() => {
                self.backend.end_handoff().await;
                Err(PERSON_CAME.to_owned())
            }
        }
    }

    /// Starts a fresh session under the chat as a message is about to start a turn, when the old
    /// one is full, cold or on another model or account, from a brief the core builds; the
    /// message carries the brief. The old one carries on when the fresh one does not start.
    /// A slash command runs in the old session, since it could not carry the brief.
    async fn rotate_if_due(&mut self) {
        const STARTING: std::time::Duration = std::time::Duration::from_secs(60);
        if self.chat.rotation.awaits_fresh() {
            return;
        }
        let Some(core) = self.chat.core.upgrade() else {
            return;
        };
        let Some(reason) = rotation::due(&core, &self.chat, &self.footing()) else {
            return;
        };
        let started_at = sikemux_process::clock::epoch_ms();
        let before_tokens = self.chat.meter.context();
        let moved = (reason == RotationReason::Model).then(|| {
            let side = |model: Option<String>| {
                handoff::side(Some(&self.chat.feed), self.provider, model.as_deref())
            };
            (
                side(rotation::left_model(&self.chat)),
                side(self.footing().model),
            )
        });
        let brief_rev = (core.chat_above().memory_revision)(&core);
        let brief = rotation::brief_for(
            &core,
            &self.chat,
            self.factory.supports_instructions(self.launch),
        );
        if !rotation::pays(&core, &self.chat, reason, &brief.whole) {
            rotation::stays(&self.chat, self.footing());
            return;
        }
        let Some(mut launch) = self.chat.relaunch(self.launch) else {
            return;
        };
        launch.resume_id = None;
        let started = match self.chat.model_token(&launch) {
            Ok((grant, launch)) => tokio::time::timeout(
                STARTING,
                self.factory
                    .start(&launch, Some(&brief.instructions), self.sink.clone()),
            )
            .await
            .unwrap_or_else(|_| Err("it took too long to start".to_owned()))
            .map(|started| (grant, started)),
            Err(error) => Err(error),
        };
        let (backend, opened) = match started {
            Ok((grant, started)) => {
                self.chat.keep_model_grant(grant);
                started
            }
            Err(error) => {
                eprintln!(
                    "sikemux core: the chat goes on in its old session, as a fresh one did not start: {error}"
                );
                self.chat.rotation.failed();
                return;
            }
        };
        self.sink.loaded();
        self.chat.set_seen_mem_rev(brief_rev);
        if self.factory.supports_instructions(self.launch) {
            let rotated_brief =
                (!brief.instructions.is_empty()).then(|| brief.instructions.clone());
            self.chat.set_brief(rotated_brief.clone());
            core.chats().sessions.pin_brief(
                self.chat.agent_id(),
                &opened.session_id,
                rotated_brief,
                brief_rev,
            );
        }
        let from = std::mem::replace(&mut self.state.session_id, opened.session_id);
        self.state.setup = opened.setup;
        self.state.capabilities = opened.capabilities;
        let old = std::mem::replace(&mut self.backend, backend);
        old.stop().await;
        self.state.reloadable = self.backend.reloadable();
        self.chat
            .note_agent(self.backend.pid(), self.backend.exit_watch());
        // Until the fresh session has answered, a restart takes the old one up again.
        rotation::rotated(&self.chat, from.clone(), self.footing());
        let at = sikemux_process::clock::epoch_ms();
        let project = core.workspaces().project_of(&self.chat.launch.cwd);
        core.activity_log().session_rotated(
            self.chat.agent_id(),
            &project,
            reason,
            at,
            before_tokens,
            brief.whole.tokens,
            at.saturating_sub(started_at),
        );
        rotation::keep(&core, self.chat.agent_id(), at, &brief.whole);
        if let Some((from, to)) = moved {
            self.handed_off(from, to);
        }
        let rotation = SessionRotation {
            at,
            reason,
            from_session: from,
            to_session: self.state.session_id.clone(),
            brief: rotation::shown(&brief.whole),
        };
        self.sink.update(
            &self.state.session_id,
            json!({ "sessionUpdate": UpdateKind::SessionRotated, "rotation": rotation }),
        );
        (core.chats().handoffs).carry(self.chat.agent_id(), brief.message, &self.state.session_id);
    }

    /// Waits for any in-flight backend compaction to finish before starting a turn, so
    /// messages never race with compaction or miss post-compaction context. Keeps servicing
    /// inbound commands (steers, queued prompts, mailbox letters, cancel) so user messages
    /// render immediately instead of stalling behind compaction.
    async fn wait_for_compaction(
        &mut self,
        mut replay: Option<&mut Replay>,
        commands: &mut mpsc::UnboundedReceiver<ChatCommand>,
        deferred: &mut VecDeque<ChatCommand>,
    ) -> Summarise {
        const LOOK: std::time::Duration = std::time::Duration::from_millis(200);
        if !self.chat.meter.compacting() {
            return Summarise::Ready;
        }
        cap::clear_summarise_stopped(&self.chat);
        while self.chat.meter.compacting() && !cap::summarise_stopped(&self.chat) {
            let notified = self.chat.meter.compaction_notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.chat.meter.compacting() || cap::summarise_stopped(&self.chat) {
                break;
            }
            tokio::select! {
                biased;
                Some(reason) = self.broken.recv() => {
                    self.chat.meter.compaction_over();
                    return Summarise::Stopped { broke: true, reason };
                }
                reason = self.backend.closed() => {
                    self.chat.meter.compaction_over();
                    return Summarise::Stopped { broke: false, reason };
                }
                command = commands.recv() => match command {
                    None => {
                        let _ = self.backend.cancel().await;
                        self.chat.meter.compaction_over();
                        return Summarise::Ended;
                    }
                    Some(ChatCommand::Cancel) => {
                        let _ = self.backend.cancel().await;
                        self.chat.meter.compaction_over();
                        return Summarise::Cancelled;
                    }
                    Some(ChatCommand::ClampPermissionMode { mode }) => {
                        self.pending_permission_mode = Some(mode);
                    }
                    Some(ChatCommand::Steer {
                        text,
                        paths,
                        context,
                        shown,
                        whose,
                        reply,
                    }) => {
                        if let Some(pending) = replay.as_deref_mut().filter(|_| self.chat.prompted()) {
                            let non_empty = !text.trim().is_empty()
                                || !paths.is_empty()
                                || !context.is_empty();
                            if non_empty {
                                if !shown {
                                    self.chat.record_prompt(None, &text, &paths, &context, whose);
                                }
                                if crate::server::chat::prompt::is_command(&pending.text)
                                    || crate::server::chat::prompt::is_command(&text)
                                    || self.chat.has_after_turn()
                                {
                                    after_turn(
                                        self.chat.clone(),
                                        ChatCommand::Prompt {
                                            message_id: None,
                                            text,
                                            paths,
                                            context,
                                            shown: true,
                                            whose,
                                        },
                                    );
                                } else {
                                    merge_steer_into_replay(pending, text, paths, context, whose);
                                }
                            }
                            let _ = reply.send(Ok(Steered::Injected));
                        } else {
                            let _ = reply.send(Ok(Steered::PromptRequired));
                        }
                    }
                    Some(ChatCommand::Prompt {
                        message_id,
                        text,
                        paths,
                        context,
                        shown,
                        whose,
                    }) if self.chat.prompted() => {
                        if shown {
                            after_turn(
                                self.chat.clone(),
                                ChatCommand::Prompt {
                                    message_id,
                                    text,
                                    paths,
                                    context,
                                    shown,
                                    whose,
                                },
                            );
                        } else if !self.chat.feed.enqueue(super::super::queue::Queued::new(
                            message_id, text, paths, context, whose,
                        )) {
                            self.chat.error(error_message(
                                "too many messages are waiting for this turn",
                            ));
                        }
                    }
                    Some(ChatCommand::Letter {
                        text,
                        paths,
                        person,
                        reply,
                    }) => {
                        let can_merge = self.chat.prompted()
                            && self.pending_permission_mode.is_none()
                            && self.chat.can_steer()
                            && !self.chat.has_after_turn()
                            && !crate::server::chat::prompt::is_command(&text);
                        if let Some(pending) = replay.as_deref_mut().filter(|pending| {
                            can_merge && !crate::server::chat::prompt::is_command(&pending.text)
                        }) {
                            let whose = Whose::of(person);
                            let non_empty = !text.trim().is_empty() || !paths.is_empty();
                            if non_empty {
                                self.chat.record_prompt(None, &text, &paths, &[], whose);
                                merge_steer_into_replay(pending, text, paths, Vec::new(), whose);
                            }
                            let _ = reply.send(Delivery::Steered);
                        } else if self.chat.prompted()
                            && self.pending_permission_mode.is_none()
                            && !self.chat.can_steer()
                        {
                            let _ = reply.send(Delivery::Refused);
                        } else {
                            let _ = reply.send(Delivery::Busy);
                        }
                    }
                    Some(
                        ChatCommand::Compact
                        | ChatCommand::TakeHandoff
                        | ChatCommand::Suggest,
                    ) => {}
                    Some(ChatCommand::Edit { reply, .. }) if self.chat.prompted() => {
                        let _ = reply.send(Err(
                            "Stop the current turn before editing a message".into(),
                        ));
                    }
                    Some(ChatCommand::SetPermissionMode { reply, .. }) if self.chat.prompted() => {
                        let _ = reply.send(Err(
                            "Stop the current turn before changing permissions".into(),
                        ));
                    }
                    Some(ChatCommand::SetConfig {
                        config_id,
                        value,
                        reply,
                    }) => {
                        if self.chat.prompted()
                            && !(self.factory.effort_mid_turn() && self.is_effort(&config_id))
                        {
                            let _ = reply.send(Err(
                                "Stop the current turn before changing the model".into(),
                            ));
                        } else {
                            deferred.push_back(ChatCommand::SetConfig {
                                config_id,
                                value,
                                reply,
                            });
                        }
                    }
                    Some(ChatCommand::AnswerDialog { id, answer, choice }) => {
                        self.backend.answer_dialog(&id, answer, choice);
                    }
                    Some(ChatCommand::McpApp { request, reply }) => {
                        let asking = self.backend.mcp_app(request);
                        tokio::spawn(async move {
                            let _ = reply.send(asking.await);
                        });
                    }
                    Some(other) => deferred.push_back(other),
                },
                () = notified => {}
                () = tokio::time::sleep(LOOK) => {}
            }
        }
        if cap::summarise_stopped(&self.chat) {
            let _ = self.backend.cancel().await;
            self.chat.meter.compaction_over();
            return Summarise::Cancelled;
        }
        Summarise::Ready
    }

    /// Summarises a big chat whose prompt cache expired before its message goes, unless the
    /// person keeps the full history, so the message reads the summary rather than all of it.
    async fn summarise_first(
        &mut self,
        replay: &mut Replay,
        commands: &mut mpsc::UnboundedReceiver<ChatCommand>,
        deferred: &mut VecDeque<ChatCommand>,
    ) -> Summarise {
        if !self.backend.supports_compact() || !cap::summarises_first(&self.chat) {
            return Summarise::Ready;
        }
        cap::summarising(&self.chat);
        if let Err(error) = self.compact_backend().await {
            eprintln!("sikemux core: the chat goes as it is, as it was not summarised: {error}");
            self.chat.meter.compaction_failed();
            return Summarise::Ready;
        }
        self.wait_for_compaction(Some(replay), commands, deferred)
            .await
    }

    /// Writes down where the chat stands before the loop waits for what comes next.
    fn rest(&self) {
        self.chat.keep(self.state.progress());
        if let Some(core) = self.chat.core.upgrade() {
            core.chats().sessions.keep(&self.chat);
        }
        if !self.chat.prompted() {
            self.tell_reach();
        }
        self.chat.at_rest.store(true, Ordering::Release);
    }

    fn tell_reach(&self) {
        if let Some(reach) = self.backend.reach() {
            self.chat.feed.reached(&self.state.session_id, reach);
        }
    }

    fn take_calm_reports(&self, replay: &mut Replay) {
        if crate::server::chat::prompt::is_command(&replay.text) {
            return;
        }
        if let Some(core) = self.chat.core.upgrade() {
            replay.context.extend((core.chat_above().calm_reports)(
                &core,
                self.chat.agent_id(),
            ));
        }
    }

    fn show(&self, replay: &Replay) {
        self.chat.record_prompt(
            replay.message_id.as_deref(),
            &replay.text,
            &replay.paths,
            &replay.context,
            replay.whose(),
        );
    }

    /// Starts the next turn with `replay`, which is kept to go again should the agent be
    /// started again under the chat, or says why it could not start.
    async fn send(&mut self, mut replay: Replay) -> ControlFlow<Outcome> {
        if let ControlFlow::Break(outcome) = self
            .apply_pending_permission_mode(Some(Replay {
                announce: false,
                ..replay.clone()
            }))
            .await
        {
            return ControlFlow::Break(outcome);
        }
        self.state.turn += 1;
        self.chat.begin_turn();
        let mut pending_mem_rev: Option<(u64, u64)> = None;
        if !crate::server::chat::prompt::is_command(&replay.text) {
            if let Some(core) = self.chat.core.upgrade() {
                let handoffs = &core.chats().handoffs;
                let handoff = handoffs.take(self.chat.agent_id(), &self.state.session_id);
                if handoff.is_some() {
                    self.chat.feed.set_handoff(None);
                }
                let (handoff, from) = handoff.unzip();
                if let Some(from) = from.flatten() {
                    let model = (self.chat.relaunch(self.launch)).and_then(|launch| launch.model);
                    let to = handoff::side(Some(&self.chat.feed), self.provider, model.as_deref());
                    self.handed_off(from, to);
                }
                // A message sent again keeps the brief it carries only on its way back to the
                // fresh session that brief was built for.
                let session = &self.state.session_id;
                let new_brief = handoff.as_ref().is_some_and(rotation::is_brief);
                let own_session = !new_brief && replay.brief_for.as_ref() == Some(session);
                (replay.context).retain(|context| own_session || !rotation::is_brief(context));
                replay.brief_for = (own_session || new_brief).then(|| session.clone());
                replay.context.extend(handoff);
                if self.chat.meter.take_after_compaction() {
                    replay
                        .context
                        .extend(cap::after_compaction_context(&core, &self.chat));
                }
                // Attach the frozen PinnedBrief before any dynamic per-turn sideband (`memory-delta`,
                // `memory-jit`, `turn_digest`) so the prompt cache prefix stays 100% hot on Turn 1.
                let carries = !self.factory.supports_instructions(self.launch)
                    && replay.context.len() < MAX_CONTEXT_ITEMS
                    && !replay.context.iter().any(rotation::is_brief);
                if carries {
                    if let Some(brief) = self.chat.take_brief() {
                        let now_rev = (core.chat_above().memory_revision)(&core);
                        if self.chat.seen_mem_rev() == 0 {
                            self.chat.set_seen_mem_rev(now_rev);
                        }
                        replay.context.push(brief_context(brief));
                    }
                }
                let project = core.workspaces().project_of(&self.chat.launch.cwd);
                let seen = self.chat.seen_mem_rev();
                if seen > 0 {
                    let (now_rev, delta) = (core.chat_above().memory_delta)(&core, &project, seen);
                    if let Some(delta_text) = delta {
                        replay
                            .context
                            .push(crate::sessions::for_agent::sikemux_context(
                                "memory-delta",
                                "Memory updates since session start",
                                &delta_text,
                            ));
                        pending_mem_rev = Some((seen, now_rev));
                    } else if now_rev > seen {
                        self.chat.set_seen_mem_rev(now_rev);
                    }
                }
                if is_raw_user_message(&replay) {
                    if let Some(jit) = (core.chat_above().memory_jit)(
                        &core,
                        self.chat.agent_id(),
                        &project,
                        &replay.text,
                    ) {
                        replay
                            .context
                            .push(crate::sessions::for_agent::sikemux_context(
                                "memory-jit",
                                "Path-scoped context",
                                &jit,
                            ));
                    }
                }
                let carries_carryover = replay.context.iter().any(rotation::is_brief);
                replay.context.extend(
                    (core.chat_above().turn_digest)(&core, self.chat.agent_id(), carries_carryover)
                        .await,
                );
            } else {
                let carries = !self.factory.supports_instructions(self.launch)
                    && replay.context.len() < MAX_CONTEXT_ITEMS
                    && !replay.context.iter().any(rotation::is_brief);
                if carries {
                    if let Some(brief) = self.chat.take_brief() {
                        replay.context.push(brief_context(brief));
                    }
                }
            }
        }
        let prompt_res = if self.backend.needs_permission_sync() {
            if self.current_mode_denied_by_policy() {
                self.pending_permission_mode = Some(PermissionMode::WorkspaceWrite);
                if self.chat.feed.permission_mode() != PermissionMode::WorkspaceWrite {
                    self.chat
                        .set_permission_mode(PermissionMode::WorkspaceWrite);
                }
                Err("Organization policy restricted this chat's permission mode.".to_owned())
            } else {
                match self.backend.sync_permission_mode().await {
                    Ok(()) => {
                        self.chat
                            .note_agent(self.backend.pid(), self.backend.exit_watch());
                        self.backend
                            .prompt(self.state.turn, Prompt::from(&replay))
                            .await
                    }
                    Err(error) => Err(error),
                }
            }
        } else {
            self.backend
                .prompt(self.state.turn, Prompt::from(&replay))
                .await
        };
        if let Some((old_rev, new_rev)) = pending_mem_rev {
            if prompt_res.is_ok() {
                self.chat.set_seen_mem_rev(new_rev);
            } else {
                self.chat.set_seen_mem_rev(old_rev);
            }
        }
        if let Some(core) = self.chat.core.upgrade() {
            (core.chat_above().turn_digest_result)(&core, self.chat.agent_id(), prompt_res.is_ok());
        }
        self.state.last_prompt = Some(Replay {
            announce: false,
            ..replay
        });
        if let Err(error) = prompt_res {
            if sounds_offline(&error) && self.schedule_network_retry(false) {
                return ControlFlow::Continue(());
            }
            if sounds_offline(&error) {
                self.fail_network_permanently(Failure::lost_connection(error), None);
            } else {
                self.chat.fail_turn(error_message(error));
            }
        }
        ControlFlow::Continue(())
    }

    fn network_retry_policy(&self) -> NetworkRetryPolicy {
        #[cfg(test)]
        {
            self.chat.network_retry_policy()
        }
        #[cfg(not(test))]
        {
            NetworkRetryPolicy::default()
        }
    }

    fn network_carry_on_prompt(person: bool) -> Replay {
        let mut prompt =
            super::super::carry_on_prompt("The connection to the model provider dropped");
        prompt.person = person;
        prompt
    }

    fn schedule_network_retry(&mut self, needs_catalog_rebind: bool) -> bool {
        let policy = self.network_retry_policy();
        let had_tools = self.chat.turn_had_tools();
        let active = match self.state.network_retry_active.as_mut() {
            Some(active) => {
                if had_tools && !active.carried_on {
                    active.prompt = Self::network_carry_on_prompt(active.prompt.person);
                    active.carried_on = true;
                }
                active
            }
            None => {
                let person = self.state.last_prompt.as_ref().is_some_and(|p| p.person);
                let (prompt, carried_on) = if had_tools {
                    (Self::network_carry_on_prompt(person), true)
                } else if let Some(last) = self.state.last_prompt.clone() {
                    (
                        Replay {
                            announce: false,
                            ..last
                        },
                        false,
                    )
                } else {
                    return false;
                };
                self.state.network_retry_active.insert(ActiveNetworkRetry {
                    started_at: std::time::Instant::now(),
                    attempts: 0,
                    prompt,
                    carried_on,
                })
            }
        };
        if policy.exhausted(active.started_at, active.attempts) {
            let prompt = self.state.network_retry_active.take().map(|a| a.prompt);
            self.state.network_retry_wait = None;
            if let Some(prompt) = prompt {
                self.state.last_prompt = Some(prompt);
            }
            return false;
        }
        active.attempts += 1;
        let attempt = active.attempts;
        let delay = policy.delay_for(attempt);
        let wait_secs = delay.as_secs();
        let detail = if wait_secs > 0 {
            format!("retrying in {wait_secs}s (attempt {attempt})")
        } else {
            format!("retrying shortly (attempt {attempt})")
        };
        self.sink.update(
            &self.state.session_id,
            crate::acp::failure::retrying(
                "network_retry",
                "connection",
                u64::from(attempt),
                &detail,
            ),
        );
        self.chat.clear_open_tools();
        self.chat.offline_failed.store(true, Ordering::Release);
        self.state.network_retry_wait = Some(PendingNetworkRetry {
            next_at: tokio::time::Instant::now() + delay,
            needs_catalog_rebind,
        });
        true
    }

    fn fail_network_permanently(&mut self, failure: Failure, response: Option<Value>) {
        self.state.network_retry_active = None;
        self.state.network_retry_wait = None;
        let current = self
            .launch
            .account
            .as_ref()
            .map(|account| account.id.clone());
        let last_prompt = self.state.last_prompt.take();
        self.state.hold_failed(&self.chat, last_prompt);
        let fault = match &self.state.failed_prompt {
            Some(_) => Fault::Retrying,
            None => Fault::Broke,
        };
        let payload = failure.payload(current.as_deref());
        self.chat.turn_failing(&payload, fault);
        if let Some(response) = response {
            self.chat.finish_turn(response);
        }
        self.chat.fail_turn(payload);
        if self.launch.model_provider.is_none() {
            if let Some(core) = self.chat.core.upgrade() {
                (core.chat_above().agent_accounts_turn_ended)(
                    &core,
                    self.provider,
                    current.as_deref(),
                    Some(&failure),
                );
            }
        }
        if self.state.failed_prompt.is_some() {
            self.chat.offline_failed.store(true, Ordering::Release);
        }
    }

    async fn execute_network_retry(&mut self, explicit: bool) -> ControlFlow<Outcome> {
        let Some(pending) = self.state.network_retry_wait.take() else {
            return ControlFlow::Continue(());
        };
        self.chat.offline_failed.store(false, Ordering::Release);
        let Some(active) = self.state.network_retry_active.as_ref() else {
            return ControlFlow::Continue(());
        };
        let attempt = active.attempts;
        let prompt = active.prompt.clone();
        let carry = NetworkRetryCarry {
            started_at: active.started_at,
            attempts: active.attempts,
        };
        let rebind_mcp = self.state.rebind_for_mcp && self.state.reloadable;
        if pending.needs_catalog_rebind || rebind_mcp {
            if let Some(launch) = self.chat.relaunch(self.launch) {
                self.state.network_retry_active = None;
                self.state.rebind_for_mcp = false;
                return ControlFlow::Break(Outcome::Rebind(Box::new(Rebind {
                    launch,
                    replay: Some(prompt),
                    exhausted: Vec::new(),
                    signed_in_again: false,
                    poisoned_recovered: false,
                    catalog_restarted: pending.needs_catalog_rebind && !explicit,
                    mcp_restarted: rebind_mcp && !explicit,
                    network_retry: (!explicit).then_some(carry),
                    notice: None,
                })));
            }
        }
        if let ControlFlow::Break(outcome) = self
            .apply_pending_permission_mode(Some(Replay {
                announce: false,
                ..prompt.clone()
            }))
            .await
        {
            return ControlFlow::Break(outcome);
        }
        self.sink.update(
            &self.state.session_id,
            crate::acp::failure::retrying(
                "network_retry",
                "connection",
                u64::from(attempt),
                &format!("attempt {attempt}"),
            ),
        );
        self.chat.clear_open_tools();
        self.state.turn += 1;
        if self.backend.needs_permission_sync() {
            if self.current_mode_denied_by_policy() {
                self.pending_permission_mode = Some(PermissionMode::WorkspaceWrite);
                if self.chat.feed.permission_mode() != PermissionMode::WorkspaceWrite {
                    self.chat
                        .set_permission_mode(PermissionMode::WorkspaceWrite);
                }
                self.state.network_retry_active = None;
                self.chat.fail_turn(error_message(
                    "Organization policy restricted this chat's permission mode.".to_owned(),
                ));
                return ControlFlow::Continue(());
            }
            if let Err(error) = self.backend.sync_permission_mode().await {
                self.state.network_retry_active = None;
                self.chat.fail_turn(error_message(error));
                return ControlFlow::Continue(());
            }
            self.chat
                .note_agent(self.backend.pid(), self.backend.exit_watch());
        }
        if let Err(error) = self
            .backend
            .prompt(self.state.turn, Prompt::from(&prompt))
            .await
        {
            if sounds_offline(&error) && self.schedule_network_retry(pending.needs_catalog_rebind) {
                return ControlFlow::Continue(());
            }
            if sounds_offline(&error) {
                if self.state.last_prompt.is_none() {
                    self.state.last_prompt = Some(prompt);
                }
                self.fail_network_permanently(Failure::lost_connection(error), None);
            } else {
                self.state.network_retry_active = None;
                self.chat.fail_turn(error_message(error));
            }
        }
        ControlFlow::Continue(())
    }

    /// Draws the line that says the chat went on with another model or agent.
    fn handed_off(&self, from: HandoffSide, to: HandoffSide) {
        if from.agent == to.agent && from.model == to.model {
            return;
        }
        let handoff = ContextHandoff { from, to };
        self.sink.update(
            &self.state.session_id,
            json!({ "sessionUpdate": UpdateKind::ContextHandedOff, "handoff": handoff }),
        );
    }

    fn stopped(&self, broke: bool, reason: String) -> impl Future<Output = Outcome> + Send + '_ {
        stopped(&self.chat, self.launch, &self.state, broke, reason)
    }

    /// A turn failed: the agent is started again signed in anew or on another account when
    /// that may fix it, else the chat says why.
    async fn failed(&mut self, mut failed: Failed) -> ControlFlow<Outcome> {
        let chat = &self.chat;
        let state = &mut self.state;
        if failed.turn != state.turn {
            return ControlFlow::Continue(());
        }
        if let Some(switching) = state.switching.take() {
            state.network_retry_active = None;
            state.network_retry_wait = None;
            chat.offline_failed.store(false, Ordering::Release);
            match failed.response {
                Some(response) => chat.finish_turn(response),
                None => chat.cut_turn(),
            }
            return switching
                .carry_out(chat, self.provider, self.launch)
                .map_or(ControlFlow::Continue(()), ControlFlow::Break);
        }
        let current = self
            .launch
            .account
            .as_ref()
            .map(|account| account.id.clone());
        let stopped = state.stopping == Some(state.turn);
        let at_limit = failed.failure.kind == FailureKind::Limit
            && !stopped
            && state.reloadable
            && switches_at_limit(chat);
        let refilled = match (at_limit, chat.core.upgrade()) {
            (true, Some(core)) => {
                (core.chat_above().refill_at_limit)(&core, self.provider, self.launch).await
            }
            _ => None,
        };
        let person = (state.last_prompt.as_ref()).is_some_and(|prompt| prompt.person);
        let retry = if let Some(restart) = failed.restart_session {
            let already_restarted = match restart.reason {
                RestartReason::Catalog { .. } => state.catalog_restarted,
                RestartReason::MissingMcp => state.mcp_restarted,
            };
            if !stopped && state.reloadable && !already_restarted {
                let planned = state.last_prompt.clone().and_then(|replay| {
                    let launch = chat.relaunch(self.launch)?;
                    Some((launch, replay))
                });
                match planned {
                    Some((launch, replay)) => {
                        if !restart.backoff.is_zero() {
                            tokio::time::sleep(restart.backoff).await;
                        }
                        let (catalog_restarted, mcp_restarted) = match restart.reason {
                            RestartReason::Catalog { .. } => (true, state.mcp_restarted),
                            RestartReason::MissingMcp => (state.catalog_restarted, true),
                        };
                        Some(Rebind {
                            launch,
                            replay: Some(replay),
                            exhausted: state.exhausted.clone(),
                            signed_in_again: state.signed_in_again,
                            poisoned_recovered: state.poisoned_recovered,
                            catalog_restarted,
                            mcp_restarted,
                            network_retry: None,
                            notice: None,
                        })
                    }
                    None => None,
                }
            } else {
                if !stopped
                    && matches!(
                        restart.reason,
                        RestartReason::Catalog {
                            offline_if_repeated: true
                        }
                    )
                {
                    let detail = failed
                        .failure
                        .details
                        .take()
                        .unwrap_or_else(|| failed.failure.title.clone());
                    failed.failure = Failure::lost_connection(detail);
                }
                None
            }
        } else if failed.poisoned_session
            && !stopped
            && !state.poisoned_recovered
            && (chat.has_answered() || self.launch.resume_id.is_some())
        {
            state.last_prompt.clone().and_then(|mut replay| {
                replay
                    .context
                    .retain(|context| !handoff::is_handoff(context));
                let mut launch = chat.relaunch(self.launch)?;
                launch.resume_id = None;
                Some(Rebind {
                    launch,
                    replay: Some(replay),
                    exhausted: state.exhausted.clone(),
                    signed_in_again: state.signed_in_again,
                    poisoned_recovered: true,
                    catalog_restarted: state.catalog_restarted,
                    mcp_restarted: state.mcp_restarted,
                    network_retry: None,
                    notice: Some(sikemux_fold::update::notice(
                        "warning",
                        "Started a fresh session after Antigravity rejected the previous one",
                        Some(
                            "Sikemux carried text-only chat history into a fresh session and retried once.",
                        ),
                    )),
                })
            })
        } else {
            match failed.failure.kind {
                _ if stopped => None,
                FailureKind::Limit if refilled.is_some() && refilled == current => {
                    chat.relaunch(self.launch).map(|launch| Rebind {
                        launch,
                        replay: state.last_prompt.clone(),
                        exhausted: state.exhausted.clone(),
                        signed_in_again: state.signed_in_again,
                        poisoned_recovered: state.poisoned_recovered,
                        catalog_restarted: state.catalog_restarted,
                        mcp_restarted: state.mcp_restarted,
                        network_retry: None,
                        notice: None,
                    })
                }
                FailureKind::SignIn if state.reloadable && !state.signed_in_again => {
                    let launch = chat.relaunch(self.launch);
                    if launch.is_some()
                        && self.provider == "antigravity"
                        && !SIGN_IN_REBIND_BACKOFF.is_zero()
                    {
                        tokio::time::sleep(SIGN_IN_REBIND_BACKOFF).await;
                    }
                    launch.map(|launch| Rebind {
                        launch,
                        replay: state.last_prompt.clone(),
                        exhausted: state.exhausted.clone(),
                        signed_in_again: true,
                        poisoned_recovered: state.poisoned_recovered,
                        catalog_restarted: state.catalog_restarted,
                        mcp_restarted: state.mcp_restarted,
                        network_retry: None,
                        notice: None,
                    })
                }
                FailureKind::Limit if at_limit => {
                    let mut tried = state.exhausted.clone();
                    tried.extend(current.clone());
                    tried.retain(|id| Some(id) != refilled.as_ref());
                    let refilled_elsewhere = (self.launch.fallbacks.iter())
                        .find(|fallback| Some(&fallback.id) == refilled.as_ref());
                    let next = refilled_elsewhere
                        .or_else(|| next_account(chat, self.provider, self.launch, &tried, person));
                    next.and_then(|next| {
                        let notice = switch_notice(self.launch, next, "limit");
                        let moved = on_account(self.provider, self.launch, next);
                        chat.relaunch(&moved).map(|launch| Rebind {
                            launch,
                            replay: state.last_prompt.clone(),
                            exhausted: tried,
                            signed_in_again: false,
                            poisoned_recovered: state.poisoned_recovered,
                            catalog_restarted: state.catalog_restarted,
                            mcp_restarted: state.mcp_restarted,
                            network_retry: None,
                            notice: Some(notice),
                        })
                    })
                }
                _ => None,
            }
        };
        if let Some(rebind) = retry {
            state.network_retry_active = None;
            state.network_retry_wait = None;
            return ControlFlow::Break(Outcome::Rebind(Box::new(rebind)));
        }
        if failed.rebind_after && state.reloadable {
            state.rebind_for_mcp = true;
        }
        if failed.failure.kind == FailureKind::Network && !stopped {
            let needs_catalog_rebind = self.provider == "antigravity"
                && self.state.reloadable
                && !crate::acp::pickers::offers_any(&self.state.setup, "model");
            if self.schedule_network_retry(needs_catalog_rebind) {
                return ControlFlow::Continue(());
            }
        } else {
            self.state.network_retry_active = None;
            self.state.network_retry_wait = None;
        }
        let chat = &self.chat;
        let state = &mut self.state;
        let last_prompt = state.last_prompt.take();
        state.hold_failed(chat, last_prompt);
        let fault = match (failed.failure.kind, &state.failed_prompt) {
            (FailureKind::Limit | FailureKind::Network, Some(_)) => Fault::Retrying,
            (FailureKind::SignIn | FailureKind::Limit | FailureKind::Payment, _) => Fault::Account,
            (FailureKind::Network | FailureKind::Other, _) => Fault::Broke,
        };
        let failure = failed.failure.payload(current.as_deref());
        chat.turn_failing(&failure, fault);
        if let Some(response) = failed.response {
            chat.finish_turn(response);
        }
        chat.fail_turn(failure);
        if self.launch.model_provider.is_none() {
            if let Some(core) = chat.core.upgrade() {
                (core.chat_above().agent_accounts_turn_ended)(
                    &core,
                    self.provider,
                    current.as_deref(),
                    Some(&failed.failure),
                );
            }
        }
        if failed.failure.kind == FailureKind::Network && state.failed_prompt.is_some() {
            chat.offline_failed.store(true, Ordering::Release);
        }
        if failed.failure.kind == FailureKind::Limit {
            crate::server::chat::handoff::offer_another_agent(chat, self.launch);
        }
        if let (FailureKind::Limit, false, Some(prompt)) =
            (failed.failure.kind, stopped, state.failed_prompt.clone())
        {
            reset::schedule(chat, self.launch, prompt, failed.failure.resets_at);
        }
        ControlFlow::Continue(())
    }

    /// Turn `settled` is over in the agent too, so a move to another account or a silent
    /// MCP-reattach rebind waiting on it goes ahead.
    fn settled(&mut self, settled: Settled) -> ControlFlow<Outcome> {
        if settled.turn != self.state.turn {
            return ControlFlow::Continue(());
        }
        self.state.network_retry_active = None;
        self.state.network_retry_wait = None;
        self.chat.offline_failed.store(false, Ordering::Release);
        if let Some(outcome) = self
            .state
            .switching
            .take()
            .and_then(|switching| switching.carry_out(&self.chat, self.provider, self.launch))
        {
            return ControlFlow::Break(outcome);
        }
        if settled.rebind && self.state.reloadable {
            if let Some(launch) = self.chat.relaunch(self.launch) {
                return ControlFlow::Break(Outcome::Rebind(Box::new(Rebind {
                    launch,
                    replay: None,
                    exhausted: Vec::new(),
                    signed_in_again: false,
                    poisoned_recovered: false,
                    catalog_restarted: false,
                    mcp_restarted: false,
                    network_retry: None,
                    notice: None,
                })));
            }
        }
        ControlFlow::Continue(())
    }

    /// Turn `stalled` was asked to stop a while ago and is still at work.
    async fn stalled(&mut self, stalled: u64) -> ControlFlow<Outcome> {
        let chat = &self.chat;
        if !chat.prompted() || self.state.turn != stalled {
            return ControlFlow::Continue(());
        }
        if let Some(switching) = self.state.switching.take() {
            chat.finish_turn(turn_answer(StopReason::Cancelled));
            return switching
                .carry_out(chat, self.provider, self.launch)
                .map_or(ControlFlow::Continue(()), ControlFlow::Break);
        }
        let why = "It was still at work a while after it was asked to stop.";
        if self.state.reloadable {
            chat.finish_turn(turn_answer(StopReason::Cancelled));
        }
        let title = "This agent did not stop, so it was started again";
        if let Some(rebind) = restart(chat, self.launch, &self.state, false, title, why).await {
            return ControlFlow::Break(Outcome::Rebind(rebind));
        }
        let failure = error_message("The agent did not stop, so its session was ended");
        chat.turn_failing(&failure, Fault::Broke);
        chat.fail_for_good(failure);
        ControlFlow::Break(Outcome::Ended(SessionEnd::Exited))
    }

    async fn command(
        &mut self,
        command: ChatCommand,
        commands: &mut mpsc::UnboundedReceiver<ChatCommand>,
        deferred: &mut VecDeque<ChatCommand>,
    ) -> ControlFlow<Outcome> {
        match command {
            ChatCommand::Letter {
                text,
                paths,
                person,
                reply,
            } if !self.chat.prompted() => {
                let _ = reply.send(Delivery::NewTurn);
                return self
                    .prompt(
                        None,
                        text,
                        paths,
                        Vec::new(),
                        Sent::Letter { person },
                        commands,
                        deferred,
                    )
                    .await;
            }
            ChatCommand::Letter {
                text,
                paths,
                person,
                reply,
            } => self.letter(text, paths, person, reply),
            ChatCommand::Prompt {
                message_id,
                text,
                paths,
                context,
                shown,
                whose,
            } => {
                return self
                    .prompt(
                        message_id,
                        text,
                        paths,
                        context,
                        Sent::Prompt { shown, whose },
                        commands,
                        deferred,
                    )
                    .await;
            }
            ChatCommand::Edit {
                message_id,
                text,
                paths,
                context,
                reply,
            } => {
                return self
                    .edit(message_id, text, paths, context, reply, commands, deferred)
                    .await;
            }
            ChatCommand::SwitchAccount { account, moved } => {
                return self.switch_account(account, moved).await;
            }
            ChatCommand::SetPermissionMode { mode, reply } => {
                return self.set_permission_mode(mode, vec![reply]).await;
            }
            ChatCommand::ClampPermissionMode { mode } => {
                return self.clamp_permission_mode(mode).await;
            }
            ChatCommand::SetConfig {
                config_id,
                value,
                reply,
            } => return self.set_config(config_id, value, reply).await,
            ChatCommand::Steer {
                text,
                paths,
                context,
                shown,
                whose,
                reply,
            } => self.steer(text, paths, context, shown, whose, reply),
            ChatCommand::StopTask { task_id } => {
                if let Err(error) = self.backend.stop_task(&task_id).await {
                    self.chat.error(error_message(error));
                }
            }
            ChatCommand::Resume { prompt } => {
                if !self.chat.start_prompted() {
                    return self.again(prompt, commands, deferred).await;
                }
            }
            ChatCommand::RetryFailed => return self.retry_failed(commands, deferred).await,
            ChatCommand::Authenticate { method_id, reply } => {
                let answer = if offers_sign_in(&self.state.capabilities, &method_id) {
                    self.backend.authenticate(&method_id).await
                } else {
                    Err(format!("This chat does not offer the sign-in {method_id}"))
                };
                let _ = reply.send(answer);
            }
            ChatCommand::DiscardFailed => {
                if self.state.network_retry_wait.take().is_some() {
                    self.state.network_retry_active = None;
                    self.chat.offline_failed.store(false, Ordering::Release);
                    self.chat.finish_turn(turn_answer(StopReason::Cancelled));
                }
                self.state.hold_failed(&self.chat, None);
                reset::cancel(&self.chat);
            }
            ChatCommand::AnswerDialog { id, answer, choice } => {
                self.backend.answer_dialog(&id, answer, choice)
            }
            ChatCommand::Cancel => self.cancel().await,
            ChatCommand::McpApp { request, reply } => {
                let asking = self.backend.mcp_app(request);
                tokio::spawn(async move {
                    let _ = reply.send(asking.await);
                });
            }
            ChatCommand::Compact => self.chat.meter.compaction_failed(),
            ChatCommand::Suggest => {
                if !self.chat.turn_running() {
                    self.backend.suggest();
                }
            }
            ChatCommand::HandOver { reply } => {
                let _ = reply.send(Err("the chat's loop hands it over itself".into()));
            }
            ChatCommand::TakeHandoff => self.chat.meter.compaction_failed(),
        }
        ControlFlow::Continue(())
    }

    fn letter(
        &mut self,
        text: String,
        paths: Vec<String>,
        person: bool,
        reply: tokio::sync::oneshot::Sender<Delivery>,
    ) {
        if self.state.network_retry_wait.is_some() || self.pending_permission_mode.is_some() {
            let _ = reply.send(Delivery::Busy);
            return;
        }
        let prompt = Prompt {
            message_id: None,
            text,
            paths,
            context: Vec::new(),
            letter: true,
            resent: false,
        };
        let steering = self.backend.steer(prompt.clone());
        let chat = self.chat.clone();
        tokio::spawn(async move {
            let delivery = match steering.await {
                Ok(Steered::Injected) => {
                    chat.record_prompt(None, &prompt.text, &prompt.paths, &[], Whose::of(person));
                    Delivery::Steered
                }
                Ok(Steered::PromptRequired) => Delivery::TurnEnded,
                Err(_) => Delivery::Refused,
            };
            let _ = reply.send(delivery);
        });
    }

    /// Starts a turn with what was sent, or holds it for after the running turn.
    #[allow(clippy::too_many_arguments)]
    async fn prompt(
        &mut self,
        message_id: Option<String>,
        text: String,
        paths: Vec<String>,
        context: Vec<ChatContext>,
        sent: Sent,
        commands: &mut mpsc::UnboundedReceiver<ChatCommand>,
        deferred: &mut VecDeque<ChatCommand>,
    ) -> ControlFlow<Outcome> {
        let (shown, whose, by_letter) = match sent {
            Sent::Prompt { shown, whose } => (shown, whose, false),
            Sent::Letter { person } => (false, Whose::of(person), true),
        };
        let chat = &self.chat;
        if chat.start_prompted() {
            if shown || by_letter {
                let held = ChatCommand::Prompt {
                    message_id,
                    text,
                    paths,
                    context,
                    shown,
                    whose,
                };
                after_turn(chat.clone(), held);
            } else if !chat.feed.enqueue(super::super::queue::Queued::new(
                message_id, text, paths, context, whose,
            )) {
                chat.error(error_message("too many messages are waiting for this turn"));
            }
            return ControlFlow::Continue(());
        }
        self.state.fresh_turn(chat);
        let mut replay = Replay {
            announce: true,
            message_id,
            text,
            paths,
            context,
            person: whose.person,
            brief_for: None,
        };
        // A sign-in made elsewhere since the agent started is only
        // read by a new agent process.
        let changed = sign_in::signed_in(self.provider, &self.launch.env);
        let sign_in_changed = changed.is_some()
            && self.state.signed_in_at_start.is_some()
            && changed != self.state.signed_in_at_start;
        let empty_antigravity_catalog = self.empty_antigravity_catalog();
        if self.state.reloadable
            && (sign_in_changed || self.state.rebind_for_mcp || empty_antigravity_catalog)
        {
            if let Some(launch) = chat.relaunch(self.launch) {
                self.state.rebind_for_mcp = false;
                return ControlFlow::Break(Outcome::Rebind(Box::new(Rebind {
                    launch,
                    replay: Some(replay),
                    exhausted: Vec::new(),
                    signed_in_again: false,
                    poisoned_recovered: false,
                    catalog_restarted: empty_antigravity_catalog,
                    mcp_restarted: false,
                    network_retry: None,
                    notice: None,
                })));
            }
        }
        if !shown {
            self.take_calm_reports(&mut replay);
            self.show(&replay);
        }
        match self
            .wait_for_compaction(Some(&mut replay), commands, deferred)
            .await
        {
            Summarise::Ready => {}
            Summarise::Cancelled => {
                self.chat.finish_turn(turn_answer(StopReason::Cancelled));
                return ControlFlow::Continue(());
            }
            Summarise::Ended => {
                return ControlFlow::Break(Outcome::Ended(SessionEnd::Requested));
            }
            Summarise::Stopped { broke, reason } => {
                return ControlFlow::Break(self.stopped(broke, reason).await);
            }
        }
        if self.provider == "claude" && replay.text.split_whitespace().next() == Some("/clear") {
            rotation::shrank(&self.chat);
            self.chat.meter.started_fresh();
        }
        if !crate::server::chat::prompt::is_command(&replay.text) {
            self.rotate_if_due().await;
            match self.summarise_first(&mut replay, commands, deferred).await {
                Summarise::Ready => {}
                Summarise::Cancelled => {
                    self.chat.finish_turn(turn_answer(StopReason::Cancelled));
                    return ControlFlow::Continue(());
                }
                Summarise::Ended => {
                    return ControlFlow::Break(Outcome::Ended(SessionEnd::Requested));
                }
                Summarise::Stopped { broke, reason } => {
                    return ControlFlow::Break(self.stopped(broke, reason).await);
                }
            }
        }
        self.send(replay).await
    }

    /// Takes the conversation back to before the person's message `message_id` and sends
    /// its new text in its place.
    #[allow(clippy::too_many_arguments)]
    async fn edit(
        &mut self,
        message_id: String,
        text: String,
        paths: Vec<String>,
        mut context: Vec<ChatContext>,
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
        commands: &mut mpsc::UnboundedReceiver<ChatCommand>,
        deferred: &mut VecDeque<ChatCommand>,
    ) -> ControlFlow<Outcome> {
        if self.chat.prompted() {
            let _ = reply.send(Err("Stop the current turn before editing a message".into()));
            return ControlFlow::Continue(());
        }
        let editing = self.chat.hold_editing();
        match self.wait_for_compaction(None, commands, deferred).await {
            Summarise::Ready => {}
            Summarise::Cancelled => {
                let _ = reply.send(Err("Compaction was stopped before editing".into()));
                return ControlFlow::Continue(());
            }
            Summarise::Ended => {
                let _ = reply.send(Err("The chat ended before editing".into()));
                return ControlFlow::Break(Outcome::Ended(SessionEnd::Requested));
            }
            Summarise::Stopped { broke, reason } => {
                let _ = reply.send(Err(reason.clone()));
                return ControlFlow::Break(self.stopped(broke, reason).await);
            }
        }
        if !crate::server::chat::prompt::is_command(&text) {
            context.extend(self.chat.feed.for_agent_of(&message_id));
        }
        let moved = match self.backend.rewind(&message_id).await {
            Ok(moved) => moved,
            Err(error) => {
                let _ = reply.send(Err(error));
                return ControlFlow::Continue(());
            }
        };
        self.chat.feed.rewound(&message_id);
        if let Some(moved) = moved {
            self.state.session_id = moved;
            let start = self.state.start();
            self.chat.mark_ready(start.clone());
            self.chat.emit(ChatEventKind::Ready, json!(start));
        }
        let _ = reply.send(Ok(()));
        self.state.fresh_turn(&self.chat);
        let mut replay = Replay {
            announce: false,
            message_id: Some(message_id),
            text,
            paths,
            context,
            person: true,
            brief_for: None,
        };
        self.take_calm_reports(&mut replay);
        self.show(&replay);
        self.chat.start_prompted();
        drop(editing);
        self.send(replay).await
    }

    /// Moves the chat to `account`, once the running turn has stopped. Asked for the account
    /// it is still on while a move waits for that turn, it stays: the latest choice wins.
    async fn switch_account(
        &mut self,
        account: ChatAccount,
        moved: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
    ) -> ControlFlow<Outcome> {
        let say = |going: Result<(), &str>| {
            if let Some(moved) = moved {
                let _ = moved.send(going.map_err(str::to_owned));
            }
        };
        let chat = &self.chat;
        if !self.state.reloadable {
            let refused = "This agent cannot carry a chat to another account";
            chat.error(error_message(refused));
            say(Err(refused));
            return ControlFlow::Continue(());
        }
        if self.state.network_retry_wait.take().is_some() {
            let replay = self
                .state
                .network_retry_active
                .take()
                .map(|active| active.prompt)
                .or_else(|| Some(Switching::carry_on_prompt()));
            chat.offline_failed.store(false, Ordering::Release);
            chat.cut_turn();
            chat.meter.suggests_nothing();
            return match switch_to(chat, self.provider, self.launch, &account, replay) {
                Some(outcome) => {
                    say(Ok(()));
                    ControlFlow::Break(outcome)
                }
                None => {
                    say(Err(
                        "This chat has not begun yet, so it has nothing to carry over",
                    ));
                    ControlFlow::Continue(())
                }
            };
        }
        if chat.prompted() {
            let moves = self
                .launch
                .account
                .as_ref()
                .is_none_or(|current| current.id != account.id);
            if moves && self.state.switching.is_none() {
                self.state.stopping = Some(self.state.turn);
                let sent = self.backend.cancel().await;
                chat.cancel_sent(sent, self.state.turn, &self.stalled);
            }
            if moves || self.state.switching.is_some() {
                let carry_on = self.state.switching.as_ref().is_none_or(|was| was.carry_on);
                chat.moving_on.store(carry_on, Ordering::Release);
                self.state.switching = Some(Switching { account, carry_on });
            }
            say(Ok(()));
            return ControlFlow::Continue(());
        }
        let replay = self
            .state
            .take_failed(chat)
            .or_else(|| chat.unprompted().then(Switching::carry_on_prompt));
        chat.meter.suggests_nothing();
        match switch_to(chat, self.provider, self.launch, &account, replay) {
            Some(outcome) => {
                say(Ok(()));
                ControlFlow::Break(outcome)
            }
            None => {
                say(Err(
                    "This chat has not begun yet, so it has nothing to carry over",
                ));
                ControlFlow::Continue(())
            }
        }
    }

    async fn set_permission_mode(
        &mut self,
        mode: PermissionMode,
        replies: Vec<tokio::sync::oneshot::Sender<Result<(), String>>>,
    ) -> ControlFlow<Outcome> {
        let send_all = |replies: Vec<tokio::sync::oneshot::Sender<Result<(), String>>>,
                        result: Result<(), String>| {
            for reply in replies {
                let _ = reply.send(result.clone());
            }
        };
        if self.chat.prompted() {
            send_all(
                replies,
                Err("Stop the current turn before changing permissions".into()),
            );
            return ControlFlow::Continue(());
        }
        // Re-check policy inside the session loop so a queued SetPermissionMode cannot race
        // past a live ClampPermissionMode and re-escalate.
        if let Some(core) = self.chat.core.upgrade() {
            if let Err(reason) = (core.chat_above().enforce_permission_mode_switch)(
                &core,
                self.chat.agent_id(),
                mode,
            ) {
                send_all(replies, Err(reason));
                return ControlFlow::Continue(());
            }
        }
        if self
            .pending_permission_mode
            .is_some_and(|pending| mode > pending)
        {
            send_all(
                replies,
                Err("Organization policy restricted this chat's permission mode.".into()),
            );
            return ControlFlow::Continue(());
        }
        let result = self.backend.set_permission_mode(mode).await;
        if result.is_ok() {
            if let Some(core) = self.chat.core.upgrade() {
                if let Err(reason) = (core.chat_above().enforce_permission_mode_switch)(
                    &core,
                    self.chat.agent_id(),
                    mode,
                ) {
                    let feed_mode = self.chat.feed.permission_mode();
                    let clamped = if feed_mode < mode
                        && (core.chat_above().enforce_permission_mode_switch)(
                            &core,
                            self.chat.agent_id(),
                            feed_mode,
                        )
                        .is_ok()
                    {
                        feed_mode
                    } else {
                        PermissionMode::WorkspaceWrite
                    };
                    send_all(replies, Err(reason));
                    return self.enforce_clamped_mode(clamped, None).await;
                }
            }
            self.pending_permission_mode = None;
            self.chat
                .note_agent(self.backend.pid(), self.backend.exit_watch());
            self.chat.set_permission_mode(mode);
        }
        send_all(replies, result);
        ControlFlow::Continue(())
    }

    async fn clamp_permission_mode(&mut self, mode: PermissionMode) -> ControlFlow<Outcome> {
        self.pending_permission_mode = Some(mode);
        if self.chat.feed.permission_mode() != mode {
            self.chat.set_permission_mode(mode);
        }
        if self.chat.prompted() {
            // Cancel the active turn immediately so a subprocess running in native Bypass cannot
            // keep auto-executing tools locally while waiting for turn end.
            self.state.stopping = Some(self.state.turn);
            let sent = self.backend.cancel().await;
            self.chat.cancel_sent(sent, self.state.turn, &self.stalled);
            return ControlFlow::Continue(());
        }
        self.enforce_clamped_mode(mode, None).await
    }

    async fn apply_pending_permission_mode(
        &mut self,
        replay: Option<Replay>,
    ) -> ControlFlow<Outcome> {
        let Some(mode) = self.pending_permission_mode else {
            return ControlFlow::Continue(());
        };
        self.enforce_clamped_mode(mode, replay).await
    }

    async fn enforce_clamped_mode(
        &mut self,
        mode: PermissionMode,
        replay: Option<Replay>,
    ) -> ControlFlow<Outcome> {
        self.pending_permission_mode = Some(mode);
        if self.chat.feed.permission_mode() != mode {
            self.chat.set_permission_mode(mode);
        }
        let apply_res = match self.backend.set_permission_mode(mode).await {
            Ok(()) if self.backend.needs_permission_sync() => {
                self.backend.sync_permission_mode().await
            }
            other => other,
        };
        match apply_res {
            Ok(()) => {
                self.pending_permission_mode = None;
                self.chat
                    .note_agent(self.backend.pid(), self.backend.exit_watch());
                ControlFlow::Continue(())
            }
            Err(error) => {
                eprintln!(
                    "sikemux core: failed to apply clamped permission mode {} for {}: {error}; restarting backend fail-closed",
                    mode.as_str(),
                    self.chat.agent_id(),
                );
                let mut launch = self.chat.relaunch(self.launch).unwrap_or_else(|| {
                    let mut fallback = self.chat.current_launch();
                    fallback.resume_id = None;
                    fallback
                });
                launch.permission_mode = mode;
                if !self.state.reloadable {
                    launch.resume_id = None;
                }
                let notice = Some(sikemux_fold::update::notice(
                    "warning",
                    "Restarted agent to enforce organization permission policy",
                    Some(&format!(
                        "The running agent could not switch to {} in place, so Sikemux restarted it to enforce policy.",
                        mode.as_str()
                    )),
                ));
                ControlFlow::Break(Outcome::Rebind(Box::new(Rebind {
                    launch,
                    replay,
                    exhausted: Vec::new(),
                    signed_in_again: false,
                    poisoned_recovered: false,
                    catalog_restarted: false,
                    mcp_restarted: false,
                    network_retry: None,
                    notice,
                })))
            }
        }
    }

    async fn set_config(
        &mut self,
        config_id: String,
        value: String,
        reply: tokio::sync::oneshot::Sender<Result<Value, String>>,
    ) -> ControlFlow<Outcome> {
        if let Some(core) = self.chat.core.upgrade() {
            if let Err(reason) = (core.chat_above().enforce_config_mode_switch)(
                &core,
                self.chat.agent_id(),
                &config_id,
                &value,
            ) {
                let _ = reply.send(Err(reason));
                return ControlFlow::Continue(());
            }
        }
        let blocked =
            self.chat.prompted() && !(self.factory.effort_mid_turn() && self.is_effort(&config_id));
        let mut result = if blocked {
            Err("Stop the current turn before changing the model".into())
        } else {
            self.backend.set_config(&config_id, &value).await
        };
        if result.is_ok() {
            if let Some(core) = self.chat.core.upgrade() {
                if let Err(reason) = (core.chat_above().enforce_config_mode_switch)(
                    &core,
                    self.chat.agent_id(),
                    &config_id,
                    &value,
                ) {
                    let _ = reply.send(Err(reason));
                    return self
                        .enforce_clamped_mode(PermissionMode::WorkspaceWrite, None)
                        .await;
                }
            }
        }
        let degraded = !crate::acp::pickers::offers_any(&self.state.setup, "model");
        if !blocked
            && degraded
            && (config_id == "model" || crate::acp::pickers::is_effort_id(&config_id))
            && !result
                .as_ref()
                .is_ok_and(|options| crate::acp::pickers::options_offer_any(options, "model"))
        {
            let mut launch = self.chat.current_launch();
            if config_id == "model" {
                launch.model = Some(value.clone());
            } else {
                launch.effort = Some(value.clone());
            }
            self.chat.set_current(launch);
            let raw = result.as_ref().ok().cloned().unwrap_or_else(|| {
                self.state
                    .setup
                    .get("configOptions")
                    .cloned()
                    .unwrap_or(Value::Null)
            });
            if let Some(hydrated) = self
                .chat
                .core
                .upgrade()
                .and_then(|core| offers::hydrate_degraded_options(&core, &self.chat, &raw))
            {
                result = Ok(hydrated);
            }
        }
        if let Ok(options) = &result {
            if config_id == "model" || self.is_effort(&config_id) {
                let mut launch = self.chat.current_launch();
                if config_id == "model" {
                    launch.model = Some(value.clone());
                } else {
                    launch.effort = Some(value.clone());
                }
                self.chat.set_current(launch);
            }
            // Another model starts from a cold cache.
            self.chat.meter.suggests_nothing();
            let mut start = self.state.start();
            if !degraded || crate::acp::pickers::offers_any(&self.state.setup, "model") {
                if let Some(setup) = self.state.setup.as_object_mut() {
                    setup.insert("configOptions".to_owned(), options.clone());
                }
            }
            if let Some(setup) = start.setup.as_object_mut() {
                setup.insert("configOptions".to_owned(), options.clone());
            }
            self.chat.feed.set_start(start);
            self.chat.tell_options(&self.state.session_id, options);
        }
        let _ = reply.send(result.map(|options| json!({ "configOptions": options })));
        ControlFlow::Continue(())
    }

    fn is_effort(&self, config_id: &str) -> bool {
        let options = self
            .state
            .setup
            .get("configOptions")
            .and_then(Value::as_array);
        options.into_iter().flatten().any(|row| {
            row.get("id").and_then(Value::as_str) == Some(config_id)
                && sikemux_fold::pickers::is_effort(row)
        }) || (!crate::acp::pickers::offers_any(&self.state.setup, "model")
            && crate::acp::pickers::is_effort_id(config_id))
    }

    fn steer(
        &mut self,
        text: String,
        paths: Vec<String>,
        context: Vec<ChatContext>,
        shown: bool,
        whose: Whose,
        reply: tokio::sync::oneshot::Sender<Result<Steered, String>>,
    ) {
        if !self.chat.prompted()
            || self.state.network_retry_wait.is_some()
            || self.pending_permission_mode.is_some()
        {
            let _ = reply.send(Ok(Steered::PromptRequired));
            return;
        }
        let prompt = Prompt {
            message_id: None,
            text,
            paths,
            context,
            letter: false,
            resent: false,
        };
        let steering = self.backend.steer(prompt.clone());
        let chat = self.chat.clone();
        tokio::spawn(async move {
            let result = steering.await;
            if !shown && result == Ok(Steered::Injected) {
                chat.record_prompt(None, &prompt.text, &prompt.paths, &prompt.context, whose);
            }
            let _ = reply.send(result);
        });
    }

    /// Sends a prompt that ran before as a new turn.
    async fn again(
        &mut self,
        mut prompt: Replay,
        commands: &mut mpsc::UnboundedReceiver<ChatCommand>,
        deferred: &mut VecDeque<ChatCommand>,
    ) -> ControlFlow<Outcome> {
        self.state.fresh_turn(&self.chat);
        match self
            .wait_for_compaction(Some(&mut prompt), commands, deferred)
            .await
        {
            Summarise::Ready => self.send(prompt).await,
            Summarise::Cancelled => {
                self.chat.finish_turn(turn_answer(StopReason::Cancelled));
                ControlFlow::Continue(())
            }
            Summarise::Ended => ControlFlow::Break(Outcome::Ended(SessionEnd::Requested)),
            Summarise::Stopped { broke, reason } => {
                ControlFlow::Break(self.stopped(broke, reason).await)
            }
        }
    }

    async fn retry_failed(
        &mut self,
        commands: &mut mpsc::UnboundedReceiver<ChatCommand>,
        deferred: &mut VecDeque<ChatCommand>,
    ) -> ControlFlow<Outcome> {
        if self.state.network_retry_wait.is_some() {
            return self.execute_network_retry(true).await;
        }
        let Some(prompt) = self.state.take_failed(&self.chat) else {
            return ControlFlow::Continue(());
        };
        if self.chat.start_prompted() {
            self.state.hold_failed(&self.chat, Some(prompt));
            return ControlFlow::Continue(());
        }
        let needs_rebind = self.state.rebind_for_mcp
            || (self.provider == "antigravity"
                && !crate::acp::pickers::offers_any(&self.state.setup, "model"));
        if self.state.reloadable && needs_rebind {
            if let Some(launch) = self.chat.relaunch(self.launch) {
                self.state.fresh_turn(&self.chat);
                self.state.rebind_for_mcp = false;
                return ControlFlow::Break(Outcome::Rebind(Box::new(Rebind {
                    launch,
                    replay: Some(prompt),
                    exhausted: Vec::new(),
                    signed_in_again: false,
                    poisoned_recovered: false,
                    catalog_restarted: false,
                    mcp_restarted: false,
                    network_retry: None,
                    notice: None,
                })));
            }
        }
        self.again(prompt, commands, deferred).await
    }

    async fn cancel(&mut self) {
        if let Some(switching) = self.state.switching.as_mut() {
            switching.carry_on = false;
        }
        self.chat.moving_on.store(false, Ordering::Release);
        if let Some(core) = self.chat.core.upgrade() {
            reset::stop(&core, self.chat.agent_id());
        }
        if self.state.network_retry_wait.take().is_some() {
            self.state.network_retry_active = None;
            self.chat.offline_failed.store(false, Ordering::Release);
            self.chat.finish_turn(turn_answer(StopReason::Cancelled));
            return;
        }
        self.state.network_retry_active = None;
        self.chat.offline_failed.store(false, Ordering::Release);
        if self.chat.prompted() {
            self.state.stopping = Some(self.state.turn);
        }
        let sent = self.backend.cancel().await;
        self.chat.cancel_sent(sent, self.state.turn, &self.stalled);
    }

    /// Lets go of the agent for a core that takes the chat over.
    async fn hand_over(
        mut self,
        reply: tokio::sync::oneshot::Sender<Result<Handed, String>>,
    ) -> Outcome {
        if self.state.network_retry_wait.take().is_some() {
            let prompt = self
                .state
                .network_retry_active
                .take()
                .map(|active| active.prompt);
            self.state.hold_failed(&self.chat, prompt);
            self.chat
                .offline_failed
                .store(self.state.failed_prompt.is_some(), Ordering::Release);
            self.chat.cut_turn();
        }
        let released = self.backend.release().await;
        let handed = released.map(|(backend, released)| Handed {
            session: self.state,
            backend,
            released,
        });
        // Nobody waits for it any more, so the agent is stopped
        // rather than left running unread.
        if let Err(Ok(handed)) = reply.send(handed) {
            super::process::kill_and_reap(handed.released.pid);
        }
        Outcome::Released
    }
}

impl Switching {
    fn carry_on_prompt() -> Replay {
        super::super::carry_on_prompt("Your chat moved to another account")
    }

    /// Moves the chat to the account, now that its turn has stopped.
    fn carry_out(self, chat: &Arc<Chat>, provider: &str, launch: &ChatLaunch) -> Option<Outcome> {
        chat.moving_on.store(false, Ordering::Release);
        let replay = self.carry_on.then(Self::carry_on_prompt);
        switch_to(chat, provider, launch, &self.account, replay)
    }
}

/// Starts the agent again on `account`, which then answers `replay`.
fn switch_to(
    chat: &Arc<Chat>,
    provider: &str,
    launch: &ChatLaunch,
    account: &ChatAccount,
    replay: Option<Replay>,
) -> Option<Outcome> {
    let moves = launch
        .account
        .as_ref()
        .is_none_or(|current| current.id != account.id);
    let notice = moves.then(|| switch_notice(launch, account, "chosen"));
    reset::cancel(chat);
    let moved = on_account(provider, launch, account);
    let launch = chat.relaunch(&moved)?;
    if let Some(core) = chat.core.upgrade().filter(|_| moves) {
        core.workspaces().note_moved(chat.agent_id(), true);
    }
    if replay.is_some() {
        chat.start_prompted();
    }
    Some(Outcome::Rebind(Box::new(Rebind {
        launch,
        replay,
        exhausted: Vec::new(),
        signed_in_again: false,
        poisoned_recovered: false,
        catalog_restarted: false,
        mcp_restarted: false,
        network_retry: None,
        notice,
    })))
}

impl SessionState {
    fn progress(&self) -> Progress<'_> {
        Progress {
            prompt: self
                .network_retry_active
                .as_ref()
                .map(|active| &active.prompt)
                .or(self.last_prompt.as_ref()),
            failed: self.failed_prompt.as_ref(),
            reloadable: self.reloadable,
        }
    }

    fn hold_failed(&mut self, chat: &Chat, prompt: Option<Replay>) {
        chat.retry_waits.store(prompt.is_some(), Ordering::Release);
        self.failed_prompt = prompt;
    }

    fn take_failed(&mut self, chat: &Chat) -> Option<Replay> {
        let prompt = self.failed_prompt.take();
        self.hold_failed(chat, None);
        prompt
    }

    /// Forgets how the last turn failed, as a new one starts in its place.
    fn fresh_turn(&mut self, chat: &Chat) {
        self.exhausted.clear();
        self.signed_in_again = false;
        self.poisoned_recovered = false;
        self.catalog_restarted = false;
        self.mcp_restarted = false;
        self.network_retry_active = None;
        self.network_retry_wait = None;
        self.hold_failed(chat, None);
        chat.offline_failed.store(false, Ordering::Release);
        reset::cancel(chat);
    }

    fn start(&self) -> ChatStart {
        ChatStart {
            session_id: self.session_id.clone(),
            capabilities: self.capabilities.clone(),
            setup: self.setup.clone(),
        }
    }
}

/// A chat whose agent this core could not take over: it goes on in a new
/// agent process on the same session, and says so.
#[cfg(unix)]
fn not_taken_over(chat: &Chat, launch: &ChatLaunch, error: &str) -> Outcome {
    if chat.prompted() {
        chat.finish_turn(turn_answer(StopReason::Cancelled));
    }
    chat.cancel_permissions();
    let notice = super::super::update_notice(error);
    match chat.relaunch(launch) {
        Some(launch) => Outcome::Rebind(Box::new(Rebind {
            launch,
            replay: None,
            exhausted: Vec::new(),
            signed_in_again: false,
            poisoned_recovered: false,
            catalog_restarted: false,
            mcp_restarted: false,
            network_retry: None,
            notice: Some(notice),
        })),
        None => {
            chat.error(error_message(error));
            Outcome::Ended(SessionEnd::Exited)
        }
    }
}

/// The agent stopped by itself, or its session `broke`: starts it again on
/// the chat's session, or ends the chat saying why.
async fn stopped(
    chat: &Arc<Chat>,
    launch: &ChatLaunch,
    state: &SessionState,
    broke: bool,
    reason: String,
) -> Outcome {
    let working = !broke && chat.working();
    let title = match (broke, working) {
        (true, _) => "This agent's session broke, and it was started again",
        (false, true) => "This agent stopped while it was working, and was started again",
        (false, false) => "This agent stopped, and was started again",
    };
    if let Some(rebind) = restart(chat, launch, state, working, title, &reason).await {
        return Outcome::Rebind(rebind);
    }
    if broke || chat.prompted() {
        let failure = error_message(&reason);
        chat.turn_failing(&failure, Fault::Broke);
        chat.fail_for_good(failure);
    }
    Outcome::Ended(SessionEnd::Exited)
}

/// Starts the agent again on the chat's session after it stopped by itself,
/// saying so in the chat, and carrying on the turn it was cut off in when
/// `carry_on`. None when it cannot load its session, or has stopped too often
/// lately.
async fn restart(
    chat: &Arc<Chat>,
    launch: &ChatLaunch,
    state: &SessionState,
    carry_on: bool,
    title: &str,
    why: &str,
) -> Option<Box<Rebind>> {
    if !state.reloadable {
        return None;
    }
    let launch = chat.relaunch(launch)?;
    let wait = chat.restart_after()?;
    chat.cancel_permissions();
    chat.cut_turn();
    tokio::time::sleep(wait).await;
    Some(Box::new(Rebind {
        launch,
        replay: carry_on.then(|| {
            super::super::carry_on_prompt(
                "Your process stopped while you were working and Sikemux started you again",
            )
        }),
        exhausted: Vec::new(),
        signed_in_again: false,
        poisoned_recovered: false,
        catalog_restarted: false,
        mcp_restarted: false,
        network_retry: None,
        notice: Some(super::super::restart_notice(title, why)),
    }))
}

/// Whether the agent offered `method_id` as a sign-in it runs by itself.
fn offers_sign_in(capabilities: &Value, method_id: &str) -> bool {
    let methods: Vec<SignInMethod> = capabilities
        .get("signInMethods")
        .and_then(|methods| serde_json::from_value(methods.clone()).ok())
        .unwrap_or_default();
    methods
        .iter()
        .any(|method| matches!(method, SignInMethod::Agent { id, .. } if id == method_id))
}

/// Whether `replay` is a raw message typed by the person (not a slash command,
/// agent-message envelope, system prompt, trigger, or wrapped tool output).
fn merge_steer_into_replay(
    replay: &mut Replay,
    text: String,
    paths: Vec<String>,
    context: Vec<ChatContext>,
    whose: Whose,
) {
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        if !replay.text.trim().is_empty() {
            replay.text.push_str("\n\n");
        } else {
            replay.text.clear();
        }
        replay.text.push_str(trimmed);
    }
    for path in paths {
        if !replay.paths.contains(&path) {
            replay.paths.push(path);
        }
    }
    for item in context {
        if !replay
            .context
            .iter()
            .any(|existing| existing.uri == item.uri)
        {
            replay.context.push(item);
        }
    }
    replay.person |= whose.person;
}

pub(crate) fn is_raw_user_message(replay: &Replay) -> bool {
    if !replay.person {
        return false;
    }
    let trimmed = replay.text.trim_start();
    if trimmed.is_empty() || crate::server::chat::prompt::is_command(trimmed) {
        return false;
    }
    const ENVELOPE_PREFIXES: &[&str] = &[
        "<agent-message",
        "<question-answer",
        "<system",
        "<sikemux-",
        "<carry-on",
        "<trigger-",
        "Content of sikemux://",
    ];
    !ENVELOPE_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
