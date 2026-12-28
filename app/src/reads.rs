//! What the window waits on from the core, each read named once: what answers it and moves it,
//! the field it is kept in, what follows an answer, and what clears it. For a new one the compiler
//! asks for its source and what follows its answer, not for its field or the site that watches it.

use sikemux_calls::about::WhatsNew;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui_kit::Context;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sikemux_calls::activity_log::ActivitySummary;
use sikemux_calls::agent_accounts::AccountUsage;
use sikemux_calls::drafts::Draft;
use sikemux_calls::hosts::HostRow;
use sikemux_calls::outside::OutsideView;
use sikemux_calls::plugins::PluginOutcome;
use sikemux_calls::project_roots::RootEntry;
use sikemux_calls::remote::Admission;
use sikemux_calls::share::ShareView;
use sikemux_calls::ssh::SshHost;
use sikemux_calls::stash::{ShownStash, ShownStashItem};
use sikemux_view::catalog::CatalogAgent;
use sikemux_view::changed::Topic;
use sikemux_view::git::GitStatus;
use sikemux_view::plugins::{Listed, TokenForm};
use sikemux_view::prefs::Preferences;
use sikemux_view::questions::AgentQuestion;
use sikemux_view::tailscale::TailscaleView;
use sikemux_view::theme::ThemeSummary;
use sikemux_view::updates::UpdateState;
use sikemux_view::updates::UpdateStatus;

use crate::chat::Question;
use crate::hosts::Place;
use crate::theme;
use crate::workbench::{PartSet, Workbench};
use sikemux_calls::call;
use sikemux_calls::git::call as git_call;
use sikemux_calls::Call;

/// One thing the window asks a core and acts on the answer of, kept up by a `Target::watch` or
/// asked once by a `Target::answer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Read {
    Theme,
    Plugins,
    Hosts,
    Update,
    Trust,
    Questions,
    Shares,
    Stash,
    Catalog,
    Usage,
    Skills,
    SkillsAdded,
    Preferences,
    WhatsNew,
    Picture,
    Themes,
    /// Activity across every project, for Settings.
    ActivityEverywhere,
    /// The last seven days across every project, for the card Settings shares.
    ActivityWeek,
    /// What the project in front holds.
    Activity,
    Mods,
    Tasks,
    /// The project in front's one list of tasks.
    TaskList,
    /// Resumable baton handoff packets for the project in front.
    Batons,
    Runs,
    ProjectConfig,
    Ports,
    GitProjectRepo,
    GitStatus,
    /// The composer drafts kept on a core.
    Drafts,
    /// The worktree in front's pull requests.
    WorktreePulls,
    /// The Sikemux servers this app is signed in to.
    Servers,
    ProjectFiles,
    FilesList,
    PickerFolders,
    SshHosts,
    /// Tailscale on this host, and the machines on its tailnet.
    Tailscale,
    /// How busy a host is, for the Hosts page while it is in front.
    HostStats,
    /// The programs outside Sikemux this host lets in, and those waiting to be.
    Outside,
    /// Everyone this host and its linked hosts let in.
    Admissions,
    /// Pending Agentic Vault first-entry card requests waiting on the person.
    VaultRequests,
    /// Pending Agentic Vault blind-fill approvals waiting on the person.
    VaultApprovals,
    /// Pending agent-drafted bug reports awaiting explicit human approval.
    BugReports,
    /// Every agent on every host with the limits that hold them, for the Swarm page while it
    /// is in front.
    SwarmSafety,
    /// Every thought dumped and where each went, for the Thoughts page while it is in front.
    Thoughts,
    /// This host's open team threads: teammates' agents working with the person's.
    TeamThreads,
    /// How far each teammate's agents may reach the person's, on this host.
    TeamTrust,
}

impl Read {
    /// What the window watches from the moment it opens.
    pub const FROM_THE_START: [Read; 23] = [
        Read::Theme,
        Read::Servers,
        Read::Plugins,
        Read::Hosts,
        Read::Tailscale,
        Read::Update,
        Read::Trust,
        Read::Questions,
        Read::Shares,
        Read::Stash,
        Read::Catalog,
        Read::Usage,
        Read::Skills,
        Read::SkillsAdded,
        Read::Preferences,
        Read::WhatsNew,
        Read::Outside,
        Read::Admissions,
        Read::VaultRequests,
        Read::VaultApprovals,
        Read::BugReports,
        Read::TeamThreads,
        Read::TeamTrust,
    ];

    /// What the core in front is watched for while its project is in front. A feed's `leave`
    /// lets go of what they answered.
    pub const OF_THE_PROJECT_IN_FRONT: [Read; 10] = [
        Read::Activity,
        Read::Mods,
        Read::Tasks,
        Read::TaskList,
        Read::Batons,
        Read::Runs,
        Read::ProjectConfig,
        Read::GitProjectRepo,
        Read::GitStatus,
        Read::WorktreePulls,
    ];

    /// What an account host is watched for only while it is in front; this host's are always.
    pub const OF_THE_HOST_IN_FRONT: [Read; 7] = [
        Read::Trust,
        Read::Questions,
        Read::Drafts,
        Read::VaultRequests,
        Read::VaultApprovals,
        Read::BugReports,
        Read::Skills,
    ];

