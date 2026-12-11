//! The part of a chat that is the same for every agent the core speaks to in
//! its own protocol: turns, permission requests, accounts and starting the
//! agent again under the chat.

use crate::server::chat_state::ChatParts;
use crate::server::workspace_state::WorkspaceParts;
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

use crate::acp::failure::{Failure, FailureKind};
use crate::agent_accounts::sign_in::{self, SignIn};
use crate::server::chat::prompt::MAX_CONTEXT_ITEMS;
use crate::server::chat::Fault;

use super::SessionEnd;
use sikemux_fold::update::turn_answer;
use sikemux_fold::{ChatEventKind, UpdateKind};
use sikemux_view::chat::{
    ContextHandoff, HandoffSide, RotationReason, SessionRotation, SignInMethod, StopReason,
};
use sikemux_view::questions::QuestionChoice;
use sikemux_wire::protocol::{AgentState, ChatAccount, ChatContext, ChatLaunch, ChatStart};

use super::super::feed::{Earlier, Reach};
use super::super::kept::Progress;
use super::super::rebind::{
    error_message, next_account, on_account, switch_notice, switches_at_limit, Carried, Outcome,
    Rebind, Replay,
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
    slim, Backend, Prompt, Sink, SinkPort, Steered, Telling, Told, TurnEnd,
};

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

/// Where a chat's brief says it is from, when it goes with the first message.
const BRIEF_URI: &str = "sikemux://memory";
enum Woke {
    Command(Option<ChatCommand>),
    Closed(String),
    Broken(String),
    Failed(Failed),
    Stalled(u64),
    Settled(u64),
}

struct RestartSession {
    backoff: std::time::Duration,
    offline_if_repeated: bool,
}

