//! What each device is shown of this host, built from the core's state and
//! sent again whenever anything in it changes.

use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::serving::ServeCore;
use crate::server::serving::ServeParts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sikemux_process::sync::Locked;
use tokio::sync::Notify;

use super::connection::{ClientConn, ClientId};
use super::{access, display, host_stats, inbox, layout, updates, workspace, Core};
use sikemux_view::calls::PersonCall;
use sikemux_view::device::{ChiefTarget, DeviceView};
use sikemux_view::turn::{TurnPhase, TurnState};
use sikemux_view::workspace::{ProjectInfo, ProjectStanding};
use sikemux_wire::protocol::{encode_device_view, AgentGroup};

/// How often what a paired device shows of this host is looked at again
/// while something in it moves by itself, such as an agent mid-turn.
const DEVICE_VIEW_INTERVAL: Duration = Duration::from_millis(400);
/// A burst of changes to the view goes out as one.
const DEVICE_VIEW_GATHER: Duration = Duration::from_millis(50);
/// However much changes, the view is built at most this often.
const DEVICE_VIEW_SPACING: Duration = Duration::from_millis(100);
/// Coalesce routine full-view pushes to remote clients while agents stream.
const REMOTE_VIEW_SPACING: Duration = Duration::from_millis(800);
/// Backgrounded phones still converge, without flooding idle sockets.
const BACKGROUND_VIEW_SPACING: Duration = Duration::from_secs(5);

type ViewKey = (Option<String>, bool);

#[derive(Default)]
struct Sent {
    frames: HashMap<ViewKey, Arc<[u8]>>,
    remote_sent_at: HashMap<ClientId, Instant>,
    remote_last_frame: HashMap<ClientId, Arc<[u8]>>,
    built_rev: u64,
}

pub(crate) struct DeviceViews {
    /// Pokes the device view awake once something may be watching it.
    watched: Notify,
    /// Sends the device view before its next tick, once an agent's state changed.
    stale: Notify,
    /// Sends it at once, without waiting for more changes to go with it.
    due: Notify,
    due_flag: AtomicBool,
    rev: AtomicU64,
    /// The view each client was last sent: by the device with what it has in front of its
    /// own and whether it shows host load.
    sent: Mutex<Sent>,
    /// What the rows showed of this host's load in the view that last went out.
    shown_load: Mutex<Option<sikemux_view::device::HostLoad>>,
    /// The agents and saved chats the view last showed, as a search of chats ranks them.
    searched: Mutex<Option<Arc<super::chat_search::Searched>>>,
}

impl Default for DeviceViews {
    fn default() -> Self {
        Self {
            watched: Notify::new(),
            stale: Notify::new(),
            due: Notify::new(),
            due_flag: AtomicBool::new(false),
            rev: AtomicU64::new(1),
            sent: Mutex::default(),
            shown_load: Mutex::default(),
            searched: Mutex::default(),
        }
    }
}

impl DeviceViews {
    pub(super) fn searched(&self) -> Option<Arc<super::chat_search::Searched>> {
        self.searched.locked().clone()
    }

    pub(super) fn mark_stale(&self) {
        self.rev.fetch_add(1, Ordering::AcqRel);
        self.stale.notify_one();
    }

    pub(crate) fn mark_due(&self) {
        self.due_flag.store(true, Ordering::Release);
        self.rev.fetch_add(1, Ordering::AcqRel);
        self.due.notify_one();
    }
}

/// Building and sending the view of this host that devices show.
pub(crate) trait DeviceViewCore {
    fn view_watched(&self);

    /// Tells [`Seen`] the agents each phone shows: the chats and terminals it
    /// has open while its app is in front.
    fn show_phones(&self);

    /// Every session, with what the app calls its agent and whether the
    /// person has seen what the agent last did.
    fn session_infos(&self) -> Vec<sikemux_wire::protocol::SessionInfo>;

    /// Last discrete recency timestamp for `agent_id` (Unix ms): `Seen::boundary_at` once any
    /// turn/ask/message boundary has occurred, else the persisted turn timestamp or (while idle)
    /// the saved chat's timestamp. Never ticks mid-turn on streaming, tool calls, or disk polls.
    fn agent_boundary_at(
        &self,
        agent_id: &str,
        working: bool,
        saved: &HashMap<String, u64>,
    ) -> Option<u64>;

