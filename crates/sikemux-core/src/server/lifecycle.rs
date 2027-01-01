//! When the core puts a chat to sleep and wakes it, and starts a terminal
//! agent again. A chat sleeps once it has been idle for a while, on screen or
//! not, and off screen the oldest go first when more than a few sit idle. A
//! message, a trigger or the person's first key wakes it on its saved session.
//! A chat at work, one waiting to send again a turn the network cut short, or
//! one the person keeps alive, is never put to sleep. One the person is writing
//! in, or started and has not read the last answer of, sleeps only once more
//! than a few sit idle off screen. A terminal agent that
//! crashes comes back on its saved session below its last screen, unless it
//! crashes again at once.

use crate::server::activity::ActivityCore;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::serving::ServeCore;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use sikemux_process::clock::epoch_ms;
use sikemux_process::memory_pressure::Pressure;
use sikemux_process::sync::Locked;
use tokio::sync::Notify;

use sikemux_wire::protocol::{AgentState, Continuation, SessionId};

use super::agent::AgentActivity;
use super::connection::ClientId;
use super::{launching, session, Core, CoreResult};

/// How long a chat stays idle before it sleeps. Over half of all replies come within it, and a
/// later one loses nothing: the person's first key wakes the chat and its cache holds on resume.
const IDLE_SLEEP_MS: u64 = 2 * 60_000;
/// How long an untracked remote worker (`host-projects`) stays warm before sleeping on its
/// saved session, so quick follow-ups stay instant without lingering for hours.
const UNTRACKED_IDLE_SLEEP_MS: u64 = 10 * 60_000;
/// Max time an idle resumable chat stays resident on `<= 8 GiB` hosts or under memory pressure,
/// even when unread or on screen, as long as nothing is drafted in it.
const LOW_RAM_IDLE_EVICT_MS: u64 = 10 * 60_000;
const LOW_RAM_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// How many idle chats nobody looks at stay awake, so the ones switched
/// back to most come back at once.
const MAX_WARM: usize = 3;
const CHECK_EVERY: Duration = Duration::from_secs(30);
/// How long a new chat's agent runs with nothing sent before it sleeps until the person writes.
const UNSENT_SLEEP: Duration = Duration::from_secs(5 * 60);
/// A terminal agent that dies this soon after it was started again is in a
/// crash loop, and the person decides what next.
const RESUME_WINDOW: Duration = Duration::from_secs(30);
/// The person's Ctrl-C and Ctrl-\, which a CLI quitting on them reports as
/// SIGINT and SIGQUIT, or exits with 128 plus their number.
const PERSON_SIGNALS: [u32; 2] = [2, 3];
const SIGNAL_EXIT_BASE: u32 = 128;

#[derive(Default)]
pub(crate) struct Lifecycle {
    /// Agents starting, so two callers starting one start it once.
    starting: Mutex<HashSet<String>>,
    /// An agent stopped starting, whether it started or failed.
    started: Notify,
    /// When each terminal agent was last started again after a crash.
    resumed: Mutex<HashMap<String, Instant>>,
    /// New chats started before their first message, by the client that opened them.
    started_early: Mutex<HashMap<String, ClientId>>,
}

/// Holds an agent's place among those starting until it is dropped.
struct Starting<'a> {
    lifecycle: &'a Lifecycle,
    agent_id: String,
}

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        self.lifecycle.starting.locked().remove(&self.agent_id);
        self.lifecycle.started.notify_waiters();
    }
}

impl Lifecycle {
    fn claim(&self, agent_id: &str) -> Option<Starting<'_>> {
        let mut starting = self.starting.locked();
        starting.insert(agent_id.to_owned()).then(|| Starting {
            lifecycle: self,
            agent_id: agent_id.to_owned(),
        })
    }
}

/// Starts the agent with `start` unless `running` finds it running already,
/// waiting out another caller starting it, and answers what runs.
pub(crate) async fn start_once<T, Started>(
    core: &Core,
    agent_id: &str,
    running: impl Fn() -> Option<T>,
    start: impl FnOnce() -> Started,
) -> CoreResult<T>
where
    Started: Future<Output = CoreResult<T>>,
{
    loop {
        if let Some(running) = running() {
            return Ok(running);
        }
        let started = core.lifecycle().started.notified();
        if let Some(_starting) = core.lifecycle().claim(agent_id) {
            return match running() {
                Some(running) => Ok(running),
                None => start().await,
            };
        }
        started.await;
    }
}