    /// The core's method that answers it, and the topics whose changing reads it again.
    const fn source(self) -> (&'static str, &'static [Topic]) {
        match self {
            Read::Theme => (call::Theme::METHOD, &[Topic::Preferences]),
            Read::Plugins => (call::Plugins::METHOD, &[Topic::Plugins]),
            Read::Hosts => (call::Hosts::METHOD, &[Topic::Hosts]),
            Read::SwarmSafety => (call::SwarmSafety::METHOD, &[Topic::SwarmSafety]),
            Read::Thoughts => (call::ThoughtList::METHOD, &[Topic::Thoughts]),
            Read::Admissions => (call::Admissions::METHOD, &[Topic::Hosts]),
            Read::Update => (call::UpdateStatus::METHOD, &[Topic::Update]),
            Read::Trust => (call::TrustAsks::METHOD, &[Topic::Trust]),
            Read::Questions => (call::Questions::METHOD, &[Topic::Questions]),
            Read::Shares => (call::Shares::METHOD, &[Topic::Shares]),
            Read::Stash => (call::Stash::METHOD, &[Topic::Stash, Topic::Account]),
            Read::Catalog => (call::AgentCatalog::METHOD, &[Topic::Catalog]),
            Read::Usage => (call::AgentUsages::METHOD, &[Topic::Usage]),
            Read::Skills => (call::SkillsOverview::METHOD, &[Topic::Skills]),
            Read::SkillsAdded => (call::SkillsAdded::METHOD, &[Topic::Skills]),
            Read::Preferences => (call::Preferences::METHOD, &[Topic::Preferences]),
            Read::WhatsNew => (call::WhatsNew::METHOD, &[Topic::Preferences]),
            Read::Picture => (call::AccountPicture::METHOD, &[]),
            Read::Themes => (call::Themes::METHOD, &[Topic::Preferences]),
            Read::Activity | Read::ActivityEverywhere | Read::ActivityWeek => {
                (call::ActivitySummary::METHOD, &[Topic::Activity])
            }
            Read::Mods => (call::Mods::METHOD, &[Topic::Mods]),
            Read::Tasks => (call::Tasks::METHOD, &[Topic::Tasks, Topic::Runs]),
            Read::TaskList => (call::ProjectTasks::METHOD, &[Topic::Boards, Topic::Account]),
            Read::Batons => (call::ListBatons::METHOD, &[Topic::Batons, Topic::Boards]),
            Read::Runs => (call::TaskRuns::METHOD, &[Topic::Runs, Topic::Tailscale]),
            Read::ProjectConfig => (call::ProjectConfig::METHOD, &[Topic::Tasks]),
            Read::Ports => (call::Ports::METHOD, &[Topic::Ports]),
            Read::GitProjectRepo => (
                git_call::ProjectRepo::METHOD,
                &[Topic::Git, Topic::Preferences],
            ),
            Read::GitStatus => (git_call::Status::METHOD, &[Topic::Git]),
            Read::Drafts => (call::Drafts::METHOD, &[Topic::Drafts]),
            Read::WorktreePulls => (call::CodeHostPulls::METHOD, &[Topic::CodeHost]),
            Read::Servers => (call::ServersList::METHOD, &[Topic::Account]),
            Read::ProjectFiles => (call::ProjectFiles::METHOD, &[]),
            Read::FilesList => (call::FilesList::METHOD, &[]),
            Read::PickerFolders => (call::ProjectRoots::METHOD, &[]),
            Read::SshHosts => (call::SshHosts::METHOD, &[]),
            Read::Tailscale => (call::Tailscale::METHOD, &[Topic::Tailscale]),
            Read::HostStats => (call::HostStats::METHOD, &[Topic::HostStats]),
            Read::Outside => (call::OutsideAccess::METHOD, &[Topic::Outside]),
            Read::VaultRequests => (call::VaultRequests::METHOD, &[Topic::Vault]),
            Read::VaultApprovals => (call::VaultApprovals::METHOD, &[Topic::Vault]),
            Read::BugReports => (call::BugReportsPending::METHOD, &[Topic::BugReports]),
            Read::TeamThreads => (
                call::A2AThreads::METHOD,
                &[Topic::Boards, Topic::Account, Topic::SwarmSafety],
            ),
            Read::TeamTrust => (call::A2ATrustList::METHOD, &[Topic::Boards, Topic::Account]),
        }
    }

    pub const fn method(self) -> &'static str {
        self.source().0
    }

    pub const fn topics(self) -> &'static [Topic] {
        self.source().1
    }
}

/// The agents the core can run, as its catalog lists them.
#[derive(Clone, Default, PartialEq)]
pub struct Catalog(Vec<CatalogAgent>);

impl gpui_kit::Global for Catalog {}

static EMPTY_CATALOG: Catalog = Catalog(Vec::new());

impl Catalog {
    /// The catalog last sent by the core, or empty before it arrives.
    pub fn global(cx: &gpui_kit::App) -> &Self {
        cx.try_global::<Self>().unwrap_or(&EMPTY_CATALOG)
    }

    pub fn agents(&self) -> impl Iterator<Item = &CatalogAgent> {
        self.0.iter()
    }

    /// The catalog's entry for the agent kind `provider`, such as `claude`.
    pub fn kind(&self, provider: &str) -> Option<&CatalogAgent> {
        self.0.iter().find(|agent| agent.kind == provider)
    }

    /// The catalog's entry whose maker matches `maker` (case-insensitively).
    pub fn by_maker(&self, maker: &str) -> Option<&CatalogAgent> {
        self.0.iter().find(|agent| {
            agent
                .maker
                .as_deref()
                .is_some_and(|made| made.eq_ignore_ascii_case(maker))
        })
    }

    /// What the agent kind is called, such as "Claude", or its id until the catalog is read.
    pub fn label<'a>(&'a self, provider: &'a str) -> &'a str {
        self.kind(provider).map_or(provider, |agent| &agent.label)
    }

    /// Whether only the person ever moves `provider`'s chats between its accounts.
    pub fn by_hand(&self, provider: &str) -> bool {
        self.kind(provider)
            .is_some_and(|agent| agent.accounts_by_hand)
    }

