//! Every chat this core runs, and the feeds of those at rest.

use super::feed::Reach;
use super::*;
use crate::server::chat_state::ChatParts;

/// A chat the core cannot hand over to its replacement now.
#[derive(Clone, Debug)]
pub struct Blocker {
    pub agent_id: String,
    pub provider: String,
    pub title: Option<String>,
    pub reason: String,
}

#[derive(Default)]
pub struct Chats {
    pub chats: Mutex<HashMap<String, Arc<Chat>>>,
    pub next_generation: AtomicU64,
    /// Where each chat keeps everything it said, for phones to page back.
    pub history: Option<PathBuf>,
    /// Where each chat is written down, for a core that starts after this one.
    pub kept: Option<PathBuf>,
    pub resets: reset::LimitResumes,
    pub handoffs: handoff::Handoffs,
    /// The feeds of chats asleep, their history kept on disk for clients to page and find
    /// through without waking anything.
    pub resting: Mutex<Vec<Resting>>,
    /// Every chat asleep or closed that can be opened again, with the history it keeps.
    pub shelf: shelf::Shelf,
    /// Where each capped chat's session stands.
    pub sessions: super::rotation::Sessions,
    unshelving: Mutex<()>,
}

/// A sleeping chat's feed.
pub struct Resting {
    pub agent_id: String,
    pub feed: Arc<Feed>,
    /// The chat's meter as it fell asleep, taken up again as it wakes.
    pub meter: super::cap::KeptMeter,
    pub provider: String,
    pub launch: Option<Box<ChatLaunch>>,
    pub origin: Origin,
}

pub struct Inserted {
    pub chat: Arc<Chat>,
    pub queue: mpsc::UnboundedReceiver<ChatCommand>,
    pub replaced: Vec<Arc<Feed>>,
}

enum TakenRest {
    Same(Box<Resting>),
    Other(Arc<Feed>),
    None,
}

/// The most history kept for chats asleep or closed in all; past it, the one read least lately
/// goes.
const SHELF_BYTES: u64 = 2 * 1024 * 1024 * 1024;

impl Chats {
    /// Where each chat keeps everything it said.
    pub fn history_dir(&self) -> Option<&std::path::Path> {
        self.history.as_deref()
    }

    pub fn new(data_dir: Option<&std::path::Path>) -> Self {
        let history = data_dir.map(|dir| dir.join("chat-history"));
        Self {
            shelf: shelf::Shelf::load(history.as_deref()),
            history,
            kept: data_dir.map(|dir| dir.join("chats")),
            resets: reset::LimitResumes::new(data_dir),
            handoffs: handoff::Handoffs::new(data_dir),
            sessions: super::rotation::Sessions::load(data_dir),
            ..Self::default()
        }
    }

    /// Removes the history an earlier core left, but for the chats this one
    /// took over and those asleep or closed that can be opened again.
    pub fn clear_history(&self) {
        let Some(dir) = self.history.as_deref() else {
            return;
        };
        let mut keep: Vec<String> = self
            .all()
            .iter()
            .map(|chat| chat.feed.id().to_owned())
            .collect();
        keep.extend(self.shelf.feeds());
        keep.push("kept".to_owned());
        history::clear(dir, &keep);
    }

    /// Every chat whose last turn the network cut short tries it once more,
    /// now that the network is back.
    pub fn retry_offline_failures(&self) {
        for chat in self.all() {
            if chat.offline_failed.swap(false, Ordering::AcqRel) {
                let _ = chat.send(ChatCommand::RetryFailed);
            }
        }
    }

    pub fn get(&self, agent_id: &str) -> Option<Arc<Chat>> {
        self.chats.locked().get(agent_id).cloned()
    }

    /// The chats a client has taken up and hears the events of.
    pub fn followed_by(&self, client: ClientId) -> Vec<String> {
        self.all()
            .into_iter()
            .filter(|chat| chat.feed.has_subscriber(client))
            .map(|chat| chat.agent_id().to_owned())
            .collect()
    }

    pub fn ids(&self) -> Vec<String> {
        self.chats.locked().keys().cloned().collect()
    }

    /// Every agent with a live chat or one resting in memory with a launch to wake on, read under
    /// one lock order (`chats` -> `resting`) so live/resting transitions never leave a gap.
    pub fn open_ids(&self) -> Vec<String> {
        let chats = self.chats.locked();
        let resting = self.resting.locked();
        let mut ids: Vec<String> = chats.keys().cloned().collect();
        ids.extend(
            resting
                .iter()
                .filter(|resting| resting.launch.is_some())
                .map(|resting| resting.agent_id.clone()),
        );
        ids
    }

    pub fn all(&self) -> Vec<Arc<Chat>> {
        self.chats.locked().values().cloned().collect()
    }

    pub fn running(&self, agent_id: &str) -> CoreResult<Arc<Chat>> {
        self.get(agent_id).ok_or_else(|| NOT_RUNNING.into())
    }