    /// Whether what the agent is doing waits on the person, as Needs you lists it.
    fn needs_person(&self, agent_id: &str) -> bool;

    /// The chats under the app's names, most recently active first, with
    /// whether the person has seen what each last did.
    fn chat_infos(&self) -> Vec<sikemux_wire::protocol::ChatInfo>;

    /// The chats and sessions, each agent numbered in the order it wants the
    /// person.
    fn ranked_infos(
        &self,
    ) -> (
        Vec<sikemux_wire::protocol::ChatInfo>,
        Vec<sikemux_wire::protocol::SessionInfo>,
    );

    /// The workspace's agents as clients are sent them, each under its name and in its face.
    fn workspace_agents(&self) -> Vec<sikemux_view::workspace::WorkspaceAgent>;

    /// The workspace as a client asks for it, with how each project stands.
    fn workspace_view_standing(&self) -> sikemux_view::workspace::Workspace;

    /// The workspace as clients are sent it, each agent under its name and
    /// in its face. How each project stands is left out: it costs the turns of every agent.
    fn workspace_view(&self) -> sikemux_view::workspace::Workspace;

    /// The device-independent view of this host, and whether anything in it moves by itself.
    fn build_device_view(&self) -> (DeviceView, bool);

    /// The clients sent the device view: every paired device, and local clients that asked.
    fn view_watchers(&self) -> Vec<Arc<ClientConn>>;

    /// Whether this client shows host load (desktop / linked hosts, never phones).
    fn client_wants_load(&self, client: &ClientConn) -> bool;

    /// Whether a client that shows this host's load watches the view: the app on this host, or
    /// another host's app joined as a device. Phones show no load.
    fn shows_load(&self) -> bool;

    /// Whether what the rows show of `load` moved since the view last went out.
    fn load_moved(&self, load: &sikemux_view::device::HostLoad) -> bool;

    /// Sends every paired device what it shows of this host, when that changed since they were
    /// last sent it. Answers whether anything in the view moves by itself and when any paced
    /// remote client is next due for a coalesced flush.
    fn publish_device_view(&self, urgent: bool) -> (bool, Option<Instant>);

    /// A device that just connected starts from the whole view.
    fn send_device_view(&self, client: &ClientConn);
}

impl DeviceViewCore for Core {
    fn view_watched(&self) {
        self.device_view().watched.notify_one();
    }

    fn show_phones(&self) {
        let phones: Vec<_> = self
            .clients()
            .into_iter()
            .filter(|client| !client.peer.is_local())
            .collect();
        if phones.is_empty() {
            return;
        }
        let agent_sessions: Vec<_> = self
            .all_sessions()
            .into_iter()
            .filter_map(|session| Some((session.id, session.agent.as_ref()?.agent_id().to_owned())))
            .collect();
        for phone in phones {
            let mut shown = HashSet::new();
            if phone.in_front() {
                shown.extend(self.chats().followed_by(phone.id));
                shown.extend(
                    agent_sessions
                        .iter()
                        .filter(|(id, _)| phone.is_subscribed(*id))
                        .map(|(_, agent_id)| agent_id.clone()),
                );
            }
            self.seen().show(phone.id, shown, true);
        }
    }

    fn agent_boundary_at(
        &self,
        agent_id: &str,
        working: bool,
        saved: &HashMap<String, u64>,
    ) -> Option<u64> {
        if let Some(boundary) = self.seen().boundary_at(agent_id) {
            return Some(boundary);
        }
        let ended = self
            .inbox()
            .ending(agent_id)
            .and_then(|ended| ended.at.or(Some(ended.started_at)))
            .filter(|&at| at > 0);
        if working {
            return ended;
        }
        let saved_at = saved.get(agent_id).copied().filter(|&at| at > 0);
        ended.max(saved_at)
    }