/// A turn that failed in a way a new agent process or another account may fix.
pub struct Failed {
    turn: u64,
    failure: Failure,
    response: Option<Value>,
    poisoned_session: bool,
    restart_session: Option<RestartSession>,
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
        self.chat.chief()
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
    settled: mpsc::UnboundedSender<u64>,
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
            TurnEnd::Completed(payload) => Some(payload),
            TurnEnd::Failed { response, .. }
            | TurnEnd::PoisonedSession { response, .. }
            | TurnEnd::RestartSession { response, .. } => response.as_ref(),
            _ => None,
        };
        if let (Some(answer), Some(core)) = (answer, chat.core.upgrade()) {
            core.activity_log()
                .turn_answered(&chat.current_now(), answer);
        }
        match end {
            TurnEnd::Completed(payload) => {
                chat.note_answered(
                    payload.get("stopReason") == Some(&json!(StopReason::Cancelled)),
                );
                chat.finish_turn(payload);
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
            TurnEnd::Failed { failure, response } if failure.kind != FailureKind::Other => {
                chat.end_unprompted();
                let _ = self.failed.send(Failed {
                    turn,
                    failure,
                    response,
                    poisoned_session: false,
                    restart_session: None,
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
                });
                return;
            }
            TurnEnd::RestartSession {
                failure,
                response,
                backoff,
                offline_if_repeated,
            } => {
                chat.end_unprompted();
                let _ = self.failed.send(Failed {
                    turn,
                    failure,
                    response,
                    poisoned_session: false,
                    restart_session: Some(RestartSession {
                        backoff,
                        offline_if_repeated,
                    }),
                });
                return;
            }
            TurnEnd::Failed { failure, response } => {
                let failure = failure.payload(self.account.as_deref());
                chat.turn_failing(&failure, Fault::Broke);
                chat.finish_turn(response.unwrap_or_else(|| turn_answer(StopReason::EndTurn)));
                chat.fail_turn(failure);
            }
            TurnEnd::Refused(message) => chat.fail_turn(error_message(message)),
            TurnEnd::Broken(reason) => {
                chat.cut_turn();
                let _ = self.settled.send(turn);
                let _ = self.broken.send(reason);
                return;
            }
        }
        let _ = self.settled.send(turn);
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

    fn needs_sign_in(&self) {
        self.chat.needs_sign_in.store(true, Ordering::Release);
    }

    fn approves(&self) -> bool {
        self.chat.approves()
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
    tokio::spawn(async move {
        tokio::select! {
            () = chat.turn_ended() => {
                let _ = chat.send(command);
            }
            () = chat.commands.closed() => {}
        }
    });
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
    signed_in_at_start: Option<SignIn>,
    reloadable: bool,
    /// The turn asked to stop, which is given a while before the agent is
    /// taken to be stuck.
    stopping: Option<u64>,
    /// The account the chat moves to once its running turn has stopped.
    switching: Option<Switching>,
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
    chat.at_rest.store(false, Ordering::Release);
    let provider = launch.provider.clone();
    let (failed_tx, mut failed_rx) = mpsc::unbounded_channel::<Failed>();
    let (broken_tx, broken_rx) = mpsc::unbounded_channel::<String>();
    let (settled_tx, mut settled_rx) = mpsc::unbounded_channel::<u64>();
    // The agent signs in as whoever owns the folder it runs in, so that folder names the
    // account its live limits and failures belong to, whatever the chat was labelled.
    let account = (chat.core.upgrade())
        .and_then(|core| {
            let folder = crate::launch::named_account(&provider, &launch.env);
            let book = core.workspaces().accounts().unwrap_or_default();
            Some(book.account_in(&provider, folder)?.id)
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
            None => {
                if crate::agent_catalog::AgentKind::from_name(&provider)
                    == Some(crate::agent_catalog::AgentKind::Antigravity)
                {
                    sikemux_corekit::cli::manifest::gateway_instructions(false, false, &[])
                } else {
                    sikemux_corekit::cli::manifest::instructions(false)
                }
            }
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
            chat.needs_sign_in.store(false, Ordering::Release);
            let Carried {
                replay,
                exhausted,
                signed_in_again,
                poisoned_recovered,
                catalog_restarted,
                notice: carried,
                quiet_load,
            } = Carried::from(rebind);
            let sink = sink(quiet_load || chat.saved_shown.load(Ordering::Acquire));
            chat.emit(ChatEventKind::Status, json!({ "state": "initializing" }));
            chat.feed.hold();
            // With no history to come, a message sent while the agent starts shows at once.
            if first && chat.history_in_place() {
                chat.feed.let_out();
            }
            let supports_instructions = B::supports_instructions(&launch);
            let brief = supports_instructions.then(|| chat.brief()).flatten();
            let start_rev = chat
                .core
                .upgrade()
                .map_or(0, |core| (core.chat_above().memory_revision)(&core));
            let reaching_provider = chat.with_model_token(&launch)?;
            let started = tokio::time::timeout(
                super::super::START_TIMEOUT,
                B::start(&reaching_provider, brief.as_deref(), sink.clone()),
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
                signed_in_at_start,
                reloadable: backend.reloadable(),
                stopping: None,
                switching: None,
            };
            let replay = replay.or_else(|| reset::take_due(&chat));
            // Running before it reads as ready, so no client sees a turn about to go on as over.
            if replay.is_some() {
                chat.start_prompted();
            }
            chat.note_agent(backend.pid());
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
                .and_then(|process| B::adopt(&launch, sink(false), kept, process));
            match adopted {
                Ok(backend) => {
                    chat.note_agent(backend.pid());
                    for asked in asked {
                        match serde_json::from_value(asked.reply.clone()) {
                            Ok(reply) => chat.hold_again(asked, backend.responder(reply)),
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
    let mut running = Running {
        chat,
        launch: &launch,
        provider: &provider,
        backend,
        state,
        stalled: stalled_tx,
        broken: broken_rx,
        sink: telling,
    };
    rotation::runs_on(&running.chat, running.footing());
    running.opened(replay).await;
    let end = loop {
        if !running.chat.prompted() && commands.is_empty() {
            running.ready_rotation(commands).await;
            running.compact_over_cap().await;
        }
        running.rest();
        // What the agent already said is taken in before the next command,
        // so a turn's failure or end is never cut off by letting go of the
        // agent.
        let woke = tokio::select! {
            biased;
            Some(reason) = running.broken.recv() => Woke::Broken(reason),
            Some(failed) = failed_rx.recv() => Woke::Failed(failed),
            Some(stalled) = stalled_rx.recv() => Woke::Stalled(stalled),
            Some(settled) = settled_rx.recv() => Woke::Settled(settled),
            reason = running.backend.closed() => Woke::Closed(reason),
            command = commands.recv() => Woke::Command(command),
        };
        running.chat.at_rest.store(false, Ordering::Release);
        let next = match woke {
            Woke::Command(Some(ChatCommand::HandOver { reply })) => {
                return Ok(running.hand_over(reply).await);
            }
            Woke::Command(Some(ChatCommand::TakeHandoff)) => {
                if !running.chat.prompted() {
                    match running.take_note(commands).await {
                        Ok(note) => running.chat.rotation.note_handoff(note),
                        Err(error) => eprintln!("sikemux core: no handoff note was taken: {error}"),
                    }
                }
                running.chat.meter.compaction_over();
                ControlFlow::Continue(())
            }
            Woke::Command(Some(command)) => running.command(command).await,
            Woke::Command(None) => ControlFlow::Break(Outcome::Ended(SessionEnd::Requested)),
            Woke::Closed(reason) => ControlFlow::Break(running.stopped(false, reason).await),
            Woke::Broken(reason) => ControlFlow::Break(running.stopped(true, reason).await),
            Woke::Failed(failed) => running.failed(failed).await,
            Woke::Settled(settled) => running.settled(settled),
            Woke::Stalled(stalled) => running.stalled(stalled).await,
        };
        if let ControlFlow::Break(end) = next {
            break end;
        }
    };
    running.tell_reach();
    Ok(end)
}

/// A chat's loop while its agent runs, which takes what woke it one at a time.
struct Running<'a, B> {
    chat: Arc<Chat>,
    launch: &'a ChatLaunch,
    provider: &'a str,
    backend: B,
    state: SessionState,
    stalled: mpsc::UnboundedSender<u64>,
    broken: mpsc::UnboundedReceiver<String>,
    /// Tells the chat what a fresh session under it says.
    sink: Sink,
}

enum Summarise {
    Ready,
    Cancelled,
    Stopped { broke: bool, reason: String },
}

impl<B: Backend> Running<'_, B> {
    /// Waits out a stop asked before this core took the chat over, and sends the prompt the
    /// agent was started again to carry on with.
    async fn opened(&mut self, replay: Option<Replay>) {
        if let Some(turn) = self.state.stopping.filter(|turn| *turn == self.state.turn) {
            if self.chat.prompted() {
                stall_later(turn, &self.stalled);
            }
        }
        if let Some(mut replay) = replay {
            if replay.announce {
                self.take_calm_reports(&mut replay);
                self.show(&replay);
            }
            if !crate::server::chat::prompt::is_command(&replay.text) {
                self.rotate_if_due().await;
            }
            self.send(replay).await;
        }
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
        let note = self.take_note(commands).await.ok();
        rotation::readied(&self.chat, &session, note);
    }

    /// Compacts an Antigravity chat that finished a turn at or past its 150K cap while its
    /// prompt cache is still hot.
    async fn compact_over_cap(&mut self) {
        let Some(core) = self.chat.core.upgrade() else {
            return;
        };
        if !cap::compact_over_cap(&core, &self.chat, sikemux_process::clock::epoch_ms()) {
            return;
        }
        if let Err(error) = self.backend.compact().await {
            self.chat.meter.compaction_over();
            eprintln!("sikemux core: an Antigravity chat over 150K was not compacted: {error}");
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
        let brief = rotation::brief(&core, &self.chat);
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
                B::start(&launch, Some(&brief.instructions), self.sink.clone()),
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
        if B::supports_instructions(self.launch) {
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
        self.backend = backend;
        self.state.reloadable = self.backend.reloadable();
        self.chat.note_agent(self.backend.pid());
        // Until the fresh session has answered, a restart takes the old one up again.
        rotation::rotated(&self.chat, from.clone(), self.footing());
        let at = sikemux_process::clock::epoch_ms();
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

    /// Summarises a big chat whose prompt cache expired before its message goes, unless the
    /// person keeps the full history, so the message reads the summary rather than all of it.
    async fn summarise_first(&mut self) -> Summarise {
        const LOOK: std::time::Duration = std::time::Duration::from_millis(200);
        if !cap::summarises_first(&self.chat) {
            return Summarise::Ready;
        }
        cap::summarising(&self.chat);
        if let Err(error) = self.backend.compact().await {
            eprintln!("sikemux core: the chat goes as it is, as it was not summarised: {error}");
            self.chat.meter.compaction_over();
            return Summarise::Ready;
        }
        while self.chat.meter.compacting() && !cap::summarise_stopped(&self.chat) {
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
    async fn send(&mut self, mut replay: Replay) {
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
                replay
                    .context
                    .extend((core.chat_above().turn_digest)(&core, self.chat.agent_id()).await);
            }
        }
        // A slash command takes what follows it as its arguments, so the brief waits for
        // the next message. Kept on the replay, it goes again with the message.
        let carries = !B::supports_instructions(self.launch)
            && replay.context.len() < MAX_CONTEXT_ITEMS
            && !crate::server::chat::prompt::is_command(&replay.text);
        if carries {
            if let Some(brief) = self.chat.take_brief() {
                if let Some(core) = self.chat.core.upgrade() {
                    let now_rev = (core.chat_above().memory_revision)(&core);
                    if self.chat.seen_mem_rev() == 0 {
                        self.chat.set_seen_mem_rev(now_rev);
                    }
                }
                replay.context.push(brief_context(brief));
            }
        }
        let prompt_res = self
            .backend
            .prompt(self.state.turn, Prompt::from(&replay))
            .await;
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
        if let Err(error) = prompt_res {
            self.chat.fail_turn(error_message(error));
        }
        self.state.last_prompt = Some(Replay {
            announce: false,
            ..replay
        });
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

    async fn stopped(&self, broke: bool, reason: String) -> Outcome {
        stopped(&self.chat, self.launch, &self.state, broke, reason).await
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
            if !stopped && state.reloadable && !state.catalog_restarted {
                let planned = state.last_prompt.clone().and_then(|replay| {
                    let launch = chat.relaunch(self.launch)?;
                    Some((launch, replay))
                });
                match planned {
                    Some((launch, replay)) => {
                        if !restart.backoff.is_zero() {
                            tokio::time::sleep(restart.backoff).await;
                        }
                        Some(Rebind {
                            launch,
                            replay: Some(replay),
                            exhausted: state.exhausted.clone(),
                            signed_in_again: state.signed_in_again,
                            poisoned_recovered: state.poisoned_recovered,
                            catalog_restarted: true,
                            notice: None,
                        })
                    }
                    None => None,
                }
            } else {
                if !stopped && restart.offline_if_repeated {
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
                        notice: None,
                    })
                }
                FailureKind::SignIn if state.reloadable && !state.signed_in_again => {
                    chat.relaunch(self.launch).map(|launch| Rebind {
                        launch,
                        replay: state.last_prompt.clone(),
                        exhausted: state.exhausted.clone(),
                        signed_in_again: true,
                        poisoned_recovered: state.poisoned_recovered,
                        catalog_restarted: state.catalog_restarted,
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
                            notice: Some(notice),
                        })
                    })
                }
                _ => None,
            }
        };
        if let Some(rebind) = retry {
            return ControlFlow::Break(Outcome::Rebind(Box::new(rebind)));
        }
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
        if let Some(core) = chat.core.upgrade() {
            (core.chat_above().agent_accounts_turn_ended)(
                &core,
                self.provider,
                current.as_deref(),
                Some(failed.failure.kind),
            );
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

    /// Turn `settled` is over in the agent too, so a move to another account waiting on it
    /// goes ahead.
    fn settled(&mut self, settled: u64) -> ControlFlow<Outcome> {
        if settled != self.state.turn {
            return ControlFlow::Continue(());
        }
        self.state
            .switching
            .take()
            .and_then(|switching| switching.carry_out(&self.chat, self.provider, self.launch))
            .map_or(ControlFlow::Continue(()), ControlFlow::Break)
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

    async fn command(&mut self, command: ChatCommand) -> ControlFlow<Outcome> {
        match command {
            ChatCommand::Letter {
                text,
                paths,
                person,
                reply,
            } if !self.chat.prompted() => {
                let _ = reply.send(Delivery::NewTurn);
                return self
                    .prompt(None, text, paths, Vec::new(), Sent::Letter { person })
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
                    )
                    .await;
            }
            ChatCommand::Edit {
                message_id,
                text,
                paths,
                context,
                reply,
            } => self.edit(message_id, text, paths, context, reply).await,
            ChatCommand::SwitchAccount { account, moved } => {
                return self.switch_account(account, moved).await;
            }
            ChatCommand::SetPermissionMode { mode, reply } => {
                self.set_permission_mode(mode, reply).await
            }
            ChatCommand::SetConfig {
                config_id,
                value,
                reply,
            } => self.set_config(config_id, value, reply).await,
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
                    self.again(prompt).await;
                }
            }
            ChatCommand::RetryFailed => return self.retry_failed().await,
            ChatCommand::Authenticate { method_id, reply } => {
                let answer = if offers_sign_in(&self.state.capabilities, &method_id) {
                    self.backend.authenticate(&method_id).await
                } else {
                    Err(format!("This chat does not offer the sign-in {method_id}"))
                };
                let _ = reply.send(answer);
            }
            ChatCommand::DiscardFailed => {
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
            ChatCommand::Compact => {
                if self.chat.prompted() {
                    self.chat.meter.compaction_over();
                } else if let Err(error) = self.backend.compact().await {
                    self.chat.meter.compaction_over();
                    eprintln!("sikemux core: an idle chat was not compacted: {error}");
                }
            }
            ChatCommand::Suggest => {
                if !self.chat.turn_running() {
                    self.backend.suggest();
                }
            }
            ChatCommand::HandOver { reply } => {
                let _ = reply.send(Err("the chat's loop hands it over itself".into()));
            }
            ChatCommand::TakeHandoff => self.chat.meter.compaction_over(),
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
    async fn prompt(
        &mut self,
        message_id: Option<String>,
        text: String,
        paths: Vec<String>,
        context: Vec<ChatContext>,
        sent: Sent,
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
        if self.state.reloadable
            && changed.is_some()
            && self.state.signed_in_at_start.is_some()
            && changed != self.state.signed_in_at_start
        {
            if let Some(launch) = chat.relaunch(self.launch) {
                return ControlFlow::Break(Outcome::Rebind(Box::new(Rebind {
                    launch,
                    replay: Some(replay),
                    exhausted: Vec::new(),
                    signed_in_again: false,
                    poisoned_recovered: false,
                    catalog_restarted: false,
                    notice: None,
                })));
            }
        }
        if !shown {
            self.take_calm_reports(&mut replay);
            self.show(&replay);
        }
        if self.provider == "claude" && replay.text.split_whitespace().next() == Some("/clear") {
            rotation::shrank(chat);
            chat.meter.started_fresh();
        }
        if !crate::server::chat::prompt::is_command(&replay.text) {
            self.rotate_if_due().await;
            match self.summarise_first().await {
                Summarise::Ready => {}
                Summarise::Cancelled => {
                    self.chat.finish_turn(turn_answer(StopReason::Cancelled));
                    return ControlFlow::Continue(());
                }
                Summarise::Stopped { broke, reason } => {
                    return ControlFlow::Break(self.stopped(broke, reason).await);
                }
            }
        }
        self.send(replay).await;
        ControlFlow::Continue(())
    }

    /// Takes the conversation back to before the person's message `message_id` and sends
    /// its new text in its place.
    async fn edit(
        &mut self,
        message_id: String,
        text: String,
        paths: Vec<String>,
        mut context: Vec<ChatContext>,
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
    ) {
        if self.chat.prompted() {
            let _ = reply.send(Err("Stop the current turn before editing a message".into()));
            return;
        }
        context.extend(self.chat.feed.for_agent_of(&message_id));
        let moved = match self.backend.rewind(&message_id).await {
            Ok(moved) => moved,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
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
        self.send(replay).await;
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
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
    ) {
        let result = if self.chat.prompted() {
            Err("Stop the current turn before changing permissions".into())
        } else {
            self.backend.set_permission_mode(mode).await
        };
        if result.is_ok() {
            self.chat.set_permission_mode(mode);
        }
        let _ = reply.send(result);
    }

    async fn set_config(
        &mut self,
        config_id: String,
        value: String,
        reply: tokio::sync::oneshot::Sender<Result<Value, String>>,
    ) {
        let result = if self.chat.prompted() && !(B::EFFORT_MID_TURN && self.is_effort(&config_id))
        {
            Err("Stop the current turn before changing the model".into())
        } else {
            self.backend.set_config(&config_id, &value).await
        };
        if let Ok(options) = &result {
            // Another model starts from a cold cache.
            self.chat.meter.suggests_nothing();
            if let Some(setup) = self.state.setup.as_object_mut() {
                setup.insert("configOptions".to_owned(), options.clone());
            }
            self.chat.feed.set_start(self.state.start());
            self.chat.tell_options(&self.state.session_id, options);
        }
        let _ = reply.send(result.map(|options| json!({ "configOptions": options })));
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
        })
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
        if !self.chat.prompted() {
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
    async fn again(&mut self, prompt: Replay) {
        self.state.fresh_turn(&self.chat);
        self.send(prompt).await;
    }

    async fn retry_failed(&mut self) -> ControlFlow<Outcome> {
        let Some(prompt) = self.state.take_failed(&self.chat) else {
            return ControlFlow::Continue(());
        };
        if self.chat.start_prompted() {
            self.state.hold_failed(&self.chat, Some(prompt));
            return ControlFlow::Continue(());
        }
        if self.provider == "antigravity"
            && self.state.reloadable
            && !crate::acp::pickers::offers_any(&self.state.setup, "model")
        {
            if let Some(launch) = self.chat.relaunch(self.launch) {
                self.state.fresh_turn(&self.chat);
                return ControlFlow::Break(Outcome::Rebind(Box::new(Rebind {
                    launch,
                    replay: Some(prompt),
                    exhausted: Vec::new(),
                    signed_in_again: false,
                    poisoned_recovered: false,
                    catalog_restarted: false,
                    notice: None,
                })));
            }
        }
        self.again(prompt).await;
        ControlFlow::Continue(())
    }

    async fn cancel(&mut self) {
        if let Some(switching) = self.state.switching.as_mut() {
            switching.carry_on = false;
        }
        self.chat.moving_on.store(false, Ordering::Release);
        if let Some(core) = self.chat.core.upgrade() {
            reset::stop(&core, self.chat.agent_id());
        }
        if self.chat.prompted() {
            self.state.stopping = Some(self.state.turn);
        }
        let sent = self.backend.cancel().await;
        self.chat.cancel_sent(sent, self.state.turn, &self.stalled);
    }

    /// Lets go of the agent for a core that takes the chat over.
    async fn hand_over(
        self,
        reply: tokio::sync::oneshot::Sender<Result<Handed, String>>,
    ) -> Outcome {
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
        notice,
    })))
}

impl SessionState {
    fn progress(&self) -> Progress<'_> {
        Progress {
            prompt: self.last_prompt.as_ref(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_drivers::server::chat::native::process::{Lines, Process, Writer};
    use sikemux_drivers::server::chat::native::session::Opened;

    struct PoisonBackend {
        sink: Sink,
    }

    impl Backend for PoisonBackend {
        type Reply = Value;

        async fn start(
            launch: &ChatLaunch,
            _brief: Option<&str>,
            sink: Sink,
        ) -> Result<(Self, Opened), String> {
            let session_id = launch
                .resume_id
                .clone()
                .unwrap_or_else(|| "ses-fresh".to_owned());
            Ok((
                Self { sink },
                Opened {
                    session_id,
                    capabilities: json!({}),
                    setup: json!({}),
                },
            ))
        }

        async fn prompt(&mut self, turn: u64, _prompt: Prompt) -> Result<(), String> {
            self.sink.end_turn(
                turn,
                TurnEnd::PoisonedSession {
                    failure: Failure::other(
                        "INVALID_ARGUMENT (code 400): Request contains an invalid argument.",
                    ),
                    response: Some(json!({ "stopReason": "end_turn" })),
                },
            );
            Ok(())
        }

        fn steer(
            &mut self,
            _prompt: Prompt,
        ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
            std::future::ready(Ok(Steered::PromptRequired))
        }

        async fn cancel(&mut self) -> Result<(), String> {
            Ok(())
        }

        async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
            Ok(())
        }

        async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
            Ok(Value::Null)
        }

        async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
            Ok(())
        }

        async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
            Ok(None)
        }

        async fn closed(&self) -> String {
            std::future::pending().await
        }

        fn pid(&self) -> u32 {
            1
        }

        async fn release(self) -> Result<(Value, Released), String> {
            Err("unused".into())
        }

        fn adopt(
            _launch: &ChatLaunch,
            _sink: Sink,
            _state: Value,
            _agent: (Process, Writer, Lines),
        ) -> Result<Self, String> {
            Err("unused".into())
        }

        fn responder(&self, _reply: Self::Reply) -> Respond {
            Box::new(|_| {})
        }
    }

    #[tokio::test]
    async fn poisoned_session_hands_off_to_fresh_session_once_and_never_loops() {
        let launch = ChatLaunch {
            agent_id: "agent-ag".to_owned(),
            provider: "antigravity".to_owned(),
            program: std::path::PathBuf::from("agy"),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            cwd: std::path::PathBuf::from("/tmp"),
            permission_mode: PermissionMode::Bypass,
            model: None,
            model_provider: None,
            effort: None,
            resume_id: Some("ses-poisoned".to_owned()),
            mcp_servers: Vec::new(),
            account: None,
            fallbacks: Vec::new(),
        };
        let (chat, mut rx) = Chat::for_test(launch.clone(), true);

        let tx = chat.clone();
        tokio::spawn(async move {
            let _ = tx.send(ChatCommand::Prompt {
                message_id: Some("m1".to_owned()),
                text: "retry me in a fresh session".to_owned(),
                paths: Vec::new(),
                context: Vec::new(),
                shown: false,
                whose: Whose::of(true),
            });
        });

        let first = run::<PoisonBackend>(
            chat.clone(),
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
        .expect("first run finishes with rebind");

        let rebind = match first {
            Outcome::Rebind(rebind) => rebind,
            _ => panic!("expected Outcome::Rebind on first poisoned-session 400"),
        };
        assert_eq!(rebind.launch.resume_id, None, "must open a fresh session");
        assert!(rebind.poisoned_recovered);
        assert_eq!(
            rebind.replay.as_ref().map(|r| r.text.as_str()),
            Some("retry me in a fresh session")
        );
        assert!(rebind.notice.is_some());

        // Second run replays on the fresh session; when it ALSO fails with pre-generation 400,
        // it must NOT rebind again and must surface the failure cleanly.
        let fresh_launch = rebind.launch.clone();
        let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
        let chat_stop = chat.clone();
        let mut rx_second = rx;
        let handle = tokio::spawn(async move {
            let res = run::<PoisonBackend>(
                chat_stop,
                fresh_launch,
                &mut rx_second,
                Begin::Start {
                    rebind: Some(rebind),
                    notice: None,
                },
            )
            .await;
            let _ = done_tx.send(res);
        });

        // Wait for the replayed turn to fail and settle instead of rebinding again.
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if chat.retry_waits.load(Ordering::Acquire) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("second poisoned 400 must surface failure and hold retry_waits");

        // Close the command channel cleanly and confirm run() did not return Outcome::Rebind.
        handle.abort();
        assert!(done_rx.try_recv().is_err());
    }

    struct UnknownModelKeyBackend<const OFFLINE: bool> {
        sink: Sink,
    }

    impl<const OFFLINE: bool> Backend for UnknownModelKeyBackend<OFFLINE> {
        type Reply = Value;

        async fn start(
            launch: &ChatLaunch,
            _brief: Option<&str>,
            sink: Sink,
        ) -> Result<(Self, Opened), String> {
            let session_id = launch
                .resume_id
                .clone()
                .unwrap_or_else(|| "ses-fresh".to_owned());
            let setup = if OFFLINE {
                json!({ "configOptions": [{ "id": "mode", "options": [{ "value": "default" }] }] })
            } else {
                json!({
                    "configOptions": [
                        { "id": "model", "currentValue": "gemini-4-neon", "options": [{ "value": "gemini-4-neon" }] },
                        { "id": "mode", "options": [{ "value": "default" }] },
                    ]
                })
            };
            Ok((
                Self { sink },
                Opened {
                    session_id,
                    capabilities: json!({}),
                    setup,
                },
            ))
        }

        async fn prompt(&mut self, turn: u64, _prompt: Prompt) -> Result<(), String> {
            self.sink.end_turn(
                turn,
                TurnEnd::RestartSession {
                    failure: Failure::other(
                        "failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found",
                    ),
                    response: Some(json!({ "stopReason": "end_turn" })),
                    backoff: std::time::Duration::ZERO,
                    offline_if_repeated: OFFLINE,
                },
            );
            Ok(())
        }

        fn steer(
            &mut self,
            _prompt: Prompt,
        ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
            std::future::ready(Ok(Steered::PromptRequired))
        }

        async fn cancel(&mut self) -> Result<(), String> {
            Ok(())
        }

        async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
            Ok(())
        }

        async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
            Ok(Value::Null)
        }

        async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
            Ok(())
        }

        async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
            Ok(None)
        }

        async fn closed(&self) -> String {
            std::future::pending().await
        }

        fn pid(&self) -> u32 {
            1
        }

        async fn release(self) -> Result<(Value, Released), String> {
            Err("unused".into())
        }

        fn adopt(
            _launch: &ChatLaunch,
            _sink: Sink,
            _state: Value,
            _agent: (Process, Writer, Lines),
        ) -> Result<Self, String> {
            Err("unused".into())
        }

        fn responder(&self, _reply: Self::Reply) -> Respond {
            Box::new(|_| {})
        }
    }

    fn antigravity_launch() -> ChatLaunch {
        ChatLaunch {
            agent_id: "agent-ginyu".to_owned(),
            provider: "antigravity".to_owned(),
            program: std::path::PathBuf::from("agy"),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            cwd: std::path::PathBuf::from("/tmp"),
            permission_mode: PermissionMode::Bypass,
            model: Some("gemini-4-neon".to_owned()),
            model_provider: None,
            effort: Some("high".to_owned()),
            resume_id: Some("a976097e-65e8-41dc-97c5-b5006c24b6e5".to_owned()),
            mcp_servers: Vec::new(),
            account: None,
            fallbacks: Vec::new(),
        }
    }

    #[tokio::test]
    async fn unknown_model_key_restarts_once_preserving_session_and_bounds_online_failure() {
        let launch = antigravity_launch();
        let (chat, mut rx) = Chat::for_test(launch.clone(), true);

        let tx = chat.clone();
        tokio::spawn(async move {
            let _ = tx.send(ChatCommand::Prompt {
                message_id: Some("m1".to_owned()),
                text: "wake trigger prompt".to_owned(),
                paths: Vec::new(),
                context: Vec::new(),
                shown: false,
                whose: Whose::of(false),
            });
        });

        let first = run::<UnknownModelKeyBackend<false>>(
            chat.clone(),
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
        .expect("first unknown model key triggers rebind");

        let rebind = match first {
            Outcome::Rebind(rebind) => rebind,
            _ => panic!("expected Outcome::Rebind on first unknown model key"),
        };
        assert_eq!(
            rebind.launch.resume_id.as_deref(),
            Some("a976097e-65e8-41dc-97c5-b5006c24b6e5"),
            "must preserve resumed conversation"
        );
        assert_eq!(rebind.launch.model.as_deref(), Some("gemini-4-neon"));
        assert_eq!(rebind.launch.effort.as_deref(), Some("high"));
        assert!(rebind.catalog_restarted);
        assert_eq!(
            rebind.replay.as_ref().map(|r| r.text.as_str()),
            Some("wake trigger prompt")
        );

        // When the retry ALSO fails while online (catalog populated), it must stop after 1x retry
        // and surface a normal failure rather than looping or marking offline_failed.
        let retry_launch = rebind.launch.clone();
        let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
        let chat_stop = chat.clone();
        let mut rx_second = rx;
        let handle = tokio::spawn(async move {
            let res = run::<UnknownModelKeyBackend<false>>(
                chat_stop,
                retry_launch,
                &mut rx_second,
                Begin::Start {
                    rebind: Some(rebind),
                    notice: None,
                },
            )
            .await;
            let _ = done_tx.send(res);
        });

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if chat.retry_waits.load(Ordering::Acquire) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("second online unknown model key must surface failure");

        assert!(
            !chat.offline_failed.load(Ordering::Acquire),
            "populated-catalog unknown model key must not be marked offline"
        );
        handle.abort();
        assert!(done_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn offline_unknown_model_key_marks_network_failure_and_rebinds_on_retry_failed() {
        let launch = antigravity_launch();
        let (chat, mut rx) = Chat::for_test(launch.clone(), true);

        let tx = chat.clone();
        tokio::spawn(async move {
            let _ = tx.send(ChatCommand::Prompt {
                message_id: Some("m1".to_owned()),
                text: "wake trigger while offline".to_owned(),
                paths: Vec::new(),
                context: Vec::new(),
                shown: false,
                whose: Whose::of(false),
            });
        });

        let first = run::<UnknownModelKeyBackend<true>>(
            chat.clone(),
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
        .expect("first offline unknown model key triggers 1x rebind");
        let rebind = match first {
            Outcome::Rebind(rebind) => rebind,
            _ => panic!("expected Outcome::Rebind"),
        };
        assert_eq!(rebind.launch.model.as_deref(), Some("gemini-4-neon"));
        assert_eq!(rebind.launch.effort.as_deref(), Some("high"));
        assert!(rebind.catalog_restarted);

        // Second attempt while still offline must stop, mark offline_failed = true, and then
        // immediately rebind once RetryFailed arrives (e.g. from network_watch on Online).
        let retry_launch = rebind.launch.clone();
        let chat_retry = chat.clone();
        let handle = tokio::spawn(async move {
            run::<UnknownModelKeyBackend<true>>(
                chat_retry,
                retry_launch,
                &mut rx,
                Begin::Start {
                    rebind: Some(rebind),
                    notice: None,
                },
            )
            .await
        });

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if chat.offline_failed.load(Ordering::Acquire) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("repeated empty-catalog unknown model key must mark offline_failed");

        let _ = chat.send(ChatCommand::RetryFailed);
        let recovered = tokio::time::timeout(std::time::Duration::from_secs(2), handle)
            .await
            .expect("RetryFailed must rebind Antigravity when model catalog was empty")
            .expect("task joined")
            .expect("run returned Ok");
        let online_rebind = match recovered {
            Outcome::Rebind(rebind) => rebind,
            _ => panic!("expected Outcome::Rebind on RetryFailed with empty catalog"),
        };
        assert_eq!(
            online_rebind.launch.resume_id.as_deref(),
            Some("a976097e-65e8-41dc-97c5-b5006c24b6e5")
        );
        assert_eq!(online_rebind.launch.model.as_deref(), Some("gemini-4-neon"));
        assert!(!online_rebind.catalog_restarted);
        assert_eq!(
            online_rebind.replay.as_ref().map(|r| r.text.as_str()),
            Some("wake trigger while offline")
        );
    }

    struct SlowSteerBackend {
        sink: Sink,
        steer_gate: Arc<tokio::sync::Notify>,
    }

    impl Backend for SlowSteerBackend {
        type Reply = Value;

        async fn start(
            launch: &ChatLaunch,
            _brief: Option<&str>,
            sink: Sink,
        ) -> Result<(Self, Opened), String> {
            Ok((
                Self {
                    sink,
                    steer_gate: Arc::new(tokio::sync::Notify::new()),
                },
                Opened {
                    session_id: launch
                        .resume_id
                        .clone()
                        .unwrap_or_else(|| "ses-steer".to_owned()),
                    capabilities: json!({ "steering": true }),
                    setup: json!({}),
                },
            ))
        }

        async fn prompt(&mut self, _turn: u64, _prompt: Prompt) -> Result<(), String> {
            Ok(())
        }

        fn steer(
            &mut self,
            _prompt: Prompt,
        ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
            let gate = self.steer_gate.clone();
            async move {
                gate.notified().await;
                Ok(Steered::Injected)
            }
        }

        async fn cancel(&mut self) -> Result<(), String> {
            self.steer_gate.notify_one();
            self.sink
                .end_turn(1, TurnEnd::Completed(json!({ "stopReason": "end_turn" })));
            Ok(())
        }

        async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
            Ok(())
        }

        async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
            Ok(Value::Null)
        }

        async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
            Ok(())
        }

        async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
            Ok(None)
        }

        async fn closed(&self) -> String {
            std::future::pending().await
        }

        fn pid(&self) -> u32 {
            1
        }

        async fn release(self) -> Result<(Value, Released), String> {
            Err("unused".into())
        }

        fn adopt(
            _launch: &ChatLaunch,
            _sink: Sink,
            _state: Value,
            _agent: (Process, Writer, Lines),
        ) -> Result<Self, String> {
            Err("unused".into())
        }

        fn responder(&self, _reply: Self::Reply) -> Respond {
            Box::new(|_| {})
        }
    }

    #[tokio::test]
    async fn steered_second_message_with_shown_stays_visible_in_order_without_duplicates() {
        let launch = ChatLaunch {
            agent_id: "agent-steer".to_owned(),
            provider: "antigravity".to_owned(),
            program: std::path::PathBuf::from("agy"),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            cwd: std::path::PathBuf::from("/tmp"),
            permission_mode: PermissionMode::Bypass,
            model: None,
            model_provider: None,
            effort: None,
            resume_id: None,
            mcp_servers: Vec::new(),
            account: None,
            fallbacks: Vec::new(),
        };
        let (chat, mut rx) = Chat::for_test(launch.clone(), false);
        let chat_run = chat.clone();
        let handle = tokio::spawn(async move {
            run::<SlowSteerBackend>(
                chat_run,
                launch,
                &mut rx,
                Begin::Start {
                    rebind: None,
                    notice: None,
                },
            )
            .await
        });

        let _ = chat.send(ChatCommand::Prompt {
            message_id: Some("m1".to_owned()),
            text: "first message".to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: false,
            whose: Whose::PERSON,
        });

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if chat.prompted() && chat.can_steer() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("first turn active and steerable");

        chat.record_prompt(None, "second message", &[], &[], Whose::PERSON);
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        let _ = chat.send(ChatCommand::Steer {
            text: "second message".to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: true,
            whose: Whose::PERSON,
            reply: reply_tx,
        });

        let prompt_texts = |chat: &Chat| -> Vec<String> { chat.feed.persons_words(10_000, 1_000) };
        assert_eq!(prompt_texts(&chat), vec!["first message", "second message"]);

        let _ = chat.send(ChatCommand::Cancel);
        let steered = tokio::time::timeout(std::time::Duration::from_secs(2), reply_rx)
            .await
            .expect("steer replied")
            .expect("oneshot ok")
            .expect("steer ok");
        assert_eq!(steered, Steered::Injected);
        assert_eq!(prompt_texts(&chat), vec!["first message", "second message"]);

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if !chat.prompted() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("first turn ended");

        chat.record_prompt(None, "third after turn end", &[], &[], Whose::PERSON);
        let (reply2_tx, reply2_rx) = tokio::sync::oneshot::channel();
        let _ = chat.send(ChatCommand::Steer {
            text: "third after turn end".to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: true,
            whose: Whose::PERSON,
            reply: reply2_tx,
        });
        let steered2 = tokio::time::timeout(std::time::Duration::from_secs(2), reply2_rx)
            .await
            .expect("second steer replied")
            .expect("oneshot ok")
            .expect("steer ok");
        assert_eq!(steered2, Steered::PromptRequired);

        let _ = chat.send(ChatCommand::Prompt {
            message_id: Some("m3".to_owned()),
            text: "third after turn end".to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: true,
            whose: Whose::PERSON,
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if chat.prompted() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("fallback prompt started new turn");
        assert_eq!(
            prompt_texts(&chat),
            vec!["first message", "second message", "third after turn end"]
        );

        handle.abort();
    }
}
