//! The host the person is on (ADR 0018): this one, another host on the account, or an SSH host
//! without Sikemux. The rail, the top bar and the tab list follow the one chosen.

pub(crate) mod bar;
pub mod install_pane;
mod menus;
pub mod page;

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::WindowExt;
use gpui_kit::{App, Context, SharedString, Styled};
use sikemux_calls::activity_log::ActivitySummary;
use sikemux_calls::call;
use sikemux_calls::hosts::AliasParams as HostAliasParams;
use sikemux_calls::hosts::HostRow;
use sikemux_calls::hosts::Reach as HostReach;
use sikemux_calls::mods::ModList;
use sikemux_calls::params::NoParams;
use sikemux_calls::ports::ProjectPort;
use sikemux_calls::remote::ApprovalSetting;
use sikemux_calls::tasks::RunView;
use sikemux_calls::tasks::TaskList;
use sikemux_calls::tasks::TrustQuestion;
use sikemux_plugin_api::codehost::PullList;
use sikemux_view::device::{DeviceView, HostKind};
use sikemux_view::git::{GitStatus, ProjectRepo};
use sikemux_view::host_stats::{AlertLevel, HostAlert, HostAlertKind};

use crate::chat::Question;
use crate::copies::CopyState;
use crate::core;
use crate::core::Target;
use crate::hosts::install_pane::Words;
use crate::icons::Icon;
use crate::reads::Drafts;
use crate::store::{LocalFront, WindowScope};
use crate::toast;
use crate::workbench::{PartSet, Strip, Workbench};
use sikemux_calls::account::DeviceParams;
use sikemux_calls::hosts::InstallParams;
use sikemux_calls::hosts::OpenOnParams;
use sikemux_calls::hosts::SendParams;
use sikemux_calls::hosts::SessionSent;
use sikemux_calls::layout::ActivateProjectParams;
use sikemux_calls::spare::NewTerminal;
use sikemux_calls::updates::HostUpdatesParams;
use sikemux_view::updates::{UpdateOutcomeState, UpdateState, UpdateStatus};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum HostChoice {
    #[default]
    This,
    /// Another host on the account, by its core's key.
    Account(String),
}

impl HostChoice {
    /// The same across launches: "this" or "host:<key>".
    pub fn key(&self) -> SharedString {
        match self {
            HostChoice::This => "this".into(),
            HostChoice::Account(key) => format!("host:{key}").into(),
        }
    }
}

/// Whose core a pane talks to: this host's, or another host's on the account. An SSH host
/// without Sikemux has no core, so its strip is this host's.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum Place {
    #[default]
    This,
    Account(String),
}

/// What one core has told this window. An account host's trust, drafts and questions are kept
/// while it is in front, as only then are they watched, and so is what the project in front
/// holds, on either kind of core.
#[derive(Default)]
pub struct Feed {
    pub view: Option<Arc<DeviceView>>,
    pub trust: Vec<TrustQuestion>,
    pub drafts: Option<Drafts>,
    pub questions: Vec<Question>,
    pub vault_requests: Vec<sikemux_calls::vault::VaultPendingRequest>,
    pub vault_approvals: Vec<sikemux_calls::vault::VaultPendingApproval>,
    pub bug_reports: Vec<sikemux_calls::bug_reports::BugReportPendingApproval>,
    pub skills: Vec<sikemux_view::skills::Skill>,
    pub tasks: Option<TaskList>,
    pub task_list: Option<sikemux_view::task_list::ProjectTasks>,
    pub sharing: Option<sikemux_view::teammates::ProjectSharing>,
    pub batons: Vec<sikemux_calls::baton::BatonPacket>,
    pub runs: Vec<RunView>,
    pub ports: Vec<ProjectPort>,
    pub activity: Option<ActivitySummary>,
    pub mods: Option<ModList>,
    pub git_project_repo: Option<ProjectRepo>,
    /// The repository's status, or why it did not read.
    pub git_status: Option<Result<GitStatus, String>>,
    /// The worktree in front's pull requests.
    pub worktree_pulls: Option<PullList>,
    /// Whether it asks the person before a new device joins, once it has said.
    pub approval: Option<bool>,
    /// Whether this app is connected to it now, for an account host.
    pub reached: bool,
    /// Its home folder, once an account host has said.
    pub home: Option<String>,
    /// How busy it is, while the Hosts page watches it, and what was last read once it is not.
    pub stats: Option<sikemux_view::host_stats::HostStats>,
    /// When this window last received `stats`, in Unix milliseconds to show, and by the
    /// steady clock to judge whether they are still current.
    pub stats_at: Option<u64>,
    pub stats_seen: Option<std::time::Instant>,
    /// Why it is out of reach, or for this host whether it can be reached, as this host's
    /// core last found, and when this window last asked.
    pub diagnosis: Option<sikemux_view::host_stats::HostDiagnosis>,
    pub diagnosis_asked: Option<std::time::Instant>,
    /// When this window saw an account host go out of reach, while it stays out of reach.
    pub away_since: Option<u64>,
}

/// How long numbers a host sent last count as now; it sends them every few seconds while watched.
pub const STATS_FRESH: std::time::Duration = std::time::Duration::from_secs(30);

/// How many recently visited projects keep their feed snapshots warm across switches.
const PROJECT_FEED_CACHE_LIMIT: usize = 16;

struct ProjectFeed {
    tasks: Option<TaskList>,
    task_list: Option<sikemux_view::task_list::ProjectTasks>,
    sharing: Option<sikemux_view::teammates::ProjectSharing>,
    batons: Vec<sikemux_calls::baton::BatonPacket>,
    runs: Vec<RunView>,
    activity: Option<ActivitySummary>,
    git_project_repo: Option<ProjectRepo>,
    git_status: Option<Result<GitStatus, String>>,
    worktree_pulls: Option<PullList>,
}

impl Feed {
    fn is_call(&self, id: &str) -> bool {
        (self.view.as_deref()).is_some_and(|view| view.calls.iter().any(|call| call.id == id))
    }

    /// The host's numbers while they are recent, from a host this window reaches.
    pub fn fresh_stats(&self) -> Option<&sikemux_view::host_stats::HostStats> {
        let recent = self.stats_seen?.elapsed() < STATS_FRESH;
        self.stats.as_ref().filter(|_| recent)
    }