/// Starts the agent's chat as its record says unless it runs already or
/// another client is starting it, and answers once it runs.
pub(crate) async fn ensure_running(
    core: &Arc<Core>,
    agent_id: &str,
    waits_for_person: bool,
) -> CoreResult<()> {
    start_once(
        core,
        agent_id,
        || core.chats().get(agent_id).map(drop),
        || async {
            launching::start_agent(core, None, agent_id, waits_for_person)
                .await
                .map(drop)
        },
    )
    .await
}

/// Puts the agent's chat to sleep unless something in it is still running,
/// keeping how it ran so it wakes on its saved conversation. Answers whether
/// it is asleep now.
pub(crate) fn sleep(core: &Core, agent_id: &str) -> bool {
    let chat = core.chats().get(agent_id);
    if let Some(chat) = &chat {
        core.workspaces()
            .note_stopping(chat.agent_id(), chat.current_now());
    }
    let stopped = core.chats().stop_if_idle(agent_id);
    if let Some(chat) = chat.filter(|_| stopped) {
        super::chief::chat_rested(core, agent_id, chat.feed.id());
        core.workspaces().set_asleep(agent_id, true);
        core.note_agent_asleep(agent_id);
    }
    stopped
}

/// Starts the agent of a chat the person opened or began writing in, and puts it to sleep again
/// should it sit there with nothing sent and an empty draft, so an abandoned new chat holds no
/// process. The same goes once the client that opened it leaves, as when the app quits. Their
/// next key starts it again.
pub(crate) fn began_writing(core: &Arc<Core>, client: ClientId, agent_id: &str) {
    let starts = core
        .chats()
        .get(agent_id)
        .is_none_or(|chat| chat.unstarted());
    super::chat::composing(core, agent_id);
    if !starts {
        return;
    }
    (core.lifecycle().started_early.locked()).insert(agent_id.to_owned(), client);
    let (core, agent_id) = (core.clone(), agent_id.to_owned());
    sikemux_base::runtime::spawn_task(async move {
        loop {
            tokio::time::sleep(UNSENT_SLEEP).await;
            if sleep_if_unsent(&core, &agent_id) != Some(false) {
                core.lifecycle().started_early.locked().remove(&agent_id);
                return;
            }
        }
    });
}

/// Puts a new chat to sleep if nothing was sent or drafted in it. Answers whether it is asleep
/// now, or `None` once it is no longer a new chat that runs.
fn sleep_if_unsent(core: &Core, agent_id: &str) -> Option<bool> {
    let new = core
        .workspaces()
        .agent(agent_id)
        .is_some_and(|agent| agent.resume_id.is_none());
    if !new || core.chats().get(agent_id).is_none() {
        return None;
    }
    let drafted =
        (core.drafts().chat_draft(agent_id)).is_some_and(|draft| !draft.text.trim().is_empty());
    Some(!drafted && sleep(core, agent_id))
}

/// Puts every chat to sleep at the person's word to stop everything, ending
/// its agent and any turn it was in, so each stays listed asleep on its saved
/// conversation, here and in the next core. Every agent is held asleep until
/// the person, or an agent they set going again, opens or writes to it, so mail
/// sent as things stop wakes none.
pub(crate) fn sleep_all(core: &Core) {
    core.workspaces().hold_all();
    for chat in core.chats().stop_all() {
        core.workspaces()
            .note_stopping(chat.agent_id(), chat.current_now());
        core.chats().rest(&chat);
        super::chief::chat_rested(core, chat.agent_id(), chat.feed.id());
        core.workspaces().set_asleep(chat.agent_id(), true);
    }
    super::part::Part::flush(core.workspaces());
}