    /// The feed clients hear the agent's chat on, running or asleep, without counting as a read.
    pub fn heard(&self, agent_id: &str) -> Option<Arc<Feed>> {
        if let Some(chat) = self.get(agent_id) {
            return Some(chat.feed.clone());
        }
        let resting = self.resting.locked();
        resting
            .iter()
            .find(|resting| resting.agent_id == agent_id)
            .map(|resting| resting.feed.clone())
    }

    /// The feed a client reads the agent's chat from: the running chat's, else the one it
    /// kept when it went to sleep. Reading a sleeping chat starts nothing.
    pub fn readable(&self, agent_id: &str) -> CoreResult<Arc<Feed>> {
        if let Some(chat) = self.get(agent_id) {
            return Ok(chat.feed.clone());
        }
        let feed = (self.resting.locked().iter())
            .find(|resting| resting.agent_id == agent_id)
            .map(|resting| resting.feed.clone())
            .ok_or_else(|| CoreError::from(NOT_RUNNING))?;
        self.shelf.read(agent_id);
        Ok(feed)
    }

    /// Keeps the feed of `chat`, which went to sleep, with only its history on disk.
    pub fn rest(&self, chat: &Chat) {
        self.shelve(chat);
        self.push_resting(chat);
    }

    fn push_resting(&self, chat: &Chat) {
        let mut launch = chat.current_now();
        if launch.resume_id.is_none() {
            let kind = crate::agent_catalog::AgentKind::from_name(&launch.provider);
            launch.resume_id = chat
                .feed
                .start()
                .map(|start| start.session_id)
                .filter(|id| crate::sessions::is_session_id(kind, id));
        }
        let mut resting = self.resting.locked();
        resting.retain(|resting| resting.agent_id != chat.agent_id());
        resting.push(Resting {
            agent_id: chat.agent_id().to_owned(),
            feed: chat.feed.clone(),
            meter: chat.meter.kept(),
            provider: chat.provider().to_owned(),
            launch: Some(Box::new(launch)),
            origin: chat.origin.clone(),
        });
    }

    /// The launch, origin, and feed kept when a chat stopped and rested in memory.
    pub fn resting_snapshot(&self, agent_id: &str) -> Option<(ChatLaunch, Origin, Arc<Feed>)> {
        let resting = self.resting.locked();
        resting
            .iter()
            .find(|resting| resting.agent_id == agent_id)
            .and_then(|resting| {
                Some((
                    resting.launch.as_deref()?.clone(),
                    resting.origin.clone(),
                    resting.feed.clone(),
                ))
            })
    }

    /// Keeps the history of `chat`, which stopped, on disk to show when it is opened again on
    /// its session, letting go of the history read least lately once all those kept pass their
    /// size. A chat that never had a session keeps nothing.
    fn shelve(&self, chat: &Chat) {
        chat.cut_turn();
        let bytes = chat.feed.rest();
        let launch = chat.current_now();
        let start = chat.feed.start();
        let follows = chat.feed.followed();
        let session = (start.as_ref().map(|start| start.session_id.clone()))
            .or_else(|| launch.resume_id.clone())
            .or_else(|| follows.as_ref().map(|(session, _)| session.clone()))
            .or_else(|| {
                (self.shelf.get(chat.agent_id()))
                    .filter(|shelved| shelved.feed == chat.feed.id())
                    .map(|shelved| shelved.session)
            });
        let Some(session) = session else {
            return;
        };
        let account = crate::agent_catalog::AgentKind::from_name(&launch.provider)
            .and_then(|kind| crate::sessions::roots::account_root(kind, None, &launch.env));
        let mut shelved = shelf::Shelved {
            feed: chat.feed.id().to_owned(),
            reach: follows
                .filter(|(followed, _)| *followed == session)
                .map(|(_, reach)| reach),
            session,
            provider: launch.provider.clone(),
            cwd: launch.cwd.clone(),
            account,
            permission_mode: chat.feed.permission_mode(),
            claude: chat.provider() == "claude",
            start,
            transcript: None,
            running: false,
            bytes,
            read_at: epoch_ms(),
        };
        shelved.transcript = shelved.find_transcript();
        // A turn cut short is in the history already, past where the reach last stood.
        if let Some(reach) = whole_record(&shelved) {
            chat.feed.reached(&shelved.session, reach.clone());
            shelved.reach = Some(reach);
        }
        chat.feed.outlive_chat();
        let feed = shelved.feed.clone();
        let before = self.shelf.put(chat.agent_id(), shelved);
        if let (Some(dir), Some(before)) = (self.history.as_deref(), before) {
            if before.feed != feed {
                history::remove(dir, &before.feed);
            }
        }
        while let Some(oldest) = self.shelf.over(SHELF_BYTES) {
            self.forget(&oldest);
        }
    }

