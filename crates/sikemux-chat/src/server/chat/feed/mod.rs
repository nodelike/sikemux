//! What a chat agent says, on its way to the clients that show it. Streamed
//! updates leave in one batch per frame. Everything since the session started
//! or loaded is kept, so a client that attaches later rebuilds the chat from
//! the same events the others watched arrive.

pub use sikemux_drivers::server::chat::feed::{Earlier, Reach};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::sync::Locked;

use sikemux_process::clock::epoch_ms;
use sikemux_view::chat::{
    ChatChange, ChatDraft, ChatGoal, ChatPage, ChatTrigger, GuestMessage, PlanEntry, PlanStatus,
    QueuedMessage, SentContext, ToolDetail,
};
use sikemux_view::shown::TurnShown;
use sikemux_view::turn::TurnState;
use sikemux_wire::protocol::{ChatContext, ChatStart, PermissionMode};

use super::super::connection::{ClientConn, ClientId};
use super::history::{History, HistoryState, Page, MAX_HISTORY_BYTES};
use super::queue::{batch_len, Queued, MAX_QUEUED};
use super::states::Subagent;
use sikemux_fold::{Agents, ChatEventKind, Place, UpdateKind};
use sikemux_fold::{Fold, PageOf, PAGE_BYTES as ROW_BYTES};

mod gifs;
pub mod replay;
mod residency;
mod subscribers;
mod work;

use replay::{is_kept, stamp};
pub use replay::{session_title, title, Anchor, Excerpt, Replay};
use subscribers::Subscriber;
use work::Work;

/// How long the newest event waits for more text to join it before it is
/// written to the history, so a crash loses at most this much of the chat.
const SETTLE: Duration = Duration::from_secs(1);
pub const MAX_REPLAY_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_REPLAY_EVENTS: usize = 20_000;
const MAX_PAGE_TURNS: usize = 100;
/// The most share viewers' messages that wait for the person at once.
const MAX_GUESTS: usize = 10;
/// Raw JSONL event bytes per history page/reload (tool outputs inflate raw events ~5-10x over
/// folded `ROW_BYTES`, so 4 MB raw avoids slicing routine tool-heavy turns mid-turn).
const PAGE_BYTES: u64 = 4 * 1024 * 1024;
/// Where a chat taken up on a session it never ran numbers its first event, leaving the
/// numbers below it for what it reads further back.
const EARLIER_ROOM: u64 = 1 << 40;

/// What a client attaching now is told about the chat besides its rows.
pub struct Standing {
    pub turned: bool,
    pub draft: Option<ChatDraft>,
}

pub struct Inner {
    subscribers: HashMap<ClientId, Subscriber>,
    replay: Replay,
    /// The chat folded into rows, while a client watches it or a turn runs.
    fold: Option<Fold>,
    cost_usd: Option<f64>,
    offers_effort: bool,
    flush_scheduled: bool,
    /// When the last changes went out to the clients.
    flushed_at: Option<std::time::Instant>,
    settle_scheduled: bool,
    catch_up_scheduled: bool,
    start: Option<ChatStart>,
    config_options: Option<Value>,
    status: Option<Value>,
    permission_mode: PermissionMode,
    permission_policy: Option<sikemux_view::org_catalog::PermissionPolicyLock>,
    title: Option<String>,
    /// The session ended, so nobody new is let in to wait for events that
    /// will not come.
    closed: bool,
    /// Events are kept and folded but not sent while a session loads.
    holding: bool,
    /// What the person sent while the agent was at work, oldest first.
    queued: Vec<Queued>,
    /// What viewers of the chat's share link wrote, oldest first.
    guests: Vec<GuestMessage>,
    triggers: Vec<ChatTrigger>,
    asked_by: Vec<sikemux_view::task_list::TeammateAsk>,
    /// What the core's mailbox holds for the agent, as the agent will read it.
    mail: Vec<String>,
    goal: Option<ChatGoal>,
    /// What the chat's next message hands over, as the core keeps it.
    handoff: Option<sikemux_view::chat::Handoff>,
    expired_cache: Option<sikemux_view::chat::ExpiredCache>,
    turn: Option<TurnState>,
    /// The chat is its project's chief.
    chief: bool,
    /// The chief that hears what the person types here.
    chief_hears: Option<String>,
    /// What its turns showed, synced from `stand`.
    shown: Vec<TurnShown>,
    /// The folder the chat's agent works in, and where its edits sit in their files,
    /// for each fold made for it.
    work: Option<(PathBuf, Place)>,
    agents: Option<Agents>,
    /// The session the history follows, and how far into its CLI's record it reaches.
    reach: Option<(String, Reach)>,
    /// The CLI's record of the session holds more before what the chat holds.
    has_earlier: bool,
    /// `has_earlier` was set while the feed was held, so its clients are sent the view whole.
    earlier_unsent: bool,
    /// The seq of the view that first told clients `has_earlier` is set; any client resuming
    /// from an earlier seq needs the view whole to learn `older_before`.
    earlier_seq: Option<u64>,
    gif_cut: gifs::Cut,
}

/// A GIF the agent asked for, which the event at `slot` holds the place of.
pub struct GifAsk {
    pub slot: u64,
    pub ask: String,
}

/// A feed as plain data, for a core that takes the chat over. Clients that
/// held a mark of it catch up from where they were.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedState {
    id: String,
    seq: u64,
    replay: Replay,
    history: Option<HistoryState>,
    start: Option<ChatStart>,
    permission_mode: PermissionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    permission_policy: Option<sikemux_view::org_catalog::PermissionPolicyLock>,
    title: Option<String>,
    reach: Option<(String, Reach)>,
    #[serde(default)]
    queued: Vec<Queued>,
}

pub struct Feed {
    me: Weak<Feed>,
    agent_id: String,
    /// Names this run of the chat's agent in the marks clients hold.
    id: String,
    runtime: tokio::runtime::Handle,
    inner: Mutex<Inner>,
    /// Each client's latest find in this chat, by number, so a newer one stops the one before.
    finding: Mutex<HashMap<ClientId, u64>>,
    /// What the replay holds in memory, as counted against [`RESIDENT_BYTES`].
    held: AtomicUsize,
    /// When a client last read the chat, in epoch ms.
    viewed: AtomicU64,
    /// When the agent last said anything, in epoch ms.
    heard: AtomicU64,
    /// Whether `inner.fold` is kept warm without active subscribers.
    warm_fold: AtomicBool,
    /// When the last subscriber left while keeping `inner.fold` warm, in epoch ms.
    detached_at: AtomicU64,
    /// Share viewers' messages wait for the person, read without the chat's lock.
    guests_waiting: AtomicBool,
    /// `gif_cut` is holding an unfinished `[gif:` tag prefix from an earlier chunk.
    pending_gif: AtomicBool,
    earlier: Mutex<Option<Earlier>>,
    /// What the core reads of the chat each time it works out how its turn stands, apart from
    /// the lock the chat streams under.
    stand: Mutex<Stand>,
    /// A background sync from `stand` into `inner` is queued after a contended `try_lock`.
    stand_sync_scheduled: AtomicBool,
}

#[derive(Default)]
struct Stand {
    /// When the agent last said its plan, the step it was on, and what it left open.
    plan_at: u64,
    plan_on: Option<String>,
    plan_left: Option<String>,
    /// How the turn stands, as clients were last told.
    turn: Option<TurnState>,
    /// The chief that hears what the person types here, read without `inner`.
    chief_hears: Option<String>,
    /// What its turns showed, as clients were last told.
    shown: Vec<TurnShown>,
}

fn queued_view(queued: &[Queued]) -> Vec<QueuedMessage> {
    queued
        .iter()
        .map(|message| QueuedMessage {
            id: message.id.clone(),
            text: message.text.clone(),
            paths: message.paths.clone(),
            context: message
                .context
                .iter()
                .filter(|item| !item.for_agent_only())
                .map(|item| {
                    SentContext::new(item.uri.clone(), item.title.clone()).with_text(&item.text)
                })
                .collect(),
        })
        .collect()
}