    fn session_infos(&self) -> Vec<sikemux_wire::protocol::SessionInfo> {
        let mut sessions: Vec<_> = self
            .all_sessions()
            .iter()
            .map(|s| s.info())
            .filter(|info| !self.spares().hides(info.pane_id.as_deref()))
            .collect();
        sikemux_base::sort::by_key(&mut sessions, |info| info.id);
        self.workspaces().place(&mut sessions);
        let saved = self.workspaces().saved_active_times();
        for info in &mut sessions {
            info.readers
                .retain(|id| self.workspaces().agent(id).is_some());
            if let Some(agent_id) = &info.agent_id {
                let working = info.agent_state == Some(sikemux_wire::protocol::AgentState::Working);
                info.agent_name = self.names().name(agent_id);
                info.title = self.workspaces().title(agent_id);
                info.unread = self.seen().unread(agent_id);
                info.active_at = self.agent_boundary_at(agent_id, working, &saved);
                info.next_trigger = self.triggers().next_at(agent_id);
                info.called_at = self.seen().called_at(agent_id);
            }
            let asking = info
                .agent_id
                .as_deref()
                .is_some_and(|agent_id| self.needs_person(agent_id));
            display::show_session(info, asking);
        }
        sessions
    }

    fn needs_person(&self, agent_id: &str) -> bool {
        let active_question = self
            .harness()
            .questions
            .blocks_on_person_active(agent_id, |id| {
                self.person_calls().question_waits_on_person(id)
            });
        active_question
            || super::sign_in_asks::waiting(self, agent_id).is_some()
            || self.agent_vault().has_open_for(agent_id)
            || self.bug_reports().has_open_for(agent_id)
            || self
                .chats()
                .heard(agent_id)
                .is_some_and(|feed| feed.has_guests())
    }

    fn chat_infos(&self) -> Vec<sikemux_wire::protocol::ChatInfo> {
        let mut chats = self.workspaces().listed(self.chats().list());
        let chiefs = super::chief::all(self);
        let saved = self.workspaces().saved_active_times();
        for chat in &mut chats {
            if chiefs.contains(&chat.agent_id) {
                chat.title = Some(sikemux_view::chat::CHIEF_ROLE.to_owned());
            }
            chat.name = self.names().name(&chat.agent_id);
            chat.pending_permissions.sort();
            chat.unread = self.seen().unread(&chat.agent_id);
            let working = chat.status == sikemux_wire::protocol::AgentStatus::Working;
            chat.active_at = self.agent_boundary_at(&chat.agent_id, working, &saved);
            chat.next_trigger = self.triggers().next_at(&chat.agent_id);
            chat.called_at = self.seen().called_at(&chat.agent_id);
            let asking = self.needs_person(&chat.agent_id);
            display::show_chat(chat, asking);
        }
        sikemux_base::sort::by(&mut chats, |a, b| {
            std::cmp::Reverse(a.active_at)
                .cmp(&std::cmp::Reverse(b.active_at))
                .then_with(|| a.agent_id.cmp(&b.agent_id))
        });
        chats
    }

    fn ranked_infos(
        &self,
    ) -> (
        Vec<sikemux_wire::protocol::ChatInfo>,
        Vec<sikemux_wire::protocol::SessionInfo>,
    ) {
        let mut sessions = self.session_infos();
        let mut chats = self.chat_infos();
        let started_at = self.workspaces().started_at();
        display::rank(&mut chats, &mut sessions, |agent_id| {
            started_at.get(agent_id).copied()
        });
        (chats, sessions)
    }

    fn workspace_agents(&self) -> Vec<sikemux_view::workspace::WorkspaceAgent> {
        let mut agents = self.workspaces().view().agents;
        self.names().fill(&mut agents);
        self.faces().fill(&mut agents);
        title_chief_agents(self, &mut agents);
        agents
    }

    fn workspace_view_standing(&self) -> sikemux_view::workspace::Workspace {
        let mut workspace = self.workspace_view();
        let turns = super::turn_state::all(self);
        let mut calls = super::person_calls::shown(self);
        super::call_desks::place(self, &mut calls);
        super::person_calls::classify(self, &mut calls);
        stand_projects(self, &mut workspace.projects, &turns, &calls);
        workspace
    }

