//! Live capabilities, pressure, toolchains and signed-in CLIs exchanged between linked hosts,
//! so leads and placement see what each host can run without per-heartbeat subprocesses.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sikemux_process::clock::epoch_ms;
use sikemux_process::machine;
use sikemux_process::memory_pressure::Pressure;
use sikemux_process::sync::Locked;
use sikemux_view::changed::Topic;
use sikemux_view::device::HostKind;
use sikemux_wire::protocol::{AgentState, ChatState};

use crate::agent_accounts::status::AgentStatus as AccountStatus;
use crate::agent_accounts::usage;
use crate::server::changed::{ChangedCore, What};
use crate::server::chat_state::ChatParts;
use crate::server::connection::blocking;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeParts;
use crate::server::workspace_state::WorkspaceParts;

use super::super::Core;
use super::calls::{self as asks, params_of, HostAsk};
use super::{ask, Failed, UNKNOWN_ASK};

pub(crate) const PROTOCOL_GEN: u32 = 2;

const ASK_WAIT: Duration = Duration::from_secs(10);
const REFRESH_EVERY: Duration = Duration::from_secs(60);
const TOOLS_REFRESH: Duration = Duration::from_secs(10 * 60);
const GIB: u64 = 1 << 30;

const PROBED_TOOLS: [&str; 12] = [
    "cargo", "rustc", "node", "pnpm", "bun", "docker", "kache", "sccache", "python3", "go", "gh",
    "adb",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PressureLevel {
    #[default]
    None,
    Elevated,
    Severe,
}

impl PressureLevel {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Elevated => "elevated",
            Self::Severe => "severe",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostPressure {
    #[serde(default)]
    pub memory: PressureLevel,
    #[serde(default)]
    pub cpu: PressureLevel,
    #[serde(default)]
    pub io: PressureLevel,
    #[serde(default)]
    pub disk: PressureLevel,
}

impl HostPressure {
    pub(crate) fn max_level(&self) -> PressureLevel {
        self.memory.max(self.cpu).max(self.io).max(self.disk)
    }

    pub(crate) fn hot_axes(&self) -> Vec<(&'static str, PressureLevel)> {
        [
            ("mem", self.memory),
            ("cpu", self.cpu),
            ("io", self.io),
            ("disk", self.disk),
        ]
        .into_iter()
        .filter(|(_, level)| *level > PressureLevel::None)
        .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HeaviestAgent {
    pub agent_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub memory_bytes: u64,
    #[serde(default)]
    pub cpu_pct: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliRoom {
    pub cli: String,
    pub room_pct: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostStatus {
    pub protocol_gen: u32,
    pub os: String,
    pub arch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<HostKind>,
    pub cores: u32,
    pub memory_total: u64,
    pub memory_used: u64,
    #[serde(default)]
    pub pressure: HostPressure,
    #[serde(default)]
    pub heaviest_agent: Option<HeaviestAgent>,
    pub disk_free: u64,
    pub active_agents: u32,
    pub builds_in_use: u32,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub clis: Vec<CliRoom>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub browser_home: bool,
}

impl HostStatus {
    pub(crate) fn size_label(&self) -> String {
        let memory = (self.memory_total + GIB / 2) / GIB;
        format!("{memory} GB, {} cores", self.cores)
    }

    pub(crate) fn memory_free(&self) -> u64 {
        self.memory_total.saturating_sub(self.memory_used)
    }

    pub(crate) fn cli_room(&self, cli: &str) -> Option<u8> {
        self.clis
            .iter()
            .find(|entry| entry.cli.eq_ignore_ascii_case(cli))
            .map(|entry| entry.room_pct)
    }

    pub(crate) fn has_tool(&self, tool: &str) -> bool {
        self.tools
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(tool))
    }

    pub(crate) fn has_capability(&self, capability: &str) -> bool {
        self.capabilities
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(capability))
    }

    pub(crate) fn pressure_hint(&self) -> Option<String> {
        let hot = self.pressure.hot_axes();
        if hot.is_empty() {
            return None;
        }
        let axes = hot
            .into_iter()
            .map(|(axis, level)| format!("{axis}:{}", level.as_str()))
            .collect::<Vec<_>>()
            .join(",");
        match &self.heaviest_agent {
            Some(culprit) => {
                let mut detail = Vec::new();
                if let Some(cmd) = &culprit.command {
                    detail.push(crate::text::clipped(cmd, 32));
                }
                if culprit.memory_bytes >= GIB {
                    let gb = (culprit.memory_bytes + GIB / 2) / GIB;
                    detail.push(format!("{gb}GB"));
                }
                if detail.is_empty() {
                    Some(format!("{axes} · heaviest @{}", culprit.name))
                } else {
                    Some(format!(
                        "{axes} · heaviest @{} ({})",
                        culprit.name,
                        detail.join(", ")
                    ))
                }
            }
            None => Some(axes),
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Machine {
    memory: u64,
    cores: u32,
}

#[derive(Serialize, Deserialize)]
pub(super) struct MachineParams {}

#[derive(Serialize, Deserialize)]
pub(super) struct StatusParams {}

#[derive(Clone)]
pub(crate) struct PeerStatus {
    pub status: HostStatus,
    pub heard_at: u64,
}

#[derive(Default)]
pub(crate) struct Machines {
    peers: Mutex<HashMap<String, PeerStatus>>,
    legacy: Mutex<HashMap<String, Machine>>,
    incompatible: Mutex<HashMap<String, u32>>,
}

impl Machines {
    /// Says `host`'s size, such as `8 GB, 4 cores`, once it has said.
    pub(super) fn of(&self, host: &str) -> Option<String> {
        if let Some(peer) = self.peers.locked().get(host) {
            return Some(peer.status.size_label());
        }
        let machine = *self.legacy.locked().get(host)?;
        let memory = (machine.memory + GIB / 2) / GIB;
        Some(format!("{memory} GB, {} cores", machine.cores))
    }

    pub(crate) fn get(&self, host: &str) -> Option<HostStatus> {
        self.peers
            .locked()
            .get(host)
            .map(|peer| peer.status.clone())
    }

    pub(crate) fn peer(&self, host: &str) -> Option<PeerStatus> {
        self.peers.locked().get(host).cloned()
    }

    pub(crate) fn incompatible_gen(&self, host: &str) -> Option<u32> {
        self.incompatible.locked().get(host).copied()
    }

    pub(crate) fn record_status(&self, host: String, status: HostStatus) {
        if status.protocol_gen != PROTOCOL_GEN {
            self.incompatible
                .locked()
                .insert(host.clone(), status.protocol_gen);
        } else {
            self.incompatible.locked().remove(&host);
        }
        self.peers.locked().insert(
            host,
            PeerStatus {
                status,
                heard_at: epoch_ms(),
            },
        );
    }

    pub(crate) fn record_incompatible(&self, host: String, gen: u32) {
        self.incompatible.locked().insert(host, gen);
    }

    pub(crate) fn forget(&self, host: &str) {
        self.peers.locked().remove(host);
        self.legacy.locked().remove(host);
        self.incompatible.locked().remove(host);
    }
}

pub(super) fn machine_here() -> Machine {
    Machine {
        memory: machine::memory().map_or(0, |memory| memory.total),
        cores: std::thread::available_parallelism().map_or(1, |cores| cores.get() as u32),
    }
}

struct CachedTools {
    tools: Vec<String>,
    at: Instant,
}

static TOOLS_CACHE: OnceLock<Mutex<Option<CachedTools>>> = OnceLock::new();
static BOOT_CAPS: OnceLock<Vec<String>> = OnceLock::new();

pub(crate) fn refresh_tools_cache() {
    let probed = probe_tools();
    let cache = TOOLS_CACHE.get_or_init(Mutex::default);
    *cache.locked() = Some(CachedTools {
        tools: probed,
        at: Instant::now(),
    });
}

fn cached_tools() -> Vec<String> {
    let cache = TOOLS_CACHE.get_or_init(Mutex::default);
    let mut guard = cache.locked();
    if let Some(entry) = guard.as_ref() {
        if entry.at.elapsed() < TOOLS_REFRESH {
            return entry.tools.clone();
        }
    }
    let probed = probe_tools();
    *guard = Some(CachedTools {
        tools: probed.clone(),
        at: Instant::now(),
    });
    probed
}

fn cached_capabilities(core: &Core) -> Vec<String> {
    let mut caps = BOOT_CAPS.get_or_init(probe_boot_capabilities).clone();
    if core.window().is_open() {
        for cap in ["browser", "desk"] {
            if !caps.iter().any(|seen| seen == cap) {
                caps.push(cap.to_owned());
            }
        }
        caps.sort();
    }
    caps
}

fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    if let Some(home) = sikemux_process::paths::home() {
        for extra in [
            home.join(".cargo/bin"),
            home.join(".local/bin"),
            home.join(".bun/bin"),
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ] {
            if !dirs.contains(&extra) {
                dirs.push(extra);
            }
        }
    }
    dirs
}

fn has_binary(dirs: &[PathBuf], name: &str) -> bool {
    dirs.iter().any(|dir| {
        let candidate = dir.join(name);
        #[cfg(windows)]
        let candidate = {
            if candidate.is_file() {
                candidate
            } else {
                dir.join(format!("{name}.exe"))
            }
        };
        is_executable_file(&candidate)
    })
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn probe_tools() -> Vec<String> {
    let dirs = search_dirs();
    let mut found: Vec<String> = PROBED_TOOLS
        .iter()
        .filter(|tool| has_binary(&dirs, tool))
        .map(|tool| (*tool).to_owned())
        .collect();
    if let Ok(wrapper) = std::env::var("RUSTC_WRAPPER") {
        for cache in ["kache", "sccache"] {
            if wrapper.contains(cache) && !found.iter().any(|item| item == cache) {
                found.push(cache.to_owned());
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

fn probe_boot_capabilities() -> Vec<String> {
    let mut caps = Vec::new();
    let has_desk = cfg!(target_os = "macos")
        || cfg!(target_os = "windows")
        || std::env::var_os("DISPLAY").is_some()
        || std::env::var_os("WAYLAND_DISPLAY").is_some();
    if has_desk {
        caps.push("desk".to_owned());
    }
    let dirs = search_dirs();
    let has_xcode = cfg!(target_os = "macos")
        && Path::new("/Applications/Xcode.app/Contents/Developer/usr/bin/xcodebuild").is_file();
    if has_xcode {
        caps.push("xcode".to_owned());
    }
    let has_sim = (cfg!(target_os = "macos")
        && Path::new("/Applications/Xcode.app/Contents/Developer/usr/bin/simctl").is_file())
        || has_binary(&dirs, "emulator");
    if has_sim {
        caps.push("sim".to_owned());
    }
    let has_gpu = machine::about().gpu.is_some()
        || (cfg!(target_os = "macos") && machine::native_arch() == "arm64")
        || Path::new("/dev/kfd").exists();
    if has_gpu {
        caps.push("gpu".to_owned());
    }
    caps.sort();
    caps
}

struct PressureInput {
    cores: u32,
    memory_total: u64,
    memory_used: u64,
    swap_used: u64,
    cpu_thousandths: u16,
    disk_total: u64,
    disk_free: u64,
}

fn pressure_here(core: &Core, input: PressureInput) -> HostPressure {
    let mem_pct = if input.memory_total > 0 {
        (u128::from(input.memory_used) * 100 / u128::from(input.memory_total)) as u16
    } else {
        0
    };
    let kernel_mem = core.host_watch().memory_pressure();
    let psi_mem = machine::linux_psi("memory");
    let memory = if matches!(kernel_mem, Some(Pressure::Critical))
        || mem_pct >= 95
        || psi_mem.is_some_and(|psi| psi.full_avg10.unwrap_or(0.0) >= 5.0 || psi.some_avg10 >= 25.0)
    {
        PressureLevel::Severe
    } else if matches!(kernel_mem, Some(Pressure::Warn))
        || mem_pct >= 88
        || (input.swap_used >= 4 * GIB && mem_pct >= 80)
        || psi_mem.is_some_and(|psi| psi.some_avg10 >= 10.0)
    {
        PressureLevel::Elevated
    } else {
        PressureLevel::None
    };

    // Busy CPU compiling with plenty of RAM and normal runnable queue is NOT stalling.
    let psi_cpu = machine::linux_psi("cpu");
    let load_per_core = machine::load_average().map(|load| load / f64::from(input.cores.max(1)));
    let cpu = if psi_cpu.is_some_and(|psi| psi.some_avg10 >= 40.0)
        || load_per_core.is_some_and(|ratio| ratio >= 3.0)
    {
        PressureLevel::Severe
    } else if psi_cpu.is_some_and(|psi| psi.some_avg10 >= 15.0)
        || (load_per_core.is_some_and(|ratio| ratio >= 1.8) && input.cpu_thousandths >= 900)
    {
        PressureLevel::Elevated
    } else {
        PressureLevel::None
    };

    let psi_io = machine::linux_psi("io");
    let io = if psi_io
        .is_some_and(|psi| psi.full_avg10.unwrap_or(0.0) >= 10.0 || psi.some_avg10 >= 30.0)
    {
        PressureLevel::Severe
    } else if psi_io.is_some_and(|psi| psi.some_avg10 >= 10.0) {
        PressureLevel::Elevated
    } else {
        PressureLevel::None
    };

    let disk_used_pct = if input.disk_total > 0 {
        (u128::from(input.disk_total.saturating_sub(input.disk_free)) * 100
            / u128::from(input.disk_total)) as u16
    } else {
        0
    };
    let disk = if input.disk_total > 0 && (input.disk_free < 5 * GIB || disk_used_pct >= 96) {
        PressureLevel::Severe
    } else if input.disk_total > 0 && (input.disk_free < 15 * GIB || disk_used_pct >= 90) {
        PressureLevel::Elevated
    } else {
        PressureLevel::None
    };

    HostPressure {
        memory,
        cpu,
        io,
        disk,
    }
}

fn is_chat_active(chat: &crate::server::chat::Chat) -> bool {
    let info = chat.info();
    info.running
        || matches!(info.state, ChatState::Starting)
        || matches!(chat.state_now(), AgentState::Working | AgentState::Blocked)
}

fn active_agents_here(core: &Core) -> u32 {
    core.chats()
        .all()
        .into_iter()
        .filter(|chat| is_chat_active(chat))
        .count() as u32
}

pub(crate) fn active_workers_here(core: &Core, caller: Option<&str>) -> u32 {
    core.chats()
        .all()
        .into_iter()
        .filter(|chat| {
            if !is_chat_active(chat) {
                return false;
            }
            let id = chat.agent_id();
            if crate::server::chief::is_chief(core, id) {
                return false;
            }
            let is_top_level_caller = caller == Some(id)
                && core
                    .names()
                    .get(id)
                    .and_then(|named| named.parent)
                    .is_none();
            !is_top_level_caller
        })
        .count() as u32
}

fn signed_in_clis_here(core: &Core, now: u64) -> Vec<CliRoom> {
    let mut best: HashMap<String, u8> = HashMap::new();
    for launcher in core.workspaces().chat_launchers() {
        let ready = match &launcher.status {
            Some(AccountStatus::Ready { .. }) => true,
            None | Some(AccountStatus::Unknown) => usage::last_reading(
                &launcher.agent.provider,
                launcher.agent.config_path.as_deref(),
            )
            .is_some(),
            Some(
                AccountStatus::Missing | AccountStatus::Broken { .. } | AccountStatus::SignedOut,
            ) => false,
        };
        if !ready {
            continue;
        }
        let cli = launcher.agent.provider.clone();
        let room = usage::last_reading(&cli, launcher.agent.config_path.as_deref())
            .and_then(|reading| {
                let mut plan = reading
                    .usage
                    .windows
                    .iter()
                    .filter(|window| window.scope.is_none())
                    .map(|window| (100.0 - window.used_at(now)).clamp(0.0, 100.0).round() as u8)
                    .peekable();
                plan.peek()?;
                plan.min()
            })
            .unwrap_or(100);
        best.entry(cli)
            .and_modify(|current| *current = (*current).max(room))
            .or_insert(room);
    }
    let mut clis: Vec<CliRoom> = best
        .into_iter()
        .map(|(cli, room_pct)| CliRoom { cli, room_pct })
        .collect();
    clis.sort_by(|a, b| a.cli.cmp(&b.cli));
    clis
}

pub(crate) fn status_here(core: &Core) -> HostStatus {
    let cores = std::thread::available_parallelism().map_or(1, |cores| cores.get() as u32);
    let (sample, watch_mem_total, watch_disk_total) = core.host_watch().latest_sample();
    let (memory_total, memory_used, swap_used) = if watch_mem_total > 0 {
        (watch_mem_total, sample.memory_used, sample.swap_used)
    } else {
        machine::memory().map_or((0, 0, 0), |mem| (mem.total, mem.used, mem.swap_used))
    };
    let (disk_total, disk_free) = if watch_disk_total > 0 {
        (
            watch_disk_total,
            watch_disk_total.saturating_sub(sample.disk_used),
        )
    } else {
        sikemux_process::paths::home()
            .and_then(|home| machine::disk(&home))
            .map_or((0, 0), |disk| (disk.total, disk.free()))
    };
    let pressure = pressure_here(
        core,
        PressureInput {
            cores,
            memory_total,
            memory_used,
            swap_used,
            cpu_thousandths: sample.cpu,
            disk_total,
            disk_free,
        },
    );
    let heaviest_agent =
        if pressure.memory >= PressureLevel::Elevated || pressure.cpu >= PressureLevel::Elevated {
            let by_cpu = pressure.cpu > pressure.memory;
            core.host_watch()
                .heaviest_agent(core, by_cpu)
                .map(|culprit| HeaviestAgent {
                    agent_id: culprit.agent_id,
                    name: culprit.name,
                    command: culprit.command,
                    memory_bytes: culprit.memory_bytes,
                    cpu_pct: culprit.cpu_pct,
                })
        } else {
            None
        };
    HostStatus {
        protocol_gen: PROTOCOL_GEN,
        os: std::env::consts::OS.to_owned(),
        arch: machine::native_arch().to_owned(),
        kind: Some(super::super::host::kind()),
        cores,
        memory_total,
        memory_used,
        pressure,
        heaviest_agent,
        disk_free,
        active_agents: active_agents_here(core),
        builds_in_use: core.line().running_builds(),
        capabilities: cached_capabilities(core),
        tools: cached_tools(),
        clis: signed_in_clis_here(core, epoch_ms()),
        browser_home: core.window().is_open(),
    }
}

pub(super) async fn status_answer(core: &Arc<Core>) -> Result<serde_json::Value, String> {
    let core = core.clone();
    blocking(move || {
        serde_json::to_value(status_here(&core)).map_err(|error| error.to_string().into())
    })
    .await
    .map_err(|error| error.to_string())
}

/// Asks `host` its live status. Refreshes local tool cache on reconnect too.
pub(super) fn ask_status(core: &Arc<Core>, host: &str) {
    let (core, host) = (core.clone(), host.to_owned());
    tokio::spawn(async move {
        fetch_status(&core, &host).await;
    });
}

async fn fetch_status(core: &Arc<Core>, host: &str) {
    let params = params_of::<asks::Status>(&StatusParams {});
    match ask(core, host, asks::Status::METHOD, params, None, ASK_WAIT).await {
        Ok(answer) => {
            if let Ok(status) = serde_json::from_value::<HostStatus>(answer) {
                if let Some(kind) = status.kind {
                    if core.remote().link_kind(host, kind) {
                        core.changed(What::Read(Topic::Hosts));
                    }
                }
                core.hosts().machines.record_status(host.to_owned(), status);
            }
        }
        Err(Failed::Refused(why)) if why.starts_with(UNKNOWN_ASK) => {
            core.hosts()
                .machines
                .record_incompatible(host.to_owned(), 1);
            let legacy = params_of::<asks::Machine>(&MachineParams {});
            if let Ok(answer) = ask(core, host, asks::Machine::METHOD, legacy, None, ASK_WAIT).await
            {
                if let Ok(machine) = serde_json::from_value::<Machine>(answer) {
                    core.hosts()
                        .machines
                        .legacy
                        .locked()
                        .insert(host.to_owned(), machine);
                }
            }
        }
        Err(_) => {}
    }
}

pub(super) async fn refresh_loop(core: Arc<Core>) {
    let mut interval = tokio::time::interval(REFRESH_EVERY);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    interval.tick().await;
    loop {
        interval.tick().await;
        let connected: Vec<String> = core
            .hosts()
            .state
            .locked()
            .connections
            .keys()
            .cloned()
            .collect();
        for host in connected {
            fetch_status(&core, &host).await;
        }
    }
}