fn new_fold(
    permission_mode: PermissionMode,
    offers_effort: bool,
    work: Option<&(PathBuf, Place)>,
    agents: Option<&Agents>,
) -> Fold {
    let mut fold = Fold::new(permission_mode);
    if let Some(agents) = agents {
        fold.know_agents(agents.clone());
    }
    if offers_effort {
        fold.offer_effort();
    }
    if let Some((folder, place)) = work {
        fold.work_in(folder.clone(), place.clone());
    }
    fold
}

/// The largest file an edit is looked for in; a bigger one leaves the edit's lines unnumbered.
const MAX_PLACED_BYTES: u64 = 2 * 1024 * 1024;

/// The line `text` starts on in the file at `path`, when it is there exactly once.
fn line_of(path: &std::path::Path, text: &str) -> Option<u64> {
    if text.is_empty() || std::fs::metadata(path).ok()?.len() > MAX_PLACED_BYTES {
        return None;
    }
    let held = std::fs::read_to_string(path).ok()?;
    let at = held.find(text)?;
    let (before, from) = held.split_at_checked(at)?;
    if from.get(text.len()..)?.contains(text) {
        return None;
    }
    Some(before.matches('\n').count() as u64 + 1)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exchange {
    pub asked: String,
    pub answered: String,
    pub person: bool,
}

/// Every exchange the chat holds, and each shell command the agent ran with whether it failed.
pub type HandedOver = (Vec<Exchange>, Vec<(String, Option<bool>)>);

impl Feed {
    /// Whether the feed holds no rows folded from its events, as after it let them go.
    #[cfg(any(test, feature = "testing"))]
    pub fn unfolded(&self) -> bool {
        self.inner.locked().fold.is_none()
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn drop_fold(&self) {
        self.drop_warm_fold();
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn gif_ask_count(&self) -> usize {
        self.inner
            .locked()
            .replay
            .fold_events()
            .iter()
            .filter(|(_, _, ev)| ev.kind == ChatEventKind::Gif && ev.payload.get("ask").is_some())
            .count()
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn folded_text(&self) -> String {
        let mut inner = self.inner.locked();
        let view = self.fold(&mut inner).view(false);
        view.rows
            .iter()
            .flat_map(|row| row.parts.iter())
            .filter_map(|part| match part {
                sikemux_view::chat::ChatPart::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// With `history`, everything the chat says is also kept in a file there,
    /// for clients to page back through.
    pub fn new(
        agent_id: String,
        permission_mode: PermissionMode,
        history: Option<&std::path::Path>,
    ) -> Arc<Self> {
        let id = uuid::Uuid::new_v4().to_string();
        let history = history.map(|dir| History::open(dir, &id, MAX_HISTORY_BYTES));
        Self::named(agent_id, permission_mode, history, id)
    }

    /// The feed of a chat closed or asleep, under the name of the history file it kept in
    /// `dir`, which it reads back. Reads the disk, so it blocks.
    pub fn kept(
        agent_id: String,
        permission_mode: PermissionMode,
        dir: &std::path::Path,
        name: &str,
    ) -> Arc<Self> {
        let feed = Self::named(agent_id, permission_mode, None, name.to_owned());
        feed.recover(dir);
        feed
    }

    fn named(
        agent_id: String,
        permission_mode: PermissionMode,
        history: Option<History>,
        id: String,
    ) -> Arc<Self> {
        Self::counted(Arc::new_cyclic(|me| Self {
            me: me.clone(),
            agent_id,
            id,
            runtime: tokio::runtime::Handle::current(),
            finding: Mutex::default(),
            held: AtomicUsize::new(0),
            viewed: AtomicU64::new(epoch_ms()),
            heard: AtomicU64::new(epoch_ms()),
            warm_fold: AtomicBool::new(false),
            detached_at: AtomicU64::new(0),
            guests_waiting: AtomicBool::new(false),
            pending_gif: AtomicBool::new(false),
            earlier: Mutex::new(None),
            stand: Mutex::default(),
            stand_sync_scheduled: AtomicBool::new(false),
            inner: Mutex::new(Inner {
                subscribers: HashMap::new(),
                replay: Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, history),
                fold: None,
                offers_effort: false,
                flush_scheduled: false,
                flushed_at: None,
                settle_scheduled: false,
                catch_up_scheduled: false,
                start: None,
                config_options: None,
                status: None,
                permission_mode,
                permission_policy: None,
                title: None,
                cost_usd: None,
                closed: false,
                holding: false,
                queued: Vec::new(),
                guests: Vec::new(),
                triggers: Vec::new(),
                asked_by: Vec::new(),
                mail: Vec::new(),
                goal: None,
                handoff: None,
                expired_cache: None,
                turn: None,
                chief: false,
                chief_hears: None,
                shown: Vec::new(),
                work: None,
                agents: None,
                reach: None,
                has_earlier: false,
                earlier_unsent: false,
                earlier_seq: None,
                gif_cut: gifs::Cut::default(),
            }),
        }))
    }

    /// A feed for a chat an earlier core left when it stopped, whose history
    /// file `from` in `dir` is taken over under this feed's name. Nothing in
    /// it is read until [`Feed::recover`].
    pub fn recovering(
        agent_id: String,
        permission_mode: PermissionMode,
        dir: Option<&std::path::Path>,
        from: &str,
    ) -> Arc<Self> {
        let feed = Self::new(agent_id, permission_mode, None);
        if let Some(dir) = dir {
            if let Err(error) = super::history::rename(dir, from, &feed.id) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    eprintln!(
                        "sikemux core: a chat's history was not kept through the restart: {error}"
                    );
                }
            }
        }
        feed
    }

    /// Reads back the history [`Feed::recovering`] took over, and goes on
    /// writing it. Reads the disk, so it blocks.
    pub fn recover(&self, dir: &std::path::Path) {
        let replay = Replay::recovered(dir, &self.id);
        let title = replay
            .standing
            .iter()
            .rev()
            .find_map(|(_, _, event)| session_title(&event.payload));
        let config_options = replay
            .standing
            .iter()
            .rev()
            .find_map(|(_, _, event)| config_options_in(&event.payload).cloned());
        let mut inner = self.inner.locked();
        inner.replay = replay;
        inner.title = title;
        inner.config_options = config_options;
        inner.status = None;
        inner.fold = None;
        self.clear_warm(&inner);
        self.account(&inner);
    }

    /// Takes up a feed an earlier core let go of.
    pub fn restored(agent_id: String, state: FeedState) -> Arc<Self> {
        let mut replay = state.replay;
        replay.history = state.history.map(History::reopen);
        replay.persist_missing();
        replay.seq = state.seq;
        replay.unsent = true;
        replay.unnumbered = state.seq + 1;
        let config_options = replay
            .standing
            .iter()
            .rev()
            .find_map(|(_, _, event)| config_options_in(&event.payload).cloned())
            .or_else(|| {
                state
                    .start
                    .as_ref()
                    .and_then(|start| start.setup.get("configOptions"))
                    .filter(|options| options.is_array())
                    .cloned()
            });
        let feed = Self::counted(Arc::new_cyclic(|me| Self {
            me: me.clone(),
            agent_id,
            id: state.id,
            runtime: tokio::runtime::Handle::current(),
            finding: Mutex::default(),
            held: AtomicUsize::new(0),
            viewed: AtomicU64::new(epoch_ms()),
            heard: AtomicU64::new(epoch_ms()),
            warm_fold: AtomicBool::new(false),
            detached_at: AtomicU64::new(0),
            guests_waiting: AtomicBool::new(false),
            pending_gif: AtomicBool::new(false),
            earlier: Mutex::new(None),
            stand: Mutex::default(),
            stand_sync_scheduled: AtomicBool::new(false),
            inner: Mutex::new(Inner {
                subscribers: HashMap::new(),
                replay,
                fold: None,
                offers_effort: false,
                flush_scheduled: false,
                flushed_at: None,
                settle_scheduled: false,
                catch_up_scheduled: false,
                start: state.start,
                config_options,
                status: None,
                permission_mode: state.permission_mode,
                permission_policy: state.permission_policy,
                title: state.title,
                cost_usd: None,
                closed: false,
                holding: false,
                queued: state.queued,
                guests: Vec::new(),
                triggers: Vec::new(),
                asked_by: Vec::new(),
                mail: Vec::new(),
                goal: None,
                handoff: None,
                expired_cache: None,
                turn: None,
                chief: false,
                chief_hears: None,
                shown: Vec::new(),
                work: None,
                agents: None,
                reach: state.reach,
                has_earlier: false,
                earlier_unsent: false,
                earlier_seq: None,
                gif_cut: gifs::Cut::default(),
            }),
        }));
        feed.account(&feed.inner.locked());
        feed
    }

    /// Lets go of the feed for a core that takes the chat over, once what is
    /// waiting to go out has gone, with the clients that were hearing it.
    /// Nothing said here after that is kept.
    pub fn release(&self) -> Option<(FeedState, Vec<Arc<ClientConn>>)> {
        let mut inner = self.inner.locked();
        self.flush_locked(&mut inner);
        inner.closed = true;
        inner.fold = None;
        self.clear_warm(&inner);
        let subscribers = inner
            .subscribers
            .drain()
            .map(|(_, subscriber)| subscriber.client)
            .collect();
        let history = inner.replay.history.take().map(History::release);
        let replay = std::mem::replace(
            &mut inner.replay,
            Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None),
        );
        self.account(&inner);
        let state = FeedState {
            id: self.id.clone(),
            seq: replay.seq,
            replay,
            history,
            start: inner.start.clone(),
            permission_mode: inner.permission_mode,
            permission_policy: inner.permission_policy.clone(),
            title: inner.title.clone(),
            reach: inner.reach.clone(),
            queued: std::mem::take(&mut inner.queued),
        };
        Some((state, subscribers))
    }

    /// The name of the file the feed keeps its history in.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The fold, built again from the chat's events when it was let go.
    fn fold<'a>(&self, inner: &'a mut Inner) -> &'a mut Fold {
        match inner.fold {
            Some(ref mut fold) => fold,
            None => {
                inner.replay.reload();
                self.account(inner);
                let mut fold = new_fold(
                    inner.permission_mode,
                    inner.offers_effort,
                    inner.work.as_ref(),
                    inner.agents.as_ref(),
                );
                if let Some(start) = &inner.start {
                    fold.apply(
                        inner.replay.next_index,
                        ChatEventKind::Ready,
                        &json!(start),
                        0,
                    );
                } else if let Some(status) = &inner.status {
                    fold.apply(inner.replay.next_index, ChatEventKind::Status, status, 0);
                }
                let first_entry = inner.replay.entries.front();
                let first_index = first_entry.map_or(inner.replay.next_index, |entry| entry.index);
                let has_earlier = inner.replay.is_trimmed()
                    || inner
                        .replay
                        .history
                        .as_ref()
                        .and_then(History::first)
                        .is_some_and(|first| first < first_index);
                let cut_mid_turn =
                    has_earlier && first_entry.is_none_or(|entry| !entry.starts_turn);
                fold.answering(inner.replay.held_ask());
                for (index, seq, event) in inner.replay.fold_events() {
                    let at = event
                        .payload
                        .get("at")
                        .and_then(Value::as_u64)
                        .unwrap_or_default();
                    fold.number(seq);
                    fold.apply(index, event.kind, &event.payload, at);
                }
                if cut_mid_turn || fold.floor().is_some_and(|floor| floor < first_index) {
                    fold.set_cut_start();
                }
                // The events kept may no longer reach back to where a long turn started.
                fold.set_permission_policy(inner.permission_policy.clone());
                fold.set_running(inner.replay.in_turn);
                fold.set_queued(queued_view(&inner.queued));
                fold.set_guests(inner.guests.clone());
                fold.set_triggers(inner.triggers.clone());
                fold.set_asked_by(inner.asked_by.clone());
                fold.set_mail(&inner.mail);
                fold.set_goal(inner.goal.clone());
                fold.set_handoff(inner.handoff.clone());
                fold.set_expired_cache(inner.expired_cache.clone());
                let (turn, chief_hears, shown) = {
                    let stand = self.stand.locked();
                    (
                        stand.turn.clone(),
                        stand.chief_hears.clone(),
                        stand.shown.clone(),
                    )
                };
                inner.turn.clone_from(&turn);
                inner.chief_hears.clone_from(&chief_hears);
                inner.shown.clone_from(&shown);
                fold.set_turn(turn);
                fold.set_chief(inner.chief);
                fold.set_chief_hears(chief_hears);
                fold.set_shown(shown);
                if inner.replay.is_trimmed() && !inner.replay.keeps_history() {
                    fold.set_earlier_lost();
                }
                fold.rebuilt();
                if inner.replay.unsent {
                    inner.replay.delivered();
                }
                fold.number(inner.replay.seq + 1);
                inner.fold.insert(fold)
            }
        }
    }

    /// Writes the newest event to the history once it has had a while to
    /// take in more.
    fn settle_later(self: &Arc<Self>, inner: &mut Inner) {
        if inner.settle_scheduled || !inner.replay.keeps_history() {
            return;
        }
        inner.settle_scheduled = true;
        let feed = self.clone();
        self.runtime.spawn(async move {
            tokio::time::sleep(SETTLE).await;
            let mut inner = feed.inner.locked();
            inner.settle_scheduled = false;
            inner.replay.settle();
        });
    }

    fn fold_in(&self, inner: &mut Inner, index: u64, kind: ChatEventKind, payload: &Value) {
        let at = payload
            .get("at")
            .and_then(Value::as_u64)
            .unwrap_or_else(epoch_ms);
        if let Some(plan) = sikemux_fold::plan_in(kind, payload) {
            let content = |entry: &PlanEntry| entry.content.clone();
            let open: Vec<&PlanEntry> = (plan.iter())
                .filter(|entry| entry.status != PlanStatus::Completed)
                .collect();
            let never_started = open
                .iter()
                .find(|entry| entry.status == PlanStatus::Pending);
            let mut stand = self.stand.locked();
            stand.plan_at = at;
            stand.plan_on = (plan.iter())
                .find(|entry| entry.status == PlanStatus::InProgress)
                .map(content);
            stand.plan_left = match open.len() {
                0 | 1 => never_started.map(|entry| content(entry)),
                _ => never_started.or(open.first()).map(|entry| content(entry)),
            };
        }
        if let Some(fold) = inner.fold.as_mut() {
            fold.apply(index, kind, payload, at);
        }
    }

    /// Whether an earlier streamed chunk ended with a partial `[gif:` prefix.
    pub fn has_pending_gif(&self) -> bool {
        self.pending_gif.load(Ordering::Relaxed)
    }

    /// Streamed updates go out once a frame; anything else goes out at once,
    /// after what streamed before it. Answers the GIFs the reply asked for, each by the index of
    /// the event that holds its place and what it asked.
    pub fn emit(self: &Arc<Self>, kind: ChatEventKind, payload: Value) -> Vec<GifAsk> {
        self.emit_with_gifs(kind, payload, true)
    }

    /// Like [`Self::emit`], stripping `[gif: ...]` tags without emitting or resolving GIFs when
    /// `allow_gifs` is false.
    pub fn emit_with_gifs(
        self: &Arc<Self>,
        kind: ChatEventKind,
        payload: Value,
        allow_gifs: bool,
    ) -> Vec<GifAsk> {
        self.heard
            .store(epoch_ms(), std::sync::atomic::Ordering::Relaxed);
        let mut inner = self.inner.locked();
        let pieces = inner.gif_cut.take(kind, payload);
        self.pending_gif
            .store(inner.gif_cut.has_held(), Ordering::Relaxed);
        let mut asks = Vec::new();
        for piece in pieces {
            match piece {
                gifs::Piece::Event(kind, payload) => {
                    self.emit_locked(&mut inner, kind, payload);
                }
                gifs::Piece::Ask { session, ask } if allow_gifs => {
                    let payload = json!({ "sessionId": session, "ask": ask });
                    let slot = self.emit_locked(&mut inner, ChatEventKind::Gif, payload);
                    asks.push(GifAsk { slot, ask });
                }
                gifs::Piece::Ask { .. } => {}
            }
        }
        asks
    }

    fn emit_locked(
        self: &Arc<Self>,
        inner: &mut Inner,
        kind: ChatEventKind,
        mut payload: Value,
    ) -> u64 {
        if is_kept(kind) {
            stamp(&mut payload);
        }
        let index = inner.replay.push(kind, &payload);
        self.account(inner);
        self.settle_later(inner);
        if let Some(title) = session_title(&payload) {
            inner.title = Some(title);
        }
        if let Some(cost) = reported_cost(&payload) {
            inner.cost_usd = Some(cost);
        }
        match kind {
            ChatEventKind::Ready => {
                inner.status = None;
                if let Some(options) = payload
                    .get("setup")
                    .and_then(|setup| setup.get("configOptions"))
                    .filter(|options| options.is_array())
                {
                    inner.config_options = Some(options.clone());
                }
            }
            ChatEventKind::Status => {
                inner.status = Some(payload.clone());
            }
            ChatEventKind::SessionUpdate => {
                if let Some(options) = config_options_in(&payload) {
                    inner.config_options = Some(options.clone());
                }
            }
            _ => {}
        }
        self.fold_in(inner, index, kind, &payload);
        if kind == ChatEventKind::SessionUpdate {
            self.flush_later(inner);
        } else {
            if !inner.subscribers.is_empty() || inner.holding || inner.fold.is_some() {
                self.flush_locked(inner);
            }
            self.let_go(inner);
        }
        index
    }

    pub fn heard_at(&self) -> u64 {
        self.heard.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// What was sent to the agent, as every client and every later reader of the chat sees it.
    /// `person` when the person sent it, rather than another agent or Sikemux.
    pub fn prompted(
        self: &Arc<Self>,
        message_id: Option<&str>,
        text: &str,
        paths: &[String],
        context: &[ChatContext],
        whose: super::Whose,
        ask: Option<u64>,
    ) {
        let mut payload = serde_json::Map::new();
        payload.insert("text".to_owned(), json!(text));
        payload.insert("paths".to_owned(), json!(paths));
        if whose.person {
            payload.insert("person".to_owned(), json!(true));
        }
        if let Some(ask) = ask {
            payload.insert("ask".to_owned(), json!(ask));
        }
        if let Some(message_id) = message_id {
            payload.insert("messageId".to_owned(), json!(message_id));
        }
        let (for_agent, shown): (Vec<_>, Vec<_>) =
            context.iter().partition(|item| item.for_agent_only());
        if !shown.is_empty() {
            let shown = shown
                .iter()
                .map(|item| {
                    let sent = SentContext::new(item.uri.clone(), item.title.clone())
                        .with_text(&item.text);
                    json!({ "uri": item.uri, "title": item.title, "quote": sent.quote })
                })
                .collect();
            payload.insert("context".to_owned(), Value::Array(shown));
        }
        if !for_agent.is_empty() {
            payload.insert("forAgent".to_owned(), json!(for_agent));
        }
        self.emit(ChatEventKind::Prompt, Value::Object(payload));
    }

    /// What the person's message `message_id` told the agent alone, which an edit tells it again.
    pub fn for_agent_of(&self, message_id: &str) -> Vec<ChatContext> {
        self.inner.locked().replay.for_agent_of(message_id)
    }

    pub fn has_context_prefix(&self, prefix: &str) -> bool {
        let mut inner = self.inner.locked();
        inner.replay.reload();
        self.account(&inner);
        inner.replay.has_context_prefix(prefix)
            || inner.queued.iter().any(|queued| {
                queued
                    .context
                    .iter()
                    .any(|item| item.uri.starts_with(prefix))
            })
    }

    /// The person took the chat back to before their message `message_id`:
    /// it goes, and everything after it.
    pub fn rewound(&self, message_id: &str) {
        let mut inner = self.inner.locked();
        inner.replay.rewind(message_id);
        self.account(&inner);
        if let Some(fold) = inner.fold.as_mut() {
            fold.rewind(message_id);
        }
        self.flush_locked(&mut inner);
    }

    /// Keeps `message` until the running turn ends, unless as many already wait.
    pub fn enqueue(&self, message: Queued) -> bool {
        let mut inner = self.inner.locked();
        if inner.queued.len() >= MAX_QUEUED {
            return false;
        }
        inner.queued.push(message);
        self.queue_changed(&mut inner);
        true
    }

    pub fn has_queued(&self) -> bool {
        !self.inner.locked().queued.is_empty()
    }

    pub fn queued_ids(&self) -> Vec<String> {
        self.inner
            .locked()
            .queued
            .iter()
            .map(|message| message.id.clone())
            .collect()
    }

    /// Takes the waiting messages `ids`, or with none the next that go out together.
    pub fn take_queued(&self, ids: Option<&[String]>) -> Vec<Queued> {
        let mut inner = self.inner.locked();
        let taken: Vec<Queued> = match ids {
            None => {
                let count = batch_len(&inner.queued);
                inner.queued.drain(..count).collect()
            }
            Some(ids) => {
                let (taken, kept) = std::mem::take(&mut inner.queued)
                    .into_iter()
                    .partition(|message| ids.contains(&message.id));
                inner.queued = kept;
                taken
            }
        };
        if !taken.is_empty() {
            self.queue_changed(&mut inner);
        }
        taken
    }

    pub fn restore_queued(&self, mut messages: Vec<Queued>) {
        if messages.is_empty() {
            return;
        }
        let mut inner = self.inner.locked();
        messages.append(&mut inner.queued);
        messages.truncate(MAX_QUEUED);
        inner.queued = messages;
        self.queue_changed(&mut inner);
    }

    pub fn clear_queue(&self) {
        let mut inner = self.inner.locked();
        if !inner.queued.is_empty() {
            inner.queued.clear();
            self.queue_changed(&mut inner);
        }
    }

    /// Keeps a share viewer's message for the person to send or dismiss, unless as many already
    /// wait.
    pub fn add_guest(&self, name: Option<String>, text: String) -> Option<GuestMessage> {
        let mut inner = self.inner.locked();
        if inner.guests.len() >= MAX_GUESTS {
            return None;
        }
        let guest = GuestMessage {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            text,
            at: epoch_ms(),
        };
        inner.guests.push(guest.clone());
        self.guests_changed(&mut inner);
        Some(guest)
    }

    pub fn has_guests(&self) -> bool {
        self.guests_waiting.load(Ordering::Relaxed)
    }

    pub fn take_guest(&self, id: &str) -> Option<GuestMessage> {
        let mut inner = self.inner.locked();
        let at = inner.guests.iter().position(|guest| guest.id == id)?;
        let taken = inner.guests.remove(at);
        self.guests_changed(&mut inner);
        Some(taken)
    }

    pub fn clear_guests(&self) -> Vec<GuestMessage> {
        let mut inner = self.inner.locked();
        let cleared = std::mem::take(&mut inner.guests);
        if !cleared.is_empty() {
            self.guests_changed(&mut inner);
        }
        cleared
    }

    fn guests_changed(&self, inner: &mut Inner) {
        self.guests_waiting
            .store(!inner.guests.is_empty(), Ordering::Relaxed);
        if let Some(fold) = inner.fold.as_mut() {
            fold.set_guests(inner.guests.clone());
        }
        self.flush_locked(inner);
    }

    /// The chat's triggers changed; clients already hearing the chat are told.
    pub fn set_triggers(&self, triggers: Vec<ChatTrigger>) {
        let mut inner = self.inner.locked();
        inner.triggers = triggers.clone();
        if let Some(fold) = inner.fold.as_mut() {
            fold.set_triggers(triggers);
            self.flush_locked(&mut inner);
        }
    }

    pub fn set_asked_by(&self, asked_by: Vec<sikemux_view::task_list::TeammateAsk>) {
        let mut inner = self.inner.locked();
        if inner.asked_by == asked_by {
            return;
        }
        inner.asked_by = asked_by.clone();
        if let Some(fold) = inner.fold.as_mut() {
            fold.set_asked_by(asked_by);
            self.flush_locked(&mut inner);
        }
    }

    /// What the mailbox holds for the agent changed; clients already hearing the chat are told.
    pub fn set_mail(&self, mail: Vec<String>) {
        let mut inner = self.inner.locked();
        if inner.mail == mail {
            return;
        }
        if let Some(fold) = inner.fold.as_mut() {
            fold.set_mail(&mail);
            inner.mail = mail;
            self.flush_locked(&mut inner);
        } else {
            inner.mail = mail;
        }
    }

    fn sync_stand_locked(&self, inner: &mut Inner) {
        let (turn, chief_hears, shown) = {
            let stand = self.stand.locked();
            (
                stand.turn.clone(),
                stand.chief_hears.clone(),
                stand.shown.clone(),
            )
        };
        let mut changed = false;
        if inner.turn != turn {
            inner.turn.clone_from(&turn);
            if let Some(fold) = inner.fold.as_mut() {
                fold.set_turn(turn);
                changed = true;
            }
        }
        if inner.chief_hears != chief_hears {
            inner.chief_hears.clone_from(&chief_hears);
            if let Some(fold) = inner.fold.as_mut() {
                fold.set_chief_hears(chief_hears);
                changed = true;
            }
        }
        if inner.shown != shown {
            inner.shown.clone_from(&shown);
            if let Some(fold) = inner.fold.as_mut() {
                fold.set_shown(shown);
                changed = true;
            }
        }
        if changed {
            self.flush_locked(inner);
        }
    }

    fn sync_stand_nonblocking(&self) {
        match self.inner.try_lock() {
            Ok(mut inner) => {
                self.sync_stand_locked(&mut inner);
            }
            Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                let mut inner = poisoned.into_inner();
                self.sync_stand_locked(&mut inner);
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                if !self.stand_sync_scheduled.swap(true, Ordering::AcqRel) {
                    if let Some(feed) = self.me.upgrade() {
                        self.runtime.spawn(async move {
                            let mut inner = feed.inner.locked();
                            feed.stand_sync_scheduled.store(false, Ordering::Release);
                            feed.sync_stand_locked(&mut inner);
                        });
                    } else {
                        self.stand_sync_scheduled.store(false, Ordering::Release);
                    }
                }
            }
        }
    }

    /// The chief that hears what the person types here changed.
    pub fn set_chief_hears(&self, chief: Option<String>) {
        {
            let mut stand = self.stand.locked();
            if stand.chief_hears == chief {
                return;
            }
            stand.chief_hears = chief;
        }
        self.sync_stand_nonblocking();
    }

    /// The chat is its project's chief.
    pub fn seat_chief(&self) {
        let mut inner = self.inner.locked();
        if inner.chief {
            return;
        }
        inner.chief = true;
        if let Some(fold) = inner.fold.as_mut() {
            fold.set_chief(true);
            self.flush_locked(&mut inner);
        }
    }

    /// The goal the chat works on changed; clients already hearing the chat are told.
    pub fn set_goal(&self, goal: Option<ChatGoal>) {
        let mut inner = self.inner.locked();
        if inner.goal == goal {
            return;
        }
        inner.goal.clone_from(&goal);
        if let Some(fold) = inner.fold.as_mut() {
            fold.set_goal(goal);
            self.flush_locked(&mut inner);
        }
    }

    pub fn set_handoff(&self, handoff: Option<sikemux_view::chat::Handoff>) {
        let mut inner = self.inner.locked();
        if inner.handoff == handoff {
            return;
        }
        inner.handoff.clone_from(&handoff);
        if let Some(fold) = inner.fold.as_mut() {
            fold.set_handoff(handoff);
            self.flush_locked(&mut inner);
        }
    }

    pub fn set_expired_cache(&self, expired: Option<sikemux_view::chat::ExpiredCache>) {
        let mut inner = self.inner.locked();
        if inner.expired_cache == expired {
            return;
        }
        inner.expired_cache.clone_from(&expired);
        if let Some(fold) = inner.fold.as_mut() {
            fold.set_expired_cache(expired);
            self.flush_locked(&mut inner);
        }
    }

    /// How the chat's turn stands changed; clients already hearing the chat are told.
    pub fn set_turn(&self, turn: Option<TurnState>) {
        {
            let mut stand = self.stand.locked();
            if stand.turn == turn {
                return;
            }
            stand.turn = turn;
        }
        self.sync_stand_nonblocking();
    }

    /// An agent one of its running calls reaches has just been named; clients already hearing
    /// the chat are told.
    pub fn rename_agents(&self) {
        let mut inner = self.inner.locked();
        if let Some(fold) = inner.fold.as_mut() {
            fold.rename_agents();
            self.flush_locked(&mut inner);
        }
    }

    /// The chat's unsent draft changed; clients already hearing the chat are told.
    pub fn set_draft(&self, draft: Option<ChatDraft>) {
        let mut inner = self.inner.locked();
        if let Some(fold) = inner.fold.as_mut() {
            fold.set_draft(draft);
            self.flush_locked(&mut inner);
        }
    }

    fn queue_changed(&self, inner: &mut Inner) {
        let queued = queued_view(&inner.queued);
        if let Some(fold) = inner.fold.as_mut() {
            fold.set_queued(queued);
        }
        self.flush_locked(inner);
    }

    pub fn close(&self) {
        let mut inner = self.inner.locked();
        inner.closed = true;
    }

    /// Lets go of everything the chat holds in memory once it sleeps, writing out what is not
    /// yet on disk, so clients can still attach, page and find through its history, and
    /// hear the chat when it wakes in this feed, as do the clients that heard it go to sleep:
    /// for them it keeps the fold, which is what tells them each change.
    /// Answers how many bytes of history it keeps.
    pub fn rest(&self) -> u64 {
        let mut inner = self.inner.locked();
        inner.closed = false;
        if inner.subscribers.is_empty() {
            inner.fold = None;
            self.clear_warm(&inner);
        }
        let bytes = inner.replay.rest();
        self.account(&inner);
        bytes
    }

    /// The chat stopped and can be opened again, so its history file stays once the feed goes.
    pub fn outlive_chat(&self) {
        if let Some(history) = self.inner.locked().replay.history.as_mut() {
            history.outlive_chat(true);
        }
    }

    /// The chat woke on the feed it slept with, so its history goes with it again.
    pub fn woke(&self) {
        if let Some(history) = self.inner.locked().replay.history.as_mut() {
            history.outlive_chat(false);
            history.decompress();
        }
    }

    /// Keeps what the agent says from the clients until [`Feed::let_out`]. A
    /// resumed session replays its whole saved history while it starts, more
    /// than a client could be sent a change at a time.
    pub fn hold(&self) {
        let mut inner = self.inner.locked();
        self.flush_locked(&mut inner);
        inner.holding = true;
        self.clear_warm(&inner);
    }

    /// Sends every client what it was kept from once the history is in: only that when it
    /// can keep the rows it holds, else the chat as it stands.
    pub fn let_out(&self) {
        let mut inner = self.inner.locked();
        if !inner.holding {
            return;
        }
        if inner.subscribers.is_empty() {
            inner.holding = false;
            if std::mem::take(&mut inner.earlier_unsent) {
                inner.earlier_seq = Some(self.send_view(&mut inner));
            }
            self.let_go(&mut inner);
            return;
        }
        self.flush_locked(&mut inner);
        inner.holding = false;
        let since = inner.replay.seq;
        if inner.replay.is_trimmed() && !inner.replay.keeps_history() {
            self.fold(&mut inner).set_earlier_lost();
        }
        self.fold(&mut inner).flush();
        let seq = inner.replay.delivered();
        self.fold(&mut inner).number(seq + 1);
        let older = Self::holds_older(&inner);
        let anew = std::mem::take(&mut inner.earlier_unsent);
        if anew {
            inner.earlier_seq = Some(seq);
        }
        let fold = self.fold(&mut inner);
        let changes = (!anew)
            .then(|| fold.catch_up(since).or_else(|| fold.added_since(since)))
            .flatten()
            .unwrap_or_else(|| {
                vec![ChatChange::View {
                    view: Box::new(fold.view(older)),
                }]
            });
        let is_view = matches!(changes.as_slice(), [ChatChange::View { .. }]);
        if let Some(frame) = self.frame(seq, &changes) {
            inner.subscribers.retain(|_, subscriber| {
                if is_view {
                    subscriber.behind = None;
                }
                subscriber.client.send(frame.clone())
            });
        }
    }

    /// Makes the paths the chat's agent names whole against `cwd`, and numbers the lines
    /// of its edits from where they sit in their files.
    pub fn work_in(&self, cwd: PathBuf) {
        let folder = cwd.clone();
        let place: Place =
            Arc::new(move |path: &str, text: &str| line_of(&folder.join(path), text));
        let mut inner = self.inner.locked();
        if let Some(fold) = inner.fold.as_mut() {
            fold.work_in(cwd.clone(), place.clone());
        }
        inner.work = Some((cwd, place));
    }

    /// Names the agents its agent's calls reach by their names, as `agents` finds them.
    pub fn know_agents(&self, agents: Agents) {
        let mut inner = self.inner.locked();
        if let Some(fold) = inner.fold.as_mut() {
            fold.know_agents(agents.clone());
        }
        inner.agents = Some(agents);
    }

    /// Whether the chat holds anything said, as one read back from disk may.
    pub fn holds_said(&self) -> bool {
        Self::said(&self.inner.locked())
    }

    fn said(inner: &Inner) -> bool {
        inner.replay.entries.iter().any(|entry| {
            entry.event.kind == ChatEventKind::SessionUpdate
                && UpdateKind::within(&entry.event.payload).is_some_and(|kind| !kind.standing())
        })
    }

    pub fn offer_effort(&self) {
        let mut inner = self.inner.locked();
        inner.offers_effort = true;
        if let Some(fold) = inner.fold.as_mut() {
            fold.offer_effort();
        }
    }

    pub fn set_start(&self, start: ChatStart) {
        let mut inner = self.inner.locked();
        if inner
            .reach
            .as_ref()
            .is_some_and(|(followed, _)| *followed != start.session_id)
        {
            inner.reach = None;
        }
        if let Some(options) = start
            .setup
            .get("configOptions")
            .filter(|options| options.is_array())
        {
            inner.config_options = Some(options.clone());
        }
        inner.start = Some(start);
    }

    /// Lets go of what the chat's last agent offers, as another agent takes the chat up.
    pub fn leave_agent(self: &Arc<Self>) {
        {
            let mut inner = self.inner.locked();
            inner.start = None;
            inner.config_options = None;
            inner.status = None;
            inner.reach = None;
            inner.offers_effort = false;
            if let Some(fold) = inner.fold.as_mut() {
                fold.leave_agent();
            }
        }
        for update in [
            json!({ "sessionUpdate": UpdateKind::ConfigOptionUpdate, "configOptions": [] }),
            json!({ "sessionUpdate": UpdateKind::AvailableCommandsUpdate, "availableCommands": [] }),
        ] {
            self.emit(
                ChatEventKind::SessionUpdate,
                json!({ "sessionId": self.agent_id, "update": update }),
            );
        }
    }

    pub fn set_permission_mode(&self, mode: PermissionMode) {
        let mut inner = self.inner.locked();
        inner.permission_mode = mode;
        if let Some(fold) = inner.fold.as_mut() {
            fold.set_permission_mode(mode);
        }
        self.flush_locked(&mut inner);
    }

    pub fn set_permission_policy(
        &self,
        policy: Option<sikemux_view::org_catalog::PermissionPolicyLock>,
    ) {
        let mut inner = self.inner.locked();
        if inner.permission_policy == policy {
            return;
        }
        inner.permission_policy = policy.clone();
        if let Some(fold) = inner.fold.as_mut() {
            fold.set_permission_policy(policy);
        }
        self.flush_locked(&mut inner);
    }

    /// Returns all session-mode config option ids (`category == "mode"`) advertised by this chat.
    pub fn session_mode_ids(&self) -> Vec<String> {
        let inner = self.inner.locked();
        inner
            .config_options
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|row| {
                row.get("category")
                    .and_then(Value::as_str)
                    .is_some_and(|category| category.trim().eq_ignore_ascii_case("mode"))
            })
            .filter_map(|row| row.get("id").and_then(Value::as_str).map(str::to_owned))
            .collect()
    }

    pub fn set_changing_mode(&self, changing: bool) {
        let mut inner = self.inner.locked();
        if let Some(fold) = inner.fold.as_mut() {
            fold.set_changing_mode(changing);
        }
        self.flush_locked(&mut inner);
    }

    pub fn permission_mode(&self) -> PermissionMode {
        self.inner.locked().permission_mode
    }

    /// Numbers what the chat takes in from high up, so what is read further back into the
    /// session can go before it. Only a chat that holds nothing yet does.
    pub fn leave_room(&self) {
        let mut inner = self.inner.locked();
        if inner.replay.next_index == 0 && inner.replay.entries.is_empty() {
            inner.replay.next_index = EARLIER_ROOM;
        }
    }

    /// The CLI's record of the session holds more before what the chat holds, which
    /// `earlier` reads once a client pages back that far.
    pub fn tell_earlier(&self, earlier: Earlier) {
        *self.earlier.locked() = Some(earlier);
        let mut inner = self.inner.locked();
        if std::mem::replace(&mut inner.has_earlier, true) {
            return;
        }
        if inner.holding {
            inner.earlier_unsent = true;
            return;
        }
        let seq = self.send_view(&mut inner);
        inner.earlier_seq = Some(seq);
    }

    /// Reads further back into the session until the history holds `turns` turns before
    /// `before`, or nothing earlier is left.
    fn reach_back(&self, before: u64, turns: usize) {
        let mut earlier = self.earlier.locked();
        loop {
            {
                let inner = self.inner.locked();
                let enough = !inner.has_earlier
                    || inner
                        .replay
                        .plan(PageOf::Before(before), turns)
                        .is_ok_and(|planned| planned.beyond);
                if enough {
                    return;
                }
            }
            let read = match earlier.as_mut() {
                Some(read) => read(),
                None => Ok(None),
            };
            let mut inner = self.inner.locked();
            let went_in = match read {
                Ok(Some(updates)) => inner.replay.prepend(updates),
                Ok(None) => false,
                Err(error) => {
                    eprintln!("sikemux core: the start of a chat could not be read: {error}");
                    false
                }
            };
            self.account(&inner);
            if !went_in {
                inner.has_earlier = false;
                *earlier = None;
                return;
            }
        }
    }

    /// The history now holds everything the CLI's record of `session` holds, up to `reach`.
    pub fn reached(&self, session: &str, reach: Reach) {
        self.inner.locked().reach = Some((session.to_owned(), reach));
    }

    /// How far into the CLI's record of `session` the history reaches, when it follows it.
    pub fn reach(&self, session: &str) -> Option<Reach> {
        let inner = self.inner.locked();
        let (followed, reach) = inner.reach.as_ref()?;
        (followed == session).then(|| reach.clone())
    }

    /// The session the history follows and how far into its CLI's record it reaches.
    pub fn followed(&self) -> Option<(String, Reach)> {
        self.inner.locked().reach.clone()
    }

    /// What the agent last called this session, as the host's rail shows it.
    pub fn title(&self) -> Option<String> {
        let inner = self.inner.locked();
        if inner.chief {
            Some(sikemux_view::chat::CHIEF_ROLE.to_owned())
        } else {
            inner.title.clone()
        }
    }

    /// Sets the feed's title directly so chats without a local workspace record
    /// (such as linked-host workers) surface explicit spawn titles.
    pub fn set_title(&self, title: &str) -> bool {
        let Some(title) = replay::title(title).filter(|title| !title.starts_with('/')) else {
            return false;
        };
        let mut inner = self.inner.locked();
        if inner.chief || inner.title.as_deref() == Some(title.as_str()) {
            return false;
        }
        inner.title = Some(title);
        true
    }

    /// What the agent's CLI last said this session has cost, in dollars.
    pub fn cost_usd(&self) -> Option<f64> {
        self.inner.locked().cost_usd
    }

    /// What the chat said from index `from` on, or over its last `turns`.
    pub fn excerpt(&self, from: Option<u64>, turns: usize, max_bytes: usize) -> Excerpt {
        self.viewed();
        let mut inner = self.inner.locked();
        inner.replay.reload();
        self.account(&inner);
        let (said, skipped, next) = inner.replay.excerpt(from, turns, max_bytes);
        Excerpt {
            feed: self.id.clone(),
            said,
            skipped,
            next,
        }
    }

    /// What the person wrote, oldest first, as [`Replay::persons_words`] picks it.
    pub fn persons_words(&self, budget: usize, longest: usize) -> Vec<String> {
        let mut inner = self.inner.locked();
        inner.replay.reload();
        self.account(&inner);
        inner.replay.persons_words(budget, longest)
    }

    /// The newest exchanges with the person, as [`Replay::exchanges`] picks them.
    pub fn exchanges(&self, count: usize, longest: usize) -> Vec<(String, String)> {
        let mut inner = self.inner.locked();
        inner.replay.reload();
        self.account(&inner);
        inner.replay.exchanges(count, longest)
    }

    /// The newest exchanges with anyone (the person, triggers, board cards, or other agents),
    /// as [`Replay::all_exchanges`] picks them.
    pub fn all_exchanges(&self, count: usize, longest: usize) -> Vec<Exchange> {
        let mut inner = self.inner.locked();
        inner.replay.reload();
        self.account(&inner);
        inner.replay.all_exchanges(count, longest)
    }

    /// What the agent wrote back to its newest messages, as [`Replay::answers`] picks it.
    pub fn answers(&self, count: usize, longest: usize) -> Vec<String> {
        let mut inner = self.inner.locked();
        inner.replay.reload();
        self.account(&inner);
        inner.replay.answers(count, longest)
    }

    /// Every exchange (from the person, triggers, board cards, or other agents), whole, and the
    /// commands the agent ran with their outcomes, for another agent taking the chat over.
    pub fn handed_over(&self) -> HandedOver {
        let mut inner = self.inner.locked();
        inner.replay.reload();
        self.account(&inner);
        inner.replay.handed_over()
    }

    /// Where the turn in progress, or the last one, starts in the history.
    pub fn turn_start(&self) -> Option<u64> {
        let mut inner = self.inner.locked();
        inner.replay.reload();
        self.account(&inner);
        inner.replay.turn_start()
    }

    /// What was sent to start the turn in progress, or the last one.
    pub fn turn_prompt(&self) -> Option<String> {
        let mut inner = self.inner.locked();
        inner.replay.reload();
        self.account(&inner);
        inner.replay.turn_prompt()
    }

    /// What the person said in the turn in progress, or the last one.
    pub fn person_said(&self) -> Vec<String> {
        let mut inner = self.inner.locked();
        inner.replay.reload();
        self.account(&inner);
        inner.replay.person_said()
    }

    /// Whether the person wrote directly in the turn in progress, or the last one (not only an
    /// ask answer).
    pub fn person_wrote_directly(&self) -> bool {
        let mut inner = self.inner.locked();
        inner.replay.reload();
        self.account(&inner);
        inner.replay.person_wrote_directly()
    }

    pub fn has_person_prompt(&self) -> bool {
        let mut inner = self.inner.locked();
        inner.replay.reload();
        self.account(&inner);
        inner.replay.has_person_prompt()
    }

    pub fn last_answer(&self) -> Option<String> {
        let mut inner = self.inner.locked();
        inner.replay.reload();
        self.account(&inner);
        inner.replay.last_answer()
    }

    pub fn ran_something(&self) -> bool {
        let mut inner = self.inner.locked();
        inner.replay.reload();
        self.account(&inner);
        inner.replay.ran_something()
    }

    /// Whether the last turn it holds has not ended.
    pub fn in_turn(&self) -> bool {
        self.inner.locked().replay.in_turn
    }

    /// Drops a pending prompt expectation when a turn is cut off before `TurnStarted`.
    pub fn clear_awaiting(&self) {
        self.inner.locked().replay.awaiting = false;
    }

    /// Whether every prompt the agent was sent has had its turn end, and no turn is open.
    pub fn settled(&self) -> bool {
        let inner = self.inner.locked();
        !inner.replay.in_turn && !inner.replay.awaiting
    }

    pub fn reconnecting(&self) -> Option<u32> {
        self.inner.locked().replay.reconnecting
    }

    pub fn running_subagents(&self) -> u32 {
        self.inner.locked().replay.work.running_subagents() as u32
    }

    /// When one of the chat's subagents last said or did anything.
    pub fn subagent_heard(&self) -> Option<std::time::Instant> {
        self.inner.locked().replay.work.subagent_heard()
    }

    pub fn running_tasks(&self) -> u32 {
        self.inner.locked().replay.work.running_tasks() as u32
    }

    pub fn running_task(&self) -> Option<String> {
        self.inner.locked().replay.work.running_task()
    }

    /// The agent's process went away, and every subagent and background task
    /// it had going went with it. The chat is told each one ended.
    pub fn agent_gone(&self) {
        self.end_work(Work::endings);
    }

    /// The turn's subagents went quiet for too long, which the chat is told failed.
    pub fn give_up_subagents(&self) {
        self.end_work(|work| work.subagent_endings(Subagent::Failed).collect());
    }

    fn end_work(&self, endings: impl FnOnce(&Work) -> Vec<Value>) {
        let mut inner = self.inner.locked();
        for mut payload in endings(&inner.replay.work) {
            stamp(&mut payload);
            let index = inner.replay.push(ChatEventKind::SessionUpdate, &payload);
            self.fold_in(&mut inner, index, ChatEventKind::SessionUpdate, &payload);
        }
        self.account(&inner);
        self.flush_locked(&mut inner);
    }

    pub fn start(&self) -> Option<ChatStart> {
        self.inner.locked().start.clone()
    }

    /// What the chat's turns showed changed; clients already hearing it are told.
    pub fn set_shown(&self, shown: Vec<TurnShown>) {
        {
            let mut stand = self.stand.locked();
            if stand.shown == shown {
                return;
            }
            stand.shown = shown;
        }
        self.sync_stand_nonblocking();
    }

    /// The step of its plan the agent is on, of a plan it said at `since` or later.
    pub fn plan_on(&self, since: u64) -> Option<String> {
        let stand = self.stand.locked();
        stand.plan_on.clone().filter(|_| stand.plan_at >= since)
    }

    /// What a plan it said at `since` or later leaves open: a step it never started, or the
    /// first of several unfinished. One step left in progress is taken as a forgotten tick.
    pub fn plan_left(&self, since: u64) -> Option<String> {
        let stand = self.stand.locked();
        stand.plan_left.clone().filter(|_| stand.plan_at >= since)
    }

    pub fn config_options(&self) -> Option<Value> {
        let inner = self.inner.locked();
        inner
            .fold
            .as_ref()
            .and_then(|fold| fold.config_options().cloned())
            .or_else(|| inner.config_options.clone())
    }

    pub fn forget_permission(&self, request_id: &str) {
        let mut inner = self.inner.locked();
        inner.replay.forget_permission(request_id);
        self.account(&inner);
        if let Some(fold) = inner.fold.as_mut() {
            fold.forget_permission(request_id);
        }
        self.flush_locked(&mut inner);
    }

    /// Returns a folded `ChatView` snapshot of the feed's current tail (including native
    /// `WorkFold` rows) without mutating subscriber state or waking a resting agent.
    pub fn snapshot_view(&self) -> sikemux_view::chat::ChatView {
        let mut inner = self.inner.locked();
        let older = Self::holds_older(&inner);
        self.fold(&mut inner).view(older)
    }

    /// The rows before `before` in this run of the chat, which a client
    /// shown only the chat's end scrolls back to.
    pub fn history(&self, feed: &str, before: u64, turns: usize) -> Result<ChatPage, String> {
        if feed != self.id {
            return Err("the chat started again; open it again to see its history".into());
        }
        self.page(feed, Anchor::Before(before), turns, None)
    }

    /// The rows `anchor` asks for in this run of the chat, `turns` of them at most: those
    /// before or after an event, or around the row holding one.
    /// With `session`, the rows are that subagent's rather than the chat's own.
    pub fn page(
        &self,
        feed: &str,
        anchor: Anchor,
        turns: usize,
        session: Option<&str>,
    ) -> Result<ChatPage, String> {
        if feed != self.id {
            return Err("the chat started again; open it again to see its history".into());
        }
        let turns = turns.clamp(1, MAX_PAGE_TURNS);
        match anchor {
            Anchor::Before(before) => {
                self.page_of(PageOf::Before(before), turns, ROW_BYTES, session)
            }
            Anchor::After(after) => self.page_of(PageOf::After(after), turns, ROW_BYTES, session),
            Anchor::Around(event) => {
                let half = (turns / 2).max(1);
                let before = PageOf::Before(event.saturating_add(1));
                let mut page = self.page_of(before, half, ROW_BYTES / 2, session)?;
                let newer = self.page_of(PageOf::After(event), half, ROW_BYTES / 2, session)?;
                let held: HashSet<String> = page.rows.iter().map(|row| row.id.clone()).collect();
                page.rows
                    .extend(newer.rows.into_iter().filter(|row| !held.contains(&row.id)));
                page.subagents.extend(newer.subagents);
                page.newer_after = newer.newer_after;
                Ok(page)
            }
        }
    }

    pub fn find(
        &self,
        client: ClientId,
        params: &super::find::FindParams,
    ) -> Result<super::find::FindAnswer, String> {
        if params.feed != self.id {
            return Err("the chat started again; open it again to find in it".into());
        }
        let number = {
            let mut finding = self.finding.locked();
            let number = finding.get(&client).map_or(0, |number| number + 1);
            finding.insert(client, number);
            number
        };
        let rows = FindRows {
            feed: self,
            client,
            number,
            cache: std::cell::RefCell::new(None),
        };
        let answer = super::find::step(&rows, params);
        let mut finding = self.finding.locked();
        if finding.get(&client) == Some(&number) {
            finding.remove(&client);
        }
        answer
    }

    fn page_of(
        &self,
        side: PageOf,
        turns: usize,
        budget: usize,
        session: Option<&str>,
    ) -> Result<ChatPage, String> {
        self.viewed();
        if let PageOf::Before(before) = side {
            self.reach_back(before, turns);
        }
        for _ in 0..2 {
            let planned = self.inner.locked().replay.plan(side, turns)?;
            let mut events = match &planned.reader {
                Some(reader) => match reader.range(planned.lo, planned.hi) {
                    Ok(events) => events,
                    Err(_) if !reader.still_current() => continue,
                    Err(error) => return Err(error.to_string()),
                },
                None => Vec::new(),
            };
            if planned
                .reader
                .as_ref()
                .is_some_and(|reader| !reader.still_current())
            {
                continue;
            }
            let edge = planned.edge(side);
            let ask = planned.ask();
            events.extend(planned.held);
            let mut inner = self.inner.locked();
            let page = inner.replay.with_spawns(Page {
                events,
                older_before: None,
                first: planned.lo,
            });
            return Ok(self.fold(&mut inner).page_of(
                &page.events,
                side,
                budget,
                edge,
                session,
                ask,
            ));
        }
        Err("that part of the chat changed; ask again".into())
    }

    /// The message `message_id`'s text parts with the sentences left out of them back in place:
    /// from the rows the chat holds, else from a fold of its history from the event that opened
    /// it, over the turn it is in and the next, which hold the turn's end and its sourcing.
    pub fn left_out(&self, message_id: &str) -> Vec<sikemux_view::chat::RestoredPart> {
        let held = self
            .fold(&mut self.inner.locked())
            .left_out_shown(message_id);
        if !held.is_empty() {
            return held;
        }
        let Some(index) = sikemux_fold::row_event(message_id) else {
            return Vec::new();
        };
        let Ok(page) = self.page_of(PageOf::From(index), 2, ROW_BYTES, None) else {
            return Vec::new();
        };
        (page.rows.iter())
            .find(|row| row.id == message_id)
            .map(sikemux_fold::restored_parts)
            .unwrap_or_default()
    }

    pub fn tool_detail(&self, tool_call_id: &str) -> Option<ToolDetail> {
        let mut inner = self.inner.locked();
        if let Some(detail) = self.fold(&mut inner).tool_detail(tool_call_id) {
            return Some(detail);
        }
        let inner = &*inner;
        inner.replay.tool_detail(tool_call_id, inner.work.as_ref())
    }
}

