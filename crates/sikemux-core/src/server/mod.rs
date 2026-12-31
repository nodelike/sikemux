pub mod about;
mod account_calls;
pub(crate) mod action_mandate;
pub use sikemux_remote::server::account;
pub use sikemux_remote::server::registry;
pub(crate) use sikemux_serve::server::above;
pub(crate) use sikemux_serve::server::access;
pub use sikemux_serve::server::access::APP_ONLY;
mod activity;
pub mod advisor;
pub(crate) use sikemux_serve::server::agent;
pub use sikemux_workspace::server::activity_log;
pub mod agent_accounts;
pub(crate) use sikemux_repo::server::agent_now;
pub mod agent_sign_in;
pub(crate) mod agent_stop;
pub mod agent_updates;
pub mod agent_vault;
pub mod agent_view;
mod approvals;
pub mod auditor;
pub(crate) mod auto_classifier;
pub(crate) mod egress_proxy;
pub mod evidence_gate;
pub(crate) mod tool_wal;
pub use sikemux_workspace::server::attachments;
mod attention_calls;
mod backdrop;
mod base;
pub mod batons;
pub use sikemux_board::server::board;
pub(crate) use sikemux_board::server::board_above;
pub(crate) use sikemux_board::server::board_state;
pub mod browser_profiles;
pub mod browser_stream;
pub mod bug_reports;
pub(crate) mod bug_scrub;
pub(crate) mod pii_scrub;
pub(crate) use sikemux_workspace::server::caller;
pub(crate) mod call_desks;
pub mod calls;
pub(crate) mod can_start;
mod chat_search;
pub use sikemux_chat::server::chat;
pub(crate) use sikemux_chat::server::chat_above;
#[cfg(test)]
mod board_tests;
#[cfg(test)]
mod chat_feed_tests;
#[cfg(test)]
mod noca_gate_wal_tests;
#[cfg(test)]
mod remote_tests;
#[cfg(test)]
mod rename_project_tests;
#[cfg(test)]
mod repo_tests;
pub(crate) use sikemux_chat::server::chat_state;
pub(crate) use sikemux_repo::server::checks;
pub(crate) use sikemux_serve::server::catalog;
pub(crate) use sikemux_serve::server::changed;
pub mod chief;
mod hire;
pub use sikemux_repo::server::codehost;
pub(crate) use sikemux_repo::server::collisions;
pub(crate) use sikemux_serve::server::connection;
pub use sikemux_workspace::server::cli_install;
pub mod custom_command;
mod data_format;
mod device_view;
pub mod diagnosis;
pub(crate) use sikemux_chat::server::display;
pub use sikemux_repo::server::edits;
pub use sikemux_workspace::server::diagrams;
pub use sikemux_workspace::server::drafts;
mod entry;
pub(crate) use sikemux_repo::server::fast_forward;
pub use sikemux_workspace::server::faces;
mod ask_aside;
pub(crate) mod ask_inbox;
pub(crate) mod exec_policy;
mod finished;
mod follow;
mod followed_releases;
mod from_app;
pub mod git;
mod goal_summary;
mod goals;
#[cfg(unix)]
mod handover;
pub mod harness;
pub mod headless_browser;
mod hooks;
mod org_spaces;
pub(crate) mod peer_a2a;
pub(crate) mod peer_send;
pub(crate) mod peer_work;
mod servers_calls;
mod team_presence;
mod teammate_asks;
pub(crate) mod yolo_policy;
pub use sikemux_remote::server::host;
pub mod host_doctor;
pub mod host_mode;
pub mod host_stats;
pub mod hosts;
pub mod inbox;
pub(crate) mod intake;
pub(crate) use sikemux_remote::server::join;
pub use sikemux_repo::server::landing;
pub(crate) use sikemux_serve::server::kept;
pub(crate) use sikemux_serve::server::project_move;
pub mod launching;
pub mod layout;
mod left_behind;
mod lifecycle;
mod line;
mod long_watch;
pub(crate) mod org_ops;
pub(crate) mod project_mgmt;
pub use sikemux_chat::server::mcp_apps;
pub(crate) use sikemux_repo::server::listed;
pub use sikemux_repo::server::lsp;
pub(crate) use sikemux_serve::server::local_peer;
pub(crate) use sikemux_serve::server::log_times;
pub(crate) mod external_requests;
pub mod m365;
pub mod mail;
pub mod mcp_discovery;
pub(crate) mod mcp_export;
pub mod memory;
pub mod messages;
pub(crate) use sikemux_chat::server::model_proxy;
pub use sikemux_workspace::server::model_providers;
pub(crate) mod merge_projects;
pub mod mods;
pub mod move_agent;
pub mod rename_project;
pub(crate) use sikemux_remote::server::network_watch;
pub use sikemux_workspace::server::names;
pub use sikemux_workspace::server::new_project;
mod notch;
mod now;
pub(crate) use sikemux_remote::server::notify;
pub use sikemux_workspace::server::open_files;
pub mod org_catalog;
mod outbound_budget;
pub mod outside;
pub(crate) use sikemux_repo::server::overlap;
pub(crate) use sikemux_serve::server::part;
pub(crate) mod parts;
pub(crate) use sikemux_repo::server::person_calls;
pub mod pictures;
mod pins;
pub mod playbook;
pub(crate) use sikemux_repo::server::plugged;
pub mod plugins;
pub use sikemux_repo::server::ports;
pub(crate) use sikemux_serve::server::prepare;
pub use sikemux_workspace::server::preferences;
pub use sikemux_workspace::server::project_files;
pub use sikemux_workspace::server::project_roots;
pub(crate) mod project_cards;
pub mod questions;
pub(crate) mod shed_health;
pub use sikemux_remote::server::remote;
pub(crate) use sikemux_remote::server::remote_above;
pub use sikemux_remote::server::remote_image;
pub(crate) use sikemux_remote::server::remote_state;
pub(crate) use sikemux_repo::server::repo_above;
#[cfg(test)]
pub(crate) use sikemux_repo::server::repo_events;
pub(crate) use sikemux_repo::server::repo_state;
#[cfg(unix)]
pub(crate) use sikemux_serve::server::reaper;
mod requests;
pub(crate) mod role_routing;
#[cfg(target_os = "macos")]
mod rollback;
mod roster;
pub(crate) use sikemux_remote::server::runtime_file;
pub(crate) mod saas_ingest;
pub mod saved;
pub(crate) use sikemux_serve::server::serving;
pub use sikemux_serve::server::session;
pub use sikemux_workspace::server::saved_sessions;
pub(crate) use sikemux_workspace::server::seen;
mod org_routes;
pub(crate) mod peer;
mod session_watch;
pub mod settling;
pub mod setup_check;
pub(crate) mod shares;
mod sign_in_asks;
pub use sikemux_remote::server::share;
pub use sikemux_repo::server::desktop_holds;
pub use sikemux_repo::server::skill_library;
mod socket;
pub(crate) mod space;
pub mod spare;
mod spawn;
pub mod ssh;
mod stalls;
pub mod stash;
pub mod streams;
pub mod swarm_safety;
pub(crate) mod tailscale;
mod task_list;
pub mod tasks;
mod team_told;
pub mod themes;
mod tools;
pub mod triage;
pub mod triggers;
mod trust;
pub mod turn_state;
mod update_reports;
pub mod updates;
pub(crate) mod work;
pub mod work_graph;
pub(crate) use sikemux_serve::server::updating;
mod upgrade;
pub mod usage;
pub use sikemux_remote::server::vault;
pub mod voice;
mod wait_for;
mod watchdog;
mod watched_folder;
pub mod web;
pub(crate) use sikemux_serve::server::waits;
pub(crate) use sikemux_serve::server::wake;
pub(crate) use sikemux_serve::server::watch_hub;
pub mod wallpaper;
pub(crate) use sikemux_repo::server::who_wrote;
mod why;
pub use sikemux_repo::server::worktree;
pub(crate) use sikemux_serve::server::window;
pub use sikemux_workspace::server::workspace;
pub(crate) use sikemux_workspace::server::workspace_above;
pub(crate) use sikemux_workspace::server::workspace_state;

pub use calls::call;
pub use entry::main;
pub use turn_state::TakeStepParams;

use crate::server::changed::ChangedCore;
use crate::server::chat_state::ChatParts;
use crate::server::parts::PartCore;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeCore;
use crate::server::serving::ServeParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_corekit::lock::lock_holder;
use sikemux_corekit::lock::lock_path;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use sikemux_process::sync::{Locked, Shared};
use sikemux_pty::agent_detection::ManifestRegistry;
pub use sikemux_pty::agent_detection::{ManifestReloadReport, ManifestSourceKind};

use sikemux_pty::process::DRAIN_GRACE;
use tokio::sync::Notify;

use crate::client::{probe, ProbeError};
use sikemux_wire::protocol::{BuildIdentity, Event, SessionId};

pub(crate) use sikemux_agents::callers;
pub(crate) use sikemux_kernel::{Core, CoreError, CoreResult, Listening};
pub(crate) use sikemux_serve::server::Capacity;

use changed::What;
use parts::Parts;
use session::Session;

pub const DEFAULT_IDLE_EXIT: Duration = Duration::from_secs(5 * 60);
/// For a core a service runs, which nothing would start again once it left.
pub const NEVER_IDLE_EXIT: Duration = Duration::from_millis(u64::MAX);
const MAX_ACTIVE_SESSIONS: usize = 256;
const SESSION_POLL: Duration = Duration::from_millis(250);
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);
const DISK_SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);
const IDLE_TRIM: Duration = Duration::from_secs(10 * 60);
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
/// How long one step of stopping may take before the core gives up on it and stops anyway.
const STOP_STEP_LIMIT: Duration = Duration::from_secs(5);
/// Shutdown caps for `SIGTERM` exit so restart recovery completes cleanly within ~2.2s.
const FLUSH_STOP_LIMIT: Duration = Duration::from_secs(1);
const REMOTE_STOP_LIMIT: Duration = Duration::from_secs(1);

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub socket: PathBuf,
    pub idle_exit: Duration,
    pub build: BuildIdentity,
    /// Where to publish the agents' tool endpoint. Without it the core serves
    /// none.
    pub cli_endpoint: Option<PathBuf>,
    /// The app's data directory, for the harness journal and tool tally.
    /// Without it they are kept in memory, or not at all.
    pub data_dir: Option<PathBuf>,
    /// Where files devices send for a chat are kept. Without it devices
    /// cannot send files.
    pub attachment_dir: Option<PathBuf>,
    /// Remote access listens on loopback only, with no relay and without
    /// publishing the core's address. For tests.
    pub remote_direct_only: bool,
    /// The accounts server this host keeps a live connection to while it is
    /// signed in. Without it the host learns nothing from its account.
    pub accounts_api: Option<String>,
    /// The host's key and the digest of the devices it trusts live in the
    /// person's secret store. Without it they live in a file beside the
    /// socket, for tests.
    pub secret_store: bool,
    /// The built-in plugins, which the binary that runs the core provides.
    /// Without them every plugin call says the plugin is missing.
    pub plugins: Option<plugins::Provided>,
    /// The first wait before an agent that stopped by itself is started again;
    /// it doubles with each restart. Tests shorten it.
    pub restart_wait: Duration,
    /// How long a forced update waits for chats still starting before it stops
    /// them. Tests shorten it.
    pub handover_settle: Duration,
    /// How long an update waits for every chat to be able to hand its agent over before it
    /// goes on as if forced. Tests shorten it.
    pub update_patience: Duration,
    /// Shows the island over the notch once a window opens. Only the person's own core does.
    pub notch: bool,
    /// Probes `local-models.d` manifests and well-known loopback ports for local runners.
    /// Disabled for throwaway cores and when `SIKEMUX_DISABLE_LOCAL_MODEL_DISCOVERY` is truthy.
    pub discover_local_models: bool,
    /// The process this core stops everything with once it is gone, so a run that starts a
    /// throwaway core and dies leaves nothing behind.
    pub ends_with: Option<u32>,
    /// Execution mode: Personal host (default) or self-hosted Org Shed.
    pub host_mode: host_mode::HostMode,
    /// Optional org ID override when running in `HostMode::OrgShed`.
    pub shed_org_id: Option<String>,
    /// Optional HTTP health/readiness bind address (`/healthz`, `/readyz`) for Org Shed mode.
    pub shed_health_bind: Option<String>,
}