    /// Takes up the history an earlier core kept for the agent's chat, asleep or closed, to
    /// read while it sleeps and to wake on, when it follows `session` if one is named.
    /// Answers the feed when it was taken up just now. Reads the disk, so it blocks.
    pub fn unshelve(&self, agent_id: &str, session: Option<&str>) -> Option<Arc<Feed>> {
        let _one_at_a_time = self.unshelving.locked();
        if self
            .resting
            .locked()
            .iter()
            .any(|resting| resting.agent_id == agent_id)
        {
            return None;
        }
        let (Some(dir), Some(mut shelved)) = (self.history.as_deref(), self.shelf.get(agent_id))
        else {
            return None;
        };
        if session.is_some_and(|session| session != shelved.session) {
            return None;
        }
        if !history::exists(dir, &shelved.feed) {
            self.shelf.take(agent_id);
            return None;
        }
        let feed = Feed::kept(
            agent_id.to_owned(),
            shelved.permission_mode,
            dir,
            &shelved.feed,
        );
        if let Some(start) = shelved.start.clone() {
            feed.set_start(start);
        }
        // A chat that ran when its core stopped wrote on past its reach, as far as its record.
        if shelved.running {
            shelved.reach = whole_record(&shelved).or(shelved.reach);
            shelved.running = false;
            self.shelf.put(agent_id, shelved.clone());
        }
        if let Some(reach) = shelved.reach.clone() {
            feed.reached(&shelved.session, reach);
        }
        feed.rest();
        feed.outlive_chat();
        self.resting.locked().push(Resting {
            agent_id: agent_id.to_owned(),
            provider: shelved.provider,
            feed: feed.clone(),
            meter: Default::default(),
            launch: None,
            origin: Origin::default(),
        });
        Some(feed)
    }

    pub fn know_agents(&self, core: &Arc<Core>, agent_id: &str, feed: &Feed) {
        feed.know_agents(Arc::new(Book {
            core: Arc::downgrade(core),
            caller: agent_id.to_owned(),
        }));
    }

    /// The feeds chats kept while they sleep, which clients still read, by agent.
    pub fn resting_feeds(&self) -> Vec<(String, Arc<Feed>)> {
        (self.resting.locked().iter())
            .map(|resting| (resting.agent_id.clone(), resting.feed.clone()))
            .collect()
    }

    /// Sleeping chats' policy evaluation targets: `(agent_id, provider, launch_cwd, feed)`.
    pub fn resting_policy_targets(&self) -> Vec<(String, String, Option<PathBuf>, Arc<Feed>)> {
        (self.resting.locked().iter())
            .map(|resting| {
                (
                    resting.agent_id.clone(),
                    resting.provider.clone(),
                    resting.launch.as_ref().map(|launch| launch.cwd.clone()),
                    resting.feed.clone(),
                )
            })
            .collect()
    }

    /// Updates a sleeping chat's stored launch permission mode when org policy clamps it.
    pub fn update_resting_permission_mode(&self, agent_id: &str, mode: PermissionMode) {
        if let Some(resting) = self
            .resting
            .locked()
            .iter_mut()
            .find(|resting| resting.agent_id == agent_id)
        {
            if let Some(launch) = resting.launch.as_mut() {
                launch.permission_mode = mode;
            }
        }
    }

    /// The feed the agent's chat kept while it slept, no longer kept apart, when it follows
    /// `session` if one is named. One that follows another session is let go of here, and
    /// stays on disk.
    pub fn take_rest(&self, agent_id: &str, session: Option<&str>) -> Option<Resting> {
        match self.take_rest_for(agent_id, session) {
            TakenRest::Same(rested) => Some(*rested),
            TakenRest::Other(_) | TakenRest::None => None,
        }
    }

    fn take_rest_for(&self, agent_id: &str, session: Option<&str>) -> TakenRest {
        let mut resting = self.resting.locked();
        let Some(at) = resting
            .iter()
            .position(|resting| resting.agent_id == agent_id)
        else {
            return TakenRest::None;
        };
        let rested = resting.remove(at);
        let other = (self.shelf.get(agent_id))
            .is_some_and(|shelved| session.is_some_and(|session| session != shelved.session));
        if other {
            return TakenRest::Other(rested.feed);
        }
        self.shelf.woke(agent_id);
        rested.feed.woke();
        TakenRest::Same(Box::new(rested))
    }

    /// The sleeping chats' feeds, each with its meter and provider.
    pub fn resting_meters(&self) -> Vec<(Arc<Feed>, super::cap::KeptMeter, String)> {
        (self.resting.locked().iter())
            .map(|resting| {
                (
                    resting.feed.clone(),
                    resting.meter,
                    resting.provider.clone(),
                )
            })
            .collect()
    }

    pub fn update_resting_cwd(&self, agent_id: &str, new_cwd: PathBuf) {
        if let Some(feed) = self
            .resting
            .locked()
            .iter()
            .find(|resting| resting.agent_id == agent_id)
            .map(|resting| resting.feed.clone())
        {
            feed.work_in(new_cwd);
        }
    }

    /// Whether the agent's sleeping chat last ran `provider`.
    pub fn rests_as(&self, agent_id: &str, provider: &str) -> bool {
        (self.resting.locked().iter())
            .any(|resting| resting.agent_id == agent_id && resting.provider == provider)
    }