    /// Clears what the project in front held without dropping host-level feeds.
    pub fn clear_project(&mut self) {
        self.tasks = None;
        self.task_list = None;
        self.sharing = None;
        self.batons.clear();
        self.runs.clear();
        self.activity = None;
        self.git_project_repo = None;
        self.git_status = None;
        self.worktree_pulls = None;
    }

    fn take_project(&mut self) -> ProjectFeed {
        ProjectFeed {
            tasks: self.tasks.take(),
            task_list: self.task_list.take(),
            sharing: self.sharing.take(),
            batons: std::mem::take(&mut self.batons),
            runs: std::mem::take(&mut self.runs),
            activity: self.activity.take(),
            git_project_repo: self.git_project_repo.take(),
            git_status: self.git_status.take(),
            worktree_pulls: self.worktree_pulls.take(),
        }
    }

    fn put_project(&mut self, saved: ProjectFeed) {
        self.tasks = saved.tasks;
        self.task_list = saved.task_list;
        self.sharing = saved.sharing;
        self.batons = saved.batons;
        self.runs = saved.runs;
        self.activity = saved.activity;
        self.git_project_repo = saved.git_project_repo;
        self.git_status = saved.git_status;
        self.worktree_pulls = saved.worktree_pulls;
    }

    /// Lets go of what the project in front held, as this core stops being in front.
    pub fn leave(&mut self) {
        self.clear_project();
        self.mods = None;
    }
}

/// What each core has told this window: this host's and those of the account's other hosts.
#[derive(Default)]
pub struct Feeds {
    pub this: Feed,
    hosts: HashMap<String, Feed>,
    /// The account host in front, whose trust, drafts and questions are watched.
    front: Option<String>,
    /// Why this app reaches none of the account's other hosts, when it cannot.
    pub unavailable: Option<String>,
    /// This app's own key on the network, empty until it is there.
    pub app_key: String,
    /// Per-project feed LRU (most recent last) for instant frame-1 project switching.
    project_cache: Vec<((Place, String), ProjectFeed)>,
}

impl Feeds {
    pub fn save_project(&mut self, place: &Place, project: &str) {
        let saved = match place {
            Place::This => self.this.take_project(),
            Place::Account(host) => match self.hosts.get_mut(host) {
                Some(feed) => feed.take_project(),
                None => return,
            },
        };
        let key = (place.clone(), project.to_owned());
        self.project_cache.retain(|(existing, _)| *existing != key);
        self.project_cache.push((key, saved));
        if self.project_cache.len() > PROJECT_FEED_CACHE_LIMIT {
            let overflow = self.project_cache.len() - PROJECT_FEED_CACHE_LIMIT;
            self.project_cache.drain(..overflow);
        }
    }

    pub fn restore_project(&mut self, place: &Place, project: &str) -> bool {
        let Some(pos) =
            self.project_cache
                .iter()
                .position(|((cached_place, cached_project), _)| {
                    cached_place == place && cached_project == project
                })
        else {
            return false;
        };
        let (_, saved) = self.project_cache.remove(pos);
        self.at_mut(place).put_project(saved);
        true
    }
    pub fn host(&self, key: &str) -> Option<&Feed> {
        self.hosts.get(key)
    }

    pub fn host_mut(&mut self, key: &str) -> &mut Feed {
        self.hosts.entry(key.to_owned()).or_default()
    }

    pub fn at(&self, place: &Place) -> Option<&Feed> {
        match place {
            Place::This => Some(&self.this),
            Place::Account(host) => self.host(host),
        }
    }

    /// Whether the core at `place` answers now: this host's always, an account host's while linked.
    pub fn reaches(&self, place: &Place) -> bool {
        match place {
            Place::This => true,
            Place::Account(host) => self.host(host).is_some_and(|feed| feed.reached),
        }
    }

    pub fn at_mut(&mut self, place: &Place) -> &mut Feed {
        match place {
            Place::This => &mut self.this,
            Place::Account(host) => self.host_mut(host),
        }
    }

    /// Takes from `other`, another window's, how each account host is reached, which their
    /// cores only say as it changes.
    pub(crate) fn catch_up(&mut self, other: &Self) {
        for (key, known) in &other.hosts {
            let feed = self.host_mut(key);
            feed.reached = known.reached;
            feed.home.clone_from(&known.home);
            feed.away_since = known.away_since;
        }
    }

    pub fn hosts(&self) -> impl Iterator<Item = (&String, &Feed)> {
        self.hosts.iter()
    }

    pub fn front(&self) -> Option<&String> {
        self.front.as_ref()
    }

    pub fn front_mut(&mut self) -> Option<&mut Feed> {
        let front = self.front.as_ref()?;
        self.hosts.get_mut(front)
    }

    /// The feed of the core in front: the account host chosen, else this host's.
    pub fn in_front(&self) -> &Feed {
        (self.front.as_ref())
            .and_then(|front| self.hosts.get(front))
            .unwrap_or(&self.this)
    }

    /// Makes `host` the account host in front, letting go of what the last one's core answered.
    pub fn set_front(&mut self, host: Option<String>) {
        if let Some(gone) = self.front_mut() {
            gone.trust.clear();
            gone.drafts = None;
            gone.questions.clear();
            gone.vault_requests.clear();
            gone.vault_approvals.clear();
            gone.bug_reports.clear();
            gone.skills.clear();
        }
        if let Some(host) = &host {
            self.host_mut(host);
        }
        self.front = host;
    }

    /// What agents asked the person and the assumptions they went on: this host's, then those of
    /// the account host in front.
    pub fn questions(&self) -> impl Iterator<Item = &Question> {
        let front = self.front.as_ref().and_then(|front| self.hosts.get(front));
        (self.this.questions.iter()).chain(front.into_iter().flat_map(|feed| &feed.questions))
    }

    pub fn vault_requests(
        &self,
    ) -> impl Iterator<Item = &sikemux_calls::vault::VaultPendingRequest> {
        let front = self.front.as_ref().and_then(|front| self.hosts.get(front));
        (self.this.vault_requests.iter())
            .chain(front.into_iter().flat_map(|feed| &feed.vault_requests))
    }