    fn workspace_view(&self) -> sikemux_view::workspace::Workspace {
        let preferences = self.preferences().get();
        let mut workspace = self.workspaces().view();
        workspace.palette = self.look().tokens_by_name();
        workspace.backdrop.look = Some(super::backdrop::look(&preferences, &self.look().palette()));
        workspace.disabled_plugins = super::plugins::disabled_in(self.config().plugins);
        self.names().fill(&mut workspace.agents);
        self.faces().fill(&mut workspace.agents);
        title_chief_agents(self, &mut workspace.agents);
        let accounts = self.workspaces().accounts();
        let preferred = preferences.last_agent_type.as_deref().and_then(|kind| {
            let ids = workspace
                .launchers
                .iter()
                .map(|launcher| (launcher.id.as_str(), launcher.provider.as_str()));
            workspace::launcher_for(ids, accounts.as_ref(), kind)
        });
        let standalone_by_path: HashMap<PathBuf, sikemux_view::workspace::DuplicateProjectHint> =
            workspace
                .projects
                .iter()
                .filter(|project| {
                    !project.space_home && !self.workspaces().is_managed_project(&project.path)
                })
                .map(|project| {
                    let canonical = self.workspaces().canonical_path(&project.path);
                    (
                        canonical,
                        sikemux_view::workspace::DuplicateProjectHint {
                            project_id: project.id.clone(),
                            project_name: project.name.clone(),
                            path: project.path.clone(),
                        },
                    )
                })
                .collect();
        let shared_repo_projects = self
            .workspaces()
            .shared_repo_project_ids(&workspace.projects);
        for project in &mut workspace.projects {
            let folder = project.path.to_string_lossy();
            project.worktree_default = preferences.agent_worktree_defaults.get(&*folder)
                == Some(&true)
                || shared_repo_projects.contains(&project.id);
            let fresh = !workspace
                .agents
                .iter()
                .any(|agent| agent.project == project.id);
            if fresh && preferred.is_some() {
                project.launcher.clone_from(&preferred);
            }
            for repo in &mut project.repos {
                if let Some(repo_path) = repo.path.as_deref() {
                    let repo_folder = repo_path.to_string_lossy();
                    (repo.code_host, repo.git) = self.git().shown(&repo_folder);
                    let canonical = self.workspaces().canonical_path(repo_path);
                    repo.existing_project = standalone_by_path
                        .get(&canonical)
                        .filter(|hint| hint.project_id != project.id)
                        .cloned();
                } else {
                    repo.code_host = None;
                    repo.git = None;
                    repo.existing_project = None;
                }
            }
            let (code_host, git) = project
                .primary_local_repo()
                .map_or((None, None), |(primary, _)| {
                    (primary.code_host.clone(), primary.git.clone())
                });
            project.code_host = code_host;
            project.git = git;
            project.cloning = self.clones().of(&project.id);
        }
        super::yolo_policy::apply_permission_policy_locks(
            self,
            &workspace.spaces,
            &mut workspace.projects,
        );
        (self.workspaces().reaches).follow(&mut workspace.projects);
        super::browser_profiles::apply_to_projects(
            &preferences.browser_profiles,
            preferences.default_browser_profile.as_deref(),
            &preferences.project_browser_profiles,
            &workspace.spaces,
            &mut workspace.projects,
            &self.workspaces().reaches,
        );
        workspace::sort_projects(
            &mut workspace.projects,
            preferences.project_sort,
            &self.workspaces().last_active(self.seen()),
        );
        self.hosts().copies.fold(self, &mut workspace);
        workspace
    }