    /// The person's switch for a sleeping chat whose cache expired.
    pub fn resting_keeps_history(
        &self,
        agent_id: &str,
        keep: bool,
    ) -> Option<(Arc<Feed>, super::cap::KeptMeter, String)> {
        let mut resting = self.resting.locked();
        let rested = resting
            .iter_mut()
            .find(|resting| resting.agent_id == agent_id)?;
        rested.meter.keep_history(keep);
        Some((rested.feed.clone(), rested.meter, rested.provider.clone()))
    }

    /// Lets go of what a chat that cannot be opened again kept, its history file with it.
    pub fn forget(&self, agent_id: &str) {
        let _one_at_a_time = self.unshelving.locked();
        self.resting
            .locked()
            .retain(|resting| resting.agent_id != agent_id);
        let (Some(dir), Some(shelved)) = (self.history.as_deref(), self.shelf.take(agent_id))
        else {
            return;
        };
        if self.get(agent_id).is_none() {
            history::remove(dir, &shelved.feed);
        }
    }

    /// Compresses a shelved feed's plain history file only while it is neither active nor in
    /// memory, serialized against unshelve so a waking chat's file is never unlinked under it.
    pub fn compress_shelved(&self, agent_id: &str, feed: &str) -> Option<u64> {
        let dir = self.history.as_deref()?;
        if !history::plain_exists(dir, feed) {
            return None;
        }
        let bytes = {
            let _one_at_a_time = self.unshelving.locked();
            if self
                .chats
                .locked()
                .iter()
                .any(|(id, chat)| id == agent_id || chat.feed.id() == feed)
            {
                return None;
            }
            if self
                .resting
                .locked()
                .iter()
                .any(|resting| resting.agent_id == agent_id || resting.feed.id() == feed)
            {
                return None;
            }
            let still_resting = self
                .shelf
                .get(agent_id)
                .is_some_and(|shelved| !shelved.running && shelved.feed == feed);
            if !still_resting {
                return None;
            }
            history::compress_file(dir, feed).ok()??
        };
        self.shelf.update_bytes(agent_id, feed, bytes);
        Some(bytes)
    }

    /// Lets go of the kept history of each chat closed or asleep whose agent no longer keeps
    /// its session, so it is gone from Recent, and that `kept` does not still hold.
    pub fn forget_gone(&self, kept: impl Fn(&str) -> bool) {
        for agent_id in self.shelf.gone_from_recent() {
            if !kept(&agent_id) {
                self.forget(&agent_id);
            }
        }
    }

    pub fn count(&self) -> usize {
        self.chats.locked().len()
    }

    /// Whether every chat can let go of its agent now.
    pub fn all_handable(&self) -> bool {
        self.all().iter().all(|chat| chat.handable())
    }

    /// How many chats are in a turn, waiting on the person or unable to hand
    /// their agent over, which an update nobody asked for waits on.
    pub fn in_turn(&self) -> usize {
        self.all()
            .iter()
            .filter(|chat| !chat.handable() || chat.state_now().busy())
            .count()
    }

    /// The chats at work that an update now would stop and start again
    /// rather than carry over.
    pub fn blockers(&self) -> Vec<Blocker> {
        let mut blockers: Vec<Blocker> = self
            .all()
            .iter()
            .filter(|chat| !chat.handable())
            .map(|chat| Blocker {
                agent_id: chat.agent_id().to_owned(),
                provider: chat.provider().to_owned(),
                title: chat.feed.title(),
                reason: if chat.is_ready() {
                    "busy".to_owned()
                } else {
                    "starting".to_owned()
                },
            })
            .collect();
        blockers.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
        blockers
    }

    pub fn attentions(&self) -> Vec<Attention> {
        let mut attentions: Vec<Attention> = self
            .all()
            .iter()
            .flat_map(|chat| chat.attentions())
            .collect();
        attentions.sort_by_key(|attention| attention.at);
        attentions
    }

    pub fn list(&self) -> Vec<ChatInfo> {
        let mut chats: Vec<ChatInfo> = self.all().iter().map(|chat| chat.info()).collect();
        chats.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
        chats
    }

    pub fn forget_client(&self, client: ClientId) {
        for chat in self.all() {
            chat.feed.unsubscribe(client);
        }
        for resting in self.resting.locked().iter() {
            resting.feed.unsubscribe(client);
        }
    }

    /// Whether `chat` was the agent's current one, which this moves straight into `resting`
    /// without leaving a window where the agent appears closed, then shelves its history.
    pub fn rest_if_current(&self, chat: &Chat) -> bool {
        let current = {
            let mut chats = self.chats.locked();
            let current = chats
                .get(chat.agent_id())
                .is_some_and(|current| current.generation == chat.generation);
            if current {
                chats.remove(chat.agent_id());
                self.push_resting(chat);
            }
            current
        };
        if current {
            self.shelve(chat);
        }
        current
    }

    /// Whether `chat` was the agent's current one, which this removes.
    pub fn remove_if_current(&self, chat: &Chat) -> bool {
        let mut chats = self.chats.locked();
        let current = chats
            .get(chat.agent_id())
            .is_some_and(|current| current.generation == chat.generation);
        if current {
            chats.remove(chat.agent_id());
        }
        current
    }