/// Puts the agent to sleep at the person's word: a chat as [`sleep`] does, and
/// a terminal agent by ending its terminal, to start again on its saved
/// session when next shown.
pub(crate) fn sleep_agent(core: &Core, agent_id: &str) -> CoreResult<()> {
    let agent = core.workspaces().agent_or_gone(agent_id)?;
    if core.chats().get(agent_id).is_some() {
        return match sleep(core, agent_id) {
            true => Ok(()),
            false => Err("the agent is at work; it can sleep once its turn ends".into()),
        };
    }
    let Some(terminal) = agent.pty_id.and_then(|pty| core.session(pty)) else {
        return Ok(());
    };
    if agent.resume_id.is_none() {
        return Err("this agent has no saved session to wake on".into());
    }
    if terminal.agent.as_ref().is_some_and(AgentActivity::busy) {
        return Err("the agent is at work; it can sleep once its turn ends".into());
    }
    session::kill(core, &terminal);
    core.workspaces().edit_agent(agent_id, |agent| {
        agent.pty_id = None;
        agent.asleep = true;
    })?;
    core.note_agent_asleep(agent_id);
    Ok(())
}

/// Whether a terminal agent's process ended the way a crash does, rather than
/// by the person quitting it, Sikemux stopping it, or a program that cannot run.
fn crashed(code: Option<u32>, signal: Option<&str>, killed: bool) -> bool {
    if killed {
        return false;
    }
    if let Some(signal) = signal {
        return !signal_number(signal).is_some_and(|number| PERSON_SIGNALS.contains(&number));
    }
    match code {
        None => true,
        Some(0 | 126 | 127) => false,
        Some(code) => {
            !(code > SIGNAL_EXIT_BASE && PERSON_SIGNALS.contains(&(code - SIGNAL_EXIT_BASE)))
        }
    }
}

/// macOS names a signal "Interrupt: 2", Linux "Interrupt".
fn signal_number(signal: &str) -> Option<u32> {
    let trailing = signal.rsplit([' ', ':']).next()?.trim();
    trailing
        .parse()
        .ok()
        .or(match signal.split(':').next()?.trim() {
            "Interrupt" => Some(2),
            "Quit" => Some(3),
            _ => None,
        })
}

/// Starts a terminal agent whose terminal crashed again on its saved session,
/// below the screen it left.
pub(crate) fn terminal_exited(
    core: &Core,
    pty: SessionId,
    agent_id: &str,
    code: Option<u32>,
    signal: Option<&str>,
    killed: bool,
) {
    let Some(agent) = core.workspaces().agent(agent_id) else {
        return;
    };
    let resumable = agent.pty_id == Some(pty) && agent.resume_id.is_some() && !agent.asleep;
    if !resumable || !crashed(code, signal, killed) {
        return;
    }
    let now = Instant::now();
    let mut resumed = core.lifecycle().resumed.locked();
    resumed.retain(|_, at| now.duration_since(*at) < RESUME_WINDOW);
    if resumed.insert(agent_id.to_owned(), now).is_some() {
        return;
    }
    drop(resumed);
    let (Some(core), agent_id) = (core.arc(), agent_id.to_owned()) else {
        return;
    };
    let label = crate::agent_catalog::agent(&agent.provider)
        .map_or(agent.provider.as_str(), |entry| entry.label);
    let continues = Continuation {
        session: pty,
        note: format!("— Resuming {label} —"),
    };
    let spawn_core = core.clone();
    spawn_core.spawn(async move {
        if let Err(error) = launching::start_terminal(
            &core,
            &agent_id,
            super::spare::opening_size(&core),
            Some(continues),
        )
        .await
        {
            eprintln!("sikemux core: {agent_id} did not start again: {error}");
        }
    });
}

/// Settles the terminal agents whose terminal did not outlive the last core:
/// one with a saved session starts again on it when shown, and one without
/// has nothing left to show.
fn settle_terminals(core: &Core) {
    let gone: Vec<_> = core
        .workspaces()
        .agent_ids()
        .into_iter()
        .filter_map(|agent_id| core.workspaces().agent(&agent_id))
        .filter(|agent| agent.pty_id.is_some_and(|pty| core.session(pty).is_none()))
        .collect();
    let mut closed = Vec::new();
    for agent in gone {
        if agent.resume_id.is_some() {
            let _ = core
                .workspaces()
                .edit_agent(&agent.id, |agent| agent.pty_id = None);
        } else {
            closed.push(agent.id);
        }
    }
    if !closed.is_empty() {
        super::workspace::close_gone(core, &closed);
    }
}

/// Puts every idle chat to sleep now, on screen or not, but those the person
/// keeps alive. Answers how many slept.
pub(crate) fn sleep_idle(core: &Core) -> usize {
    core.chats()
        .ids()
        .into_iter()
        .filter(|agent_id| kept(core, agent_id) && idle(core, agent_id))
        .filter(|agent_id| sleep(core, agent_id))
        .count()
}