pub(crate) fn is_truthy_env(value: Option<&str>) -> bool {
    matches!(
        value.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

pub(crate) fn local_model_discovery_disabled_in_env() -> bool {
    is_truthy_env(
        std::env::var(sikemux_process::vars::DISABLE_LOCAL_MODEL_DISCOVERY)
            .ok()
            .as_deref(),
    )
}

impl ServerConfig {
    pub fn new(socket: PathBuf) -> Self {
        Self {
            socket,
            idle_exit: DEFAULT_IDLE_EXIT,
            build: BuildIdentity::default(),
            cli_endpoint: None,
            data_dir: None,
            attachment_dir: None,
            remote_direct_only: false,
            accounts_api: None,
            secret_store: false,
            plugins: None,
            restart_wait: chat::RESTART_WAIT,
            handover_settle: upgrade::HANDOVER_SETTLE,
            update_patience: upgrade::UPDATE_PATIENCE,
            notch: false,
            discover_local_models: true,
            ends_with: None,
            host_mode: host_mode::HostMode::Personal,
            shed_org_id: None,
            shed_health_bind: None,
        }
    }

    /// What a released core runs with, however it came to be running.
    pub(crate) fn production(
        socket: PathBuf,
        idle_exit: Duration,
        cli_endpoint: Option<PathBuf>,
        data_dir: Option<PathBuf>,
        build: BuildIdentity,
        plugins: Option<plugins::Provided>,
    ) -> Self {
        let accounts_api = Some(account::load_server_config(data_dir.as_deref()));
        Self {
            socket,
            idle_exit,
            build,
            cli_endpoint,
            attachment_dir: data_dir.as_deref().and_then(attachments::pasted_dir),
            data_dir,
            remote_direct_only: false,
            accounts_api,
            secret_store: true,
            plugins,
            restart_wait: chat::RESTART_WAIT,
            handover_settle: upgrade::HANDOVER_SETTLE,
            update_patience: upgrade::UPDATE_PATIENCE,
            notch: true,
            discover_local_models: !local_model_discovery_disabled_in_env(),
            ends_with: None,
            host_mode: host_mode::HostMode::Personal,
            shed_org_id: None,
            shed_health_bind: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("a Sikemux core is already running at {}{}", path.display(), pid.map(|pid| format!(" (pid {pid})")).unwrap_or_default())]
    AlreadyRunning { path: PathBuf, pid: Option<u32> },
    #[error("the Sikemux core at {}{} holds its lock but does not answer", path.display(), pid.map(|pid| format!(" (pid {pid})")).unwrap_or_default())]
    Unanswering { path: PathBuf, pid: Option<u32> },
    #[error("{} is in use by a process that is not a Sikemux core", .0.display())]
    SocketInUse(PathBuf),
    #[error("the bundled agent detection rules do not load: {0}")]
    Manifests(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// Session and window call ids start from the clock, so an id a client still
/// holds from a core that has since restarted never names a new one.
fn first_session_id() -> SessionId {
    sikemux_process::clock::epoch_ms().max(1)
}

/// What a running core does with its sessions, its clients and its own stopping.
pub(crate) trait ServerCore {
    /// The core's own identity for a session it spawns itself, or for a
    /// device on another machine, whose paths mean nothing here.
    fn launch_identity(&self) -> sikemux_wire::protocol::LaunchIdentity;

    #[cfg(test)]
    fn new(build: BuildIdentity, data_dir: Option<&Path>) -> Result<Arc<Self>, ServerError>;

    /// Brings the data folder up to date and puts what agents find first on their PATH in
    /// place, then builds the core, so nothing it starts, the chats taken up from an earlier
    /// core included, runs without its checks.
    fn open(
        config: ServerConfig,
        listening: Listening,
        uptime_ms: u64,
    ) -> Result<Arc<Self>, ServerError>;

    /// A core whose clock reads `uptime_ms` already: a core that replaced an earlier one keeps
    /// its clock, so the times the earlier one stamped on sessions still mean the same moment.
    fn built(
        config: ServerConfig,
        listening: Listening,
        uptime_ms: u64,
    ) -> Result<Arc<Self>, ServerError>;

    /// The preferences as devices draw them, with Omarchy's background as the pane image
    /// while it is followed. The picture the person chose stays saved underneath.
    fn shown_preferences(&self) -> sikemux_view::prefs::Preferences;

    /// Resolves the person's theme again, for apps, devices and programs' colour queries.
    fn theme_changed(&self);

    #[cfg(unix)]
    fn manifest_dir(&self) -> Option<PathBuf>;

    fn manifest_report(&self) -> ManifestReloadReport;

    /// Rebuilds the detection rules from the bundled ones and the person's
    /// directory. Blocks while it reads the directory.
    fn configure_manifests(&self, directory: Option<PathBuf>) -> CoreResult<ManifestReloadReport>;

    fn reload_manifests(&self) -> CoreResult<ManifestReloadReport>;

    /// Each ssh terminal's config host and how it reaches it.
    fn ssh_links(&self) -> Vec<(String, Option<sikemux_pty::shell_protocol::SshLink>)>;

    fn running_sessions(&self) -> usize;

    fn is_idle(&self) -> bool;

    fn permit(&self, peer: &access::Peer, needs: access::Needs) -> CoreResult<()>;

    /// Puts every chat to sleep and stops every session. Only reaping a killed process can
    /// hang, so each session is reaped on a thread of its own within `STOP_STEP_LIMIT`, and one
    /// still unreaped then is reported gone without its status, so every exit is still recorded.
    fn drain(self: &Arc<Self>);

    fn begin_shutdown(&self);

    /// Puts every chat to sleep and stops every session, off the async threads.
    async fn stop_everything(self: &Arc<Self>);
}

impl ServerCore for Core {
    fn launch_identity(&self) -> sikemux_wire::protocol::LaunchIdentity {
        sikemux_wire::protocol::LaunchIdentity {
            version: self.config().build.version.clone(),
            cli_executable: std::env::current_exe().ok(),
            cli_endpoint: self.config().cli_endpoint.clone(),
        }
    }

    #[cfg(test)]
    fn new(build: BuildIdentity, data_dir: Option<&Path>) -> Result<Arc<Self>, ServerError> {
        sikemux_process::user_environment::stand_ins_only_from_now();
        let config = ServerConfig {
            build,
            data_dir: data_dir.map(Path::to_owned),
            ..ServerConfig::new(PathBuf::new())
        };
        Self::built(config, socket::not_listening(), 0)
    }

    fn open(
        config: ServerConfig,
        listening: Listening,
        uptime_ms: u64,
    ) -> Result<Arc<Self>, ServerError> {
        data_format::upgrade(&config);
        if let Some(data_dir) = config.data_dir.as_deref() {
            crate::git_guard::shim::install(data_dir, config.cli_endpoint.as_deref());
        }
        Self::built(config, listening, uptime_ms)
    }

    fn built(
        config: ServerConfig,
        listening: Listening,
        uptime_ms: u64,
    ) -> Result<Arc<Self>, ServerError> {
        let data_dir = config.data_dir.clone();
        let data_dir = data_dir.as_deref();
        let started = Instant::now()
            .checked_sub(Duration::from_millis(uptime_ms))
            .unwrap_or_else(Instant::now);
        if let Some(dir) = data_dir {
            crate::sessions::index::open(dir);
            crate::sessions::said::open(dir);
            crate::launch::claude_windows::open(dir);
        }
        let detection = ManifestRegistry::bundled()
            .map_err(|error| ServerError::Manifests(error.to_string()))?;
        let names = names::Names::new(data_dir);
        let hosts = hosts::Hosts::new(data_dir);
        names.pin(hosts.team.ids());
        let harness = harness::Harness::new(data_dir, |agent_id| names.get(agent_id).is_some());
        let activity_log = Arc::new(activity_log::ActivityLog::new(data_dir));
        let person_calls = person_calls::PersonCalls::new(data_dir, activity_log.clone(), |id| {
            harness.questions.is_open(id)
        });
        let attention =
            sikemux_repo::server::attention::AttentionKernel::new(data_dir, activity_log.clone());
        let host_mode = host_mode::HostModeState::new(
            config.host_mode,
            config.shed_org_id.clone(),
            config.shed_health_bind.clone(),
            data_dir,
        );
        let leases = hosts::lease::LeaseStore::new(data_dir);
        let tool_wal = tool_wal::ToolWal::new(data_dir);
        let evidence_gate = evidence_gate::EvidenceLedger::new(data_dir);
        let core = Core::build(started, listening, |me| {
            vec![
                Box::new(serving::ServeFields {
                    sessions: Mutex::new(HashMap::new()),
                    sessions_wake: Notify::new(),
                    idle_wake: Notify::new(),
                    next_session_id: AtomicU64::new(first_session_id()),
                    capacity: Arc::new(Capacity {
                        active: AtomicUsize::new(0),
                        limit: MAX_ACTIVE_SESSIONS,
                    }),
                    connections: Mutex::new(HashMap::new()),
                    next_client_id: AtomicU64::new(1),
                    detection: RwLock::new(detection),
                    window: window::Window::new(first_session_id()),
                    waits: waits::Waits::new(data_dir),
                    watch_hub: Arc::new(watch_hub::WatchHub::new()),
                    changes: changed::Changes::default(),
                    updating: upgrade::Updating::default(),
                    rail_numbers: Mutex::default(),
                    above: base::above(),
                    build: config.build.clone(),
                }) as sikemux_kernel::Parts,
                Box::new(workspace_state::WorkspaceFields {
                    workspaces: workspace::Workspaces::with_local_model_discovery(
                        data_dir,
                        from_app::app_state(data_dir),
                        config.discover_local_models,
                    ),
                    names,
                    clones: new_project::Clones::default(),
                    preferences: preferences::Prefs::new(data_dir, themes::on_omarchy()),
                    activity_log,
                    open_files: Default::default(),
                    drafts: drafts::Drafts::new(data_dir),
                    diagrams: diagrams::Diagrams::new(data_dir),
                    seen: seen::Seen::default(),
                    faces: faces::Faces::new(data_dir),
                    workspace_above: base::workspace_above(),
                    attachment_dir: config.attachment_dir.clone(),
                    data_dir: config.data_dir.clone(),
                }) as sikemux_kernel::Parts,
                Box::new(chat_state::ChatFields {
                    chats: chat::Chats::new(data_dir),
                    mcp_apps: mcp_apps::McpApps::new(data_dir),
                    model_proxy: model_proxy::ModelProxy::default(),
                    chat_above: base::chat_above(),
                    restart_wait: config.restart_wait,
                }) as sikemux_kernel::Parts,
                Box::new(remote_state::RemoteFields::new(
                    data_dir,
                    config.accounts_api.as_deref(),
                    base::remote_above(),
                )) as sikemux_kernel::Parts,
                Box::new(repo_state::RepoFields {
                    plugins: config.plugins,
                    repo_above: base::repo_above(),
                    desktop_holds: desktop_holds::DesktopHolds::new(),
                    person_calls,
                    attention,
                    landing: landing::Histories::default(),
                    land_queue: Default::default(),
                    code_host_lists: Default::default(),
                    ci: Default::default(),
                    edits: edits::Edits::new(data_dir, me.clone()),
                    collisions: collisions::Collisions::new(me.clone()),
                    checks: Default::default(),
                    ports: ports::Ports::new(data_dir),
                    build_outputs: Default::default(),
                }) as sikemux_kernel::Parts,
                Box::new(board_state::BoardFields {
                    board_above: base::board_above(),
                    boards: board::Boards::new(data_dir),
                }) as sikemux_kernel::Parts,
                Box::new(parts::Fields {
                    config,
                    manifest_folder: Mutex::new(None),
                    usage_wake: Notify::new(),
                    ssh_watch: OnceLock::new(),
                    streams: streams::Streams::default(),
                    look: themes::Look::default(),
                    harness,
                    headless_browser: headless_browser::HeadlessBrowser::default(),
                    tools: Mutex::new(None),
                    outside: outside::Outside::new(data_dir),
                    hooks: hooks::Hooks::default(),
                    settling: settling::Settling::default(),
                    stalls: stalls::Stalls::default(),
                    lifecycle: lifecycle::Lifecycle::default(),
                    pins: pins::Pins::new(data_dir),
                    line: line::Line::new(data_dir),
                    session_watch: session_watch::SessionWatch::default(),
                    device_view: device_view::DeviceViews::default(),
                    host_watch: host_stats::HostWatch::default(),
                    goal_summaries: goal_summary::Summaries::new(data_dir),
                    goals: goals::Goals::default(),
                    pictures: pictures::Pictures::new(data_dir),
                    mail: mail::Mail::new(data_dir),
                    m365: m365::M365::new(data_dir),
                    memory: memory::Memory::new(data_dir),
                    triggers: triggers::Triggers::new(data_dir),
                    spares: spare::Spares::default(),
                    updates: updates::Updates::default(),
                    remote_images: remote_image::RemoteImages::default(),
                    tasks: tasks::Tasks::new(data_dir),
                    git: git::Projects::default(),
                    layouts: layout::Layouts::new(data_dir),
                    inbox: inbox::Turns::new(data_dir),
                    hosts,
                    tailscale: tailscale::Tailscale::new(data_dir),
                    mods: mods::Mods::new(data_dir),
                    notch: notch::Notch::new(),
                    chiefs: chief::Chiefs::new(data_dir),
                    now: now::Now::new(data_dir),
                    finishing: finished::Finishing::default(),
                    peer: peer::Peer::new(data_dir),
                    agent_vault: agent_vault::AgentVault::new(data_dir),
                    bug_reports: bug_reports::BugReports::new(),
                    space: space::SharedSpace::new(data_dir),
                    batons: batons::Batons::new(data_dir),
                    project_cards: project_cards::ProjectCards::new(data_dir),
                    swarm_safety: swarm_safety::SwarmSafety::default(),
                    auto_classifier: auto_classifier::AutoClassifier::default(),
                    action_mandates: action_mandate::ActionMandates::new(data_dir),
                    egress_proxy: egress_proxy::EgressProxy::default(),
                    voice: voice::Voice::new(data_dir),
                    host_mode,
                    leases,
                    tool_wal,
                    evidence_gate,
                    intake: intake::Intake::new(data_dir),
                    exact_call_auth: sikemux_trust::ExactCallAuthGate::new(),
                    mcp_discovery: mcp_discovery::McpDiscoveryIndex::default(),
                    org_catalog_sync: org_catalog::sync::CatalogSync::default(),
                    org_ops: org_ops::OrgOps::new(data_dir),
                    project_mgmt: project_mgmt::ProjectMgmt::default(),
                    work_graph: work_graph::WorkGraph::new(data_dir),
                    saas_ingest: saas_ingest::SaasIngest::new(data_dir),
                    mcp_export: mcp_export::McpExport::new(data_dir),
                }) as sikemux_kernel::Parts,
            ]
        });
        from_app::carry(&core, data_dir);
        merge_projects::recover(&core);
        board::rekey(&core);
        board::reconcile_orphans(&core);
        let weak_core = Arc::downgrade(&core);
        core.activity_log()
            .set_spend_listener(Arc::new(move |agent_id, project, usd| {
                if let Some(core) = weak_core.upgrade() {
                    swarm_safety::record_estimated_cost(&core, agent_id, project, usd);
                }
            }));
        sikemux_repo::server::credential::provide(&core);
        pictures::tidy(&core, false);
        core.theme_changed();
        Ok(core)
    }

    fn shown_preferences(&self) -> sikemux_view::prefs::Preferences {
        let mut preferences = self.preferences().get();
        if preferences.pane_image_follows_omarchy {
            if let Some(background) = self.look().omarchy_background() {
                preferences.pane_image = Some(background);
            }
        }
        preferences
    }

    fn theme_changed(&self) {
        let palette = themes::palette(&self.look().shelf(), &self.preferences().get());
        self.look().set(palette);
        self.changed(What::View);
    }

    #[cfg(unix)]
    fn manifest_dir(&self) -> Option<PathBuf> {
        self.manifest_folder().locked().clone()
    }

    fn manifest_report(&self) -> ManifestReloadReport {
        self.detection().read_locked().report()
    }

    fn configure_manifests(&self, directory: Option<PathBuf>) -> CoreResult<ManifestReloadReport> {
        *self.manifest_folder().locked() = directory;
        self.reload_manifests()
    }

    fn reload_manifests(&self) -> CoreResult<ManifestReloadReport> {
        let directory = self.manifest_folder().locked().clone();
        let manifests = |error: sikemux_pty::agent_detection::ManifestError| {
            CoreError::from(format!("agent detection manifests: {error}"))
        };
        let mut replacement = match directory {
            Some(directory) => ManifestRegistry::with_override_dir(directory).map_err(manifests)?,
            None => ManifestRegistry::bundled().map_err(manifests)?,
        };
        let report = replacement.reload().map_err(manifests)?;
        *self.detection().write_locked() = replacement;
        // The screens may be unchanged while the rules are not, so every agent
        // is read again on the next poll.
        for session in self.all_sessions() {
            if let Some(agent) = session.agent.as_ref() {
                agent.invalidate_detection();
            }
        }
        Ok(report)
    }

    fn ssh_links(&self) -> Vec<(String, Option<sikemux_pty::shell_protocol::SshLink>)> {
        self.all_sessions()
            .iter()
            .filter(|session| session.is_running())
            .filter_map(|session| session.ssh_link())
            .collect()
    }

    fn running_sessions(&self) -> usize {
        self.sessions()
            .locked()
            .values()
            .filter(|s| s.is_running() && !self.spares().is_spare(s.id))
            .count()
    }

    fn is_idle(&self) -> bool {
        !self.servers().list().iter().any(|s| s.remote.is_enabled())
            && self.connections().locked().is_empty()
            && self.running_sessions() == 0
            && self.chats().count() == 0
    }

    fn permit(&self, peer: &access::Peer, needs: access::Needs) -> CoreResult<()> {
        let standing = match peer {
            access::Peer::App | access::Peer::Local | access::Peer::Share { .. } => None,
            access::Peer::Device { server_id, id } => self
                .servers()
                .get_str(server_id)
                .and_then(|server| server.remote.standing_of(id)),
        };
        access::permit(peer, standing, needs)
    }

    fn drain(self: &Arc<Self>) {
        lifecycle::sleep_all(self);
        let sessions: Vec<Arc<Session>> = self
            .sessions()
            .locked()
            .drain()
            .map(|(_, session)| session)
            .collect();
        if sessions.is_empty() {
            return;
        }
        for session in &sessions {
            session::signal_for_drain(session);
        }
        std::thread::sleep(DRAIN_GRACE);
        let (reaped, reaping) = std::sync::mpsc::channel();
        let runtime = self.runtime();
        for session in &sessions {
            let (core, session, reaped, runtime) = (
                self.clone(),
                session.clone(),
                reaped.clone(),
                runtime.clone(),
            );
            std::thread::spawn(move || {
                let _enter = runtime.as_ref().map(tokio::runtime::Handle::enter);
                session::finish_drain(&core, &session);
                let _ = reaped.send(());
            });
        }
        drop(reaped);
        let deadline = Instant::now() + STOP_STEP_LIMIT;
        let finished = (0..sessions.len())
            .take_while(|_| {
                reaping
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .is_ok()
            })
            .count();
        if finished < sessions.len() {
            eprintln!(
                "sikemux core: {} sessions were not reaped within {}s; stopping without them",
                sessions.len() - finished,
                STOP_STEP_LIMIT.as_secs()
            );
        }
        for session in &sessions {
            session::report_exit(self, session, None);
            session::detach_all(session);
        }
    }

    fn begin_shutdown(&self) {
        self.shutdown().send_replace(true);
    }

    async fn stop_everything(self: &Arc<Self>) {
        let draining = self.clone();
        let _ = connection::blocking(move || {
            draining.drain();
            Ok(())
        })
        .await;
    }
}

/// Waits for `step` of stopping the core, or gives up on it after `limit`, saying
/// which step it was, so one that hangs cannot keep the core from exiting.
async fn within_limit<T>(
    step: &str,
    limit: Duration,
    stopping: impl std::future::Future<Output = T>,
) {
    if tokio::time::timeout(limit, stopping).await.is_err() {
        eprintln!(
            "sikemux core: stopping {step} took over {}ms; stopping without it",
            limit.as_millis()
        );
    }
}

async fn flush_parts_within(core: &Arc<Core>, limit: Duration) {
    let core = core.clone();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let deadline = Instant::now() + limit;
    let spawned = std::thread::Builder::new()
        .name("sikemux-flush".into())
        .spawn(move || {
            let unfinished = core.flush_parts_until(deadline);
            let _ = done_tx.send(unfinished);
        });
    if spawned.is_err() {
        return;
    }
    match tokio::time::timeout(limit, done_rx).await {
        Ok(Ok(0)) => {}
        Ok(Ok(unfinished)) => {
            eprintln!(
                "sikemux core: {unfinished} parts were still flushing after {}ms; stopping without waiting",
                limit.as_millis()
            );
        }
        Ok(Err(_)) | Err(_) => {
            eprintln!(
                "sikemux core: flushing state took over {}ms; stopping without waiting",
                limit.as_millis()
            );
        }
    }
}

/// Takes the single-instance lock and binds the socket. The lock is held for
/// the life of the core and released by the kernel when it exits.
fn claim_socket(socket: &Path) -> Result<(socket::Bound, File), ServerError> {
    if let Some(parent) = socket
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        if !parent.exists() {
            socket::private_folder(parent)?;
        }
    }
    let lock = socket::private_to_owner(
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false),
    )
    .open(lock_path(socket))?;
    if !sikemux_corekit::lock::hold(&lock) {
        let path = socket.to_path_buf();
        return Err(match probe(socket, PROBE_TIMEOUT) {
            Ok(hello) => ServerError::AlreadyRunning {
                path,
                pid: Some(hello.pid),
            },
            Err(_) => ServerError::Unanswering {
                path,
                pid: lock_holder(socket),
            },
        });
    }
    match probe(socket, PROBE_TIMEOUT) {
        Ok(hello) => {
            return Err(ServerError::AlreadyRunning {
                path: socket.to_path_buf(),
                pid: Some(hello.pid),
            })
        }
        Err(ProbeError::Rejected { pid, .. }) => {
            return Err(ServerError::AlreadyRunning {
                path: socket.to_path_buf(),
                pid: Some(pid),
            })
        }
        Err(ProbeError::Unanswered(_)) => {
            return Err(ServerError::SocketInUse(socket.to_path_buf()))
        }
        Err(ProbeError::NotRunning(_)) => {}
    }
    match std::fs::remove_file(socket) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let listener = socket::bind(socket)?;
    lock.set_len(0)?;
    (&lock).write_all(std::process::id().to_string().as_bytes())?;
    Ok((listener, lock))
}

/// Flushes shell metadata a quiet prompt left coalesced, and reads settled
/// agent screens.
async fn poll_sessions(core: Arc<Core>) {
    let mut ticker = tokio::time::interval(SESSION_POLL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        if core.sessions().locked().is_empty() {
            let notified = core.sessions_wake().notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if core.sessions().locked().is_empty() {
                notified.await;
                ticker.reset();
                continue;
            }
        }
        ticker.tick().await;
        let now = core.uptime_ms();
        for session in core.all_sessions() {
            agent::poll(&core, &session, now);
            if !session.shell_protocol {
                continue;
            }
            let update = session
                .screen
                .locked()
                .shell
                .as_mut()
                .and_then(|shell| shell.take_due_event(now));
            if let Some(update) = update {
                core.changed(What::Event(&Event::ShellMetadata(
                    update.into_event(session.id),
                )));
            }
        }
    }
}

async fn sweep(core: Arc<Core>) {
    let mut ticker = tokio::time::interval(SWEEP_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_disk_sweep: Option<Instant> = None;
    loop {
        ticker.tick().await;
        let now = core.uptime_ms();
        core.reclaim_exited_sessions(now);
        for session in core.all_sessions() {
            session::trim_if_idle(&session, now, IDLE_TRIM);
        }
        if last_disk_sweep.is_none_or(|at| at.elapsed() >= DISK_SWEEP_INTERVAL) {
            last_disk_sweep = Some(Instant::now());
            let pasted = core.attachment_dir().clone();
            let preserve = core.drafts().referenced_paths();
            let activity = core.activity_log().clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Some(dir) = pasted {
                    attachments::sweep(&dir, &preserve);
                }
                activity.checkpoint();
            })
            .await;
            ask_inbox::sweep_due(&core).await;
        }
    }
}

/// Serves until a client asks it to shut down or the core has been idle for
/// `idle_exit`.
pub async fn serve(config: ServerConfig) -> Result<(), ServerError> {
    let socket = config.socket.clone();
    let (listener, lock) = tokio::task::spawn_blocking(move || claim_socket(&socket))
        .await
        .map_err(std::io::Error::other)??;
    let core = Core::open(config, socket::listening(&listener, &lock), 0)?;
    *core.tools().locked() = start_tools(&core).await;
    chat::restore(&core);
    // Only a core started afresh: one that took over keeps the tabs that were open.
    workspace::restore(&core);
    run_core(core, listener, lock).await
}

pub(crate) struct CoreHostApiSigner(pub(crate) std::sync::Weak<Core>);

impl plugins::HostApiSigner for CoreHostApiSigner {
    fn api_origin(&self) -> Option<String> {
        let core = self.0.upgrade()?;
        shares::default_personal_server(&core)
            .remote
            .signed_in_api()
            .map(|url| url.trim_end_matches('/').to_owned())
    }

    fn sign(&self, method: &str, path: &str, body: &[u8]) -> Result<(String, String), String> {
        let core = self
            .0
            .upgrade()
            .ok_or_else(|| "Sikemux core is shutting down".to_owned())?;
        let server = shares::default_personal_server(&core);
        if server.remote.signed_in_api().is_none() {
            return Err(
                "Sign in to your Sikemux account to use this OAuth integration.".to_owned(),
            );
        }
        let (_, authorization, body_sha256) =
            account::api::sign_host_request_on(&server, method, path, body)
                .map_err(|error| error.to_string())?;
        Ok((authorization, body_sha256))
    }

    fn sign_for_origin(
        &self,
        origin: &str,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> Result<(String, String), String> {
        let core = self
            .0
            .upgrade()
            .ok_or_else(|| "Sikemux core is shutting down".to_owned())?;
        let requested = origin.trim().trim_end_matches('/');
        let signed_servers: Vec<Arc<registry::ServerContext>> = core
            .servers()
            .list()
            .into_iter()
            .filter(|server| server.remote.signed_in_api().is_some())
            .collect();
        if signed_servers.is_empty() {
            return Err(
                "Sign in to your Sikemux account to use this OAuth integration.".to_owned(),
            );
        }
        let matched = signed_servers.iter().find(|server| {
            server
                .remote
                .signed_in_api()
                .is_some_and(|api| api.trim_end_matches('/').eq_ignore_ascii_case(requested))
        });
        let Some(server) = matched else {
            let allowed: Vec<String> = signed_servers
                .iter()
                .filter_map(|server| {
                    server
                        .remote
                        .signed_in_api()
                        .map(|api| api.trim_end_matches('/').to_owned())
                })
                .collect();
            return Err(format!(
                "Refusing to send Sikemux host credentials to OAuth broker origin {requested} (signed in to {})",
                allowed.join(", ")
            ));
        };
        let (_, authorization, body_sha256) =
            account::api::sign_host_request_on(server, method, path, body)
                .map_err(|error| error.to_string())?;
        Ok((authorization, body_sha256))
    }
}

pub(crate) async fn start_tools(core: &Arc<Core>) -> Option<tools::ToolEndpoint> {
    let path = core.config().cli_endpoint.clone()?;
    tools::ToolEndpoint::start(core.clone(), path)
        .await
        .inspect_err(|error| eprintln!("sikemux core: agents' tools are unavailable: {error}"))
        .ok()
}

/// The accept loop of a core, whether it started fresh or took over from an
/// earlier one.
pub(crate) async fn run_core(
    core: Arc<Core>,
    listener: socket::Bound,
    lock: File,
) -> Result<(), ServerError> {
    core.set_runtime(tokio::runtime::Handle::current());
    let config = core.config().clone();
    core.chats().clear_history();
    local_peer::settle();
    let mut listener = socket::accepting(listener)?;
    remote::start(
        &core,
        &config.socket,
        config.remote_direct_only,
        config.secret_store,
        config.accounts_api.clone(),
    )
    .await;
    let runtime_server = core.servers().personal_default();
    runtime_file::write(
        &remote::file_path(&config.socket),
        runtime_server.remote.owner(),
        runtime_server.remote.core_id(),
    );
    if let Some(plugins::Provided(plugins)) = config.plugins {
        plugins.set_host_api_signer(Arc::new(CoreHostApiSigner(Arc::downgrade(&core))));
        vault::start(&core);
    }
    git::follow_projects(&core);
    sikemux_repo::server::edits::queue::resume(&core);
    backdrop::follow(&core);
    goal_summary::name_unnamed(&core);
    if let Some(data_dir) = config.data_dir.as_deref() {
        crate::agent_accounts::usage::keep_readings_in(data_dir.join("plan-limits.json"));
        crate::agent_accounts::unpaid::keep_in(data_dir.join("unpaid-accounts.json"));
        crate::sessions::antigravity::keep_names_in(data_dir.join("antigravity-names.json"));
        crate::agent_accounts::last_known::keep_in(data_dir.join("account-people.json"));
        let startup = core.clone();
        sikemux_base::runtime::spawn_task(async move {
            workspace::refresh_launchers(startup.clone()).await;
            agent_accounts::check_launchers(&startup).await;
        });
        if let Err(error) = crate::skills::place_built_in(data_dir) {
            eprintln!(
                "sikemux core: the skills Sikemux ships were not put in the library: {error}"
            );
        }
        skill_library::watch_global(&core);
        account::start(&core);
    }
    let mut stopping = socket::Stopping::new()?;
    let mut background = core.start_parts();
    if let Some(data_dir) = config.data_dir.clone() {
        background.extend([
            sikemux_base::runtime::spawn_task(usage::serve(core.clone(), data_dir.clone())),
            sikemux_base::runtime::spawn_task(harness::page_index::serve(
                core.clone(),
                data_dir.clone(),
            )),
            sikemux_base::runtime::spawn_task(crate::cloud_state::serve(
                core.clone(),
                data_dir.clone(),
            )),
            sikemux_base::runtime::spawn_task(harness::pages::serve_uploads(
                core.clone(),
                data_dir,
            )),
        ]);
        merge_projects::watch_expiry(&core);
    }
    background.extend([
        sikemux_base::runtime::spawn_task(poll_sessions(core.clone())),
        sikemux_base::runtime::spawn_task(sweep(core.clone())),
        sikemux_base::runtime::spawn_task(network_watch::run(core.clone())),
        sikemux_base::runtime::spawn_task(agent_accounts::follow_custom_agents(core.clone())),
    ]);
    if core.host_mode().is_org_shed() {
        if let Some(bind_addr) = core.host_mode().health_bind() {
            background.push(sikemux_base::runtime::spawn_task(shed_health::serve(
                core.clone(),
                bind_addr,
            )));
        }
    }
    #[cfg(unix)]
    if let Some(starter) = config.ends_with {
        background.push(sikemux_base::runtime::spawn_task(end_with(
            core.clone(),
            starter,
        )));
    }
    let watchdog = watchdog::start(
        tokio::runtime::Handle::current(),
        sikemux_process::paths::logs_dir(),
    );
    let mut shutdown = core.shutdown().subscribe();
    let mut frozen = core.updating().watch();
    crate::waiting::wake(&config.socket);
    let mut idle_since: Option<Instant> = None;
    loop {
        // While the core hands itself over, connections wait in the socket's
        // backlog for its replacement.
        let accepting = !*frozen.borrow_and_update();
        let idle_deadline = if core.is_idle() && accepting && config.idle_exit != NEVER_IDLE_EXIT {
            let since = *idle_since.get_or_insert_with(Instant::now);
            tokio::time::Instant::from_std(since).checked_add(config.idle_exit)
        } else {
            idle_since = None;
            None
        };
        tokio::select! {
            accepted = listener.accept(), if accepting => match accepted {
                Ok(stream) if !socket::admits(&stream) => {
                    eprintln!("sikemux core: turned away another user's connection");
                }
                Ok(stream) => {
                    sikemux_base::runtime::spawn_task(connection::serve_local(core.clone(), stream));
                }
                Err(error) => {
                    eprintln!("sikemux core: accept failed: {error}");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            },
            _ = frozen.changed() => {}
            _ = shutdown.changed() => {
                eprintln!("sikemux core: stopping, as it was asked to");
                break;
            }
            asked = stopping.asked() => {
                eprintln!("sikemux core: stopping, as something sent it {asked}");
                break;
            }
            _ = core.idle_wake().notified() => {}
            _ = async {
                match idle_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            } => {
                if core.is_idle() && !core.updating().is_frozen() {
                    eprintln!(
                        "sikemux core: stopping, as nothing used it for {}s",
                        config.idle_exit.as_secs()
                    );
                    break;
                }
            }
        }
    }
    drop(watchdog);
    if core.host_mode().is_org_shed() {
        let drained = shed_health::begin_shed_drain(&core);
        eprintln!(
            "sikemux shed: drained before stop (interrupted_runs={}, released_leases={})",
            drained.interrupted_runs, drained.released_leases
        );
    }
    say_stopping(&core).await;
    for task in background {
        task.abort();
    }
    within_limit(
        "tailscale shares",
        Duration::from_secs(2),
        core.tailscale().shutdown_cleanup(),
    )
    .await;
    flush_parts_within(&core, FLUSH_STOP_LIMIT).await;
    core.headless_browser().shutdown();
    remote::stop_network(&core);
    within_limit("remote access", REMOTE_STOP_LIMIT, remote::stop(&core)).await;
    remote::stop_live(&core);
    let tools = core.tools().locked().take();
    if let Some(tools) = tools {
        tools.stop();
    }
    drop(listener);
    let _ = std::fs::remove_file(&config.socket);
    runtime_file::remove(&remote::file_path(&config.socket));
    drop(lock);
    crate::waiting::wake(&config.socket);
    eprintln!("sikemux core: stopped");
    Ok(())
}

/// Stops everything once the process that started this core is gone, which shows as this
/// core being handed to another parent; macOS has no signal for it.
#[cfg(unix)]
async fn end_with(core: Arc<Core>, starter: u32) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if std::os::unix::process::parent_id() != starter {
            break;
        }
    }
    eprintln!(
        "sikemux core: stopping everything, as the process that started it ({starter}) is gone"
    );
    core.stop_everything().await;
    core.begin_shutdown();
}

/// How long the app and the notch get to hear that the core is stopping.
const STOPPING_FLUSH: Duration = Duration::from_millis(200);

/// Tells the app and the notch the core is stopping on purpose, before its socket closes, so
/// neither starts it again. A core that dies without a word is started again.
async fn say_stopping(core: &Core) {
    core.changed(What::Event(&Event::Changed {
        topic: changed::Topic::Stopping.to_json(),
        project: None,
        paths: None,
    }));
    let deadline = Instant::now() + STOPPING_FLUSH;
    for client in core.clients() {
        client
            .wait_flushed(deadline.saturating_duration_since(Instant::now()))
            .await;
    }
}

pub fn run(config: ServerConfig) -> Result<(), ServerError> {
    on_runtime(serve(config))
}

const CORE_BLOCKING_KEEP_ALIVE: Duration = Duration::from_secs(3);

fn core_worker_threads() -> usize {
    std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4)
        .clamp(2, 6)
}

fn core_max_blocking_threads() -> usize {
    // Windows reaps each live native chat via `spawn_blocking(child.wait)`, so keep higher headroom there.
    if cfg!(windows) {
        128
    } else {
        24
    }
}

/// Runs a core on a runtime of its own until it stops, then ends what outlives its tasks.
pub(crate) fn on_runtime(
    core: impl std::future::Future<Output = Result<(), ServerError>>,
) -> Result<(), ServerError> {
    sikemux_agents::bound_rayon_pool();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(core_worker_threads())
        .max_blocking_threads(core_max_blocking_threads())
        .thread_keep_alive(CORE_BLOCKING_KEEP_ALIVE)
        .enable_all()
        .thread_name("sikemux-core")
        .build()?;
    let result = runtime.block_on(core);
    lsp::drain_all();
    runtime.shutdown_timeout(Duration::from_millis(100));
    result
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};

    use super::Capacity;

    #[test]
    fn session_capacity_is_hard_under_concurrent_admission() {
        const LIMIT: usize = 7;
        const CONTENDERS: usize = 64;
        let capacity = Arc::new(Capacity {
            active: AtomicUsize::new(0),
            limit: LIMIT,
        });
        let barrier = Arc::new(Barrier::new(CONTENDERS + 1));
        let results = std::thread::scope(|scope| {
            let handles = (0..CONTENDERS)
                .map(|_| {
                    let capacity = capacity.clone();
                    let barrier = barrier.clone();
                    scope.spawn(move || {
                        barrier.wait();
                        capacity.try_acquire().ok()
                    })
                })
                .collect::<Vec<_>>();
            barrier.wait();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("capacity contender"))
                .collect::<Vec<_>>()
        });
        let mut permits = results.into_iter().flatten().collect::<Vec<_>>();

        assert_eq!(permits.len(), LIMIT);
        assert!(capacity.try_acquire().is_err());
        permits.pop();
        let replacement = capacity.try_acquire().expect("released slot is reusable");
        assert_eq!(capacity.active.load(Ordering::Acquire), LIMIT);
        drop(replacement);
        drop(permits);
        assert_eq!(capacity.active.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn local_discovery_deduplicates_ports_and_checks_send_isolation_headers_only_to_local() {
        use std::collections::BTreeSet;
        use std::net::Ipv4Addr;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();

        // 1. Live loopback probe deduplication + manifest claim suppression
        let probe_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind probe");
        let probe_port = probe_listener.local_addr().expect("probe addr").port();
        let probe_task = tokio::spawn(async move {
            let body = r#"{"data":[{"id":"qwen3-coder-30b","owned_by":"omlx"}]}"#;
            loop {
                let Ok((mut stream, _)) = probe_listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf).await;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nServer: omlx\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        });

        let discovered = sikemux_workspace::server::local_models::probe::probe_loopback_ports(
            &[probe_port, probe_port],
            &BTreeSet::new(),
        )
        .await;
        assert_eq!(discovered.len(), 1, "duplicate port probed once");
        assert_eq!(discovered[0].provider.id, "omlx");
        assert!(discovered[0].provider.responses);
        let anthropic = discovered[0]
            .provider
            .anthropic
            .as_ref()
            .expect("omlx anthropic api");
        assert_eq!(anthropic.url, format!("http://127.0.0.1:{probe_port}"));
        assert!(matches!(
            anthropic.auth,
            sikemux_view::model_providers::AnthropicAuth::Bearer
        ));
        assert_eq!(discovered[0].models, vec!["qwen3-coder-30b".to_owned()]);

        let claimed = BTreeSet::from([
            sikemux_workspace::server::local_models::manifest::HostPort::loopback(probe_port),
        ]);
        let suppressed = sikemux_workspace::server::local_models::probe::probe_loopback_ports(
            &[probe_port],
            &claimed,
        )
        .await;
        assert!(suppressed.is_empty());
        probe_task.abort();

        // 2. Live wire check for probe-isolation headers on local vs built-in cloud
        async fn capture_req(listener: &TcpListener, body: &'static str) -> String {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0u8; 8192];
            let n = stream.read(&mut buf).await.expect("read");
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(reply.as_bytes()).await.expect("write");
            String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase()
        }

        let check_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind check");
        let check_port = check_listener.local_addr().expect("check addr").port();
        let openai_ok = r#"{"choices":[{"message":{"tool_calls":[{"function":{"name":"get_weather","arguments":"{\"city\":\"Paris\"}"}}]}}]}"#;
        let anthropic_ok =
            r#"{"content":[{"type":"tool_use","name":"get_weather","input":{"city":"Paris"}}]}"#;
        let check_server = tokio::spawn(async move {
            let mut local_hdrs = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = check_listener.accept().await.expect("accept");
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.expect("read");
                let raw = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                let body = if raw.contains("/v1/messages") {
                    anthropic_ok
                } else {
                    openai_ok
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(reply.as_bytes()).await.expect("write");
                local_hdrs.push(raw);
            }
            let cloud_hdrs = capture_req(&check_listener, openai_ok).await;
            (local_hdrs, cloud_hdrs)
        });

        let checks = sikemux_workspace::server::model_providers::checks::Checks::new(None);
        let local = sikemux_agents::launch::providers::Custom {
            id: "local-wire".to_owned(),
            label: "Local Wire".to_owned(),
            base_url: format!("http://127.0.0.1:{check_port}/v1"),
            keyed: false,
            responses: true,
            anthropic: Some(format!("http://127.0.0.1:{check_port}")),
        }
        .provider();
        let _ = checks.run(&local, None, "test-model").await;

        let mut cloud = sikemux_agents::launch::providers::Custom {
            id: "cloud-wire".to_owned(),
            label: "Cloud Wire".to_owned(),
            base_url: format!("http://127.0.0.1:{check_port}/v1"),
            keyed: true,
            responses: false,
            anthropic: None,
        }
        .provider();
        cloud.kind = sikemux_agents::launch::providers::Kind::Api;
        cloud.custom = false;
        let _ = checks.run(&cloud, Some("sk-test"), "test-model").await;

        let (local_hdrs, cloud_hdrs) = check_server.await.expect("check server");
        for hdrs in &local_hdrs {
            assert!(
                hdrs.contains("x-sikemux-purpose: check"),
                "local check missing X-Sikemux-Purpose: {hdrs}"
            );
            assert!(
                hdrs.contains("x-omlx-cache-store: off"),
                "local check missing X-oMLX-Cache-Store: {hdrs}"
            );
        }
        assert!(!cloud_hdrs.contains("x-sikemux-purpose"));
        assert!(!cloud_hdrs.contains("x-omlx-cache-store"));
    }

    fn test_ee_auth_config(
        api_origin: &str,
        app_origin: &str,
    ) -> sikemux_accounts::auth_config::AuthConfig {
        serde_json::from_value(serde_json::json!({
            "provider": "oidc",
            "apiOrigin": api_origin,
            "appOrigin": app_origin,
            "serverName": "Acme Enterprise",
            "oidc": {
                "issuer": "https://login.microsoftonline.com/tenant-acme/v2.0",
                "authorizeUrl": "https://login.microsoftonline.com/tenant-acme/oauth2/v2.0/authorize",
                "clientId": "acme-client",
                "scopes": ["openid", "profile", "email"],
                "providerKind": "microsoft",
                "label": "Microsoft Entra ID"
            }
        }))
        .expect("valid EE auth config")
    }

    #[test]
    fn ee_only_and_dual_server_routing_isolation_and_idle_check() {
        use super::{
            access, harness, hooks, remote, shares, triggers, Core, CoreError, CoreHostApiSigner,
            ServerCore,
        };
        use crate::server::plugins::HostApiSigner;
        use crate::server::remote_state::RemoteParts;
        use sikemux_process::sync::Locked;
        use sikemux_wire::protocol::{BuildIdentity, DeviceAccess, DeviceInfo};
        use std::sync::Arc;

        let dir = tempfile::tempdir().expect("tempdir");
        let core = Core::new(BuildIdentity::default(), Some(dir.path())).expect("core");
        let cloud = core.servers().primary();
        let ee_cfg = test_ee_auth_config("https://ee.acme.internal", "https://app.acme.internal");
        let ee_entry = sikemux_remote::server::registry::ServerEntry::from_origin(
            "https://ee.acme.internal",
            None,
            Some(&ee_cfg),
            false,
        )
        .expect("ee entry");
        let ee = core
            .servers()
            .add_or_update(ee_entry, false)
            .expect("add ee server");
        let ee_org_ref = format!("{}/org-ee-1", ee.server_id);
        let ee_org_scope = format!("org:{ee_org_ref}");
        let ee_proj_scope = format!("project:{ee_org_ref}:proj-9");

        // Configure EE-only sign-in (Cloud remains signed out).
        let ee_secret = iroh::SecretKey::from_bytes(&[33u8; 32]);
        let ee_host_id = ee_secret.public().to_string();
        ee.remote.stand_in(ee_secret, Some("ee-user-1"), Vec::new());
        ee.remote.set_accounts_api("https://ee.acme.internal");
        ee.remote.inner.locked().stored.enabled = true;
        ee.remote
            .add_device(
                DeviceInfo {
                    id: "ee-iphone".into(),
                    name: "EE iPhone".into(),
                    platform: "ios".into(),
                    access: DeviceAccess::Full,
                    paired_at: 1,
                    last_seen: Some(1),
                    via: None,
                },
                Some("ee-user-1".into()),
                remote::AdmittedBy::Ticket,
            )
            .expect("pair ee phone");

        // 1. C1: Core::permit authorizes EE Peer::Device against EE server and rejects cross-server.
        let ee_peer = access::Peer::Device {
            server_id: ee.server_id.as_str().to_owned(),
            id: "ee-iphone".into(),
        };
        assert!(core.permit(&ee_peer, access::Needs::Full).is_ok());
        let cloud_spoof = access::Peer::Device {
            server_id: "cloud".into(),
            id: "ee-iphone".into(),
        };
        assert!(core.permit(&cloud_spoof, access::Needs::Full).is_err());
        let unknown_srv = access::Peer::Device {
            server_id: "srv_missing".into(),
            id: "ee-iphone".into(),
        };
        assert!(core.permit(&unknown_srv, access::Needs::Full).is_err());

        // 2. C2: Core::is_idle() is false when only EE server is signed in / enabled.
        assert!(
            !core.is_idle(),
            "core must not report idle while an EE-only server is signed in"
        );

        // 3. C2: EE-only scopes route strictly to EE (never Cloud).
        let resolved_ee_org = shares::server_for_scope(&core, &ee_org_scope)
            .expect("EE org scope should resolve to EE");
        assert_eq!(resolved_ee_org.server_id, ee.server_id);
        assert!(
            shares::server_for_scope(&core, "org:srv_missing/org-missing").is_none(),
            "disconnected server org scope must not silently fall back to Cloud"
        );
        assert_eq!(
            triggers::cloud::server_for_trigger_scope(&core, &ee_org_scope)
                .map(|s| s.server_id.clone()),
            Some(ee.server_id.clone())
        );
        assert!(
            triggers::cloud::server_for_trigger_scope(&core, "org:srv_missing/org-missing")
                .is_none()
        );

        // 4. C2: Disconnected recorded server never fabricates a Cloud share URL.
        let disconnected_url = harness::pages::try_share_url_for_recorded_server(
            &core,
            Some("srv_disconnected"),
            None,
            "page-1",
            "secret-key",
            || Err(CoreError::from("server not connected")),
        );
        assert!(
            disconnected_url.is_none(),
            "disconnected share server must return None instead of fabricating a Cloud URL"
        );

        // 5. Dual Cloud + EE: hooks scope filtering and CoreHostApiSigner origin isolation.
        let cloud_secret = iroh::SecretKey::from_bytes(&[44u8; 32]);
        let cloud_host_id = cloud_secret.public().to_string();
        cloud
            .remote
            .stand_in(cloud_secret, Some("cloud-user-1"), Vec::new());
        cloud.remote.set_accounts_api("https://api.sikemux.com");

        hooks::set_scope_subscriptions(
            &core,
            vec![
                "org:org-cloud-1".into(),
                ee_org_scope.clone(),
                ee_proj_scope.clone(),
                "org:srv_disconnected/org-disconnected".into(),
            ],
        );
        let cloud_scopes = hooks::scopes_for_server(&core, &cloud);
        assert_eq!(cloud_scopes, vec!["org:org-cloud-1".to_owned()]);
        let ee_scopes = hooks::scopes_for_server(&core, &ee);
        assert_eq!(ee_scopes, vec![ee_org_scope, ee_proj_scope]);

        let signer = CoreHostApiSigner(Arc::downgrade(&core));
        let (ee_auth, _) = signer
            .sign_for_origin("https://ee.acme.internal", "GET", "/v1/test", b"")
            .expect("sign for EE origin");
        assert!(
            ee_auth.contains(&ee_host_id),
            "EE origin request must be signed with EE host key, got: {ee_auth}"
        );
        let (cloud_auth, _) = signer
            .sign_for_origin("https://api.sikemux.com", "GET", "/v1/test", b"")
            .expect("sign for Cloud origin");
        assert!(
            cloud_auth.contains(&cloud_host_id),
            "Cloud origin request must be signed with Cloud host key, got: {cloud_auth}"
        );
        assert!(
            signer
                .sign_for_origin("https://untrusted.example.com", "GET", "/v1/test", b"")
                .is_err(),
            "CoreHostApiSigner must refuse unmatched origins instead of falling back to Cloud"
        );
    }

    #[tokio::test]
    async fn cross_server_pairing_signing_unlink_and_notify_isolation() {
        use super::{access, calls, hosts, notify, remote, Core, ServerCore};
        use crate::server::parts::Parts;
        use crate::server::remote_state::RemoteParts;
        use sikemux_calls::remote::{DeviceChange, PairingAnswer};
        use sikemux_process::clock::epoch_ms;
        use sikemux_process::sync::Locked;
        use sikemux_wire::protocol::{
            BuildIdentity, DeviceAccess, DeviceInfo, NotifyPrefs, PendingDevice,
        };

        let dir = tempfile::tempdir().expect("tempdir");
        let core = Core::new(BuildIdentity::default(), Some(dir.path())).expect("core");
        let cloud = core.servers().primary();
        let ee_cfg = test_ee_auth_config("https://ee.acme.internal", "https://app.acme.internal");
        let ee_entry = sikemux_remote::server::registry::ServerEntry::from_origin(
            "https://ee.acme.internal",
            None,
            Some(&ee_cfg),
            false,
        )
        .expect("ee entry");
        let ee = core
            .servers()
            .add_or_update(ee_entry, false)
            .expect("add ee server");

        let cloud_secret = iroh::SecretKey::from_bytes(&[51u8; 32]);
        cloud
            .remote
            .stand_in(cloud_secret, Some("cloud-owner-acct"), Vec::new());
        cloud.remote.inner.locked().stored.enabled = true;
        cloud.remote.set_accounts_api("https://api.sikemux.com");

        let ee_secret = iroh::SecretKey::from_bytes(&[52u8; 32]);
        ee.remote
            .stand_in(ee_secret, Some("ee-owner-acct"), Vec::new());
        ee.remote.inner.locked().stored.enabled = true;
        ee.remote.set_accounts_api("https://ee.acme.internal");

        // Pair a phone on Cloud (owner) and phones on EE (dual owner + EE-only owner + hands-only member).
        // Use the same device_id for `dual_phone` on BOTH servers to test notify/activity isolation.
        let dual_phone_id = "phone-dual-owner";
        let ee_only_owner_id = "phone-ee-only-owner";
        let ee_member_id = "phone-ee-member";
        for (server, owner_acct) in [(&cloud, "cloud-owner-acct"), (&ee, "ee-owner-acct")] {
            server
                .remote
                .add_device(
                    DeviceInfo {
                        id: dual_phone_id.into(),
                        name: "Dual Phone".into(),
                        platform: "ios".into(),
                        access: DeviceAccess::Full,
                        paired_at: 1,
                        last_seen: Some(1),
                        via: None,
                    },
                    Some(owner_acct.into()),
                    remote::AdmittedBy::Ticket,
                )
                .expect("pair owner phone");
        }
        ee.remote
            .add_device(
                DeviceInfo {
                    id: ee_only_owner_id.into(),
                    name: "EE Only Owner".into(),
                    platform: "ios".into(),
                    access: DeviceAccess::Full,
                    paired_at: 1,
                    last_seen: Some(1),
                    via: None,
                },
                Some("ee-owner-acct".into()),
                remote::AdmittedBy::Ticket,
            )
            .expect("pair ee-only owner");
        ee.remote
            .add_device(
                DeviceInfo {
                    id: ee_member_id.into(),
                    name: "EE Member".into(),
                    platform: "ios".into(),
                    access: DeviceAccess::Watch,
                    paired_at: 1,
                    last_seen: Some(1),
                    via: None,
                },
                Some("ee-other-acct".into()),
                remote::AdmittedBy::Person,
            )
            .expect("pair ee member");
        ee.remote
            .keep_hands_only(ee_member_id)
            .expect("mark ee member hands-only");

        // Add one pending pairing request on Cloud and one on EE.
        let now = epoch_ms();
        let cloud_pending = PendingDevice {
            id: "req-cloud-1".into(),
            device_id: "pending-cloud-dev".into(),
            name: "Cloud Joiner".into(),
            platform: "ios".into(),
            from_account: true,
            expires_at: now + 60_000,
        };
        let _cloud_asked = cloud.remote.ask(
            cloud_pending.clone(),
            "cloud-owner-acct".into(),
            remote::Asking::Device { via: None },
        );
        let ee_pending = PendingDevice {
            id: "req-ee-1".into(),
            device_id: "pending-ee-dev".into(),
            name: "EE Joiner".into(),
            platform: "ios".into(),
            from_account: true,
            expires_at: now + 60_000,
        };
        let _ee_asked = ee.remote.ask(
            ee_pending.clone(),
            "ee-owner-acct".into(),
            remote::Asking::Device { via: None },
        );

        let cloud_owner_peer = access::Peer::device(cloud.server_id.as_str(), dual_phone_id);
        let ee_owner_peer = access::Peer::device(ee.server_id.as_str(), dual_phone_id);
        let ee_member_peer = access::Peer::device(ee.server_id.as_str(), ee_member_id);
        let unknown_peer = access::Peer::device("srv_unknown", dual_phone_id);

        // P0-1: pairing / admissions / answerPairing / changeDevice are strictly server-scoped.
        let cloud_view = remote::pairing_for_peer(&core, &cloud_owner_peer).expect("cloud view");
        assert_eq!(cloud_view.pending.len(), 1);
        assert_eq!(cloud_view.pending[0].id, "req-cloud-1");
        assert!(cloud_view.devices.iter().all(|d| d.id != ee_member_id));

        let ee_view = remote::pairing_for_peer(&core, &ee_owner_peer).expect("ee view");
        assert_eq!(ee_view.pending.len(), 1);
        assert_eq!(ee_view.pending[0].id, "req-ee-1");
        assert!(ee_view.devices.iter().any(|d| d.id == ee_member_id));

        let local_view = remote::pairing_for_peer(&core, &access::Peer::Local).expect("local view");
        assert_eq!(local_view.pending.len(), 2);
        assert!(remote::pairing_for_peer(&core, &unknown_peer).is_err());
        assert!(remote::admissions_for_peer(&core, &unknown_peer).is_err());

        // Cloud owner phone MUST NOT approve/deny EE pending request or modify/revoke EE devices.
        assert!(remote::answer_pairing_for_peer(
            &core,
            &cloud_owner_peer,
            PairingAnswer {
                id: "req-ee-1".into(),
                allow: true,
                access: DeviceAccess::Full,
            },
        )
        .is_err());
        assert!(ee.remote.is_pending("req-ee-1"));

        assert!(remote::change_device_for_peer(
            &core,
            &cloud_owner_peer,
            DeviceChange {
                id: ee_member_id.into(),
                access: Some(DeviceAccess::Full),
            },
        )
        .is_err());
        assert!(remote::change_device_for_peer(
            &core,
            &cloud_owner_peer,
            DeviceChange {
                id: ee_member_id.into(),
                access: None,
            },
        )
        .is_err());
        assert!(ee.remote.is_paired(ee_member_id));

        // P0-2: EE-only owner phone signs via EE server (never failing with UNPAIRED on Cloud).
        let ee_only_owner_peer = access::Peer::device(ee.server_id.as_str(), ee_only_owner_id);
        let spoofed_cloud_peer = access::Peer::device(cloud.server_id.as_str(), ee_only_owner_id);
        calls::sign_peer(&core, &ee_only_owner_peer, "Test EE-only sign")
            .await
            .expect("EE-only owner phone must be able to sign on EE server");
        calls::sign_peer(&core, &ee_owner_peer, "Test EE sign")
            .await
            .expect("EE owner phone must be able to sign on EE server");
        assert!(
            calls::sign_peer(&core, &spoofed_cloud_peer, "Test cross-server sign")
                .await
                .is_err(),
            "EE-only phone claiming Cloud server_id must fail closed on sign"
        );
        assert!(
            calls::sign_peer(&core, &ee_member_peer, "Test EE hands-only sign")
                .await
                .is_err(),
            "hands-only EE phone must not be allowed to sign"
        );
        assert!(
            calls::sign_peer(&core, &unknown_peer, "Test unknown sign")
                .await
                .is_err(),
            "unknown server peer must fail closed on sign"
        );

        // P1-3 & P2-5: EE linked hosts appear in views/settle and unlink on revoke iff not on Cloud.
        let ee_only_host = "ee-only-host-key";
        let shared_host = "shared-cloud-ee-host-key";
        let make_link = |id: &str| sikemux_remote::server::remote::StoredLink {
            id: id.into(),
            name: id.into(),
            platform: "linux".into(),
            kind: None,
            linked_at: 1,
            last_seen: Some(1),
            addresses: Vec::new(),
        };
        ee.remote
            .change(|stored| {
                stored.links.push(make_link(ee_only_host));
                stored.links.push(make_link(shared_host));
                Ok(())
            })
            .expect("link on ee");
        cloud
            .remote
            .change(|stored| {
                stored.links.push(make_link(shared_host));
                Ok(())
            })
            .expect("link on cloud");

        let views = hosts::views(&core);
        assert!(views.iter().any(|h| h.id == ee_only_host));
        assert!(views.iter().any(|h| h.id == shared_host));

        // Push outbox entries for both hosts and run settle(): EE-only host must NOT be dropped.
        core.hosts().outbox.push(
            ee_only_host,
            hosts::Sending::new("status", serde_json::Value::Null),
        );
        core.hosts().outbox.push(
            shared_host,
            hosts::Sending::new("status", serde_json::Value::Null),
        );
        hosts::settle(&core);
        assert!(core.hosts().outbox.has(ee_only_host));
        assert!(core.hosts().outbox.has(shared_host));

        // Revoking ee_only_host on EE unlinks it (clears its outbox).
        remote::revoke_on(&core, &ee, ee_only_host).expect("revoke ee-only host");
        assert!(!core.hosts().outbox.has(ee_only_host));

        // Revoking shared_host on EE does NOT unlink it because Cloud still links it.
        remote::revoke_on(&core, &ee, shared_host).expect("revoke shared host on ee");
        assert!(core.hosts().outbox.has(shared_host));

        // P1-4: Pairing notifications scope strictly to owning server and fail closed when settled.
        let key_hex = hex::encode([7u8; 32]);
        for server in [&cloud, &ee] {
            server
                .remote
                .set_notifications(
                    dual_phone_id,
                    1,
                    &key_hex,
                    NotifyPrefs {
                        needs_you: true,
                        finished: true,
                        problems: true,
                        when: sikemux_wire::protocol::NotifyWhen::Always,
                        muted: Vec::new(),
                    },
                )
                .expect("set notifications");
        }
        // Live EE pairing signal goes ONLY to EE outbox, never Cloud.
        notify::handle(
            &core,
            notify::Signal::Pairing {
                server_id: ee.server_id.to_string(),
                device: ee_pending.clone(),
            },
            now,
        );
        assert!(
            !ee.remote.outbox().take(10).is_empty(),
            "EE owner phone should receive EE pairing push"
        );
        assert!(
            cloud.remote.outbox().take(10).is_empty(),
            "Cloud phone must NEVER receive EE pairing push"
        );

        // Already-expired/non-pending pairing signal must fail closed (zero pushes anywhere).
        let stale_pending = PendingDevice {
            id: "req-already-gone".into(),
            device_id: "gone-dev".into(),
            name: "Gone".into(),
            platform: "ios".into(),
            from_account: true,
            expires_at: now + 60_000,
        };
        notify::handle(
            &core,
            notify::Signal::Pairing {
                server_id: ee.server_id.to_string(),
                device: stale_pending,
            },
            now,
        );
        assert!(ee.remote.outbox().take(10).is_empty());
        assert!(cloud.remote.outbox().take(10).is_empty());

        // Same phone device_id paired on both servers receives independent alerts without
        // `alerted` key collisions even for an identical card id, and settling one server
        // clears only that server's outbox.
        let shared_req = PendingDevice {
            id: "req-shared-id".into(),
            device_id: "shared-joiner".into(),
            name: "Shared Joiner".into(),
            platform: "ios".into(),
            from_account: true,
            expires_at: now + 60_000,
        };
        let _ = cloud.remote.ask(
            shared_req.clone(),
            "cloud-owner-acct".into(),
            remote::Asking::Device { via: None },
        );
        let _ = ee.remote.ask(
            shared_req.clone(),
            "ee-owner-acct".into(),
            remote::Asking::Device { via: None },
        );
        notify::handle(
            &core,
            notify::Signal::Pairing {
                server_id: cloud.server_id.to_string(),
                device: shared_req.clone(),
            },
            now,
        );
        assert_eq!(cloud.remote.outbox().take(10).len(), 1);
        assert_eq!(ee.remote.outbox().take(10).len(), 0);

        notify::handle(
            &core,
            notify::Signal::Pairing {
                server_id: ee.server_id.to_string(),
                device: shared_req.clone(),
            },
            now,
        );
        assert_eq!(cloud.remote.outbox().take(10).len(), 0);
        assert_eq!(ee.remote.outbox().take(10).len(), 1);

        notify::handle(
            &core,
            notify::Signal::PairingSettled {
                server_id: ee.server_id.to_string(),
                id: shared_req.id.clone(),
            },
            now + 100,
        );
        assert_eq!(cloud.remote.outbox().take(10).len(), 0);
        assert_eq!(ee.remote.outbox().take(10).len(), 1);
    }

    #[tokio::test]
    async fn ee_device_cannot_invoke_cloud_or_other_server_owner_rpcs() {
        use super::{access, account, base, remote, Core, ServerCore};
        use crate::server::remote_state::RemoteParts;
        use sikemux_process::sync::Locked;
        use sikemux_wire::protocol::{ask, BuildIdentity, DeviceAccess, DeviceInfo, Request};

        let dir = tempfile::tempdir().expect("tempdir");
        let core = Core::new(BuildIdentity::default(), Some(dir.path())).expect("core");
        let cloud = core.servers().primary();
        let ee_cfg = test_ee_auth_config("https://ee.acme.internal", "https://app.acme.internal");
        let ee_entry = sikemux_remote::server::registry::ServerEntry::from_origin(
            "https://ee.acme.internal",
            None,
            Some(&ee_cfg),
            false,
        )
        .expect("ee entry");
        let ee = core
            .servers()
            .add_or_update(ee_entry, false)
            .expect("add ee server");

        cloud.remote.stand_in(
            iroh::SecretKey::from_bytes(&[61u8; 32]),
            Some("cloud-owner-acct"),
            Vec::new(),
        );
        cloud.remote.inner.locked().stored.enabled = true;
        cloud.remote.set_accounts_api("https://api.sikemux.com");

        ee.remote.stand_in(
            iroh::SecretKey::from_bytes(&[62u8; 32]),
            Some("ee-owner-acct"),
            Vec::new(),
        );
        ee.remote.inner.locked().stored.enabled = true;
        ee.remote.set_accounts_api("https://ee.acme.internal");

        let ee_phone_id = "phone-ee-owner-p0";
        ee.remote
            .add_device(
                DeviceInfo {
                    id: ee_phone_id.into(),
                    name: "EE Owner Phone".into(),
                    platform: "ios".into(),
                    access: DeviceAccess::Full,
                    paired_at: 1,
                    last_seen: Some(1),
                    via: None,
                },
                Some("ee-owner-acct".into()),
                remote::AdmittedBy::Ticket,
            )
            .expect("pair ee owner phone");

        let cloud_phone_id = "phone-cloud-owner-p0";
        cloud
            .remote
            .add_device(
                DeviceInfo {
                    id: cloud_phone_id.into(),
                    name: "Cloud Owner Phone".into(),
                    platform: "ios".into(),
                    access: DeviceAccess::Full,
                    paired_at: 1,
                    last_seen: Some(1),
                    via: None,
                },
                Some("cloud-owner-acct".into()),
                remote::AdmittedBy::Ticket,
            )
            .expect("pair cloud owner phone");

        let ee_peer = access::Peer::device(ee.server_id.as_str(), ee_phone_id);
        let cloud_peer = access::Peer::device(cloud.server_id.as_str(), cloud_phone_id);
        let unknown_peer = access::Peer::device("srv_unknown", ee_phone_id);

        // Host-wide account, server registry, device registration, tailnet, and host-link RPCs
        // must all be rejected for any remote Peer::Device (Needs::NoDevice).
        for method in [
            "servers.remove",
            "servers.sign_out",
            "servers.add",
            "servers.sign_in",
            "servers.sign_in_finish",
            "servers.sign_in_cancel",
            "servers.discover",
            "accountSignOut",
            "accountBringSeat",
            "accountSignInFinish",
            "deviceChallenge",
            "deviceJoinTicket",
            "setTailnetOnly",
            "tailnetOnly",
            "renameAccountDevice",
            "removeAccountDevice",
            "accountPhones",
            "linkHost",
            "checkSshHost",
            "installHost",
            "hostSetup",
            "dismissHostSetup",
            "vault",
            "orgVaults",
            "orgModelKeyAdd",
            "orgModelKeyRemove",
            "orgVaultRemake",
            "orgVaultLetIn",
            "vaultRecoverySaved",
            "vaultShowRecovery",
            "vaultRecover",
            "vaultKeep",
            "vaultKeepNew",
            "org_catalog.list",
            "org_catalog.git_token",
            "org_catalog.clone_repo",
            "org_catalog.break_glass",
            "org_catalog.rbac_settings",
            "org_catalog.update_rbac_settings",
            "org_catalog.sync",
            "org_catalog.link_repo",
            "org_catalog.connect_project",
            "org_catalog.keep_local",
            "org_catalog.publish",
            "org_catalog.archive",
            "org_catalog.restore",
            "org_catalog.keep_personal",
            "org_catalog.directory",
            "org_catalog.request",
            "org_catalog.requests",
            "org_catalog.cancel_request",
            "org_catalog.scan_and_link",
            "org_catalog.list_org_requests",
            "org_catalog.approve_request",
            "org_catalog.reject_request",
            "vaultList",
            "vaultGet",
            "vaultUpsert",
            "vaultDelete",
            "vaultAuditLog",
            "vaultRequests",
            "vaultRequestSubmit",
            "vaultRequestCancel",
            "vaultStageDocument",
            "bugReportSubmit",
            "openOnHost",
            "moveChatToHost",
            "sendSession",
        ] {
            let req = Request::Call(ask::Call {
                method: method.into(),
                params: serde_json::Value::Null,
            });
            let rule = access::rule(&req, base::access_of);
            let err = core
                .permit(&ee_peer, rule.needs)
                .expect_err(&format!("EE Peer::Device must be denied `{method}`"));
            assert_eq!(
                err.to_string(),
                access::LOCAL_ONLY,
                "unexpected denial message for `{method}`"
            );
        }

        // `requireApproval` and `setRequireApproval` remain callable by EE phones, but MUST
        // scope strictly to the EE server and never mutate Cloud.
        assert!(!cloud.remote.requires_approval());
        assert!(!ee.remote.requires_approval());
        remote::set_require_approval_for_peer(
            &core,
            &ee_peer,
            sikemux_calls::remote::ApprovalSetting {
                require_approval: true,
            },
        )
        .expect("EE owner phone may toggle approval on EE server");
        assert!(ee.remote.requires_approval());
        assert!(
            !cloud.remote.requires_approval(),
            "EE phone setRequireApproval must NEVER mutate Cloud"
        );
        assert!(
            remote::require_approval_for_peer(&core, &ee_peer)
                .expect("ee read")
                .require_approval
        );
        assert!(
            !remote::require_approval_for_peer(&core, &cloud_peer)
                .expect("cloud read")
                .require_approval
        );
        assert!(remote::require_approval_for_peer(&core, &unknown_peer).is_err());
        assert!(remote::set_require_approval_for_peer(
            &core,
            &unknown_peer,
            sikemux_calls::remote::ApprovalSetting {
                require_approval: true,
            },
        )
        .is_err());

        // `accountJoinOrg` must reject cross-server targets and fail closed on unknown servers.
        let ee_to_cloud = account::join_org_for_peer(
            &core,
            &ee_peer,
            "tok_123".into(),
            Some("https://api.sikemux.com".into()),
        )
        .await;
        assert!(
            ee_to_cloud.is_err(),
            "EE phone must not be able to invoke accountJoinOrg targeting Cloud"
        );
        let cloud_to_ee = account::join_org_for_peer(
            &core,
            &cloud_peer,
            "tok_123".into(),
            Some("https://ee.acme.internal".into()),
        )
        .await;
        assert!(
            cloud_to_ee.is_err(),
            "Cloud phone must not be able to invoke accountJoinOrg targeting EE"
        );
        let unknown_join =
            account::join_org_for_peer(&core, &unknown_peer, "tok_123".into(), None).await;
        assert!(unknown_join.is_err());

        // Stash and personal share routing must scope strictly to Peer::Device's owning server
        // and never fall back to Cloud primary.
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let cloud_hits = Arc::new(AtomicUsize::new(0));
        let ee_hits = Arc::new(AtomicUsize::new(0));
        let cloud_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind cloud mock");
        let ee_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ee mock");
        let cloud_addr = cloud_listener.local_addr().expect("cloud addr");
        let ee_addr = ee_listener.local_addr().expect("ee addr");

        let cloud_hits_bg = cloud_hits.clone();
        let cloud_task = tokio::spawn(async move {
            if let Ok((mut stream, _)) = cloud_listener.accept().await {
                cloud_hits_bg.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let body = r#"{"items":[],"cursor":null,"seenAt":null}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });
        let ee_hits_bg = ee_hits.clone();
        let ee_task = tokio::spawn(async move {
            if let Ok((mut stream, _)) = ee_listener.accept().await {
                ee_hits_bg.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let body = r#"{"items":[],"cursor":null,"seenAt":null}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        cloud
            .remote
            .set_accounts_api(&format!("http://{cloud_addr}"));
        ee.remote.set_accounts_api(&format!("http://{ee_addr}"));
        let ee_stash_server = super::stash::server_for_peer(&core, &ee_peer)
            .expect("EE peer resolves EE stash server");
        assert_eq!(ee_stash_server.server_id, ee.server_id);
        let cloud_stash_server = super::stash::server_for_peer(&core, &cloud_peer)
            .expect("Cloud peer resolves Cloud stash server");
        assert_eq!(cloud_stash_server.server_id, cloud.server_id);
        assert!(super::stash::server_for_peer(&core, &unknown_peer).is_err());

        let ee_stash = super::stash::list(&core, &ee_peer, super::stash::ListParams::default())
            .await
            .expect("EE stash list routes to EE mock");
        assert!(ee_stash.signed_in);
        assert_eq!(
            ee_hits.load(Ordering::SeqCst),
            1,
            "EE stash::list must hit EE server"
        );
        assert_eq!(
            cloud_hits.load(Ordering::SeqCst),
            0,
            "EE stash::list must NEVER hit Cloud primary"
        );
        assert!(
            super::stash::list(&core, &unknown_peer, super::stash::ListParams::default())
                .await
                .is_err()
        );
        assert_eq!(cloud_hits.load(Ordering::SeqCst), 0);
        cloud_task.abort();
        ee_task.abort();

        // Personal (non-org) share routing for shareChat / sharePage / shareDeliverable must
        // target the peer's own server and fail closed for unknown servers.
        assert_eq!(
            super::shares::personal_server_for_peer(&core, &ee_peer)
                .expect("EE personal share server")
                .server_id,
            ee.server_id
        );
        assert_eq!(
            super::shares::server_for_caller_and_peer(&core, &ee_peer, None, "")
                .expect("EE caller share server")
                .server_id,
            ee.server_id
        );
        assert_eq!(
            super::harness::pages::server_for_page_context_for_peer(&core, &ee_peer, None, None)
                .expect("EE page share server")
                .server_id,
            ee.server_id
        );
        assert!(super::shares::personal_server_for_peer(&core, &unknown_peer).is_err());
        assert!(super::shares::server_for_caller_and_peer(&core, &unknown_peer, None, "").is_err());
        assert!(super::harness::pages::server_for_page_context_for_peer(
            &core,
            &unknown_peer,
            None,
            None
        )
        .is_err());

        // Mobile wire parity: every method in mobile/wire.json must stay device-callable
        // (never gated to Needs::NoDevice).
        let wire: serde_json::Value =
            serde_json::from_str(include_str!("../../../../mobile/wire.json"))
                .expect("mobile/wire.json parses");
        let mobile_calls = wire["calls"].as_array().expect("calls array");
        assert!(!mobile_calls.is_empty());
        for entry in mobile_calls {
            let method = entry.as_str().expect("call name");
            let needs = super::calls::row(method).needs;
            assert!(
                !matches!(needs, access::Needs::NoDevice),
                "mobile/wire.json call `{method}` must not be Needs::NoDevice"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn discover_local_models_false_skips_loopback_and_manifest_probing() {
        use super::{socket, Core, ServerConfig, ServerCore};
        use sikemux_workspace::server::workspace_state::WorkspaceParts;
        use std::net::Ipv4Addr;
        use std::path::PathBuf;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let server_hits = hits.clone();
        let server = tokio::spawn(async move {
            let body = r#"{"data":[{"id":"host-private-model","owned_by":"omlx"}]}"#;
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                server_hits.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf).await;
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nServer: omlx\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                });
            }
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let manifest_dir = dir.path().join("local-models.d");
        std::fs::create_dir_all(&manifest_dir).expect("manifest dir");
        std::fs::write(
            manifest_dir.join("omlx-test.json"),
            format!(
                r#"{{"schemaVersion":1,"id":"omlx-test","label":"oMLX Test","endpoints":{{"openai":"http://127.0.0.1:{port}/v1"}}}}"#
            ),
        )
        .expect("write manifest");

        let disabled_core = Core::built(
            ServerConfig {
                data_dir: Some(dir.path().to_path_buf()),
                discover_local_models: false,
                ..ServerConfig::new(PathBuf::new())
            },
            socket::not_listening(),
            0,
        )
        .expect("disabled core");
        assert!(!disabled_core.workspaces().local_models.is_enabled());

        let snapshot = disabled_core
            .workspaces()
            .local_models
            .probe_now(&disabled_core)
            .await;
        assert!(snapshot.runner_meta.is_empty());
        assert!(snapshot.models.is_empty());
        assert!(snapshot.probed_at.is_none());

        // Background watcher loop exits immediately when disabled.
        sikemux_workspace::server::local_models::LocalModelWatcher::run(disabled_core.clone())
            .await;

        let listed = sikemux_workspace::server::model_providers::list(&disabled_core)
            .await
            .expect("list");
        assert!(listed.iter().all(|p| p.id != "omlx-test"));
        assert!(
            sikemux_workspace::server::model_providers::on_hand(&disabled_core, dir.path())
                .is_empty()
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "disabled local model discovery must never touch loopback ports"
        );

        // Positive control: with discover_local_models = true, the same manifest is probed.
        let enabled_core = Core::built(
            ServerConfig {
                data_dir: Some(dir.path().to_path_buf()),
                discover_local_models: true,
                ..ServerConfig::new(PathBuf::new())
            },
            socket::not_listening(),
            0,
        )
        .expect("enabled core");
        let enabled_snapshot = enabled_core
            .workspaces()
            .local_models
            .probe_now(&enabled_core)
            .await;
        assert!(enabled_snapshot.runner_meta.contains_key("omlx-test"));
        assert!(hits.load(Ordering::SeqCst) > 0);
        server.abort();
    }
}