    /// The environment variable naming `provider`'s account folder, when it keeps accounts.
    pub fn account_variable(&self, provider: &str) -> Option<&str> {
        self.kind(provider)
            .and_then(|agent| agent.account_variable.as_deref())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The plugins built in, as the core last listed them.
#[derive(Default, PartialEq)]
pub struct Plugins(Vec<Listed>);

impl Plugins {
    pub fn all(&self) -> impl Iterator<Item = &Listed> {
        self.0.iter()
    }

    /// Those switched on.
    pub fn on(&self) -> impl Iterator<Item = &Listed> {
        self.0.iter().filter(|plugin| plugin.enabled)
    }

    /// Whether the person is signed in to `id`; none for a plugin with no sign-in.
    pub fn signed_in(&self, id: &str) -> Option<bool> {
        self.0.iter().find(|plugin| plugin.id == id)?.signed_in
    }

    /// The form `id` is signed in to with a token, when it has one.
    pub fn token_form(&self, id: &str) -> Option<&TokenForm> {
        self.0
            .iter()
            .find(|plugin| plugin.id == id)?
            .token_form
            .as_ref()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Drafts the core keeps, by the key each is kept under.
pub type Drafts = BTreeMap<String, Draft>;

#[derive(Default)]
pub struct Reads {
    pub catalog: Catalog,
    pub plugins: Plugins,
    /// The account's other hosts, then the SSH hosts a terminal is open to.
    pub hosts: Vec<HostRow>,
    /// How updating this app stands, once the core has said.
    pub update: Option<UpdateStatus>,
    /// The build whose notes the person last read, while a nightly's notes wait unread.
    pub news_since: Option<String>,
    /// How much of its plan each account has used, as the core last read it.
    pub usage: Vec<AccountUsage>,
    /// The chats this host shares read-only.
    pub shares: Vec<ShareView>,
    /// The account's Stash, as this host last listed it.
    pub stash: Option<ShownStash>,
    /// Optimistic in-flight stash removals and additions awaiting server reconciliation.
    pub stash_pending: StashPending,
    pub themes: Vec<ThemeSummary>,
    /// Activity across every project, for Settings; `Some(None)` when the core refused it.
    pub activity_everywhere: Option<Option<ActivitySummary>>,
    /// What the project and host pickers offer: folders under the project roots, and SSH hosts.
    pub picker_folders: Vec<RootEntry>,
    pub ssh_hosts: Vec<SshHost>,
    pub tailscale: TailscaleView,
    /// The programs outside Sikemux this host lets in, and those waiting to be.
    pub outside: Option<OutsideView>,
    /// Everyone this host and its linked hosts let in, newest first.
    pub admissions: Vec<Admission>,
}

const STASH_PENDING_TTL: Duration = Duration::from_secs(15);

struct PendingRemoval {
    item: ShownStashItem,
    finished_at: Option<Instant>,
}

struct PendingAddition {
    temp_id: String,
    server_id: Option<String>,
    item: ShownStashItem,
    finished_at: Option<Instant>,
}

#[derive(Default)]
pub struct StashPending {
    removing: HashMap<String, PendingRemoval>,
    adding: Vec<PendingAddition>,
}

impl Reads {
    pub fn is_stash_removing(&self, id: &str) -> bool {
        self.stash_pending.removing.contains_key(id)
    }

    /// Removes `id` from the local stash snapshot right away and remembers it so a stale
    /// `Read::Stash` cannot resurrect it while the mutation is in flight, and so an error can
    /// restore it cleanly.
    pub fn optimistic_remove_stash(&mut self, id: &str) -> Option<ShownStashItem> {
        let stash = self.stash.as_mut()?;
        let at = stash.items.iter().position(|shown| shown.item.id == id)?;
        let item = stash.items.remove(at);
        self.stash_pending.removing.insert(
            id.to_owned(),
            PendingRemoval {
                item: item.clone(),
                finished_at: None,
            },
        );
        self.stash_pending
            .adding
            .retain(|added| added.temp_id != id && added.server_id.as_deref() != Some(id));
        Some(item)
    }

    pub fn finish_remove_stash(&mut self, id: &str) {
        if let Some(entry) = self.stash_pending.removing.get_mut(id) {
            entry.finished_at = Some(Instant::now());
        }
    }

    pub fn rollback_remove_stash(&mut self, id: &str) -> bool {
        let Some(entry) = self.stash_pending.removing.remove(id) else {
            return false;
        };
        if let Some(stash) = self.stash.as_mut() {
            if !stash.items.iter().any(|shown| shown.item.id == id) {
                let target_ms = stash_epoch_ms(&entry.item.item.created_at);
                let at = stash
                    .items
                    .iter()
                    .position(|shown| stash_epoch_ms(&shown.item.created_at) < target_ms)
                    .unwrap_or(stash.items.len());
                stash.items.insert(at, entry.item);
            }
        }
        true
    }

    /// Prepends an optimistic prompt item right when stashing starts so open Stash trays and
    /// counts reflect it immediately.
    pub fn optimistic_add_stash(&mut self, temp_id: String, item: ShownStashItem) {
        self.stash_pending.adding.push(PendingAddition {
            temp_id,
            server_id: None,
            item: item.clone(),
            finished_at: None,
        });
        if let Some(stash) = self.stash.as_mut().filter(|stash| stash.signed_in) {
            stash.items.insert(0, item);
        }
    }

    pub fn reconcile_add_stash(&mut self, temp_id: &str, server_id: String) {
        if let Some(entry) = self
            .stash_pending
            .adding
            .iter_mut()
            .find(|entry| entry.temp_id == temp_id)
        {
            entry.server_id = Some(server_id.clone());
            entry.item.item.id = server_id.clone();
            entry.finished_at = Some(Instant::now());
        }
        if let Some(stash) = self.stash.as_mut() {
            let already_listed = stash.items.iter().any(|shown| shown.item.id == server_id);
            if already_listed {
                stash.items.retain(|shown| shown.item.id != temp_id);
            } else if let Some(shown) = stash
                .items
                .iter_mut()
                .find(|shown| shown.item.id == temp_id)
            {
                shown.item.id = server_id;
            }
        }
    }

    pub fn rollback_add_stash(&mut self, temp_id: &str) {
        self.stash_pending
            .adding
            .retain(|entry| entry.temp_id != temp_id);
        if let Some(stash) = self.stash.as_mut() {
            stash.items.retain(|shown| shown.item.id != temp_id);
        }
    }

    /// Keeps the stash the core listed, and says whether it differs from the one kept. When
    /// this window counted the stash seen later than the answer says, its time stands.
    fn keep_stash(&mut self, value: Value) -> bool {
        let Some(mut told) = decoded::<ShownStash>(value, "stash") else {
            return false;
        };
        let seen = |stash: &ShownStash| {
            let at = stash.seen_at.as_deref()?;
            chrono::DateTime::parse_from_rfc3339(at).ok()
        };
        if let Some(kept) = self.stash.as_ref() {
            if seen(kept).is_some_and(|at| seen(&told).is_none_or(|told| told < at)) {
                told.seen_at = kept.seen_at.clone();
            }
        }
        let now = Instant::now();
        let told_ids: HashSet<String> = told.items.iter().map(|s| s.item.id.clone()).collect();
        self.stash_pending.removing.retain(|id, entry| {
            let Some(done) = entry.finished_at else {
                return true;
            };
            told_ids.contains(id) && now.saturating_duration_since(done) <= STASH_PENDING_TTL
        });
        told.items
            .retain(|shown| !self.stash_pending.removing.contains_key(&shown.item.id));
        self.stash_pending.adding.retain(|entry| {
            if let Some(server_id) = &entry.server_id {
                if told_ids.contains(server_id) {
                    return false;
                }
            }
            entry
                .finished_at
                .is_none_or(|done| now.saturating_duration_since(done) <= STASH_PENDING_TTL)
        });
        if told.signed_in {
            for entry in self.stash_pending.adding.iter().rev() {
                let id = &entry.item.item.id;
                if !self.stash_pending.removing.contains_key(id)
                    && !told.items.iter().any(|shown| shown.item.id == *id)
                {
                    told.items.insert(0, entry.item.clone());
                }
            }
        }
        keep(&mut self.stash, Some(told))
    }
}

fn stash_epoch_ms(at: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|at| at.timestamp_millis())
}

impl Workbench {
    /// Takes in what the core answered `read`, then does what follows from it.
    pub(crate) fn read_answered(
        &mut self,
        place: Place,
        read: Read,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        match read {
            Read::Hosts => {
                let changed = keep_decoded(&mut self.reads.hosts, value, "hosts");
                if self.feeds.this.approval.is_none() {
                    self.read_approval(None, cx);
                }
                let linked = &self.reads.hosts;
                self.desks.update(cx, |desks, _| {
                    desks.stop_awaiting(|host| {
                        !linked.iter().any(|row| row.id.as_deref() == Some(host))
                    });
                });
                if !changed {
                    return;
                }
                self.feeds.keep_linked(&self.reads.hosts);
                self.watch_hosts_page();
                let mut dirty = PartSet::BAR | PartSet::SIDE | PartSet::STAGE;
                if self.overlays.in_layer(crate::overlays::Layer::Finder) {
                    dirty |= PartSet::FINDER;
                }
                self.redraw(dirty, cx);
            }
            Read::Skills => {
                let Some(overview) =
                    decoded::<sikemux_calls::skill_library::SkillsOverview>(value, "skills")
                else {
                    return;
                };
                if keep(&mut self.feeds.at_mut(&place).skills, overview.skills) {
                    self.skills_listed(cx);
                }
            }
            Read::SkillsAdded => {
                if let Some(added) = decoded(value, "skills added") {
                    self.offer_skills(added, cx);
                }
            }
            Read::Plugins => {
                crate::settings::providers_changed(self, cx);
                crate::settings::vault_changed(self, cx);
                if !keep_decoded(&mut self.reads.plugins.0, value, "plugins") {
                    return;
                }
                crate::settings::plugins_changed(self, cx);
                self.redraw(PartSet::STAGE | PartSet::SHELL, cx);
            }
            Read::Update => {
                let ready = |status: &UpdateStatus| {
                    status.state == UpdateState::Ready
                        && crate::updates::is_pending_for(status, env!("CARGO_PKG_VERSION"))
                };
                let already = self.reads.update.as_ref().is_some_and(ready);
                let was_by_itself = self
                    .reads
                    .update
                    .as_ref()
                    .is_some_and(|update| update.by_itself);
                let was_put_back =
                    (self.reads.update.as_ref()).is_some_and(crate::updates::put_back_from_here);
                if !keep_decoded(&mut self.reads.update, value, "update status") {
                    return;
                }
                if let Some(status) = self.reads.update.as_ref() {
                    crate::updates::observe_status(status);
                }
                let now = self.reads.update.as_ref().is_some_and(ready);
                let now_by_itself = self
                    .reads
                    .update
                    .as_ref()
                    .is_some_and(|update| update.by_itself);
                crate::screens::whats_new::follow_update(self, cx);
                if self.over_shown() {
                    self.parts.redraw(&self.parts.over, cx);
                }
                if (self.reads.update.as_ref()).is_some_and(crate::updates::put_back_from_here) {
                    if !was_put_back {
                        cx.defer(crate::updates::restart_once);
                    }
                    return;
                }
                crate::updates::tell_put_back(self, cx);
                if now && (!already || (was_by_itself && !now_by_itself)) {
                    // The core put the update in place of this app; opening the app again starts it.
                    // An AppImage runs from a mount that goes with this process, and a Linux
                    // package or overlay from a versioned folder, so each restarts via its launcher.
                    if let Some(launcher) = crate::updates::restart_launcher() {
                        cx.set_restart_path(launcher);
                    }
                    if self
                        .reads
                        .update
                        .as_ref()
                        .is_some_and(|update| update.forced)
                    {
                        crate::core::force_next_core_update();
                    }
                    // Restarting runs the restart hooks, which update this workbench.
                    if now_by_itself {
                        crate::updates::restart_when_idle(cx);
                    } else {
                        let asks = self.asks.clone();
                        cx.defer(move |cx| crate::updates::restart_when_keys_rest(asks, cx));
                    }
                } else {
                    crate::updates::check_stale_window(self, cx);
                }
                self.redraw(PartSet::SIDE | PartSet::STAGE | PartSet::SHELL, cx);
            }
            Read::Questions => {
                let Some(asked) = decoded::<Vec<AgentQuestion>>(value, "questions") else {
                    return;
                };
                let questions: Vec<Question> = (asked.into_iter())
                    .map(|asked| Question { asked })
                    .collect();
                if keep(&mut self.feeds.at_mut(&place).questions, questions) {
                    self.redraw_composers(cx);
                    self.redraw(PartSet::STAGE | PartSet::SHELL, cx);
                }
            }
            Read::Theme => {
                if let Some(palette) = decoded(value, "theme") {
                    theme::apply(&palette, cx);
                    crate::syntax::restyle(cx);
                    for pane in self.mod_panes.values() {
                        pane.update(cx, |pane, cx| pane.retheme(cx));
                    }
                    cx.refresh_windows();
                    self.redraw_all(cx);
                }
            }
            Read::Picture => {
                self.picture
                    .read(decoded(value, "account picture").flatten());
                self.parts.redraw_set(PartSet::SIDE | PartSet::STAGE, cx);
            }
            Read::Servers => {
                let listed = decoded(value, "servers").unwrap_or_default();
                self.take_servers(listed, cx);
            }
            Read::FilesList => {
                self.files_retry.answered();
                let listed = decoded(value, "file list").unwrap_or_default();
                if self.files.listed(listed, &self.target()) {
                    self.parts.redraw(&self.parts.agents, cx);
                }
            }
            Read::GitProjectRepo => {
                let was = self.git_repo();
                let changed = decoded(value, "project repository").is_some_and(|found| {
                    keep(&mut self.feeds.at_mut(&place).git_project_repo, Some(found))
                });
                self.follow_git_repo(was, changed, cx);
            }
            Read::GitStatus => {
                let status = serde_json::from_value(value).map_err(|error| error.to_string());
                self.take_git_status(&place, status, cx);
            }
            Read::ProjectFiles => {
                let answered = decoded(value, "project files")
                    .is_some_and(|answer| self.project_files.answered(answer));
                if answered {
                    self.rank(cx);
                    self.files_listed(cx);
                }
            }
            Read::Preferences => {
                if let Some(preferences) = decoded::<Preferences>(value, "preferences") {
                    if self.preferences.as_ref() == Some(&preferences) {
                        return;
                    }
                    crate::keymap::bind(&preferences.keybinding_overrides, cx);
                    if self.rails.keeping.is_none() {
                        self.follow_rails(&preferences);
                    }
                    self.sims
                        .read(cx)
                        .offer_to_agents(preferences.ios_simulator);
                    let on = preferences.voice_dictation;
                    self.voice.update(cx, |voice, cx| voice.follow(on, cx));
                    let scale = preferences.chat_text_scale as f32;
                    for chat in self.chats.open.values_mut() {
                        chat.rescale(scale, cx);
                    }
                    if crate::chat::column::set(preferences.chat_width, cx) {
                        for chat in self.chats.open.values() {
                            chat.widen(cx);
                        }
                    }
                    if crate::chat::detail::set(preferences.chat_detail, cx) {
                        for chat in self.chats.open.values() {
                            chat.set_detail(cx);
                        }
                    }
                    crate::ui::grain::set(&preferences, cx);
                    crate::theme::set_text_scale(preferences.ui_text_scale as f32, cx);
                    crate::theme::set_scrollbars(preferences.scrollbars, cx);
                    crate::motion::set_motion(preferences.motion, cx);
                    if crate::i18n::speak(preferences.language.as_deref()) {
                        crate::keymap::show_menus(cx);
                        cx.refresh_windows();
                    }
                    crate::see_through::set(&preferences, cx);
                    self.preferences = Some(preferences.clone());
                    crate::screens::experience::preferences_read(self, &preferences, cx);
                    let store = self.store.clone();
                    store.update(cx, |store, _| {
                        store.preferences = Some(preferences);
                    });
                    self.sync_chat_views(cx);
                    self.read_usage_at_start(cx);
                    self.redraw_composers(cx);
                }
                self.terminals.redraw_all(cx);
                crate::notifications::introduce(self, cx);
                crate::notifications::kept_running(self, cx);
                self.redraw_all(cx);
            }
            Read::Stash => {
                if !self.reads.keep_stash(value) {
                    return;
                }
                let unseen = !crate::stash::Stash::of(self).new_items().is_empty();
                if unseen && self.stash_in_front() {
                    self.see_stash();
                }
                self.refresh_stash_trays(cx);
            }
            Read::Drafts => {
                let elsewhere = place != Place::This;
                let feed = self.feeds.at_mut(&place);
                if !keep_decoded(&mut feed.drafts, value, "drafts") && !elsewhere {
                    return;
                }
                if let Some(drafts) = &feed.drafts {
                    if crate::chat::draft::take(&mut self.chats, drafts, elsewhere, cx) {
                        self.parts.redraw(&self.parts.stage, cx);
                    }
                }
            }
            Read::Usage => {
                crate::agents::limits::usage_read(self, cx);
                if !keep_decoded(&mut self.reads.usage, value, "plan usage") {
                    return;
                }
                self.accounts.forget_takers();
                let mut dirty = PartSet::AGENTS;
                if self.settings.read(cx).is_open() {
                    dirty |= PartSet::STAGE;
                }
                self.parts.redraw_set(dirty, cx);
            }
            Read::Shares => {
                if !keep_decoded(&mut self.reads.shares, value, "shares") {
                    return;
                }
                self.redraw(PartSet::STAGE | PartSet::SHELL, cx);
            }
            Read::Mods => {
                let read = decoded(value, "mods");
                let kept = &mut self.feeds.at_mut(&place).mods;
                if !read.is_some_and(|read| keep(kept, Some(read))) {
                    return;
                }
                self.parts
                    .redraw_set(PartSet::SIDE | PartSet::AGENTS | PartSet::STAGE, cx);
            }
            Read::Themes => {
                if !keep_decoded(&mut self.reads.themes, value, "themes") {
                    return;
                }
                let mut dirty = PartSet::STAGE;
                if self.overlays.in_layer(crate::overlays::Layer::Finder) {
                    dirty |= PartSet::FINDER;
                }
                self.parts.redraw_set(dirty, cx);
            }
            Read::Catalog => {
                if !keep_decoded(&mut self.reads.catalog.0, value, "agent catalog") {
                    return;
                }
                cx.set_global(self.reads.catalog.clone());
                self.redraw_composers(cx);
                let mut dirty = PartSet::AGENTS | PartSet::STAGE;
                if self.overlays.in_layer(crate::overlays::Layer::Finder) {
                    dirty |= PartSet::FINDER;
                }
                self.parts.redraw_set(dirty, cx);
            }
            Read::Trust => {
                let kept = &mut self.feeds.at_mut(&place).trust;
                if !keep_decoded(kept, value, "trust questions") && place == Place::This {
                    return;
                }
                self.ask_trust(cx);
                cx.notify();
            }
            Read::Tasks => {
                if !keep_decoded(&mut self.feeds.at_mut(&place).tasks, value, "tasks") {
                    return;
                }
                self.parts.redraw_set(PartSet::BAR | PartSet::STAGE, cx);
            }
            Read::TaskList => {
                if !keep_decoded(&mut self.feeds.at_mut(&place).task_list, value, "task list") {
                    return;
                }
                self.desks
                    .update(cx, |desks, cx| desks.redraw_call_pages(cx));
                self.parts.redraw_stage(cx);
            }
            Read::Batons => {
                if !keep_decoded(&mut self.feeds.at_mut(&place).batons, value, "batons") {
                    return;
                }
                self.parts.redraw_set(PartSet::AGENTS | PartSet::STAGE, cx);
            }
            Read::ProjectConfig => {
                if let Some(config) = decoded(value, "project config") {
                    let actions = crate::commands::action_keys(&config);
                    self.project_actions = actions;
                    if self.store.read(cx).is_focused_or_primary(self.window_id) {
                        crate::keymap::bind_project_actions(&self.project_actions, cx);
                    }
                    let mut dirty = PartSet::STAGE;
                    if self.overlays.in_layer(crate::overlays::Layer::Finder) {
                        dirty |= PartSet::FINDER;
                    }
                    self.parts.redraw_set(dirty, cx);
                }
            }
            Read::Runs => {
                let Some(runs) = decoded(value, "process runs") else {
                    return;
                };
                let changed = keep(&mut self.feeds.at_mut(&place).runs, runs);
                let first = !self.desks.read(cx).runs_read_at.contains(&place);
                if !changed && !first {
                    return;
                }
                self.place_agent_runs(&place, cx);
                if changed {
                    self.shares_follow_runs(&place);
                    self.show_started_runs();
                }
                self.parts
                    .redraw_set(PartSet::BAR | PartSet::STAGE | PartSet::AGENTS, cx);
            }
            Read::Activity => {
                let Some(summary) = decoded(value, "activity") else {
                    return;
                };
                if !keep(&mut self.feeds.at_mut(&place).activity, Some(summary)) {
                    return;
                }
                self.parts.redraw(&self.parts.stage, cx);
            }
            Read::ActivityEverywhere => {
                let Some(summary) = decoded(value, "activity") else {
                    return;
                };
                if !keep(&mut self.reads.activity_everywhere, Some(Some(summary))) {
                    return;
                }
                self.parts.redraw(&self.parts.stage, cx);
            }
            Read::ActivityWeek => {
                let summary = decoded(value, "the week's activity");
                crate::settings::week_read(self, summary, cx);
            }
            Read::Ports => {
                if keep_decoded(&mut self.feeds.at_mut(&place).ports, value, "ports") {
                    self.parts.redraw_set(PartSet::AGENTS | PartSet::STAGE, cx);
                }
            }
            Read::WhatsNew => {
                let news = decoded::<WhatsNew>(value, "release notes");
                let unseen = news.as_ref().is_some_and(|news| news.unseen);
                let since = news.and_then(|news| news.since);
                if keep(&mut self.reads.news_since, since) {
                    self.parts.redraw_set(PartSet::SIDE | PartSet::OVER, cx);
                }
                crate::screens::experience::whats_new_read(self, unseen, cx);
            }
            Read::PickerFolders => {
                if keep_decoded(&mut self.reads.picker_folders, value, "project folders") {
                    self.picker_answered(cx);
                    cx.notify();
                }
            }
            Read::SshHosts => {
                if keep_decoded(&mut self.reads.ssh_hosts, value, "SSH hosts") {
                    self.picker_answered(cx);
                    self.parts.redraw(&self.parts.agents, cx);
                }
            }
            Read::Tailscale => {
                let changed = keep_decoded(&mut self.reads.tailscale, value, "Tailscale");
                self.tell_of_closed_links(cx);
                if changed {
                    self.picker_answered(cx);
                    self.parts.redraw_set(PartSet::BAR | PartSet::AGENTS, cx);
                    self.parts.redraw_stage(cx);
                }
            }
            Read::WorktreePulls => {
                let pulls = decoded::<PluginOutcome>(value, "worktree's pulls").and_then(|told| {
                    told.read()
                        .inspect_err(|error| eprintln!("sikemux: the worktree's pulls: {error}"))
                        .ok()
                });
                let slot = &mut self.feeds.at_mut(&place).worktree_pulls;
                let changed = serde_json::to_vec(slot).ok() != serde_json::to_vec(&pulls).ok();
                *slot = pulls;
                if changed {
                    self.redraw_composers(cx);
                    self.parts.redraw(&self.parts.stage, cx);
                }
            }
            Read::Outside => {
                if !keep_decoded(&mut self.reads.outside, value, "outside access") {
                    return;
                }
                self.outside_read(cx);
                self.parts.redraw_stage(cx);
            }
            Read::Admissions => {
                if !keep_decoded(&mut self.reads.admissions, value, "admissions") {
                    return;
                }
                self.parts.redraw(&self.parts.stage, cx);
            }
            Read::HostStats => {
                if let Some(stats) = decoded(value, "host stats") {
                    self.host_stats_read(place, stats, cx);
                }
            }
            Read::VaultRequests => {
                if keep_decoded(
                    &mut self.feeds.at_mut(&place).vault_requests,
                    value,
                    "vault requests",
                ) {
                    self.vault_cards.notify(cx);
                    self.redraw(PartSet::STAGE | PartSet::SHELL, cx);
                }
            }
            Read::VaultApprovals => {
                if keep_decoded(
                    &mut self.feeds.at_mut(&place).vault_approvals,
                    value,
                    "vault approvals",
                ) {
                    self.vault_cards.notify(cx);
                    self.redraw(PartSet::STAGE | PartSet::SHELL, cx);
                }
            }
            Read::BugReports => {
                if keep_decoded(
                    &mut self.feeds.at_mut(&place).bug_reports,
                    value,
                    "pending bug reports",
                ) {
                    self.bug_cards.notify(cx);
                    self.redraw(PartSet::STAGE | PartSet::SHELL, cx);
                }
            }
            Read::SwarmSafety => {
                if let Some(view) = decoded(value, "swarm") {
                    self.swarm_read(view, cx);
                }
            }
            Read::Thoughts => {
                if let Some(view) = decoded(value, "thoughts") {
                    self.thoughts_read(view, cx);
                }
            }
            Read::TeamThreads => {
                if keep_decoded(
                    &mut self.feeds.at_mut(&place).team_threads,
                    value,
                    "team threads",
                ) {
                    crate::chat::team_thread::threads_changed(self, cx);
                    self.desks
                        .update(cx, |desks, cx| desks.redraw_call_pages(cx));
                    self.redraw(PartSet::STAGE, cx);
                }
            }
            Read::TeamTrust => {
                if keep_decoded(
                    &mut self.feeds.at_mut(&place).team_trust,
                    value,
                    "team trust",
                ) {
                    self.desks
                        .update(cx, |desks, cx| desks.redraw_call_pages(cx));
                    self.redraw(PartSet::STAGE, cx);
                    crate::settings::team_changed(self, cx);
                }
            }
        }
    }

    pub(crate) fn read_refused(
        &mut self,
        place: Place,
        read: Read,
        error: String,
        cx: &mut Context<Self>,
    ) {
        eprintln!("sikemux: the core refused {read:?}: {error}");
        match read {
            Read::FilesList => self.files_retry.refused(
                cx,
                |bench| &mut bench.files_retry,
                |bench, _| {
                    if bench.out_of_reach().is_none() {
                        bench.files.relist_shown(&bench.target());
                    }
                },
            ),
            // Both draw empty rather than waiting on an answer that won't come.
            Read::Activity => {
                self.feeds.at_mut(&place).activity = Some(ActivitySummary::default());
                self.parts.redraw(&self.parts.stage, cx);
            }
            Read::ActivityEverywhere => {
                self.reads.activity_everywhere = Some(None);
                self.parts.redraw_stage(cx);
            }
            Read::ActivityWeek => crate::settings::week_read(self, None, cx),
            // A host out of reach keeps showing what it last said.
            Read::GitStatus if self.feeds.reaches(&place) => {
                self.take_git_status(&place, Err(error), cx);
            }
            _ => {}
        }
    }

    fn take_git_status(
        &mut self,
        place: &Place,
        status: Result<GitStatus, String>,
        cx: &mut Context<Self>,
    ) {
        let marks_changed = match (&status, self.git_repo()) {
            (Ok(status), Some(repo)) => self.files.mark(std::path::Path::new(&repo), status),
            _ => false,
        };
        let status_changed = keep(&mut self.feeds.at_mut(place).git_status, Some(status));
        if status_changed || marks_changed {
            let in_front = self.git_in_front();
            if let Some(status) = self
                .feeds
                .at(place)
                .and_then(|feed| feed.git_status.as_ref())
            {
                self.git.status(status, in_front, cx);
            }
            self.parts
                .redraw_set(PartSet::SIDE | PartSet::BAR | PartSet::AGENTS, cx);
        }
    }
}

/// Keeps `value` decoded in `slot`, and says whether it differs from what was kept. An answer
/// that does not read leaves the slot as it was.
fn keep_decoded<T: DeserializeOwned + PartialEq>(slot: &mut T, value: Value, what: &str) -> bool {
    decoded(value, what).is_some_and(|read| keep(slot, read))
}

/// Puts `read` in `slot`, and says whether it differs from what was there.
fn keep<T: PartialEq>(slot: &mut T, read: T) -> bool {
    let changed = *slot != read;
    *slot = read;
    changed
}

/// `value` read as a `T`, or none when it does not read as one, which is logged.
fn decoded<T: DeserializeOwned>(value: Value, what: &str) -> Option<T> {
    serde_json::from_value(value)
        .inspect_err(|error| eprintln!("sikemux: the core's {what} did not read: {error}"))
        .ok()
}

#[cfg(test)]
mod stash_pending_tests {
    use super::*;
    use sikemux_accounts::protocol::{StashItem, StashKind};

    fn shown_prompt(id: &str, text: &str, created_at: &str) -> ShownStashItem {
        ShownStashItem {
            item: StashItem {
                id: id.to_owned(),
                kind: StashKind::Prompt,
                url: None,
                text: Some(text.to_owned()),
                note: None,
                name: None,
                mime: None,
                size: None,
                preview: None,
                links: None,
                attachments: None,
                target: None,
                from_device: None,
                created_at: created_at.to_owned(),
                taken_at: None,
            },
            title: text.to_owned(),
            fresh: false,
            links: None,
            words: Some(text.to_owned()),
        }
    }

    #[test]
    fn optimistic_take_stays_hidden_across_stale_reads_and_rolls_back_on_error() {
        let mut reads = Reads::default();
        let a = shown_prompt("a", "first prompt", "2026-12-16T02:00:00Z");
        let b = shown_prompt("b", "second prompt", "2026-12-16T01:00:00Z");
        let initial = ShownStash {
            signed_in: true,
            items: vec![a.clone(), b.clone()],
            cursor: None,
            seen_at: None,
        };
        assert!(reads.keep_stash(serde_json::to_value(&initial).unwrap()));

        // Clicking an item removes it immediately and marks it in-flight.
        let removed = reads.optimistic_remove_stash("a");
        assert!(removed.is_some());
        assert!(reads.is_stash_removing("a"));
        assert_eq!(reads.stash.as_ref().unwrap().items.len(), 1);
        assert_eq!(reads.stash.as_ref().unwrap().items[0].item.id, "b");

        // A stale Read::Stash arriving before the server finishes cannot resurrect "a".
        reads.keep_stash(serde_json::to_value(&initial).unwrap());
        assert_eq!(reads.stash.as_ref().unwrap().items.len(), 1);
        assert_eq!(reads.stash.as_ref().unwrap().items[0].item.id, "b");

        // If the server fails, rollback puts "a" back in newest-first order.
        assert!(reads.rollback_remove_stash("a"));
        assert!(!reads.is_stash_removing("a"));
        let ids: Vec<&str> = reads
            .stash
            .as_ref()
            .unwrap()
            .items
            .iter()
            .map(|s| s.item.id.as_str())
            .collect();
        assert_eq!(ids, vec!["a", "b"]);
    }

    #[test]
    fn optimistic_add_reconciles_without_duplicates_and_rolls_back() {
        let mut reads = Reads::default();
        let existing = shown_prompt("old", "existing", "2026-12-16T01:00:00Z");
        let initial = ShownStash {
            signed_in: true,
            items: vec![existing.clone()],
            cursor: None,
            seen_at: None,
        };
        reads.keep_stash(serde_json::to_value(&initial).unwrap());

        let pending = shown_prompt("pending:1", "new prompt", "2026-12-16T02:00:00Z");
        reads.optimistic_add_stash("pending:1".to_owned(), pending);
        assert_eq!(reads.stash.as_ref().unwrap().items.len(), 2);
        assert_eq!(reads.stash.as_ref().unwrap().items[0].item.id, "pending:1");

        // Stale server read before upload finishes preserves the pending optimistic entry.
        reads.keep_stash(serde_json::to_value(&initial).unwrap());
        assert_eq!(reads.stash.as_ref().unwrap().items.len(), 2);
        assert_eq!(reads.stash.as_ref().unwrap().items[0].item.id, "pending:1");

        // Server returns real id, then authoritative Read::Stash arrives: still exactly 2 items.
        reads.reconcile_add_stash("pending:1", "real-1".to_owned());
        assert_eq!(reads.stash.as_ref().unwrap().items[0].item.id, "real-1");

        let server_after = ShownStash {
            signed_in: true,
            items: vec![
                shown_prompt("real-1", "new prompt", "2026-12-16T02:00:00Z"),
                existing,
            ],
            cursor: None,
            seen_at: None,
        };
        reads.keep_stash(serde_json::to_value(&server_after).unwrap());
        let ids: Vec<&str> = reads
            .stash
            .as_ref()
            .unwrap()
            .items
            .iter()
            .map(|s| s.item.id.as_str())
            .collect();
        assert_eq!(ids, vec!["real-1", "old"]);

        // Rollback removes a failed pending entry cleanly.
        let failing = shown_prompt("pending:2", "will fail", "2026-12-16T03:00:00Z");
        reads.optimistic_add_stash("pending:2".to_owned(), failing);
        assert_eq!(reads.stash.as_ref().unwrap().items.len(), 3);
        reads.rollback_add_stash("pending:2");
        assert_eq!(reads.stash.as_ref().unwrap().items.len(), 2);
    }
}