    fn take(&self, agent_id: &str) -> Option<Arc<Chat>> {
        self.chats.locked().remove(agent_id)
    }

    fn take_all(&self) -> Vec<Arc<Chat>> {
        self.chats.locked().drain().map(|(_, chat)| chat).collect()
    }

    /// Ends the chat at once, killing the agent and everything it started.
    /// Returns the task that ends with it.
    pub fn halt(chat: &Chat) -> Option<tokio::task::JoinHandle<()>> {
        chat.keeper.forget();
        chat.feed.close();
        chat.cancel_permissions();
        chat.end(None);
        let task = chat.task.locked().take()?;
        task.abort();
        Some(task)
    }

    /// Ends the agent's chat, which the person closed, and every command it runs, keeping its
    /// history to show when it is opened again.
    pub fn close(&self, agent_id: &str) {
        if let Some(chat) = self.take(agent_id) {
            let processes = chat.processes();
            let leaves: Vec<_> = processes
                .iter()
                .filter_map(|&pid| sikemux_process::cgroups::leaf_of(pid))
                .collect();
            Self::halt(&chat);
            for pid in processes {
                sikemux_process::terminate_tree(pid, true);
            }
            for leaf in leaves {
                sikemux_process::cgroups::kill_leaf(&leaf);
            }
            self.shelve(&chat);
            // The workspace saves the close soon after, so the history must be findable first.
            self.shelf.flush();
        }
        self.resting
            .locked()
            .retain(|resting| resting.agent_id != agent_id);
    }

    fn stop_chat(
        &self,
        agent_id: &str,
    ) -> Option<(Arc<Chat>, Option<tokio::task::JoinHandle<()>>)> {
        let chat = {
            let mut chats = self.chats.locked();
            let chat = chats.remove(agent_id)?;
            self.push_resting(&chat);
            chat
        };
        let task = Self::halt(&chat);
        self.shelve(&chat);
        Some((chat, task))
    }

    async fn settle_stopped(chat: Arc<Chat>, task: Option<tokio::task::JoinHandle<()>>) {
        let deadline = tokio::time::Instant::now() + STOP_SETTLE;
        if let Some(task) = task {
            let _ = tokio::time::timeout_at(deadline, task).await;
        }
        chat.wait_agent_exit(deadline).await;
    }

    /// Whether the agent had a chat to stop. Its feed rests, so the clients reading it hear the
    /// chat when it starts again on its session.
    pub fn stop(&self, agent_id: &str) -> bool {
        self.stop_chat(agent_id).is_some()
    }

    /// Stops the chat and waits for its aborted task and underlying agent process to exit before
    /// a replacement opens the same session.
    pub async fn stop_and_wait(&self, agent_id: &str) -> bool {
        let Some((chat, task)) = self.stop_chat(agent_id) else {
            return false;
        };
        Self::settle_stopped(chat, task).await;
        true
    }

    /// Stops the chat only when nothing in it is running: no turn, question,
    /// subagent or background task. Answers whether it stopped.
    pub fn stop_if_idle(&self, agent_id: &str) -> bool {
        self.get(agent_id).is_none() || (!self.at_work(agent_id) && self.stop(agent_id))
    }

    /// Stops the chat when idle and waits for its agent process to exit, so callers that
    /// immediately reopen, relocate, or delete the same session do not race its locks.
    pub async fn stop_if_idle_and_wait(&self, agent_id: &str) -> bool {
        if self.get(agent_id).is_none() {
            return true;
        }
        if self.at_work(agent_id) {
            return false;
        }
        if let Some((chat, task)) = self.stop_chat(agent_id) {
            Self::settle_stopped(chat, task).await;
        }
        true
    }

    /// Whether the agent's chat is in a turn or has tasks running.
    pub fn at_work(&self, agent_id: &str) -> bool {
        self.get(agent_id).is_some_and(|chat| {
            chat.state_now().busy()
                || chat.message_waiting()
                || chat.feed.running_tasks() > 0
                || chat.meter.compacting()
        })
    }

    /// Ends every chat's agent, a turn at work ending as stopped, and answers
    /// the chats it ended.
    pub fn stop_all(&self) -> Vec<Arc<Chat>> {
        let chats = self.take_all();
        for chat in &chats {
            chat.feed.agent_gone();
            chat.cut_turn();
            Self::halt(chat);
        }
        chats
    }

    /// Lets go of every chat's agent for a core that replaces this one, and
    /// stops the chats that cannot let go, saying how to start them again.
    pub async fn hand_over(&self) -> Vec<HandOver> {
        let mut releasing = tokio::task::JoinSet::new();
        for chat in self.take_all() {
            if chat.agent_id().starts_with("a2a-") {
                chat.feed.agent_gone();
                chat.cut_turn();
                Self::halt(&chat);
                continue;
            }
            releasing.spawn(chat.hand_over());
        }
        let mut handed = Vec::new();
        while let Some(done) = releasing.join_next().await {
            handed.extend(done.ok());
        }
        handed
    }

