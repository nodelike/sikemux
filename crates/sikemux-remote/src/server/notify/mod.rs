//! Tells the app's window, and paired phones through the account's push
//! service, when an agent or anything else in the inbox needs the person,
//! an agent finishes a long turn or runs into a problem, a goal moves, or when
//! a device asks to pair. Each phone chose what it hears about and gave this
//! host a key to seal it with (see [`crate::push`]); the host decides
//! everything else, since it knows most.

pub mod activity;
pub mod goals;
pub mod presence;
impl crate::server::part::Part for Notifier {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        vec![sikemux_base::runtime::spawn_task(run(core.clone()))]
    }
}

use crate::server::changed::ChangedCore;
use crate::server::chat_state::ChatParts;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeCore;
use crate::server::serving::ServeParts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use tokio::sync::{mpsc, Notify};

use crate::accounts::live::Push;
use crate::accounts::protocol::PushKind;
use crate::push::{self, MAX_PLAINTEXT};
use crate::text::clipped_line;
use sikemux_view::calls::PersonCall;
use sikemux_view::chat::GuestMessage;
use sikemux_view::inbox::{InboxItem, InboxKind};
use sikemux_view::push::{
    NotificationCard, NotificationCategory, NotificationKind, NotificationOption,
};
use sikemux_wire::protocol::{
    AgentState, Attention, Event, NotifyPrefs, NotifyWhen, PendingDevice,
};

pub use activity::live_activity;
pub use goals::GoalMoved;
pub use presence::{Presence, SystemPresence};

use super::access::{self, Needs, Peer};
use super::changed::What;
use super::remote::NotifyTarget;
use super::Core;

/// How often the host looks whether the person left, to send what waited
/// for that.
const TICK: Duration = Duration::from_secs(15);
/// How long the inbox may keep moving before the host looks at what it needs
/// the person for, so a burst of changes is looked at once.
const INBOX_GATHER: Duration = Duration::from_secs(1);
const FINISHED_AFTER_MS: u64 = 30_000;
const FINISHED_GAP_MS: u64 = 5 * 60_000;
const PROBLEM_GAP_MS: u64 = 60_000;
pub const PERMISSION_LIFE_MS: u64 = 60 * 60_000;
const INPUT_LIFE_MS: u64 = 30 * 60_000;
pub const FINISHED_LIFE_MS: u64 = 2 * 60_000;
/// How long the card saying how CI ended stays up.
const CI_LIFE_MS: u64 = 30 * 60_000;
/// What a card saying how CI ended is named by: the run, so agents waiting on one share it.
const CI_CARD: &str = "ci|";
/// How long one end of a run is told once, however many agents waited on it. A later end of the
/// same run, as a rerun's, is told again.
const CI_SHARED_MS: u64 = 2 * 60_000;
const PROBLEM_LIFE_MS: u64 = 10 * 60_000;
const CLEAR_LIFE_MS: u64 = 60 * 60_000;
const MAX_TITLE_CHARS: usize = 100;
const MAX_BODY_CHARS: usize = 180;
const MAX_DETAIL_CHARS: usize = 120;
const MAX_OPTION_ID: usize = 128;

/// How the CI an agent waited on ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CiEnded {
    Passed,
    Failed,
    Stopped,
    NeverStarted,
    /// It was looked at too many times without an answer.
    Unread,
}

/// Something that happened on this host that a phone may want to hear of.
#[derive(Clone, Debug)]
pub enum Signal {
    Attention(Box<Attention>),
    Cleared {
        id: String,
        agent_id: String,
    },
    AgentState {
        agent_id: String,
        state: AgentState,
    },
    TurnStarted {
        agent_id: String,
    },
    TurnCompleted {
        agent_id: String,
        cancelled: bool,
    },
    Problem {
        agent_id: String,
        message: String,
    },
    /// The CI an agent ended its turn waiting on ended, under the title it gave the wait.
    CiEnded {
        agent_id: String,
        /// The run or commit it was on, which every agent waiting on it shares.
        run: String,
        what: String,
        how: CiEnded,
    },
    Question {
        id: String,
        agent_id: String,
        name: String,
        text: String,
        at: u64,
    },
    QuestionCleared {
        id: String,
        agent_id: String,
    },
    /// A viewer of the chat's share link wrote it a message, which waits for the person.
    Guest {
        agent_id: String,
        guest: GuestMessage,
    },
    GuestCleared {
        agent_id: String,
        id: String,
    },
    Pairing {
        server_id: String,
        device: PendingDevice,
    },
    PairingSettled {
        server_id: String,
        id: String,
    },
    /// An agent's work landed on its project's main line.
    Landed {
        agent_id: String,
    },
    /// Sikemux merged a pull request for an agent.
    Merged {
        agent_id: String,
    },
}

/// A moment of an agent's work a theme may celebrate in its pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feat {
    Landed,
    ChecksPassed,
    Merged,
}

/// The latest feat on this host, and how many there have been since the core started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Achieved {
    pub agent_id: String,
    pub feat: Feat,
    pub at: u64,
    pub count: u64,
    /// No merge before it in the last 30 s took the room for a show.
    pub roomy: bool,
}

/// A question waiting on the person, as a phone is told of it.
#[derive(Clone, Debug)]
struct Asked {
    name: String,
    text: String,
    at: u64,
}

#[derive(Default)]
pub struct Notifier {
    signals: Mutex<Option<mpsc::UnboundedSender<Signal>>>,
    /// Something the inbox is made from may have changed.
    inbox_moved: Notify,
    /// A goal moved, and what it did is gathered in `state`.
    goals_moved: Notify,
    state: Mutex<State>,
    presence: Mutex<Option<Arc<dyn Presence>>>,
}