/// Gently puts up to `limit` oldest off-screen reloadable idle chats to sleep when RAM is tight.
pub(crate) fn sleep_oldest_idle(core: &Core, limit: usize) -> usize {
    if limit == 0 {
        return 0;
    }
    let mut candidates: Vec<(u64, String)> = core
        .chats()
        .ids()
        .into_iter()
        .filter(|agent_id| {
            may_sleep(core, agent_id) && !core.seen().viewed(agent_id) && left_alone(core, agent_id)
        })
        .map(|agent_id| {
            let quiet = core.seen().quiet_since(&agent_id).unwrap_or(0);
            (quiet, agent_id)
        })
        .collect();
    candidates.sort();
    candidates
        .into_iter()
        .take(limit)
        .filter(|(_, agent_id)| sleep(core, agent_id))
        .count()
}

/// Puts to sleep the chats that have sat idle off every screen long enough.
pub(crate) async fn serve(core: Arc<Core>) {
    settle_terminals(&core);
    let began = epoch_ms();
    let mut ticker = tokio::time::interval(CHECK_EVERY);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await;
    loop {
        ticker.tick().await;
        let now = epoch_ms();
        super::chat::cap::compact_idle(&core, now);
        super::chat::cap::tell_expired(&core, now);
        for agent_id in due(&core, began, now) {
            if !super::chat::cap::compact_before_sleep(&core, &agent_id, now) {
                sleep(&core, &agent_id);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SleepPolicy {
    max_warm: usize,
    idle_ms: u64,
    untracked_idle_ms: u64,
    pressure_evict_ms: Option<u64>,
}

fn sleep_policy(total_ram_bytes: Option<u64>, pressure: Option<Pressure>) -> SleepPolicy {
    let low_ram = total_ram_bytes.is_some_and(|ram| ram > 0 && ram <= LOW_RAM_BYTES);
    match pressure {
        Some(Pressure::Critical) => SleepPolicy {
            max_warm: 0,
            idle_ms: IDLE_SLEEP_MS,
            untracked_idle_ms: IDLE_SLEEP_MS,
            pressure_evict_ms: Some(IDLE_SLEEP_MS),
        },
        Some(Pressure::Warn) => SleepPolicy {
            max_warm: 1,
            idle_ms: IDLE_SLEEP_MS,
            untracked_idle_ms: IDLE_SLEEP_MS,
            pressure_evict_ms: Some(LOW_RAM_IDLE_EVICT_MS),
        },
        _ if low_ram => SleepPolicy {
            max_warm: 1,
            idle_ms: IDLE_SLEEP_MS,
            untracked_idle_ms: UNTRACKED_IDLE_SLEEP_MS,
            pressure_evict_ms: Some(LOW_RAM_IDLE_EVICT_MS),
        },
        _ => SleepPolicy {
            max_warm: MAX_WARM,
            idle_ms: IDLE_SLEEP_MS,
            untracked_idle_ms: UNTRACKED_IDLE_SLEEP_MS,
            pressure_evict_ms: None,
        },
    }
}

fn should_sleep_idle(
    policy: SleepPolicy,
    idle_for_ms: u64,
    tracked: bool,
    left_alone: bool,
    drafted: bool,
) -> bool {
    if !tracked {
        return idle_for_ms >= policy.untracked_idle_ms;
    }
    (idle_for_ms >= policy.idle_ms && left_alone)
        || (policy
            .pressure_evict_ms
            .is_some_and(|limit| idle_for_ms >= limit)
            && !drafted)
}

fn host_total_ram() -> Option<u64> {
    static TOTAL_RAM: OnceLock<Option<u64>> = OnceLock::new();
    *TOTAL_RAM.get_or_init(|| sikemux_process::machine::memory().map(|mem| mem.total))
}

/// The chats to sleep now: every one idle past its threshold, and the
/// oldest beyond `policy.max_warm` of the rest no client has on screen.
fn due(core: &Core, began: u64, now: u64) -> Vec<String> {
    let policy = sleep_policy(host_total_ram(), core.host_watch().memory_pressure());
    let mut stale = Vec::new();
    let mut off_screen: Vec<(u64, String)> = Vec::new();
    for agent_id in core.chats().ids() {
        if !may_sleep(core, &agent_id) {
            continue;
        }
        let quiet = core
            .seen()
            .quiet_since(&agent_id)
            .unwrap_or(began)
            .max(began);
        let idle_for = now.saturating_sub(quiet);
        let tracked = core.workspaces().agent(&agent_id).is_some();
        let drafted = core
            .drafts()
            .chat_draft(&agent_id)
            .is_some_and(|draft| !draft.text.trim().is_empty());
        if should_sleep_idle(
            policy,
            idle_for,
            tracked,
            left_alone(core, &agent_id),
            drafted,
        ) {
            stale.push(agent_id);
        } else if !core.seen().viewed(&agent_id) {
            off_screen.push((quiet, agent_id));
        }
    }
    off_screen.sort();
    let beyond_warm = off_screen.len().saturating_sub(policy.max_warm);
    stale.extend(
        off_screen
            .into_iter()
            .take(beyond_warm)
            .map(|(_, agent_id)| agent_id),
    );
    stale
}

/// Whether the chat has a resumable conversation and is allowed to sleep: workspace agents
/// respect `keep_alive`, while untracked remote `host-projects` workers sleep once they hold a
/// valid session id to resume on.
fn resumable_session(core: &Core, agent_id: &str) -> bool {
    if let Some(agent) = core.workspaces().agent(agent_id) {
        return !agent.keep_alive && agent.resume_id.is_some();
    }
    core.chats().get(agent_id).is_some_and(|chat| {
        if chat.current_now().resume_id.is_some() {
            return true;
        }
        let kind = crate::agent_catalog::AgentKind::from_name(chat.provider());
        chat.feed
            .start()
            .is_some_and(|start| crate::sessions::is_session_id(kind, &start.session_id))
    })
}

/// Whether the chat could sleep now: the person does not keep it alive, it has a
/// conversation to wake on, and nothing in it is currently busy.
fn may_sleep(core: &Core, agent_id: &str) -> bool {
    resumable_session(core, agent_id)
        && idle(core, agent_id)
        && !super::chat::cap::holds_awake(core, agent_id, epoch_ms())
}

/// Whether the person has left the chat alone, so its idle time may put it to sleep: nothing is
/// drafted in it, and they have read its last answer if they started it. Past the warm few off
/// screen it sleeps either way.
fn left_alone(core: &Core, agent_id: &str) -> bool {
    let drafted =
        (core.drafts().chat_draft(agent_id)).is_some_and(|draft| !draft.text.trim().is_empty());
    let started_by_person = core
        .workspaces()
        .agent(agent_id)
        .is_some_and(|agent| agent.lead.is_none());
    !drafted && !(started_by_person && core.seen().unread(agent_id))
}

fn kept(core: &Core, agent_id: &str) -> bool {
    core.workspaces()
        .agent(agent_id)
        .is_none_or(|agent| !agent.keep_alive)
}

/// A chat waking from sleep reads as idle while it starts, since it keeps the feed it slept with,
/// so only a ready one counts. One with a background task still running is not idle, as sleep
/// would end the task with the agent, one whose agent cannot load its conversation again
/// would wake on a new one, one whose failed turn waits to be sent again would lose it, and one
/// with mail or a queued turn waiting for it is about to run again.
fn idle(core: &Core, agent_id: &str) -> bool {
    !core.harness().mailbox.has_pending(agent_id)
        && core.chats().get(agent_id).is_some_and(|chat| {
            chat.is_ready()
                && chat.reloadable.load(Ordering::Acquire)
                && !chat.offline_failed.load(Ordering::Acquire)
                && !chat.retry_waits.load(Ordering::Acquire)
                && !chat.message_waiting()
                && chat.state_now() == AgentState::Idle
                && chat.feed.running_tasks() == 0
                && !chat.feed.has_queued()
        })
}

impl super::part::Part for Lifecycle {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        vec![sikemux_base::runtime::spawn_task(serve(core.clone()))]
    }

    fn client_gone(&self, core: &Arc<Core>, client: ClientId) {
        let opened: Vec<String> = {
            let mut started_early = self.started_early.locked();
            let opened = started_early
                .iter()
                .filter(|(_, opener)| **opener == client)
                .map(|(agent_id, _)| agent_id.clone())
                .collect();
            started_early.retain(|_, opener| *opener != client);
            opened
        };
        for agent_id in opened {
            sleep_if_unsent(core, &agent_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::crashed;

    #[test]
    fn the_person_quitting_is_no_crash() {
        assert!(!crashed(Some(0), None, false));
        for signal in ["Interrupt: 2", "Interrupt", "Quit: 3"] {
            assert!(!crashed(Some(1), Some(signal), false), "{signal}");
        }
        assert!(!crashed(Some(130), None, false));
        assert!(!crashed(Some(131), None, false));
    }

    #[test]
    fn any_other_signal_or_failing_code_is_a_crash() {
        for signal in [
            "Killed: 9",
            "Segmentation fault: 11",
            "Abort trap: 6",
            "Terminated: 15",
            "Hangup",
        ] {
            assert!(crashed(Some(1), Some(signal), false), "{signal}");
        }
        for code in [1, 2, 101, 129, 137, 139, 143] {
            assert!(crashed(Some(code), None, false), "{code}");
        }
        assert!(crashed(None, None, false));
    }

    #[test]
    fn a_cli_the_shell_could_not_run_or_one_sikemux_stopped_is_no_crash() {
        assert!(!crashed(Some(126), None, false));
        assert!(!crashed(Some(127), None, false));
        assert!(!crashed(Some(1), Some("Hangup"), true));
        assert!(!crashed(Some(143), None, true));
    }

    #[test]
    fn sleep_policy_evicts_idle_chats_and_remote_workers_on_low_ram_or_pressure() {
        use super::{
            should_sleep_idle, sleep_policy, IDLE_SLEEP_MS, LOW_RAM_IDLE_EVICT_MS, MAX_WARM,
            UNTRACKED_IDLE_SLEEP_MS,
        };
        use sikemux_process::memory_pressure::Pressure;

        const GIB: u64 = 1 << 30;
        let temple = sleep_policy(Some(7_886_422_016), Some(Pressure::Normal));
        assert_eq!(temple.max_warm, 1);
        assert_eq!(temple.pressure_evict_ms, Some(LOW_RAM_IDLE_EVICT_MS));
        // Untracked host-projects workers stay warm briefly, then evict at 10 min on temple.
        assert!(!should_sleep_idle(
            temple,
            UNTRACKED_IDLE_SLEEP_MS - 1,
            false,
            true,
            false
        ));
        assert!(should_sleep_idle(
            temple,
            UNTRACKED_IDLE_SLEEP_MS,
            false,
            true,
            false
        ));
        // Unread tracked chats evict after 10 min on <=8 GiB unless a draft is in progress.
        assert!(!should_sleep_idle(
            temple,
            IDLE_SLEEP_MS,
            true,
            false,
            false
        ));
        assert!(should_sleep_idle(
            temple,
            LOW_RAM_IDLE_EVICT_MS,
            true,
            false,
            false
        ));
        assert!(!should_sleep_idle(
            temple,
            LOW_RAM_IDLE_EVICT_MS,
            true,
            false,
            true
        ));

        // Warn pressure evicts untracked remote workers after 2 min even on >8 GiB hosts.
        let warn = sleep_policy(Some(32 * GIB), Some(Pressure::Warn));
        assert_eq!(warn.max_warm, 1);
        assert!(should_sleep_idle(warn, IDLE_SLEEP_MS, false, true, false));

        // Critical pressure keeps zero warm chats and evicts idle ones at 2 min.
        let critical = sleep_policy(Some(32 * GIB), Some(Pressure::Critical));
        assert_eq!(critical.max_warm, 0);
        assert!(should_sleep_idle(
            critical,
            IDLE_SLEEP_MS,
            true,
            false,
            false
        ));

        // Normal >8 GiB hosts keep MAX_WARM and never pressure-evict unread chats.
        let normal = sleep_policy(Some(32 * GIB), Some(Pressure::Normal));
        assert_eq!(normal.max_warm, MAX_WARM);
        assert_eq!(normal.pressure_evict_ms, None);
        assert!(!should_sleep_idle(
            normal,
            LOW_RAM_IDLE_EVICT_MS,
            true,
            false,
            false
        ));
        assert!(should_sleep_idle(
            normal,
            UNTRACKED_IDLE_SLEEP_MS,
            false,
            true,
            false
        ));
    }
}