    pub fn insert(
        &self,
        core: &Arc<Core>,
        launch: ChatLaunch,
        origin: Origin,
        kept: Option<(Arc<Feed>, TurnProgress)>,
    ) -> CoreResult<Inserted> {
        let chief = core.workspaces().is_chief(&launch.agent_id);
        let capped = chief || core.names().role(&launch.agent_id).is_some();
        let handoff_shown = self.handoffs.shown(&launch.agent_id);
        let kept_session = self
            .sessions
            .kept(&launch.agent_id)
            .filter(|kept| capped || kept.relocated);
        let offers_effort = crate::agent_catalog::agent(&launch.provider)
            .and_then(|agent| agent.chat.as_ref())
            .is_some_and(crate::agent_catalog::ChatDriver::offers_effort);

        let (chat, queue, replaced) = {
            let mut chats = self.chats.locked();
            if chats.contains_key(&launch.agent_id) {
                return Err("This chat is already running".into());
            }
            let (commands, queue) = mpsc::unbounded_channel();
            // A chat waking from sleep goes on in the feed it slept with, so a client reading
            // that feed hears it wake, and the history its start replays is already there.
            let mut replaced = Vec::new();
            let rested = if kept.is_none() {
                match self.take_rest_for(&launch.agent_id, launch.resume_id.as_deref()) {
                    TakenRest::Same(rested) => Some(rested),
                    TakenRest::Other(feed) => {
                        replaced.push(feed);
                        None
                    }
                    TakenRest::None => None,
                }
            } else {
                None
            };
            let history_shown = rested.is_some();
            let rested_meter = rested.as_ref().map(|rested| rested.meter);
            let (feed, flags) = kept.unwrap_or_else(|| {
                let feed = match rested {
                    Some(rested) => {
                        if rested.provider != launch.provider || launch.resume_id.is_none() {
                            rested.feed.leave_agent();
                        }
                        rested.feed
                    }
                    None => Feed::new(
                        launch.agent_id.clone(),
                        launch.permission_mode,
                        self.history.as_deref(),
                    ),
                };
                (feed, TurnProgress::default())
            });
            if offers_effort {
                feed.offer_effort();
            }
            feed.work_in(launch.cwd.clone());
            let project_key = core
                .workspaces()
                .agent(&launch.agent_id)
                .map(|agent| agent.project);
            feed.set_permission_policy((core.chat_above().permission_policy_lock)(
                core,
                project_key.as_deref(),
                &launch.cwd,
            ));
            feed.set_handoff(handoff_shown);
            if chief {
                feed.seat_chief();
            }
            let keeper = Keeper::new(self.kept.as_deref(), feed.id());
            let chat = Arc::new(Chat {
                generation: self.next_generation.fetch_add(1, Ordering::Relaxed),
                model_grant: Mutex::default(),
                commands,
                task: Mutex::new(None),
                feed,
                permissions: Mutex::new(HashMap::new()),
                readiness: watch::channel(Readiness::Starting).0,
                turn: Mutex::new(flags),
                turn_seq: AtomicU64::new(0),
                turn_over: tokio::sync::Notify::new(),
                at_rest: AtomicBool::new(false),
                releasing: AtomicBool::new(false),
                offline_failed: AtomicBool::new(false),
                retry_waits: AtomicBool::new(false),
                reloadable: AtomicBool::new(true),
                moving_on: AtomicBool::new(false),
                needs_sign_in: Mutex::new(None),
                edits: (core.chat_above().new_edits)(),
                cli_version: Mutex::new(None),
                keeper,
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
                chief: AtomicBool::new(capped),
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
                saved_shown: AtomicBool::new(history_shown),
                saved_reading: watch::channel(false).0,
                current: Mutex::new(launch.clone()),
                launch,
                origin,
                core: Arc::downgrade(core),
            });
            if let Some(meter) = rested_meter {
                chat.meter.take_up(meter);
            }
            if let Some(kept) = kept_session {
                super::rotation::take_up(&chat, kept);
            }
            let held = {
                let state = chat.turn.locked();
                (state.turn == Turn::Held).then_some(state.holds)
            };
            if let Some(hold) = held {
                chat.end_held_after(SUBAGENT_WAIT, hold, true);
            }
            let mut resting = self.resting.locked();
            while let Some(pos) = resting
                .iter()
                .position(|item| item.agent_id == chat.agent_id())
            {
                replaced.push(resting.remove(pos).feed);
            }
            drop(resting);
            chats.insert(chat.agent_id().to_owned(), chat.clone());
            (chat, queue, replaced)
        };
        // Seed feed and wake board after dropping `chats` so we never invert lock order with `Boards::state`.
        self.know_agents(core, chat.agent_id(), &chat.feed);
        (core.chat_above().triggers_seed)(core, &chat.feed, chat.agent_id());
        (core.chat_above().messages_seed)(core, &chat.feed, chat.agent_id());
        // A goal that ended while it slept gets its line in the chat now.
        (core.chat_above().board_wake)(core);
        Ok(Inserted {
            chat,
            queue,
            replaced,
        })
    }
}