    pub fn vault_approvals(
        &self,
    ) -> impl Iterator<Item = &sikemux_calls::vault::VaultPendingApproval> {
        let front = self.front.as_ref().and_then(|front| self.hosts.get(front));
        (self.this.vault_approvals.iter())
            .chain(front.into_iter().flat_map(|feed| &feed.vault_approvals))
    }

    pub fn bug_reports(
        &self,
    ) -> impl Iterator<Item = &sikemux_calls::bug_reports::BugReportPendingApproval> {
        let front = self.front.as_ref().and_then(|front| self.hosts.get(front));
        (self.this.bug_reports.iter()).chain(front.into_iter().flat_map(|feed| &feed.bug_reports))
    }

    /// The questions a chat answers outside a call: an assumption an agent went on that nobody
    /// raised, which the person may still correct. Every other question reaches them as a call.
    pub fn questions_outside_calls(&self) -> impl Iterator<Item = &Question> {
        let front = self.front.as_ref().and_then(|front| self.hosts.get(front));
        std::iter::once(&self.this).chain(front).flat_map(|feed| {
            (feed.questions.iter())
                .filter(move |question| !question.production && !feed.is_call(&question.id))
        })
    }

    /// Forgets the hosts no longer linked to the account, as `listed` says.
    pub fn keep_linked(&mut self, listed: &[HostRow]) {
        let linked = |id: &String| listed.iter().any(|host| host.id.as_ref() == Some(id));
        self.hosts
            .retain(|id, _| linked(id) || self.front.as_ref() == Some(id));
    }
}

pub struct HostOption {
    pub choice: HostChoice,
    pub label: SharedString,
    pub kind: HostKind,
}

/// What the person calls the computer Sikemux is running on.
pub fn this_device() -> &'static str {
    match cfg!(target_os = "macos") {
        true => t!("This Mac"),
        false => t!("This host"),
    }
}

/// The icon for a host's shape: laptop or server.
pub fn host_icon(kind: HostKind) -> Icon {
    match kind {
        HostKind::Laptop => Icon::Laptop,
        HostKind::Server => Icon::Server,
    }
}

/// A host's icon coloured for a linked Sikemux host or a plain SSH host.
pub fn host_glyph(size: f32, kind: HostKind, linked: bool, cx: &App) -> gpui_kit::Svg {
    let t = crate::theme::Tokens::get(cx);
    crate::ui::icon(host_icon(kind), size).text_color(if linked { t.host } else { t.ssh })
}

impl Workbench {
    pub fn this_host_kind(&self) -> HostKind {
        if let Some(view) = self.this_view() {
            return view.host_kind;
        }
        if let Some(stats) = &self.feeds.this.stats {
            return stats.about.kind;
        }
        HostKind::default()
    }

    pub fn host_kind_by_key(&self, key: &str) -> HostKind {
        if let Some(feed) = self.feeds.host(key) {
            if let Some(view) = feed.view.as_deref() {
                return view.host_kind;
            }
            if let Some(stats) = &feed.stats {
                return stats.about.kind;
            }
        }
        self.reads
            .hosts
            .iter()
            .find(|host| host.id.as_deref() == Some(key))
            .map_or(HostKind::default(), |host| host.kind)
    }

    pub fn host_kind_at(&self, place: &Place) -> HostKind {
        match place {
            Place::This => self.this_host_kind(),
            Place::Account(key) => self.host_kind_by_key(key),
        }
    }

    pub fn host_kind(&self, choice: &HostChoice) -> HostKind {
        match choice {
            HostChoice::This => self.this_host_kind(),
            HostChoice::Account(key) => self.host_kind_by_key(key),
        }
    }

    /// The account's hosts as the core lists them, without an address still being set up.
    pub fn linked_hosts(&self) -> impl Iterator<Item = (&str, &HostRow)> {
        (self.reads.hosts.iter()).filter_map(|host| Some((host.id.as_deref()?, host)))
    }

    /// This host, then the account's hosts in the order they were linked.
    pub fn host_choices(&self) -> Vec<HostOption> {
        let listed = self.linked_hosts().map(|(key, host)| HostOption {
            choice: HostChoice::Account(key.to_owned()),
            label: host.name.clone().into(),
            kind: self.host_kind_by_key(key),
        });
        std::iter::once(HostOption {
            choice: HostChoice::This,
            label: t!("This host").into(),
            kind: self.this_host_kind(),
        })
        .chain(listed)
        .collect()
    }

    /// The name of the account host `host`, as the core lists it.
    pub fn host_name(&self, host: &str) -> SharedString {
        self.host_choices()
            .into_iter()
            .find(|option| option.choice == HostChoice::Account(host.to_owned()))
            .map_or_else(|| t!("another host").into(), |option| option.label)
    }

    /// The host in front, from this window's local state else the core's layout.
    pub fn chosen_host(&self) -> HostChoice {
        self.local_front
            .chosen_host
            .clone()
            .or_else(|| {
                (self.this_view())
                    .and_then(|view| view.layout.chosen_host.clone())
                    .map(HostChoice::Account)
            })
            .unwrap_or(HostChoice::This)
    }

    /// The home folder of the host at `place`, once its core has said it.
    pub fn home_at(&self, place: &Place) -> Option<String> {
        match place {
            Place::This => crate::ui::path::this_home(),
            Place::Account(host) => self.feeds.host(host)?.home.clone(),
        }
    }

    /// Whose core the panes in front talk to.
    pub fn place(&self) -> Place {
        match self.chosen_host() {
            HostChoice::Account(key) => Place::Account(key),
            _ => Place::This,
        }
    }

    /// Makes the copy `copying` asks for, once the person agrees: that host clones the project
    /// from its remote, or takes it from the copy's host as a bundle, then the new copy is in
    /// front.
    pub fn copy_to(&mut self, copying: Copying, cx: &mut Context<Self>) {
        let (from, label) = (&copying.from.host, &copying.label);
        let said = match copying.uncommitted {
            true => t!(
                "{label} makes a new checkout of it from its remote, or from {from} when it cannot reach the remote, with the uncommitted changes there as a commit on top.",
                label = label,
                from = from
            ),
            false => t!(
                "{label} makes a new checkout of it from its remote, or from {from} when it cannot reach the remote. Only what is committed goes over; uncommitted changes stay there.",
                label = label,
                from = from
            ),
        };
        self.confirm(
            t!(
                "Copy {name} to {label}?",
                name = copying.name(),
                label = label
            ),
            said,
            t!("Copy"),
            false,
            move |bench, yes, _, cx| {
                if yes {
                    bench.copy_now(&copying, cx);
                }
            },
            cx,
        );
    }