#[derive(Default)]
struct State {
    away: bool,
    /// When the person last went away.
    left_at: Option<u64>,
    /// When they came back from that, unless they are still away.
    back_at: Option<u64>,
    /// Cards a phone was sent and that are still showing, by phone and card.
    alerted: HashSet<(String, String)>,
    turns: HashMap<String, u64>,
    finished: HashMap<(String, String), u64>,
    problems: HashMap<(String, String), u64>,
    waiting_for_input: HashSet<String>,
    /// When each phone was last told how a run's CI ended, by phone and card.
    ci_told: HashMap<(String, String), u64>,
    /// Permission requests still waiting, by agent and request.
    pending: HashMap<(String, String), Attention>,
    /// Agents' questions still waiting on the person, by agent and question.
    questions: HashMap<(String, String), Asked>,
    /// Questions whose phone push was deferred by quiet hours or Decision Deck schedule.
    deferred_questions: HashSet<(String, String)>,
    /// Inbox entries whose phone push was deferred by quiet hours or Decision Deck schedule.
    deferred_inbox: HashSet<String>,
    /// Guest notifications deferred during quiet hours, by agent and guest message id.
    deferred_guests: HashMap<(String, String), Draft>,
    /// What each inbox item that needs the person told them, by item; none
    /// until the inbox was first looked at, which tells of nothing.
    inbox: Option<HashMap<String, Draft>>,
    /// How goals moved since the person was last told, by project and goal.
    goals: goals::Gathered,
    /// What each phone's Live Activity was last sent, by `(server_id, phone)`.
    activities: HashMap<(String, String), activity::Sent>,
    achieved: Option<Achieved>,
    roomy_at: Option<u64>,
}

impl Notifier {
    /// Hands `signal` to the notifier's task. Dropped when it is not running.
    pub fn send(&self, signal: Signal) {
        if let Some(signals) = self.signals.locked().as_ref() {
            let _ = signals.send(signal);
        }
    }

    fn presence(&self) -> Arc<dyn Presence> {
        let mut presence = self.presence.locked();
        presence
            .get_or_insert_with(|| Arc::new(SystemPresence))
            .clone()
    }