impl crate::server::part::Part for Chats {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        self.resets.arm_saved(core);
        let mut tasks = vec![super::reset::wake_on_readings(core)];
        if self.history.is_some() {
            let core = core.clone();
            tasks.push(tokio::spawn(async move {
                let resting = core.chats().shelf.resting_feeds();
                if resting.is_empty() {
                    return;
                }
                let _ = tokio::task::spawn_blocking(move || {
                    for (agent_id, feed) in resting {
                        core.chats().compress_shelved(&agent_id, &feed);
                    }
                })
                .await;
            }));
        }
        tasks
    }

    fn flush(&self) {
        self.shelf.flush();
        self.sessions.flush();
    }

    fn client_gone(&self, _core: &Arc<Core>, client: ClientId) {
        self.forget_client(client);
    }
}

/// How far the agent's own record of the session reaches now, for agents read by its length.
fn whole_record(shelved: &shelf::Shelved) -> Option<Reach> {
    if !shelved.claude && !matches!(shelved.reach, Some(Reach::Bytes(_))) {
        return None;
    }
    let length = std::fs::metadata(shelved.transcript.as_deref()?)
        .ok()?
        .len();
    Some(Reach::Bytes(length))
}

/// The agents one chat's calls reach, read from the core's names book as they are now.
struct Book {
    core: std::sync::Weak<Core>,
    caller: String,
}

impl sikemux_fold::AgentBook for Book {
    fn called(&self, named: &str) -> Option<(String, String)> {
        self.core.upgrade()?.names().called(named, &self.caller)
    }

    fn hired(&self, task: &str) -> Option<(String, String)> {
        self.core.upgrade()?.names().hired(&self.caller, task)
    }

    fn model(&self, agent_id: &str) -> Option<String> {
        self.core.upgrade()?.workspaces().agent(agent_id)?.model
    }

    fn started_names(&self) -> Vec<String> {
        self.core
            .upgrade()
            .map(|core| core.names().worker_names(&self.caller))
            .unwrap_or_default()
    }