    /// Makes the copy a new chat's host picker asked for, with nothing to confirm: the chat's
    /// host chip says how it goes, and the chat moves onto the copy once it is there.
    pub fn sync_chat_to(&mut self, copying: Copying, cx: &mut Context<Self>) {
        if let Some(chat) = &copying.chat {
            let sync = crate::copies::ChatSync {
                key: copying.host.clone(),
                host: copying.label.clone(),
                ready: false,
            };
            self.rails.chat_syncs.insert(chat.clone(), sync);
            self.parts.redraw_stage(cx);
        }
        self.copy_now(&copying, cx);
    }

    fn copy_now(&mut self, copying: &Copying, cx: &mut Context<Self>) {
        let params = OpenOnParams {
            path: copying.from.path.clone(),
            host: copying.host.clone(),
            uncommitted: copying.uncommitted,
        };
        // The copy's own host sends it.
        let opening = core::Target::new(&self.asks, copying.from.place.clone())
            .request_typed::<call::OpenOnHost>(params);
        let (name, label) = (copying.name(), copying.label.clone());
        let identity = copying.identity.clone();
        self.note_copy(
            identity.as_deref(),
            label.clone(),
            CopyState::Going,
            t!("Copying {name} to {label}…", name = name, label = label),
            cx,
        );
        let (place, chat) = (self.place_of(&copying.host), copying.chat.clone());
        let host = copying.host.clone();
        cx.spawn(async move |bench, cx| {
            let opened = opening.await;
            let _ = bench.update(cx, |bench, cx| {
                // The chat's host chip said how the copy went, unless the person called it off.
                let on_chip = (chat.as_ref()).is_some_and(|chat| bench.chat_syncs_to(chat, &host));
                let opened = opened.and_then(|opened| match opened.get("project").and_then(|project| project.as_str()) {
                    Some(_) => Ok(opened),
                    None => Err(t!("{label} did not add the project", label = label)),
                });
                let opened = match opened {
                    Ok(opened) => opened,
                    Err(error) => {
                        let said = t!("{name} did not copy to {label}: {error}", name = name, label = label, error = error);
                        bench.note_copy(
                            identity.as_deref(),
                            label,
                            CopyState::Failed,
                            said.clone(),
                            cx,
                        );
                        bench.notify(toast::error(said), cx);
                        if let Some(chat) = chat.as_ref().filter(|_| on_chip) {
                            bench.end_chat_sync(chat, cx);
                        }
                        return;
                    }
                };
                let said = match (opened.get("uncommitted")).and_then(|changes| changes.as_str()) {
                    Some("applied") => t!(
                        "Copied {name} to {label}, with the uncommitted changes as a commit on top.",
                        name = name,
                        label = label
                    ),
                    Some(error) => t!(
                        "Copied {name} to {label}. Its uncommitted changes did not go: {error}.",
                        name = name,
                        label = label,
                        error = error
                    ),
                    None => t!("Copied {name} to {label}.", name = name, label = label),
                };
                bench.note_copy(
                    identity.as_deref(),
                    label.clone(),
                    CopyState::Done,
                    said.clone(),
                    cx,
                );
                if !on_chip {
                    bench.notify(toast::success(said), cx);
                }
                let copy = crate::copies::HostCopy {
                    place,
                    project: (opened.get("project").and_then(|project| project.as_str()))
                        .unwrap_or_default()
                        .to_owned(),
                    host: label.clone(),
                    path: (opened.get("path").and_then(|path| path.as_str()))
                        .unwrap_or_default()
                        .into(),
                    git: None,
                    away: false,
                };
                match &chat {
                    Some(chat) if on_chip => {
                        if let Some(sync) = bench.rails.chat_syncs.get_mut(chat) {
                            sync.ready = true;
                        }
                        bench.parts.redraw_stage(cx);
                        bench.move_chat_to_copy(chat, &copy, identity.as_deref(), cx);
                    }
                    Some(_) => {}
                    None => bench.go_to_copy(&copy, identity.as_deref(), cx),
                }
            });
        })
        .detach();
    }

    /// Moves the project `sending` names after the person agrees, as a move removes its chats
    /// where it was.
    pub fn move_session_asking(&mut self, sending: Sending, cx: &mut Context<Self>) {
        let title = t!(
            "Move {name} to {label}?",
            name = sending.name,
            label = sending.label
        );
        let held = std::cell::RefCell::new(Some(sending));
        self.confirm(
            title,
            t!("Each chat the other host takes is closed here and its saved conversation removed. If one goes on here while the move runs, none closes here and the other host drops the ones it took."),
            t!("Move"),
            true,
            move |bench, yes, _, cx| {
                if let Some(sending) = held.borrow_mut().take().filter(|_| yes) {
                    bench.send_session(sending, cx);
                }
            },
            cx,
        );
    }

    /// Sends the project `project` of the host at `from` to `host`, with its chats and tabs and,
    /// when asked, its uncommitted changes. A move then removes the chats there, once that host
    /// has every one. The person is then on that host, in that project, when `after` says so.
    pub fn send_session(&mut self, sending: Sending, cx: &mut Context<Self>) {
        self.send_session_into(sending, false, cx);
    }