    /// Something the inbox is made from may have changed, so what it needs the
    /// person for is looked at again soon.
    pub fn inbox_moved(&self) {
        self.inbox_moved.notify_one();
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn set_presence(&self, presence: Arc<dyn Presence>) {
        *self.presence.locked() = Some(presence);
    }

    /// When the person last went away, when they came back unless they are still away, and
    /// whether they still are.
    pub fn absence(&self) -> (Option<u64>, Option<u64>, bool) {
        let state = self.state.locked();
        (state.left_at, state.back_at, state.away)
    }

    pub fn achieved(&self) -> Option<Achieved> {
        self.state.locked().achieved.clone()
    }

    pub fn host_name(&self) -> String {
        super::host::known_name().unwrap_or_else(|| "your computer".into())
    }
}

/// Handles signals in order as they come, and watches for the person leaving.
pub async fn run(core: Arc<Core>) {
    let (signals, mut received) = mpsc::unbounded_channel();
    *core.notify().signals.locked() = Some(signals);
    let _ = sikemux_base::runtime::spawn_blocking_detached(|| {
        let _ = super::host::name();
    })
    .await;
    let mut ticker = tokio::time::interval(TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut inbox_due: Option<tokio::time::Instant> = None;
    let mut goals_due: Option<tokio::time::Instant> = None;
    loop {
        tokio::select! {
            signal = received.recv() => match signal {
                Some(signal) => {
                    noted(&core, away_now(&core).await, epoch_ms());
                    apply(&core, signal, epoch_ms());
                }
                None => return,
            },
            _ = ticker.tick() => {
                let now = epoch_ms();
                noted(&core, away_now(&core).await, now);
                release_deferred(&core, now);
                if activity::refresh_due(&core, now) {
                    activity::tell(&core, now);
                }
            }
            () = core.notify().inbox_moved.notified(), if inbox_due.is_none() => {
                inbox_due = Some(tokio::time::Instant::now() + INBOX_GATHER);
            }
            () = when(inbox_due) => {
                inbox_due = None;
                inbox(&core, epoch_ms());
            }
            () = core.notify().goals_moved.notified(), if goals_due.is_none() => {
                goals_due = Some(tokio::time::Instant::now() + goals::GATHER);
            }
            () = when(goals_due) => {
                goals_due = None;
                goals::tell(&core, epoch_ms());
            }
        }
    }
}

/// Waits until `due`; forever when nothing is due.
async fn when(due: Option<tokio::time::Instant>) {
    match due {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Asking macOS whether the screen is locked can take seconds the first time,
/// so it runs off the threads that serve connections.
async fn away_now(core: &Core) -> bool {
    let presence = core.notify().presence();
    sikemux_base::runtime::spawn_blocking(move || presence.away())
        .await
        .ok()
        .flatten()
        .unwrap_or(true)
}

#[cfg(any(test, feature = "testing"))]
pub fn look_around(core: &Core, now: u64) {
    noted(core, core.notify().presence().away().unwrap_or(true), now);
}

#[cfg(any(test, feature = "testing"))]
pub fn flush_deferred(core: &Core, now: u64) {
    release_deferred(core, now);
}

fn release_deferred(core: &Core, now: u64) {
    if (core.remote_above().attention_quiet_now)(core, now) {
        return;
    }
    let (has_deferred_inbox, deferred_questions, deferred_guests) = {
        let mut state = core.notify().state.locked();
        let has_deferred_inbox = !state.deferred_inbox.is_empty();
        let deferred_questions: Vec<((String, String), Asked)> = state
            .deferred_questions
            .iter()
            .filter_map(|key| {
                state
                    .questions
                    .get(key)
                    .cloned()
                    .map(|asked| (key.clone(), asked))
            })
            .collect();
        let deferred_guests: Vec<Draft> = state
            .deferred_guests
            .drain()
            .map(|(_, draft)| draft)
            .collect();
        (has_deferred_inbox, deferred_questions, deferred_guests)
    };
    if has_deferred_inbox {
        inbox(core, now);
    }
    for ((agent_id, id), asked) in deferred_questions {
        if let Some((draft, push_allowed)) = question(core, &agent_id, &id, &asked, now) {
            if push_allowed {
                core.notify()
                    .state
                    .locked()
                    .deferred_questions
                    .remove(&(agent_id, id));
                alert_all_with(core, &draft, now, true);
            }
        }
    }
    for draft in deferred_guests {
        alert_all_with(core, &draft, now, true);
    }
}

/// Notes whether the person is here, and once they leave, sends what waited
/// for that: permission requests and agents still waiting for input.
fn noted(core: &Core, away: bool, now: u64) {
    let left = {
        let mut state = core.notify().state.locked();
        let left = away && !state.away;
        if left {
            state.left_at = Some(now);
            state.back_at = None;
        } else if state.away && !away {
            state.back_at = Some(now);
        }
        state.away = away;
        left
    };
    if !left {
        return;
    }
    let pending: Vec<Attention> = core
        .notify()
        .state
        .locked()
        .pending
        .values()
        .cloned()
        .collect();
    for attention in pending {
        if let Some(draft) = permission(core, &attention) {
            alert_all(core, &draft, now);
        }
    }
    let questions: Vec<((String, String), Asked)> = core
        .notify()
        .state
        .locked()
        .questions
        .iter()
        .map(|(key, asked)| (key.clone(), asked.clone()))
        .collect();
    for ((agent_id, id), asked) in questions {
        if let Some((draft, push_allowed)) = question(core, &agent_id, &id, &asked, now) {
            alert_all_with(core, &draft, now, push_allowed);
        }
    }
    let waiting: Vec<String> = core
        .notify()
        .state
        .locked()
        .waiting_for_input
        .iter()
        .cloned()
        .collect();
    for agent_id in waiting {
        if let Some(draft) = needs_input(core, &agent_id, now) {
            alert_all(core, &draft, now);
        }
    }
    let told: Vec<Draft> = {
        let state = core.notify().state.locked();
        state
            .inbox
            .iter()
            .flat_map(HashMap::iter)
            .filter(|(id, _)| !state.deferred_inbox.contains(*id))
            .map(|(_, draft)| draft.clone())
            .collect()
    };
    for draft in told {
        alert_all(core, &draft, now);
    }
}

/// Something the person is told of once while it waits on them.
enum Told<'a> {
    Item(&'a InboxItem),
    /// A call nothing else tells of.
    Call(&'a PersonCall),
}

/// Tells of each inbox item that needs the person and was not there at the last
/// look, once, and takes each that no longer does off where it was told. What
/// the first look finds counts as told everywhere already, as it was before
/// the core started, so it is neither sent again nor left on a phone once over.
/// Nothing is looked at while nobody could be told.
fn inbox(core: &Core, now: u64) {
    activity::tell(core, now);
    let phones: Vec<String> = core
        .servers()
        .list()
        .into_iter()
        .filter_map(|server| {
            let server_id = server.server_id.to_string();
            server.remote.notify_targets().map(move |(_, targets)| {
                targets
                    .into_iter()
                    .map(move |target| recipient_key(&server_id, &target.device_id))
            })
        })
        .flatten()
        .collect();
    if !core.window().is_open() && phones.is_empty() {
        return;
    }
    let items = (core.remote_above().inbox_told)(core);
    let held = |call: &PersonCall| {
        (items.iter()).any(|item| item.hold.as_ref().is_some_and(|hold| hold.id == call.id))
    };
    let mut raised = (core.remote_above().person_calls_raised_open)(core);
    raised.retain(|call| !held(call));
    let told = (items.iter().map(|item| (item.id.clone(), Told::Item(item)))).chain(
        raised
            .iter()
            .map(|call| (format!("call|{}", call.id), Told::Call(call))),
    );
    let (fresh, gone) = {
        let mut state = core.notify().state.locked();
        let first = state.inbox.is_none();
        let before = state.inbox.take().unwrap_or_default();
        let mut kept = HashMap::new();
        let mut next_deferred = HashSet::new();
        let mut fresh = Vec::new();
        for (id, told) in told {
            let was_deferred = state.deferred_inbox.contains(&id);
            match before.get(&id) {
                Some(draft) if !was_deferred => {
                    kept.insert(id, draft.clone());
                }
                _ => {
                    let (draft, push_allowed) = match told {
                        Told::Item(item) => match needed(core, item, now, !was_deferred) {
                            Some(pair) => pair,
                            None => continue,
                        },
                        Told::Call(call) => match called(core, call, id.clone(), now) {
                            Some(pair) => pair,
                            None => continue,
                        },
                    };
                    if !push_allowed {
                        next_deferred.insert(id.clone());
                    }
                    if first {
                        for to in std::iter::once(APP).chain(phones.iter().map(String::as_str)) {
                            state.alerted.insert((to.to_owned(), draft.card.clone()));
                        }
                    } else if !was_deferred || push_allowed {
                        fresh.push((draft.clone(), push_allowed));
                    }
                    kept.insert(id, draft);
                }
            }
        }
        let gone: Vec<Draft> = before
            .into_iter()
            .filter(|(id, _)| !kept.contains_key(id))
            .map(|(_, draft)| draft)
            .collect();
        state.inbox = Some(kept);
        state.deferred_inbox = next_deferred;
        (fresh, gone)
    };
    for (draft, push_allowed) in fresh {
        alert_all_with(core, &draft, now, push_allowed);
    }
    for draft in gone {
        clear_all(core, &draft.agent_id, &draft.card, None, now);
    }
}

#[cfg(any(test, feature = "testing"))]
pub fn handle(core: &Core, signal: Signal, now: u64) {
    look_around(core, now);
    apply(core, signal, now);
}

fn apply(core: &Core, signal: Signal, now: u64) {
    match signal {
        Signal::Attention(attention) => {
            core.notify().state.locked().pending.insert(
                (attention.agent_id.clone(), attention.id.clone()),
                (*attention).clone(),
            );
            if let Some(draft) = permission(core, &attention) {
                alert_all(core, &draft, now);
            }
        }
        Signal::Cleared { id, agent_id } => {
            core.notify()
                .state
                .locked()
                .pending
                .remove(&(agent_id.clone(), id.clone()));
            clear_all(
                core,
                &agent_id,
                &permission_card(&agent_id, &id),
                Some(id),
                now,
            );
        }
        Signal::AgentState { agent_id, state } => {
            let was_waiting = {
                let mut notify = core.notify().state.locked();
                if state == AgentState::Blocked {
                    !notify.waiting_for_input.insert(agent_id.clone())
                } else {
                    notify.waiting_for_input.remove(&agent_id)
                }
            };
            if state == AgentState::Blocked && !was_waiting {
                if let Some(draft) = needs_input(core, &agent_id, now) {
                    alert_all(core, &draft, now);
                }
            } else if state != AgentState::Blocked && was_waiting {
                clear_all(core, &agent_id, &input_card(&agent_id), None, now);
            }
        }
        Signal::Question {
            id,
            agent_id,
            name,
            text,
            at,
        } => {
            let asked = Asked { name, text, at };
            core.notify()
                .state
                .locked()
                .questions
                .insert((agent_id.clone(), id.clone()), asked.clone());
            if let Some((draft, push_allowed)) = question(core, &agent_id, &id, &asked, now) {
                if !push_allowed {
                    core.notify()
                        .state
                        .locked()
                        .deferred_questions
                        .insert((agent_id.clone(), id.clone()));
                }
                alert_all_with(core, &draft, now, push_allowed);
            }
        }
        Signal::QuestionCleared { id, agent_id } => {
            let key = (agent_id.clone(), id.clone());
            {
                let mut state = core.notify().state.locked();
                state.questions.remove(&key);
                state.deferred_questions.remove(&key);
            }
            clear_all(core, &agent_id, &question_card(&agent_id, &id), None, now);
        }
        Signal::Guest { agent_id, guest } => {
            if let Some(draft) = guest_wrote(core, &agent_id, &guest) {
                let quiet = (core.remote_above().attention_quiet_now)(core, now);
                if quiet {
                    (core.remote_above().attention_note_quiet_held)(core);
                    core.notify()
                        .state
                        .locked()
                        .deferred_guests
                        .insert((agent_id.clone(), guest.id.clone()), draft.clone());
                }
                alert_all_with(core, &draft, now, !quiet);
            }
        }
        Signal::GuestCleared { agent_id, id } => {
            core.notify()
                .state
                .locked()
                .deferred_guests
                .remove(&(agent_id.clone(), id.clone()));
            clear_all(core, &agent_id, &guest_card(&agent_id, &id), None, now);
        }
        Signal::Pairing { server_id, device } => {
            alert_all(core, &pairing(core, &server_id, &device), now)
        }
        Signal::PairingSettled { server_id, id } => {
            clear_all_on(core, Some(&server_id), "", &pairing_card(&id), None, now)
        }
        Signal::TurnStarted { agent_id } => {
            core.notify().state.locked().turns.insert(agent_id, now);
        }
        Signal::TurnCompleted {
            agent_id,
            cancelled,
        } => {
            let started = core.notify().state.locked().turns.remove(&agent_id);
            let long =
                started.is_some_and(|started| now.saturating_sub(started) >= FINISHED_AFTER_MS);
            let asking = (core.remote_above().waits_on_answer)(core, &agent_id);
            let waits = (core.remote_above().turn_state_set_a_wake)(core, &agent_id);
            let said_nothing = || {
                (core.chats().get(&agent_id)).is_some_and(|chat| chat.feed.last_answer().is_none())
            };
            let quiet = (core.remote_above().attention_quiet_now)(core, now);
            let muted = (core.remote_above().attention_mute_completion_pushes)(core);
            if long && !cancelled && !asking && !waits && !said_nothing() && !muted {
                if quiet {
                    (core.remote_above().attention_note_quiet_held)(core);
                }
                if let Some(draft) = finished(core, &agent_id, now) {
                    alert_all_with(core, &draft, now, !quiet);
                }
            }
        }
        Signal::CiEnded {
            agent_id,
            run,
            what,
            how,
        } => {
            let mut push_allowed = true;
            if how == CiEnded::Passed {
                achieve(core, &agent_id, Feat::ChecksPassed, now);
                let quiet = (core.remote_above().attention_quiet_now)(core, now);
                let muted = (core.remote_above().attention_mute_completion_pushes)(core);
                if muted {
                    return;
                }
                if quiet {
                    (core.remote_above().attention_note_quiet_held)(core);
                    push_allowed = false;
                }
            }
            if let Some(draft) = ci_ended(core, &agent_id, &run, &what, how, now) {
                alert_all_with(core, &draft, now, push_allowed);
            }
        }
        Signal::Landed { agent_id } => achieve(core, &agent_id, Feat::Landed, now),
        Signal::Merged { agent_id } => achieve(core, &agent_id, Feat::Merged, now),
        Signal::Problem { agent_id, message } => {
            if core
                .notify()
                .state
                .locked()
                .waiting_for_input
                .remove(&agent_id)
            {
                clear_all(core, &agent_id, &input_card(&agent_id), None, now);
            }
            if let Some(draft) = problem(core, &agent_id, &message, now) {
                alert_all(core, &draft, now);
            }
        }
    }
}

/// How long after one merge's show another merge plays only one burst.
const SHOW_ROOM_MS: u64 = 30_000;

fn achieve(core: &Core, agent_id: &str, feat: Feat, now: u64) {
    {
        let mut state = core.notify().state.locked();
        let count = state.achieved.as_ref().map_or(0, |last| last.count) + 1;
        let roomy = feat == Feat::Merged
            && (state.roomy_at).is_none_or(|at| now.saturating_sub(at) >= SHOW_ROOM_MS);
        if roomy {
            state.roomy_at = Some(now);
        }
        state.achieved = Some(Achieved {
            agent_id: agent_id.to_owned(),
            feat,
            at: now,
            count,
            roomy,
        });
    }
    core.changed(What::View);
}

fn permission_card(agent_id: &str, request_id: &str) -> String {
    format!("permission|{agent_id}|{request_id}")
}

fn question_card(agent_id: &str, id: &str) -> String {
    format!("question|{agent_id}|{id}")
}

fn guest_card(agent_id: &str, id: &str) -> String {
    format!("guest|{agent_id}|{id}")
}

fn input_card(agent_id: &str) -> String {
    format!("input|{agent_id}")
}

fn inbox_card(id: &str) -> String {
    format!("inbox|{id}")
}

fn pairing_card(id: &str) -> String {
    format!("pairing|{id}")
}

/// A notification before it is addressed to a phone.
#[derive(Clone, Debug)]
struct Draft {
    kind: NotificationKind,
    card: String,
    /// The agent it opens.
    agent_id: String,
    /// The agent it comes from, whose mute keeps it quiet.
    from: String,
    /// A chat, rather than an agent in a terminal.
    chat: bool,
    provider: String,
    chat_title: Option<String>,
    title: String,
    body: String,
    detail: Option<String>,
    request_id: Option<String>,
    allow_option_id: Option<String>,
    reject_option_id: Option<String>,
    at: u64,
    expires_at: u64,
    call_id: Option<String>,
    options: Vec<NotificationOption>,
    /// Owning server for server-scoped notifications such as pairing requests.
    server_id: Option<String>,
}

/// What the person would call an agent and where it works.
struct Named {
    chat: bool,
    provider: String,
    /// Its name, or its CLI's for an agent without one.
    agent: String,
    title: Option<String>,
    project: Option<String>,
}

pub fn provider_name(core: &Core, provider: &str) -> String {
    if let Some(agent) = crate::agent_catalog::agent(provider) {
        return agent.label.into();
    }
    core.workspaces()
        .view()
        .launchers
        .into_iter()
        .find(|launcher| launcher.provider == provider)
        .map(|launcher| launcher.label)
        .unwrap_or_else(|| {
            let mut chars = provider.chars();
            chars.next().map_or_else(
                || "An agent".into(),
                |first| first.to_uppercase().chain(chars).collect(),
            )
        })
}

fn project_name(core: &Core, project: &str) -> String {
    core.workspaces()
        .view()
        .projects
        .into_iter()
        .find(|known| known.id == project || known.path == Path::new(project))
        .map(|known| known.name)
        .unwrap_or_else(|| folder_name(Path::new(project)))
}

fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn name(core: &Core, agent_id: &str) -> Option<Named> {
    if let Some(chat) = core.chats().get(agent_id) {
        let title = (core.chat_above().chat_infos)(core)
            .into_iter()
            .find(|info| info.agent_id == agent_id)
            .and_then(|info| info.title);
        return Some(Named {
            chat: true,
            provider: chat.provider().to_owned(),
            agent: core
                .names()
                .name(agent_id)
                .unwrap_or_else(|| provider_name(core, chat.provider())),
            title,
            project: Some(project_name(core, &chat.launch.cwd.to_string_lossy())),
        });
    }
    let session = core.agent_session(agent_id)?;
    let owner = session.owner();
    let provider = owner.agent_type.clone().unwrap_or_default();
    Some(Named {
        chat: false,
        agent: core
            .names()
            .name(agent_id)
            .unwrap_or_else(|| provider_name(core, &provider)),
        provider,
        title: core.workspaces().title(agent_id),
        project: owner
            .project
            .as_deref()
            .map(|project| project_name(core, project)),
    })
}

impl Named {
    /// "Fix the tests on MacBook Pro": the chat, or its project, and the host.
    fn whereabouts(&self, core: &Core, prefer_title: bool) -> String {
        let place = if prefer_title {
            self.title.clone().or_else(|| self.project.clone())
        } else {
            self.project.clone().or_else(|| self.title.clone())
        };
        let host = core.notify().host_name();
        match place {
            Some(place) => format!("{place} on {host}"),
            None => format!("On {host}"),
        }
    }

    fn draft(
        &self,
        kind: NotificationKind,
        card: String,
        agent_id: &str,
        at: u64,
        life: u64,
    ) -> Draft {
        Draft {
            kind,
            card,
            agent_id: agent_id.to_owned(),
            from: agent_id.to_owned(),
            chat: self.chat,
            provider: self.provider.clone(),
            chat_title: self
                .title
                .as_deref()
                .map(|title| clipped_line(title, MAX_TITLE_CHARS)),
            title: String::new(),
            body: String::new(),
            detail: None,
            request_id: None,
            allow_option_id: None,
            reject_option_id: None,
            call_id: None,
            options: Vec::new(),
            at,
            expires_at: at + life,
            server_id: None,
        }
    }
}

fn option_id(id: &Option<String>) -> Option<String> {
    id.clone().filter(|id| id.len() <= MAX_OPTION_ID)
}

fn permission(core: &Core, attention: &Attention) -> Option<Draft> {
    let named = name(core, &attention.agent_id)?;
    let mut draft = named.draft(
        NotificationKind::Permission,
        permission_card(&attention.agent_id, &attention.id),
        &attention.agent_id,
        attention.at,
        PERMISSION_LIFE_MS,
    );
    draft.title = clipped_line(
        &format!("{} needs permission", named.agent),
        MAX_TITLE_CHARS,
    );
    draft.body = clipped_line(&named.whereabouts(core, false), MAX_BODY_CHARS);
    let choices = &attention.choices;
    draft.detail = choices
        .title
        .as_deref()
        .map(|title| clipped_line(title, MAX_DETAIL_CHARS));
    draft.request_id = Some(attention.id.clone());
    draft.allow_option_id = option_id(&choices.allow_once);
    draft.reject_option_id = option_id(&choices.reject);
    Some(draft)
}

fn question(
    core: &Core,
    agent_id: &str,
    id: &str,
    asked: &Asked,
    now: u64,
) -> Option<(Draft, bool)> {
    match (core.remote_above().person_calls_asked_by)(core, id) {
        Some(call) if call.id == id => {
            return called(core, &call, question_card(agent_id, id), now)
        }
        Some(_) => return None,
        None => {}
    }
    let named = name(core, agent_id)?;
    let mut draft = named.draft(
        NotificationKind::Input,
        question_card(agent_id, id),
        agent_id,
        asked.at,
        PERMISSION_LIFE_MS,
    );
    draft.title = clipped_line(&format!("{} asks you", asked.name), MAX_TITLE_CHARS);
    draft.body = clipped_line(&asked.text, MAX_BODY_CHARS);
    draft.detail = Some(clipped_line(
        &named.whereabouts(core, true),
        MAX_DETAIL_CHARS,
    ));
    Some((draft, true))
}

fn is_quiet_gated_inbox(id: &str, kind: InboxKind) -> bool {
    kind == InboxKind::HostAlert || id.starts_with("memory:") || id.starts_with("no-progress:")
}

/// What the person is told of an inbox item that needs them, in the inbox's words:
/// who, what is needed, and the detail or where.
fn needed(core: &Core, item: &InboxItem, now: u64, record_quiet: bool) -> Option<(Draft, bool)> {
    if let Some(hold) = item.hold.as_ref() {
        if let Some(call) = (core.remote_above().person_calls_open_call)(core, &hold.id) {
            return called(core, &call, inbox_card(&item.id), now);
        }
    }
    let agent_id = item.agent_id.clone().unwrap_or_default();
    let named = name(core, &agent_id);
    let who = (item.name.clone())
        .or_else(|| named.as_ref().map(|named| named.agent.clone()))
        .or_else(|| item.card.as_ref().map(|card| card.title.clone()))
        .unwrap_or_else(|| "Sikemux".to_owned());
    let mut draft = match &named {
        Some(named) => named.draft(
            NotificationKind::Input,
            inbox_card(&item.id),
            &agent_id,
            now,
            PERMISSION_LIFE_MS,
        ),
        None => Draft {
            kind: NotificationKind::Input,
            card: inbox_card(&item.id),
            from: agent_id.clone(),
            agent_id,
            chat: false,
            provider: String::new(),
            chat_title: None,
            title: String::new(),
            body: String::new(),
            detail: None,
            request_id: None,
            allow_option_id: None,
            reject_option_id: None,
            call_id: None,
            options: Vec::new(),
            at: now,
            expires_at: now + PERMISSION_LIFE_MS,
            server_id: None,
        },
    };
    let mut push_allowed = true;
    if is_quiet_gated_inbox(&item.id, item.kind)
        && (core.remote_above().attention_quiet_now)(core, now)
    {
        if record_quiet {
            (core.remote_above().attention_note_quiet_held)(core);
        }
        push_allowed = false;
    }
    draft.title = clipped_line(&format!("{who}: {}", item.what), MAX_TITLE_CHARS);
    let place = match &named {
        Some(named) => named.whereabouts(core, true),
        None => item.project.as_deref().map_or_else(
            || format!("On {}", core.notify().host_name()),
            |project| {
                format!(
                    "{} on {}",
                    project_name(core, project),
                    core.notify().host_name()
                )
            },
        ),
    };
    match &item.detail {
        Some(detail) => {
            draft.body = clipped_line(detail, MAX_BODY_CHARS);
            draft.detail = Some(clipped_line(&place, MAX_DETAIL_CHARS));
        }
        None => draft.body = clipped_line(&place, MAX_BODY_CHARS),
    }
    Some((draft, push_allowed))
}

/// The most answers a call's card offers as buttons.
const MAX_CARD_OPTIONS: usize = 4;

fn called(core: &Core, call: &PersonCall, card: String, now: u64) -> Option<(Draft, bool)> {
    let allows_push = (core.remote_above().attention_allows_push)(core, call, now);
    let named = name(core, &call.asker.agent_id).unwrap_or_else(|| Named {
        chat: false,
        provider: call.asker.cli.clone(),
        agent: if call.asker.name.trim().is_empty() {
            "Sikemux".to_owned()
        } else {
            call.asker.name.clone()
        },
        title: None,
        project: (!call.project.is_empty()).then(|| project_name(core, &call.project)),
    });
    let mut draft = named.draft(
        NotificationKind::Input,
        card,
        &call.asker.agent_id,
        call.raised_at,
        PERMISSION_LIFE_MS,
    );
    let label = |id: &String| call.options.iter().find(|option| option.id == *id);
    let pick = call.pick.as_ref().and_then(label);
    let said = pick.map(|pick| format!("My pick: {}", pick.label));
    let (title, what) = match &call.title {
        Some(title) => (title, Some(call.question.clone())),
        None => (&call.question, None),
    };
    let body = [what, said]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(". ");
    draft.title = clipped_line(title, MAX_TITLE_CHARS);
    draft.body = clipped_line(&body, MAX_BODY_CHARS);
    let place = named
        .project
        .clone()
        .or_else(|| (!call.project.is_empty()).then(|| project_name(core, &call.project)));
    let who = if call.asker.agent_id.is_empty() {
        named.agent.clone()
    } else {
        format!("@{}", named.agent)
    };
    let detail = match place {
        Some(place) if !place.is_empty() => format!("{place} · {who}"),
        _ => who,
    };
    draft.detail = Some(clipped_line(&detail, MAX_DETAIL_CHARS));
    draft.call_id = Some(call.id.clone());
    draft.agent_id = call.desk().to_owned();
    draft.chat = core.chats().get(call.desk()).is_some();
    if !call.multi && !call.options.is_empty() {
        let picked = pick.into_iter();
        let others = (call.options.iter()).filter(|option| Some(&option.id) != call.pick.as_ref());
        draft.options = (picked.chain(others))
            .filter(|option| !option.id.is_empty() && option.id.len() <= MAX_OPTION_ID)
            .take(MAX_CARD_OPTIONS)
            .map(|option| NotificationOption {
                id: option.id.clone(),
                label: clipped_line(&option.label, MAX_TITLE_CHARS),
            })
            .collect();
    }
    Some((draft, allows_push))
}

fn guest_wrote(core: &Core, agent_id: &str, guest: &GuestMessage) -> Option<Draft> {
    let named = name(core, agent_id)?;
    let mut draft = named.draft(
        NotificationKind::Input,
        guest_card(agent_id, &guest.id),
        agent_id,
        guest.at,
        PERMISSION_LIFE_MS,
    );
    let who = match &guest.name {
        Some(name) => format!("{name} (guest)"),
        None => "A guest".to_owned(),
    };
    draft.title = clipped_line(&format!("{who} wrote to @{}", named.agent), MAX_TITLE_CHARS);
    draft.body = clipped_line(&guest.text, MAX_BODY_CHARS);
    draft.detail = Some(clipped_line(
        &named.whereabouts(core, true),
        MAX_DETAIL_CHARS,
    ));
    Some(draft)
}

fn needs_input(core: &Core, agent_id: &str, now: u64) -> Option<Draft> {
    let named = name(core, agent_id)?;
    let mut draft = named.draft(
        NotificationKind::Input,
        input_card(agent_id),
        agent_id,
        now,
        INPUT_LIFE_MS,
    );
    draft.title = clipped_line(
        &format!("{} needs your input", named.agent),
        MAX_TITLE_CHARS,
    );
    draft.body = clipped_line(&named.whereabouts(core, true), MAX_BODY_CHARS);
    Some(draft)
}

fn finished(core: &Core, agent_id: &str, now: u64) -> Option<Draft> {
    let named = name(core, agent_id)?;
    let mut draft = named.draft(
        NotificationKind::Finished,
        format!("finished|{agent_id}"),
        agent_id,
        now,
        FINISHED_LIFE_MS,
    );
    draft.title = clipped_line(&format!("{} finished", named.agent), MAX_TITLE_CHARS);
    draft.body = clipped_line(&named.whereabouts(core, true), MAX_BODY_CHARS);
    Some(draft)
}

fn ci_ended(
    core: &Core,
    agent_id: &str,
    run: &str,
    what: &str,
    how: CiEnded,
    now: u64,
) -> Option<Draft> {
    let named = name(core, agent_id)?;
    let mut draft = named.draft(
        NotificationKind::Finished,
        format!("{CI_CARD}{run}"),
        agent_id,
        now,
        CI_LIFE_MS,
    );
    let how = match how {
        CiEnded::Passed => "passed",
        CiEnded::Failed => "failed",
        CiEnded::Stopped => "was stopped",
        CiEnded::NeverStarted => "never started",
        CiEnded::Unread => "could not be read",
    };
    draft.title = clipped_line(&format!("{}'s CI {how}", named.agent), MAX_TITLE_CHARS);
    draft.body = clipped_line(what, MAX_BODY_CHARS);
    Some(draft)
}

fn problem(core: &Core, agent_id: &str, message: &str, now: u64) -> Option<Draft> {
    let named = name(core, agent_id)?;
    let mut draft = named.draft(
        NotificationKind::Problem,
        format!("problem|{agent_id}"),
        agent_id,
        now,
        PROBLEM_LIFE_MS,
    );
    draft.title = clipped_line(
        &format!("{} ran into a problem", named.agent),
        MAX_TITLE_CHARS,
    );
    draft.body = clipped_line(&named.whereabouts(core, true), MAX_BODY_CHARS);
    draft.detail =
        Some(clipped_line(message, MAX_DETAIL_CHARS)).filter(|detail| !detail.is_empty());
    Some(draft)
}

fn pairing(core: &Core, server_id: &str, device: &PendingDevice) -> Draft {
    let name = if device.name.is_empty() {
        "A phone"
    } else {
        &device.name
    };
    Draft {
        kind: NotificationKind::Pairing,
        card: pairing_card(&device.id),
        agent_id: String::new(),
        from: String::new(),
        chat: false,
        provider: String::new(),
        chat_title: None,
        title: clipped_line(&format!("{name} wants to connect"), MAX_TITLE_CHARS),
        body: clipped_line(
            &format!(
                "To {}, from your Sikemux account",
                core.notify().host_name()
            ),
            MAX_BODY_CHARS,
        ),
        detail: None,
        request_id: None,
        allow_option_id: None,
        reject_option_id: None,
        call_id: None,
        options: Vec::new(),
        at: epoch_ms(),
        expires_at: device.expires_at,
        server_id: Some(server_id.to_owned()),
    }
}

fn wants(
    prefs: &NotifyPrefs,
    kind: NotificationKind,
    agent_id: &str,
    away: bool,
    now: u64,
) -> bool {
    let kind_on = match kind {
        NotificationKind::Permission | NotificationKind::Input | NotificationKind::Pairing => {
            prefs.needs_you
        }
        NotificationKind::Finished => prefs.finished,
        NotificationKind::Problem => prefs.problems,
        NotificationKind::Clear => true,
    };
    let when = match prefs.when {
        NotifyWhen::Always => true,
        NotifyWhen::Away => away,
        NotifyWhen::Off => false,
    };
    let muted = prefs
        .muted
        .iter()
        .any(|mute| mute.agent_id == agent_id && mute.until.is_none_or(|until| until > now));
    kind_on && when && !muted
}

/// Only phones that may let a device in hear that one asks.
fn answers_pairing_on(server: &crate::server::registry::ServerContext, phone: &str) -> bool {
    let peer = Peer::device(server.server_id.as_str(), phone);
    access::permit(&peer, server.remote.standing_of(phone), Needs::Owner).is_ok()
}

/// The phone has this agent open on screen, so it already sees it.
fn watching(core: &Core, server_id: &str, phone: &str, draft: &Draft) -> bool {
    let chat = draft
        .chat
        .then(|| core.chats().get(&draft.agent_id))
        .flatten();
    let session = (!draft.chat)
        .then(|| core.agent_session(&draft.agent_id))
        .flatten();
    core.clients().iter().any(|client| {
        client.peer.is_device_on(server_id, Some(phone))
            && client.in_front()
            && (chat
                .as_ref()
                .is_some_and(|chat| chat.feed.has_subscriber(client.id))
                || session
                    .as_ref()
                    .is_some_and(|session| client.is_subscribed(session.id)))
    })
}

fn address(draft: &Draft, host: &str, host_name: &str, target: &NotifyTarget) -> Option<String> {
    let collapse_id = target.key.collapse_id(&draft.card);
    let category = match draft.kind {
        NotificationKind::Permission
            if draft.allow_option_id.is_some() && draft.reject_option_id.is_some() =>
        {
            Some(NotificationCategory::Permission)
        }
        NotificationKind::Permission | NotificationKind::Input | NotificationKind::Pairing => {
            Some(NotificationCategory::NeedsYou)
        }
        NotificationKind::Finished => Some(NotificationCategory::Finished),
        NotificationKind::Problem => Some(NotificationCategory::Problem),
        NotificationKind::Clear => None,
    };
    let url = if draft.kind == NotificationKind::Pairing {
        format!("sikemux://device/{host}/pairing")
    } else if draft.chat {
        format!("sikemux://device/{host}/chat/{}", draft.agent_id)
    } else {
        format!("sikemux://device/{host}")
    };
    let mut notification = NotificationCard {
        v: 1,
        kind: draft.kind,
        channel: draft.kind.channel(),
        category,
        collapse_id,
        thread: format!("{host}/{}", draft.agent_id),
        host_key: host.to_owned(),
        host_name: clipped_line(host_name, MAX_TITLE_CHARS),
        agent_id: draft.agent_id.clone(),
        provider: clipped_line(&draft.provider, MAX_TITLE_CHARS),
        chat_title: draft.chat_title.clone(),
        title: draft.title.clone(),
        body: draft.body.clone(),
        detail: draft.detail.clone(),
        url,
        request_id: draft.request_id.clone(),
        allow_option_id: draft.allow_option_id.clone(),
        reject_option_id: draft.reject_option_id.clone(),
        at: draft.at,
        expires_at: draft.expires_at,
        call_id: draft.call_id.clone(),
        options: draft.options.clone(),
        work_id: None,
        project: None,
        run_id: None,
        trust_tier: None,
        shed_org_id: None,
    };
    let mut plaintext = serde_json::to_vec(&notification).ok()?;
    if plaintext.len() > MAX_PLAINTEXT {
        notification.detail = None;
        notification.chat_title = None;
        notification.body = clipped_line(&notification.body, 60);
        plaintext = serde_json::to_vec(&notification).ok()?;
    }
    push::seal(&target.key, host, &target.device_id, &plaintext)
}

/// The app's window, among the places told: it shows a notice only while the
/// person is not looking at it, and never one about a device pairing, which
/// it asks about itself.
const APP: &str = "";

fn recipient_key(server_id: &str, phone: &str) -> String {
    format!("{server_id}\0{phone}")
}

fn alert_all(core: &Core, draft: &Draft, now: u64) {
    alert_all_with(core, draft, now, true);
}

fn alert_all_with(core: &Core, draft: &Draft, now: u64, push_allowed: bool) {
    let away = core.notify().state.locked().away;
    if draft.kind != NotificationKind::Pairing
        && (push_allowed || !away)
        && due(core, APP, draft, now)
    {
        let (title, body, agent_id) = (
            draft.title.clone(),
            draft.body.clone(),
            draft.agent_id.clone(),
        );
        let told = core.window().tell(match draft.call_id.clone() {
            Some(call_id) => Event::AskNotice {
                title,
                body,
                agent_id,
                call_id,
            },
            None => Event::Notice {
                title,
                body,
                agent_id,
                goal: None,
            },
        });
        if told {
            sent(core, APP, draft, now);
        }
    }
    if !push_allowed {
        return;
    }
    let recipients = alert_phones(core, draft, now, |server, phone| {
        let server_id = server.server_id.as_str();
        let pairing_ok = draft.kind != NotificationKind::Pairing
            || (draft.server_id.as_deref().is_some_and(|id| id == server_id)
                && server
                    .remote
                    .has_pending(|pending| pairing_card(&pending.id) == draft.card)
                && answers_pairing_on(server, phone));
        let key = recipient_key(server_id, phone);
        pairing_ok && due(core, &key, draft, now) && !watching(core, server_id, phone, draft)
    });
    for key in recipients {
        sent(core, &key, draft, now);
    }
}

/// Posts `draft` to each phone that asked to hear of its kind and `also` lets
/// through, and answers their server-scoped recipient keys.
fn alert_phones(
    core: &Core,
    draft: &Draft,
    now: u64,
    also: impl Fn(&crate::server::registry::ServerContext, &str) -> bool,
) -> Vec<String> {
    let away = core.notify().state.locked().away;
    let host_name = core.notify().host_name();
    let mut posted = Vec::new();
    for server in core.servers().list() {
        let Some((host, targets)) = server.remote.notify_targets() else {
            continue;
        };
        let outbox = server.remote.outbox();
        let server_id = server.server_id.as_str();
        for target in targets {
            let phone = target.device_id.clone();
            if !wants(&target.prefs, draft.kind, &draft.from, away, now) || !also(&server, &phone) {
                continue;
            }
            let Some(blob) = address(draft, &host, &host_name, &target) else {
                continue;
            };
            outbox.post(Push {
                to: phone.clone(),
                kind: PushKind::Alert,
                collapse_id: target.key.collapse_id(&draft.card),
                activity_token: None,
                blob,
                expires_at: draft.expires_at,
            });
            posted.push(recipient_key(server_id, &phone));
        }
    }
    posted
}

/// Whether `to` has not yet been told of this card, nor of the agent
/// finishing or failing a moment ago.
fn due(core: &Core, to: &str, draft: &Draft, now: u64) -> bool {
    let state = core.notify().state.locked();
    let ci = draft.card.starts_with(CI_CARD);
    let once = matches!(
        draft.kind,
        NotificationKind::Permission | NotificationKind::Input | NotificationKind::Pairing
    );
    if once && state.alerted.contains(&(to.to_owned(), draft.card.clone())) {
        return false;
    }
    let pair = (to.to_owned(), draft.agent_id.clone());
    let recent =
        |last: Option<&u64>, gap: u64| last.is_some_and(|last| now.saturating_sub(*last) < gap);
    let card = (to.to_owned(), draft.card.clone());
    match draft.kind {
        NotificationKind::Finished if ci => !recent(state.ci_told.get(&card), CI_SHARED_MS),
        NotificationKind::Finished => !recent(state.finished.get(&pair), FINISHED_GAP_MS),
        NotificationKind::Problem => !recent(state.problems.get(&pair), PROBLEM_GAP_MS),
        _ => true,
    }
}

fn sent(core: &Core, to: &str, draft: &Draft, now: u64) {
    let mut state = core.notify().state.locked();
    let pair = (to.to_owned(), draft.agent_id.clone());
    match draft.kind {
        NotificationKind::Finished if draft.card.starts_with(CI_CARD) => {
            state
                .ci_told
                .retain(|_, at| now.saturating_sub(*at) < CI_SHARED_MS);
            state
                .ci_told
                .insert((to.to_owned(), draft.card.clone()), now);
        }
        NotificationKind::Finished => {
            state.finished.insert(pair, now);
        }
        NotificationKind::Problem => {
            state.problems.insert(pair, now);
        }
        _ => {}
    }
    state.alerted.insert((to.to_owned(), draft.card.clone()));
}

/// Takes the card off every phone that was sent it: withdrawn if it has not
/// gone out yet, otherwise followed by a `clear`.
fn clear_all(core: &Core, agent_id: &str, card: &str, request_id: Option<String>, now: u64) {
    clear_all_on(core, None, agent_id, card, request_id, now);
}

fn clear_all_on(
    core: &Core,
    only_server_id: Option<&str>,
    agent_id: &str,
    card: &str,
    request_id: Option<String>,
    now: u64,
) {
    core.notify()
        .state
        .locked()
        .alerted
        .remove(&(APP.to_owned(), card.to_owned()));
    let host_name = core.notify().host_name();
    for server in core.servers().list() {
        let server_id = server.server_id.as_str();
        if only_server_id.is_some_and(|only| only != server_id) {
            continue;
        }
        let Some((host, targets)) = server.remote.notify_targets() else {
            continue;
        };
        let outbox = server.remote.outbox();
        for target in targets {
            let shown = (recipient_key(server_id, &target.device_id), card.to_owned());
            if !core.notify().state.locked().alerted.remove(&shown) {
                continue;
            }
            let collapse_id = target.key.collapse_id(card);
            if outbox.withdraw(&target.device_id, &collapse_id) {
                continue;
            }
            let draft = Draft {
                kind: NotificationKind::Clear,
                card: card.to_owned(),
                agent_id: agent_id.to_owned(),
                from: agent_id.to_owned(),
                chat: request_id.is_some(),
                provider: String::new(),
                chat_title: None,
                title: String::new(),
                body: String::new(),
                detail: None,
                request_id: request_id.clone(),
                allow_option_id: None,
                reject_option_id: None,
                call_id: None,
                options: Vec::new(),
                at: now,
                expires_at: now + CLEAR_LIFE_MS,
                server_id: None,
            };
            let Some(blob) = address(&draft, &host, &host_name, &target) else {
                continue;
            };
            outbox.post(Push {
                to: target.device_id.clone(),
                kind: PushKind::Clear,
                collapse_id,
                activity_token: None,
                blob,
                expires_at: draft.expires_at,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_hours_gate_non_urgent_inbox_items_only() {
        assert!(is_quiet_gated_inbox("memory:42", InboxKind::Held));
        assert!(is_quiet_gated_inbox("no-progress:agent-1", InboxKind::Held));
        assert!(is_quiet_gated_inbox(
            "host-alert:h1:cpu",
            InboxKind::HostAlert
        ));
        assert!(!is_quiet_gated_inbox("signin:agent-1", InboxKind::SignIn));
        assert!(!is_quiet_gated_inbox("vault:v1", InboxKind::Vault));
    }
}