    fn mention(&self, name: &str) -> Option<sikemux_view::chat::NamedAgent> {
        let core = self.core.upgrade()?;
        if let Some((agent_id, name, cli)) = core.names().named_in_project(name, &self.caller) {
            let face = core.faces().of_closed(&agent_id);
            return Some(sikemux_view::chat::NamedAgent {
                agent_id,
                name,
                cli,
                face,
            });
        }
        (core.chat_above().mention_elsewhere)(&core, &self.caller, name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review of #239: an agent that ran two sessions keeps the history of the newer one, and
    /// taking up the older from Recent must not show it.
    #[tokio::test]
    async fn a_kept_history_is_taken_up_only_for_the_session_it_follows() {
        let data = tempfile::tempdir().unwrap();
        let chats = Chats::new(Some(data.path()));
        let history = data.path().join("chat-history");
        std::fs::create_dir_all(&history).unwrap();
        std::fs::write(history.join("newer-feed.jsonl"), b"").unwrap();
        chats.shelf.put(
            "agent",
            shelf::Shelved {
                feed: "newer-feed".into(),
                session: "newer".into(),
                provider: "claude".into(),
                cwd: data.path().to_path_buf(),
                account: None,
                permission_mode: PermissionMode::WorkspaceWrite,
                claude: true,
                start: None,
                reach: None,
                transcript: None,
                running: false,
                bytes: 0,
                read_at: 0,
            },
        );

        assert!(chats.unshelve("agent", Some("older")).is_none());
        assert!(chats.resting_feeds().is_empty());
        assert!(chats.unshelve("agent", None).is_some());
        assert!(chats.take_rest("agent", Some("older")).is_none());
        assert!(chats.shelf.holds("agent"));
        assert!(history.join("newer-feed.jsonl").is_file());
        assert!(chats.unshelve("agent", Some("newer")).is_some());
        assert!(chats.take_rest("agent", Some("newer")).is_some());
    }

    #[tokio::test]
    async fn startup_compression_skips_woken_or_unshelved_feeds() {
        let data = tempfile::tempdir().unwrap();
        let chats = Chats::new(Some(data.path()));
        let history = data.path().join("chat-history");
        std::fs::create_dir_all(&history).unwrap();
        let sample = br#"{"index":0,"seq":1,"startsTurn":true,"point":true,"event":{"kind":"prompt","payload":{"text":"hello"}}}
"#;
        std::fs::write(history.join("woken-feed.jsonl"), sample).unwrap();
        std::fs::write(history.join("sleeping-feed.jsonl"), sample).unwrap();

        let make_shelved = |feed: &str, session: &str| shelf::Shelved {
            feed: feed.into(),
            session: session.into(),
            provider: "antigravity".into(),
            cwd: data.path().to_path_buf(),
            account: None,
            permission_mode: PermissionMode::Bypass,
            claude: false,
            start: None,
            reach: None,
            transcript: None,
            running: false,
            bytes: sample.len() as u64,
            read_at: 0,
        };
        chats
            .shelf
            .put("woken", make_shelved("woken-feed", "sess-1"));
        chats
            .shelf
            .put("sleeping", make_shelved("sleeping-feed", "sess-2"));

        assert!(chats.unshelve("woken", Some("sess-1")).is_some());
        let rested = chats.take_rest("woken", Some("sess-1")).unwrap();
        assert!(history.join("woken-feed.jsonl").is_file());

        assert!(chats.compress_shelved("woken", "woken-feed").is_none());
        assert!(history.join("woken-feed.jsonl").is_file());
        assert!(!history.join("woken-feed.jsonl.zst").exists());
        drop(rested);

        let compressed = chats.compress_shelved("sleeping", "sleeping-feed");
        assert!(compressed.is_some());
        assert!(!history.join("sleeping-feed.jsonl").exists());
        assert!(history.join("sleeping-feed.jsonl.zst").is_file());
        assert_eq!(
            chats.shelf.get("sleeping").unwrap().bytes,
            compressed.unwrap()
        );
    }

    #[tokio::test]
    async fn stop_and_wait_waits_for_agent_exit_after_task_abort() {
        let chats = Chats::new(None);
        let launch = ChatLaunch {
            agent_id: "agent-codex-stop".into(),
            provider: "codex".into(),
            program: PathBuf::from("codex"),
            args: Vec::new(),
            env: Default::default(),
            cwd: std::env::temp_dir(),
            permission_mode: PermissionMode::Bypass,
            model: None,
            model_provider: None,
            effort: None,
            resume_id: Some("01a29d7f-2ded-7641-9bf7-aa9b6ef0f2f7".into()),
            mcp_servers: Vec::new(),
            account: None,
            fallbacks: Vec::new(),
        };
        let (chat, _rx) = Chat::for_test(launch, true);
        let (exit_tx, exit_rx) = watch::channel(None);
        let writer_lock_held = Arc::new(AtomicBool::new(true));
        chat.note_agent(0, Some(exit_rx));

        struct ReleaseOnDrop {
            tx: Option<watch::Sender<Option<String>>>,
            lock: Arc<AtomicBool>,
        }
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                let tx = self.tx.take().unwrap();
                let lock = self.lock.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                    lock.store(false, Ordering::Release);
                    let _ = tx.send(Some("exited".into()));
                });
            }
        }

        let guard = ReleaseOnDrop {
            tx: Some(exit_tx),
            lock: writer_lock_held.clone(),
        };
        *chat.task.locked() = Some(tokio::spawn(async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        }));
        chats.chats.locked().insert("agent-codex-stop".into(), chat);

        assert!(chats.stop_and_wait("agent-codex-stop").await);
        assert!(
            !writer_lock_held.load(Ordering::Acquire),
            "stop_and_wait must not return before the old agent process exits and releases its writer lock"
        );
    }

    #[tokio::test]
    async fn stop_if_idle_and_wait_respects_busy_and_awaits_idle_exit() {
        let chats = Chats::new(None);
        let make_launch = |id: &str| ChatLaunch {
            agent_id: id.into(),
            provider: "codex".into(),
            program: PathBuf::from("codex"),
            args: Vec::new(),
            env: Default::default(),
            cwd: std::env::temp_dir(),
            permission_mode: PermissionMode::Bypass,
            model: None,
            model_provider: None,
            effort: None,
            resume_id: Some("01a29d7f-2ded-7641-9bf7-aa9b6ef0f2f7".into()),
            mcp_servers: Vec::new(),
            account: None,
            fallbacks: Vec::new(),
        };

        let (busy_chat, _rx_busy) = Chat::for_test(make_launch("agent-busy"), true);
        busy_chat.start_prompted();
        chats
            .chats
            .locked()
            .insert("agent-busy".into(), busy_chat.clone());
        assert!(
            !chats.stop_if_idle_and_wait("agent-busy").await,
            "busy chat must not be stopped"
        );
        assert!(chats.get("agent-busy").is_some());

        let (idle_chat, _rx_idle) = Chat::for_test(make_launch("agent-idle"), true);
        let (exit_tx, exit_rx) = watch::channel(None);
        let writer_lock_held = Arc::new(AtomicBool::new(true));
        idle_chat.note_agent(0, Some(exit_rx));
        struct OnDrop(Option<watch::Sender<Option<String>>>, Arc<AtomicBool>);
        impl Drop for OnDrop {
            fn drop(&mut self) {
                let tx = self.0.take().unwrap();
                let lock = self.1.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                    lock.store(false, Ordering::Release);
                    let _ = tx.send(Some("exited".into()));
                });
            }
        }
        let dropper = OnDrop(Some(exit_tx), writer_lock_held.clone());
        *idle_chat.task.locked() = Some(tokio::spawn(async move {
            let _dropper = dropper;
            std::future::pending::<()>().await;
        }));
        chats.chats.locked().insert("agent-idle".into(), idle_chat);

        assert!(chats.stop_if_idle_and_wait("agent-idle").await);
        assert!(
            !writer_lock_held.load(Ordering::Acquire),
            "stop_if_idle_and_wait must wait for the idle process to exit before returning"
        );
        assert!(chats.get("agent-idle").is_none());
    }
}