    /// Sends the session as `send_session` does, into a worktree at its commit on the other
    /// host when `worktree`, rather than into that host's checkout.
    fn send_session_into(&mut self, sending: Sending, worktree: bool, cx: &mut Context<Self>) {
        let params = SendParams {
            project: sending.project.clone(),
            host: sending.host.clone(),
            moving: sending.moving,
            uncommitted: sending.uncommitted,
            worktree,
            there: self.copy_in_front_on(&sending.from, &sending.project, &sending.host),
        };
        // The project's own host sends it.
        let asked = core::Target::new(&self.asks, sending.from.clone())
            .request_typed::<call::SendSession>(params);
        let going = match sending.moving {
            true => t!(
                "Moving {name} to {label}…",
                name = sending.name,
                label = sending.label
            ),
            false => t!(
                "Copying {name} to {label}…",
                name = sending.name,
                label = sending.label
            ),
        };
        crate::settings::session_sent(self, None, cx);
        self.notify(toast::info(going), cx);
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                if let Ok(SessionSent {
                    differs: Some(why), ..
                }) = &answer
                {
                    bench.offer_worktree(sending, why, cx);
                    return;
                }
                let said = match &answer {
                    Ok(sent) => sent_summary(sent, &sending),
                    Err(error) => t!(
                        "It did not go to {label}: {error}",
                        label = sending.label,
                        error = error
                    ),
                };
                match &answer {
                    Ok(sent) if sent.left.is_empty() => {
                        bench.notify(toast::success(said.clone()), cx)
                    }
                    Ok(_) => bench.notify(toast::info(said.clone()), cx),
                    Err(_) => bench.notify(toast::error(said.clone()), cx),
                }
                crate::settings::session_sent(bench, Some(said.into()), cx);
                let (Ok(sent), Some(after)) = (answer, sending.after.clone()) else {
                    return;
                };
                let place = match &after {
                    HostChoice::Account(key) => Place::Account(key.clone()),
                    _ => Place::This,
                };
                bench.choose_host(after, cx);
                core::Target::new(&bench.asks, place).call_typed::<call::ActivateProject>(
                    ActivateProjectParams {
                        project: sent.project,
                    },
                );
            });
        })
        .detach();
    }

    /// Says the session did not go because the other host's checkout stands elsewhere, with
    /// a way to send it into a worktree there at its commit instead.
    fn offer_worktree(&mut self, sending: Sending, why: &str, cx: &mut Context<Self>) {
        let said = t!(
            "{name} did not go to {label}: {why}, and laying it there would mix the two.",
            name = sending.name,
            label = sending.label,
            why = why
        );
        crate::settings::session_sent(self, Some(said.clone().into()), cx);
        let bench = cx.weak_entity();
        let note = toast::error(said).action(move |_, _, cx| {
            let (note, bench, sending) = (cx.entity(), bench.clone(), sending.clone());
            gpui_kit::component::button::Button::new("send-into-worktree")
                .label(t!("Into a worktree"))
                .on_click(move |_, window, cx| {
                    let sending = sending.clone();
                    let _ =
                        bench.update(cx, |bench, cx| bench.send_session_into(sending, true, cx));
                    note.update(cx, |note, cx| note.dismiss(window, cx));
                })
        });
        self.notify(note, cx);
    }

    /// Sets Sikemux up on the SSH host `alias` as `set_up` says, over the person's own ssh;
    /// its pane says how it goes, and a toast says how it ended.
    pub fn set_up_host(
        &mut self,
        alias: &str,
        set_up: crate::hosts::install_pane::SetUp,
        cx: &mut Context<Self>,
    ) {
        let (asks, alias) = (self.asks.clone(), alias.to_owned());
        let params = InstallParams {
            alias: alias.clone(),
            work: set_up,
            at: self.strip_here(),
        };
        cx.spawn(async move |bench, cx| {
            let here = core::Target::here(&asks);
            let ended = match here.request_typed::<call::InstallHost>(params).await {
                Err(error) => Err(error),
                Ok(_) => here
                    .request_typed::<call::HostSetup>(HostAliasParams {
                        alias: alias.clone(),
                    })
                    .await
                    .and_then(|ended| match ended.problem {
                        Some(problem) => Err(problem),
                        None => Ok(ended.added),
                    }),
            };
            let _ = bench.update(cx, |bench, cx| match ended {
                Err(problem) => bench.notify(
                    toast::error(t!(
                        "{work}: {problem}",
                        work = set_up.offer(&alias),
                        problem = problem
                    )),
                    cx,
                ),
                Ok(added) => {
                    if let Some(name) = added {
                        bench.notify(
                            toast::success(t!(
                                "{alias} was added to your account as {name}",
                                alias = alias,
                                name = name
                            )),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    }

    /// Takes a set-up that stopped short off `alias`'s row.
    pub fn dismiss_set_up(&self, alias: &str) {
        Target::here(&self.asks).call_typed::<call::DismissHostSetup>(HostAliasParams {
            alias: alias.to_owned(),
        });
    }

    /// Asks this host's core why `host` is out of reach, or, with none, whether this host can be
    /// reached, at most every so often.
    pub fn read_diagnosis(&mut self, host: Option<String>, cx: &mut Context<Self>) {
        const ASK_EVERY: std::time::Duration = std::time::Duration::from_secs(10);
        let place = host.clone().map_or(Place::This, Place::Account);
        let feed = self.feeds.at_mut(&place);
        if feed
            .diagnosis_asked
            .is_some_and(|asked| asked.elapsed() < ASK_EVERY)
        {
            return;
        }
        feed.diagnosis_asked = Some(std::time::Instant::now());
        let asked = Target::here(&self.asks).request_typed::<call::HostDiagnosis>(
            sikemux_calls::diagnosis::DiagnosisParams { host },
        );
        cx.spawn(async move |bench, cx| {
            let Ok(diagnosis) = asked.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                bench.feeds.at_mut(&place).diagnosis = Some(diagnosis);
                if bench.hosts_page_in_front() {
                    bench.parts.redraw_stage(cx);
                }
            });
            cx.background_executor().timer(ASK_EVERY).await;
            let _ = bench.update(cx, |bench, cx| {
                if bench.hosts_page_in_front() {
                    bench.parts.redraw_stage(cx);
                }
            });
        })
        .detach();
    }

    /// Reads whether `host`, this one when none, asks the person before a new device joins.
    pub fn read_approval(&self, host: Option<String>, cx: &mut Context<Self>) {
        let place = host.clone().map_or(Place::This, Place::Account);
        let asked = core::Target::new(&self.asks, place)
            .request_typed::<call::RequireApproval>(NoParams {});
        cx.spawn(async move |bench, cx| {
            let Ok(read) = asked.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                let place = host.map_or(Place::This, Place::Account);
                bench.feeds.at_mut(&place).approval = Some(read.require_approval);
                bench.parts.redraw_set(
                    crate::workbench::PartSet::SIDE | crate::workbench::PartSet::STAGE,
                    cx,
                );
            });
        })
        .detach();
    }

    /// Asks the person before a new device joins `host`, this one when none, or stops asking.
    pub fn flip_approval(&self, host: Option<String>, cx: &mut Context<Self>) {
        let place = host.clone().map_or(Place::This, Place::Account);
        let Some(on) = self.feeds.at(&place).and_then(|feed| feed.approval) else {
            return;
        };
        let place = host.clone().map_or(Place::This, Place::Account);
        let set = core::Target::new(&self.asks, place).request_typed::<call::SetRequireApproval>(
            ApprovalSetting {
                require_approval: !on,
            },
        );
        self.report(
            set,
            t!("Require approval for new devices"),
            move |bench, _, cx| bench.read_approval(host, cx),
            cx,
        );
    }

    /// Turns the account host `host`'s own updates on or off; its view then says which.
    pub fn set_host_updates(&self, host: String, on: bool, cx: &mut Context<Self>) {
        let set = core::Target::new(&self.asks, Place::Account(host))
            .request_typed::<call::SetHostUpdates>(HostUpdatesParams { on });
        self.report(set, t!("Update automatically"), |_, _, _| {}, cx);
    }

    /// A new chat on the account host `host`, in the project in front there, with the agent the
    /// rail is set to, and the person moved there to see it.
    pub fn new_chat_on(&mut self, host: &str, cx: &mut Context<Self>) {
        let Some(view) = self.feeds.host(host).and_then(|feed| feed.view.as_deref()) else {
            return;
        };
        let projects = &view.workspace.projects;
        let Some(project) = view
            .layout
            .active_project
            .as_deref()
            .and_then(|id| projects.iter().find(|project| project.id == id))
            .or(projects.first())
        else {
            return;
        };
        let provider = self.launcher().map(|launcher| launcher.provider.clone());
        let launchers = &view.workspace.launchers;
        let Some(launcher) = launchers
            .iter()
            .find(|launcher| Some(&launcher.provider) == provider.as_ref())
            .or(launchers.first())
        else {
            return;
        };
        let (launcher, project) = (launcher.id.clone(), project.id.clone());
        core::Target::new(&self.asks, Place::Account(host.to_owned()))
            .open_new_chat(launcher, project, None);
        self.choose_host(HostChoice::Account(host.to_owned()), cx);
    }

    /// A terminal of no project on the account host `host`, and the person moved there.
    pub fn new_terminal_on(&mut self, host: &str, cx: &mut Context<Self>) {
        self.take_keys_when_shown(crate::keyboard::TakesKeys::Terminal, cx);
        core::Target::new(&self.asks, Place::Account(host.to_owned()))
            .call_typed::<call::NewTerminal>(NewTerminal::loose());
        self.choose_host(HostChoice::Account(host.to_owned()), cx);
    }

    /// Renames the device or host `key` for every device and host on the account.
    pub fn rename_on_account(&mut self, key: &str, name: &str, cx: &mut Context<Self>) {
        let key = key.to_owned();
        self.prompt(
            t!("Rename {name}", name = name),
            name.to_owned(),
            move |bench, typed, _, cx| {
                let next = typed.trim();
                if !next.is_empty() {
                    let asked = Target::here(&bench.asks)
                        .request_typed::<call::RenameAccountDevice>(DeviceParams {
                            key: key.clone(),
                            name: Some(next.to_owned()),
                        });
                    bench.report(asked, t!("Could not rename device"), |_, _, _| {}, cx);
                }
            },
            cx,
        );
    }

    /// Takes the account host `host` off the account, once the person agrees.
    pub fn remove_host(&mut self, host: &str, name: &str, cx: &mut Context<Self>) {
        let key = host.to_owned();
        self.confirm(
            t!("Remove {name} from your account?", name = name),
            t!("Every device and host on your account stops reaching it at once. Your account is signed out everywhere else too, phones included. To add it again, sign it in again."),
            t!("Remove"),
            true,
            move |bench, yes, _, cx| {
                if yes {
                    let asked = Target::here(&bench.asks)
                        .request_typed::<call::RemoveAccountDevice>(DeviceParams {
                            key: key.clone(),
                            name: None,
                        });
                    bench.report(asked, t!("Could not remove host"), |_, _, _| {}, cx);
                }
            },
            cx,
        );
    }

    /// Opens ~/.ssh/config on this host in the editor, at the `Host` line of `alias` when given.
    pub fn edit_ssh_config(&mut self, alias: Option<String>, cx: &mut Context<Self>) {
        let here = core::Target::here(&self.asks);
        let file = here.request_typed::<call::SshConfigFile>(NoParams {});
        let hosts = alias
            .is_some()
            .then(|| here.request_typed::<call::SshHosts>(NoParams {}));
        cx.spawn(async move |bench, cx| {
            let file = file.await;
            let line = match hosts {
                Some(hosts) => hosts.await.ok().and_then(|hosts| {
                    let listed = hosts
                        .iter()
                        .find(|host| Some(&host.alias) == alias.as_ref())?;
                    Some((u32::try_from(listed.line).ok()?, listed.file.clone()))
                }),
                None => None,
            };
            let (line, included) = line.map_or((None, None), |(line, file)| (Some(line), file));
            let file = file.map(|main| included.unwrap_or(main));
            let _ = bench.update(cx, |bench, cx| match file {
                Ok(path) => bench.open_ssh_config(path, line.unwrap_or(0), cx),
                Err(error) => bench.notify(
                    toast::error(t!("~/.ssh/config did not open: {error}", error = error)),
                    cx,
                ),
            });
        })
        .detach();
    }

    fn open_ssh_config(&mut self, path: String, line: u32, cx: &mut Context<Self>) {
        self.choose_host(HostChoice::This, cx);
        let at = crate::editor::OpenAt {
            path: path.into(),
            line,
            column: None,
        };
        crate::editor::go_in(self, at, &Strip::Terminals, "SSH config", cx);
    }

    /// Says a device or host joined the account or a host on it, along with the others the core
    /// tells of with it (ADR 0018).
    pub fn new_account_device(&mut self, key: String, name: String, cx: &mut Context<Self>) {
        let admissions = Target::here(&self.asks).request_typed::<call::Admissions>(NoParams {});
        cx.spawn(async move |bench, cx| {
            let told_with = (admissions.await.unwrap_or_default().into_iter())
                .find(|one| one.key == key && one.told_by.is_none())
                .map_or_else(Vec::new, |one| one.told_with);
            let _ = bench.update(cx, |bench, cx| {
                if told_with.is_empty() {
                    return bench.say_joined(key, named(name), cx);
                }
                let names: Vec<String> =
                    std::iter::once(name).chain(told_with).map(named).collect();
                bench.say_all_joined(&names.join(", "), cx);
            });
        })
        .detach();
    }

    fn say_all_joined(&mut self, names: &str, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        let note = toast::info(t!(
            "Devices on your account can now reach this host: {names}",
            names = names
        ))
        .action(move |_, _, cx| {
            let (note, weak) = (cx.entity(), weak.clone());
            gpui_kit::component::button::Button::new("open-account-devices")
                .label(t!("Open Devices"))
                .on_click(move |_, window, cx| {
                    let _ = weak.update(cx, |bench, cx| bench.open_hosts(None, cx));
                    note.update(cx, |note, cx| note.dismiss(window, cx));
                })
        });
        self.notify(note, cx);
    }

    /// Says one joined, with a way to take it off again.
    fn say_joined(&mut self, key: String, name: String, cx: &mut Context<Self>) {
        let asks = self.asks.clone();
        let note = toast::info(t!("New device: {name}", name = name)).action(move |_, _, cx| {
            let (note, asks, key, name) = (cx.entity(), asks.clone(), key.clone(), name.clone());
            gpui_kit::component::button::Button::new("remove-account-device")
                .label(t!("Remove"))
                .on_click(move |_, window, cx| {
                    let removed = core::Target::here(&asks)
                        .request_typed::<call::RemoveAccountDevice>(DeviceParams {
                            key: key.clone(),
                            name: None,
                        });
                    let name = name.clone();
                    window
                        .spawn(cx, async move |cx| {
                            if let Err(error) = removed.await {
                                let _ = cx.update(|window, cx| {
                                    window.push_notification(
                                        toast::error(t!(
                                            "Remove {name}: {error}",
                                            name = name,
                                            error = error
                                        )),
                                        cx,
                                    )
                                });
                            }
                        })
                        .detach();
                    note.update(cx, |note, cx| note.dismiss(window, cx));
                })
        });
        self.notify(note, cx);
    }

    /// Every other Sikemux host a project in front could go to, this one while another is in
    /// front: its key, its label, whether this app reaches it, and the choice that puts the
    /// person there.
    pub fn other_hosts(&self) -> Vec<(String, SharedString, bool, HostChoice)> {
        let shown = self.chosen_host();
        let own_key = self.remote.as_ref().map(|remote| remote.core_id.clone());
        self.host_choices()
            .into_iter()
            .filter(|option| option.choice != shown)
            .filter_map(|option| match option.choice {
                HostChoice::This => Some((own_key.clone()?, option.label, true, HostChoice::This)),
                HostChoice::Account(key) => Some((
                    key.clone(),
                    option.label,
                    self.feeds.host(&key).is_some_and(|feed| feed.reached),
                    HostChoice::Account(key),
                )),
            })
            .collect()
    }

    /// Puts the person on `choice`, which the rail and the tab list then follow.
    pub fn choose_host(&mut self, choice: HostChoice, cx: &mut Context<Self>) {
        if self.choose_host_only(choice, cx) {
            self.show_front(cx);
            self.redraw(
                PartSet::SIDE | PartSet::BAR | PartSet::AGENTS | PartSet::STAGE,
                cx,
            );
        }
    }

    /// Switches this window's chosen host without redrawing; returns true when the visible host
    /// or scope changed.
    pub(crate) fn choose_host_only(&mut self, choice: HostChoice, cx: &mut Context<Self>) -> bool {
        let same_host = self.chosen_host() == choice;
        let same_scope = self.scope == WindowScope::All;
        let core_matches = self.this_view().map(crate::fronts::chosen_in).as_ref() == Some(&choice);
        if same_host && same_scope {
            if !core_matches {
                self.push_host(&choice, cx);
            }
            return false;
        }
        self.set_scope(WindowScope::All, cx);
        self.local_front = LocalFront {
            chosen_host: Some(choice.clone()),
            ..LocalFront::default()
        };
        self.optimistic_front = None;
        if !same_host || !core_matches {
            self.push_host(&choice, cx);
        }
        true
    }
}

/// How a host is reached, as the rail and Devices both show it. A linked host counts as
/// connected only once this app has its own connection to it, which its stats come over.
pub fn reach(bench: &Workbench, row: &HostRow) -> HostReach {
    let app_reached =
        (row.id.as_ref()).is_none_or(|id| bench.feeds.host(id).is_some_and(|feed| feed.reached));
    match row.reach {
        HostReach::Connected if !app_reached => HostReach::Away,
        reach => reach,
    }
}

/// A new copy of a project, as the person asked for it.
pub struct Copying {
    /// The copy it is made from.
    pub from: crate::copies::HostCopy,
    /// What the project is known by on every host.
    pub identity: Option<String>,
    /// The account host it goes to, by its key, and its name.
    pub host: String,
    pub label: SharedString,
    /// What is not committed goes too, as a commit on top.
    pub uncommitted: bool,
    /// The new chat that moves onto the copy once it exists.
    pub chat: Option<String>,
}

impl Copying {
    fn name(&self) -> String {
        (self.from.path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// What a host in trouble says of `alert` on its Hosts page card:
/// "Memory 98%", "Disk 94%", "CPU 97%" or "Out of reach 14 min".
pub fn alert_words(alert: &HostAlert) -> String {
    match alert.kind {
        HostAlertKind::Offline => t!("Out of reach {lasted}", lasted = lasted(alert.since)),
        HostAlertKind::Memory if alert.pressure => t!("Memory short").to_owned(),
        kind => t!(
            "{kind} {percent}%",
            kind = alert_kind_word(kind),
            percent = alert.percent
        ),
    }
}

pub fn alert_kind_word(kind: HostAlertKind) -> &'static str {
    match kind {
        HostAlertKind::Memory => t!("Memory"),
        HostAlertKind::Disk => t!("Disk"),
        HostAlertKind::Cpu => t!("CPU"),
        HostAlertKind::Offline => t!("Out of reach"),
        HostAlertKind::Unknown => t!("Load"),
    }
}

/// How long since `since` (Unix milliseconds): "just now", "14 min", "3 h" or "2 d".
pub fn lasted(since: u64) -> String {
    let minutes = crate::ui::time::now_ms().saturating_sub(since) / 60_000;
    match minutes {
        0 => t!("just now").to_owned(),
        1..60 => t!("{minutes} min", minutes = minutes),
        60..1440 => t!("{hours} h", hours = minutes / 60),
        _ => t!("{days} d", days = minutes / 1440),
    }
}

pub fn alert_tint(level: AlertLevel, t: &crate::theme::Tokens) -> gpui_kit::Hsla {
    match level {
        AlertLevel::Warn => t.warn,
        AlertLevel::Danger => t.danger,
    }
}

/// The worst of `alerts`, serious ones first, then the longest standing.
pub fn worst_alert<'a>(alerts: impl IntoIterator<Item = &'a HostAlert>) -> Option<&'a HostAlert> {
    alerts.into_iter().max_by_key(|alert| {
        (
            alert.level == AlertLevel::Danger,
            std::cmp::Reverse(alert.since),
        )
    })
}

impl Workbench {
    /// The worst alert about the account host `key` names, this one when none: what this
    /// host's core says, such as that host being out of reach, and, while it is `connected`,
    /// what that host's own core says of itself.
    pub fn host_alert(&self, key: Option<&str>, connected: bool) -> Option<&HostAlert> {
        let here = (self.this_view().into_iter())
            .flat_map(|view| &view.alerts)
            .filter(|alerted| alerted.host.as_deref() == key);
        let own = (key.filter(|_| connected))
            .and_then(|key| self.feeds.host(key)?.view.as_deref())
            .into_iter()
            .flat_map(|view| &view.alerts)
            .filter(|alerted| alerted.host.is_none());
        worst_alert(here.chain(own).map(|alerted| &alerted.alert))
    }
}

/// A project's session on its way to another host, as the person asked for it.
#[derive(Clone)]
pub struct Sending {
    /// Whose core holds the project now.
    pub from: Place,
    pub project: String,
    pub name: String,
    pub host: String,
    pub label: SharedString,
    /// Where the person goes once it arrives, when they go with it.
    pub after: Option<HostChoice>,
    pub moving: bool,
    pub uncommitted: bool,
}

/// One line on what went, what stayed here and how the uncommitted changes went.
fn sent_summary(sent: &SessionSent, sending: &Sending) -> String {
    let chats = |count: usize| match count {
        1 => t!("1 chat").to_owned(),
        count => t!("{count} chats", count = count),
    };
    let (name, label) = (&sending.name, &sending.label);
    let mut said = match sending.moving {
        true if sent.closed.is_empty() => t!(
            "{name} did not move to {label}.",
            name = name,
            label = label
        ),
        true => t!(
            "Moved {name} to {label} with {chats} and its tabs.",
            name = name,
            label = label,
            chats = chats(sent.closed.len())
        ),
        false => t!(
            "Copied {name} to {label} with {chats} and its tabs.",
            name = name,
            label = label,
            chats = chats(sent.carried.len())
        ),
    };
    let left: Vec<String> = (sent.left.iter())
        .map(|left| format!("{} ({})", left.title, left.why))
        .collect();
    if !left.is_empty() {
        said.push(' ');
        said.push_str(&t!("Stayed here: {chats}.", chats = left.join(", ")));
    }
    match sent.uncommitted.as_deref() {
        Some("applied") => {
            said.push(' ');
            said.push_str(t!("Uncommitted changes went too."));
        }
        Some(error) => {
            said.push(' ');
            said.push_str(&t!(
                "Uncommitted changes stayed here: {error}.",
                error = error
            ));
        }
        None => {}
    }
    said
}

/// A host's update status, from its view, when it updates itself.
pub fn host_updates(view: &sikemux_view::device::DeviceView) -> Option<UpdateStatus> {
    (view.updates.clone()).filter(|updates| updates.automatic.is_some())
}

/// How a host's last update ended, once it ended badly: a written outcome
/// outlives the core that wrote it, so a failure nobody was watching still shows.
pub(crate) fn failed_update(updates: &UpdateStatus) -> Option<(UpdateOutcomeState, Option<&str>)> {
    if updates.state == UpdateState::Failed {
        return Some((UpdateOutcomeState::Failed, updates.error.as_deref()));
    }
    let outcome = updates.outcome.as_ref()?;
    let settled = updates.state == UpdateState::Idle || updates.id.as_ref() == Some(&outcome.id);
    let bad = matches!(
        outcome.state,
        UpdateOutcomeState::Failed | UpdateOutcomeState::RolledBack
    );
    (settled && bad && outcome.to.as_deref() != Some(updates.current.as_str()))
        .then_some((outcome.state, outcome.reason.as_deref()))
}

/// What a host's row says of its updates while one is under way or has failed.
pub fn updates_label(updates: &UpdateStatus) -> Option<String> {
    match failed_update(updates) {
        Some((UpdateOutcomeState::RolledBack, _)) => {
            return Some(t!("update rolled back").to_owned());
        }
        Some(_) => return Some(t!("update failed").to_owned()),
        None => {}
    }
    match updates.state {
        UpdateState::Downloading | UpdateState::Installing | UpdateState::Ready => {
            Some(t!("updating").to_owned())
        }
        UpdateState::Idle | UpdateState::Failed => None,
    }
}

/// "Update automatically" on a host that updates itself, ticked while it does, and why its
/// last update failed when it did. `set` turns it on or off.
pub fn updates_items(
    popup: PopupMenu,
    updates: &UpdateStatus,
    set: impl Fn(bool, &mut App) + 'static,
) -> PopupMenu {
    let on = updates.automatic == Some(true);
    let popup = popup.item(
        PopupMenuItem::new(t!("Update automatically"))
            .icon(Icon::Refresh)
            .checked(on)
            .on_click(move |_, _, cx| set(!on, cx)),
    );
    match failed_update(updates) {
        Some((UpdateOutcomeState::RolledBack, reason)) => popup.item(PopupMenuItem::label(t!(
            "The last update was undone: {reason}",
            reason = reason.unwrap_or(t!("the update didn't start properly"))
        ))),
        Some((_, Some(reason))) => popup.item(PopupMenuItem::label(t!(
            "The last update failed: {reason}",
            reason = reason
        ))),
        _ => popup,
    }
}

fn named(device: String) -> String {
    if device.is_empty() {
        t!("a device").to_owned()
    } else {
        device
    }
}