/// The rows a find reads: those the fold holds while the place it reads from is among them,
/// else lock-free pages folded directly from a cached history snapshot.
struct FindRows<'a> {
    feed: &'a Feed,
    client: ClientId,
    number: u64,
    cache: std::cell::RefCell<Option<(replay::FindSource, sikemux_fold::FindContext)>>,
}

impl FindRows<'_> {
    fn load_cache(&self) -> Result<(), String> {
        let needs_load = self
            .cache
            .borrow()
            .as_ref()
            .is_none_or(|(source, _)| !source.still_current());
        if !needs_load {
            return Ok(());
        }
        let (source, ctx) = {
            let mut inner = self.feed.inner.locked();
            let ctx = self.feed.fold(&mut inner).find_context();
            let source = inner.replay.find_source()?;
            (source, ctx)
        };
        source.preload()?;
        *self.cache.borrow_mut() = Some((source, ctx));
        Ok(())
    }
}

impl super::find::Rows for FindRows<'_> {
    fn batch(
        &self,
        wanted: PageOf,
        budget: usize,
    ) -> Result<(Vec<sikemux_view::chat::ChatMessage>, bool), String> {
        let held = {
            let mut inner = self.feed.inner.locked();
            self.feed.fold(&mut inner);
            let has_older = Feed::holds_older(&inner);
            let fold = self.feed.fold(&mut inner);
            let inside = fold.floor().is_some_and(|floor| match wanted {
                PageOf::Before(before) => before > floor,
                PageOf::After(after) => after >= floor,
                PageOf::From(from) => from >= floor,
            });
            inside.then(|| (fold.held(wanted, budget), has_older))
        };
        if let Some(((rows, all), has_older)) = held {
            let last = all && (!matches!(wanted, PageOf::Before(_)) || !has_older);
            return Ok((rows, last));
        }
        self.feed.viewed();
        let mut side = wanted;
        loop {
            if let PageOf::Before(before) = side {
                if self.feed.inner.locked().has_earlier {
                    self.feed.reach_back(before, MAX_PAGE_TURNS);
                    *self.cache.borrow_mut() = None;
                }
            }
            let mut attempt = 0;
            let (rows, beyond, boundary) = loop {
                attempt += 1;
                self.load_cache()?;
                let read = {
                    let guard = self.cache.borrow();
                    let Some((source, ctx)) = guard.as_ref() else {
                        return Ok((Vec::new(), true));
                    };
                    match source.read_batch(side, budget as u64) {
                        Ok(batch) if source.still_current() => {
                            let rows =
                                sikemux_fold::rows_for_find(&batch.events, side, batch.ask, ctx);
                            Ok((rows, batch.beyond, batch.boundary))
                        }
                        Ok(_) => Err(None),
                        Err(_) if !source.still_current() => Err(None),
                        Err(error) => Err(Some(error)),
                    }
                };
                match read {
                    Ok(done) => break done,
                    Err(Some(error)) => return Err(error),
                    Err(None) if attempt < 2 => {
                        *self.cache.borrow_mut() = None;
                    }
                    Err(None) => return Err("that part of the chat changed; ask again".into()),
                }
            };
            if !rows.is_empty() || !beyond || self.superseded() {
                return Ok((rows, !beyond));
            }
            side = match side {
                PageOf::Before(_) => PageOf::Before(boundary),
                PageOf::After(_) | PageOf::From(_) => PageOf::After(boundary),
            };
        }
    }

    fn superseded(&self) -> bool {
        self.feed.finding.locked().get(&self.client) != Some(&self.number)
    }
}

fn config_options_in(payload: &Value) -> Option<&Value> {
    let update = payload.get("update")?;
    if UpdateKind::parse(update.get("sessionUpdate")?.as_str()?)
        != Some(UpdateKind::ConfigOptionUpdate)
    {
        return None;
    }
    update
        .get("configOptions")
        .filter(|options| options.is_array())
}

pub(crate) fn reported_cost(payload: &Value) -> Option<f64> {
    let cost = payload.get("update")?.get("cost")?;
    (cost.get("currency")?.as_str()? == "USD").then(|| cost.get("amount")?.as_f64())?
}

#[cfg(test)]
mod tests;