    fn build_device_view(&self) -> (DeviceView, bool) {
        let (chats, sessions) = self.ranked_infos();
        let moving = chats.iter().any(|chat| {
            chat.group == AgentGroup::Working
                || chat.subagents > 0
                || chat.tasks > 0
                || chat.reconnecting.is_some()
        }) || sessions
            .iter()
            .any(|session| session.group == Some(AgentGroup::Working));
        let mut attentions = self.chats().attentions();
        attentions.extend(inbox::foreign_attentions(self));
        sikemux_base::sort::by(&mut attentions, |a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
        let mut recent = self.workspaces().recent(&chats, &self.triggers().held());
        title_chief_recents(self, &mut recent);
        let inbox = inbox::view(self, &chats, &sessions);
        let searched =
            super::chat_search::Searched::of(&inbox, &recent, self.workspaces().holders());
        *self.device_view().searched.locked() = Some(Arc::new(searched));
        let turns: HashMap<String, TurnState> = (inbox.agents.iter())
            .filter_map(|agent| Some((agent.agent_id.clone(), agent.turn.clone()?)))
            .collect();
        let chiefs = super::chief::seated(self);
        for agent in &inbox.agents {
            if let Some(chat) = self.chats().get(&agent.agent_id) {
                chat.feed.set_turn(agent.turn.clone());
                let hears = (agent.project.as_ref())
                    .and_then(|project| chiefs.get(project))
                    .filter(|chief| **chief != agent.agent_id);
                chat.feed.set_chief_hears(hears.cloned());
                chat.feed
                    .set_shown(self.pictures().turns_of(&agent.agent_id));
            }
        }
        let mut calls = super::person_calls::shown(self);
        super::call_desks::place(self, &mut calls);
        super::person_calls::classify(self, &mut calls);
        let mut workspace = self.workspace_view();
        stand_projects(self, &mut workspace.projects, &turns, &calls);
        let now = super::now::projects(
            self,
            (inbox.agents.iter()).filter_map(|agent| {
                Some(super::now::Open {
                    agent: &agent.agent_id,
                    project: agent.project.as_deref()?,
                    turn: agent.turn.as_ref(),
                })
            }),
        );
        let chief_targets = chief_targets(self, &workspace, &chats, &inbox, &recent);
        let attention = Some(super::attention_calls::snapshot(self, &calls));
        let view = DeviceView {
            workspace,
            sessions,
            chats,
            attentions,
            recent,
            inbox,
            calls,
            now,
            pins: super::pins::shown(self),
            layout: Box::default(),
            account: self.servers().primary().account.shown().map(Box::new),
            face_style: Box::new(self.faces().style()),
            load: self.shows_load().then(|| {
                let load = host_stats::load(self);
                *self.device_view().shown_load.locked() = Some(host_stats::shown_load(&load));
                load
            }),
            alerts: host_stats::alerts(self),
            updates: updates::host_view(self),
            chief_targets,
            host_kind: self.host_mode().host_kind(),
            attention,
            swarm_safety: Some(super::swarm_safety::summary(self)),
            shed: self.host_mode().shed_meta(),
            voice_call: self.voice().active_call(),
            org_creation: self.org_catalog_sync().creates_in(),
            thoughts_need_you: self.intake().receipts.needs_you_count(),
        };
        (view, moving)
    }

    fn view_watchers(&self) -> Vec<Arc<ClientConn>> {
        self.clients()
            .into_iter()
            .filter(|client| !client.peer.is_local() || client.watches_view())
            .collect()
    }

    fn client_wants_load(&self, client: &ClientConn) -> bool {
        match &client.peer {
            access::Peer::Device { server_id, id } => !self
                .servers()
                .get_str(server_id)
                .and_then(|server| server.remote.device_platform(id))
                .is_some_and(|platform| matches!(platform.as_str(), "ios" | "android")),
            peer => !matches!(peer, access::Peer::Share { .. }),
        }
    }

    fn shows_load(&self) -> bool {
        self.view_watchers()
            .iter()
            .any(|client| self.client_wants_load(client))
    }

    fn load_moved(&self, load: &sikemux_view::device::HostLoad) -> bool {
        *self.device_view().shown_load.locked() != Some(host_stats::shown_load(load))
    }

    fn publish_device_view(&self, urgent: bool) -> (bool, Option<Instant>) {
        let devices = self.view_watchers();
        if devices.is_empty() {
            let mut last = self.device_view().sent.locked();
            last.frames.clear();
            last.remote_sent_at.clear();
            last.remote_last_frame.clear();
            last.built_rev = 0;
            return (false, None);
        }
        let rev = self.device_view().rev.load(Ordering::Acquire);
        let fronted = layout::fronted(self);
        let targets: Vec<(Arc<ClientConn>, ViewKey)> = devices
            .into_iter()
            .map(|client| {
                let fronted_id = client.peer.device_id().filter(|id| fronted.contains(id));
                let wants_load = self.client_wants_load(&client);
                (client, (fronted_id, wants_load))
            })
            .collect();
        let (mut view, moving) = self.build_device_view();
        let host_load = view.load.take();
        let mut built: HashMap<ViewKey, Arc<[u8]>> = HashMap::new();
        for (_, key) in &targets {
            if built.contains_key(key) {
                continue;
            }
            let (fronted_id, wants_load) = key;
            view.load = if *wants_load { host_load.clone() } else { None };
            *view.layout =
                layout::view(self, &view.workspace, &view.sessions, fronted_id.as_deref());
            if let Ok(frame) = encode_device_view(&view) {
                built.insert(key.clone(), frame.into());
            }
        }
        let now = Instant::now();
        let mut next_remote_due: Option<Instant> = None;
        let to_send: Vec<(Arc<ClientConn>, Arc<[u8]>)> = {
            let mut last = self.device_view().sent.locked();
            let mut changed_local: HashMap<ViewKey, Arc<[u8]>> = HashMap::new();
            for (key, frame) in &built {
                let same = last
                    .frames
                    .get(key)
                    .is_some_and(|prev| prev.as_ref() == frame.as_ref());
                if !same {
                    last.frames.insert(key.clone(), frame.clone());
                    changed_local.insert(key.clone(), frame.clone());
                }
            }
            last.frames.retain(|key, _| built.contains_key(key));
            let live_remotes: HashSet<ClientId> = targets
                .iter()
                .filter(|(client, _)| !client.peer.is_local())
                .map(|(client, _)| client.id)
                .collect();
            last.remote_sent_at
                .retain(|id, _| live_remotes.contains(id));
            last.remote_last_frame
                .retain(|id, _| live_remotes.contains(id));
            last.built_rev = rev;

            let mut out = Vec::new();
            for (client, key) in targets {
                if client.peer.is_local() {
                    if let Some(frame) = changed_local.get(&key) {
                        out.push((client, frame.clone()));
                    }
                    continue;
                }
                let Some(frame) = built.get(&key) else {
                    continue;
                };
                if last
                    .remote_last_frame
                    .get(&client.id)
                    .is_some_and(|prev| prev.as_ref() == frame.as_ref())
                {
                    continue;
                }
                let spacing = if client.in_front() {
                    REMOTE_VIEW_SPACING
                } else {
                    BACKGROUND_VIEW_SPACING
                };
                let ready = urgent
                    || last
                        .remote_sent_at
                        .get(&client.id)
                        .is_none_or(|sent_at| now.saturating_duration_since(*sent_at) >= spacing);
                if ready {
                    last.remote_sent_at.insert(client.id, now);
                    last.remote_last_frame.insert(client.id, frame.clone());
                    out.push((client, frame.clone()));
                } else if let Some(&sent_at) = last.remote_sent_at.get(&client.id) {
                    let due_at = sent_at + spacing;
                    next_remote_due = Some(match next_remote_due {
                        Some(existing) => existing.min(due_at),
                        None => due_at,
                    });
                }
            }
            out
        };
        for (client, frame) in to_send {
            client.send_device_view(frame);
        }
        (moving, next_remote_due)
    }

    fn send_device_view(&self, client: &ClientConn) {
        if client.is_closed() {
            return;
        }
        let fronted = layout::fronted(self);
        let fronted_id = client.peer.device_id().filter(|id| fronted.contains(id));
        let wants_load = self.client_wants_load(client);
        let key = (fronted_id, wants_load);
        let rev = self.device_view().rev.load(Ordering::Acquire);
        let cached = {
            let last = self.device_view().sent.locked();
            (last.built_rev == rev)
                .then(|| last.frames.get(&key).cloned())
                .flatten()
        };
        let frame: Arc<[u8]> = if let Some(frame) = cached {
            frame
        } else {
            let (mut view, _) = self.build_device_view();
            if !wants_load {
                view.load = None;
            }
            *view.layout = layout::view(self, &view.workspace, &view.sessions, key.0.as_deref());
            let Ok(encoded) = encode_device_view(&view) else {
                return;
            };
            encoded.into()
        };
        if !client.peer.is_local() {
            let mut last = self.device_view().sent.locked();
            last.remote_sent_at.insert(client.id, Instant::now());
            last.remote_last_frame.insert(client.id, frame.clone());
        }
        client.send_device_view(frame);
    }
}

/// Sends devices the view when anything in it may have changed, and on a
/// tick only while something in it moves by itself.
pub(super) async fn serve(core: Arc<Core>) {
    let mut ticker = tokio::time::interval(DEVICE_VIEW_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut window = None;
    let mut moving = true;
    let mut next_remote_due: Option<Instant> = None;
    let mut built = tokio::time::Instant::now();
    loop {
        if core.view_watchers().is_empty() {
            {
                let mut last = core.device_view().sent.locked();
                last.frames.clear();
                last.remote_sent_at.clear();
                last.remote_last_frame.clear();
                last.built_rev = 0;
            }
            next_remote_due = None;
            core.device_view().watched.notified().await;
            ticker.reset();
        }
        let remote_wait = async {
            match next_remote_due {
                Some(deadline) => {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await
                }
                None => std::future::pending().await,
            }
        };
        let changed = if moving {
            tokio::select! {
                _ = ticker.tick() => false,
                () = remote_wait => false,
                () = core.device_view().stale.notified() => true,
                () = core.device_view().due.notified() => true,
            }
        } else {
            tokio::select! {
                () = remote_wait => false,
                () = core.device_view().stale.notified() => true,
                () = core.device_view().due.notified() => true,
            }
        };
        if changed && !core.device_view().due_flag.load(Ordering::Acquire) {
            let now = tokio::time::Instant::now();
            let gathered = tokio::time::sleep_until(
                (now + DEVICE_VIEW_GATHER).max(built + DEVICE_VIEW_SPACING),
            );
            tokio::select! {
                () = gathered => {}
                () = core.device_view().due.notified() => {}
            }
        }
        let urgent = core.device_view().due_flag.swap(false, Ordering::AcqRel);
        core.show_phones();
        let now = core.window().client_id();
        if now != window {
            window = now;
            core.changed(What::Agents);
        }
        let publishing = core.clone();
        (moving, next_remote_due) = sikemux_process::lanes::run(
            sikemux_process::lanes::Lane::View,
            "device_view.publish",
            move || publishing.publish_device_view(urgent),
        )
        .await
        .unwrap_or((true, None));
        built = tokio::time::Instant::now();
    }
}

impl super::part::Part for DeviceViews {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        vec![sikemux_base::runtime::spawn_task(serve(core.clone()))]
    }
}

/// How each project stands for the person, from its open calls and its agents' turns, and the
/// org its board is shared with. An agent the person snoozed does not make its project need
/// them; a settled one that needs them does.
fn stand_projects(
    core: &Core,
    projects: &mut [ProjectInfo],
    turns: &HashMap<String, TurnState>,
    calls: &[PersonCall],
) {
    let now = sikemux_process::clock::epoch_ms();
    let places = core.workspaces().places();
    let chiefs = core.workspaces().chiefs();
    let snoozed = |agent_id: &str| {
        !chiefs.contains(agent_id)
            && (places.get(agent_id))
                .and_then(|(place, _)| super::settling::snoozed_until(place, now))
                .is_some()
    };
    let mut phases: HashMap<String, Vec<TurnPhase>> = HashMap::new();
    for (agent_id, project) in core.workspaces().agent_projects() {
        if let Some(turn) = turns.get(&agent_id) {
            let phase = match turn.state {
                TurnPhase::NeedsYou if snoozed(&agent_id) => continue,
                phase => phase,
            };
            phases.entry(project).or_default().push(phase);
        }
    }
    for project in projects {
        let path = project.path.to_string_lossy();
        let open = (calls.iter()).filter(|call| call.project == path && call.waits_on_person());
        project.calls = open.clone().count() as u32;
        project.shared = super::shares::shared_org(core, &path);
        if let Some(link) = project.org_project.as_mut() {
            if let Some(org) = super::shares::known_org(core, &link.org_id) {
                super::shares::name_link(link, &org);
            }
            project.org_affinity = None;
        } else {
            project.org_affinity = super::org_catalog::sync::compute_org_affinity(core, project);
        }
        project.execution_lease = project
            .identity
            .as_deref()
            .and_then(|identity| core.leases().summary_for(identity, now));
        let asks_you = project.calls > 0;
        let phases = phases
            .get(&project.id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        project.standing = if asks_you || phases.contains(&TurnPhase::NeedsYou) {
            ProjectStanding::NeedsYou
        } else if (phases.iter())
            .any(|phase| matches!(phase, TurnPhase::Working | TurnPhase::Waiting))
        {
            ProjectStanding::AtWork
        } else {
            ProjectStanding::AtRest
        };
    }
}

/// Every project's chief goes to clients titled by its role, leaving its saved workspace record and
/// CLI session title untouched.
fn title_chief_agents(core: &Core, agents: &mut [sikemux_view::workspace::WorkspaceAgent]) {
    let chiefs = super::chief::all(core);
    for agent in agents {
        if chiefs.contains(&agent.id) {
            agent.title = sikemux_view::chat::CHIEF_ROLE.to_owned();
            agent.titled = true;
        }
    }
}

/// Recent entries that hold a project's chief, open or closed, go to clients titled by its role.
pub(crate) fn title_chief_recents(core: &Core, chats: &mut [sikemux_view::device::RecentInfo]) {
    let chiefs = super::chief::all(core);
    if chiefs.is_empty() {
        return;
    }
    let sessions: HashSet<String> = (chiefs.iter())
        .filter_map(|chief| core.names().ran_session(chief))
        .map(|ran| format!("{}:{}", ran.provider, ran.session_id))
        .collect();
    for chat in chats {
        chat.chief = chat
            .agent_id
            .as_deref()
            .is_some_and(|id| chiefs.contains(id))
            || sessions.contains(&chat.id);
        if chat.chief {
            chat.title = sikemux_view::chat::CHIEF_ROLE.to_owned();
        }
    }
}

fn chief_targets(
    core: &Core,
    workspace: &sikemux_view::workspace::Workspace,
    chats: &[sikemux_wire::protocol::ChatInfo],
    inbox: &sikemux_view::inbox::Inbox,
    recent: &[sikemux_view::device::RecentInfo],
) -> Vec<ChiefTarget> {
    workspace
        .projects
        .iter()
        .filter_map(|project| {
            let chat_id = project.chief.as_ref()?;
            if project.chief_home.is_some() {
                return None;
            }
            let chat = chats.iter().find(|chat| chat.agent_id == *chat_id);
            let shown = inbox
                .agents
                .iter()
                .chain(&inbox.kept)
                .find(|agent| agent.agent_id == *chat_id);
            let ran = core
                .names()
                .ran_session(chat_id)
                .map(|ran| format!("{}:{}", ran.provider, ran.session_id));
            let rec = recent.iter().find(|entry| {
                entry.agent_id.as_deref() == Some(chat_id.as_str())
                    || ran.as_deref() == Some(entry.id.as_str())
            });
            let provider = chat
                .map(|chat| chat.provider.as_str())
                .or_else(|| shown.map(|agent| agent.cli.as_str()))
                .or_else(|| {
                    project
                        .launcher
                        .as_deref()
                        .and_then(|launcher| launcher.split(':').next())
                })
                .unwrap_or("agent")
                .to_owned();
            let active_at = shown
                .and_then(|agent| agent.active_at)
                .or_else(|| chat.and_then(|chat| chat.active_at))
                .or_else(|| rec.map(|entry| entry.active_at))
                .unwrap_or(0);
            Some(ChiefTarget {
                project_id: project.id.clone(),
                project: project.name.clone(),
                chat_id: chat_id.clone(),
                provider,
                active_at,
            })
        })
        .collect()
}
