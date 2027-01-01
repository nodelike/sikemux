//! Live capabilities, pressure, toolchains and signed-in CLIs exchanged between linked hosts,
//! so leads and placement see what each host can run without per-heartbeat subprocesses.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sikemux_calls::agent_accounts::READING_STALE_AFTER_MS;
use sikemux_process::clock::epoch_ms;
use sikemux_process::machine;
use sikemux_process::memory_pressure::Pressure;
use sikemux_process::sync::Locked;
use sikemux_view::changed::Topic;
use sikemux_view::device::{HostKind, ShedDrainState, ShedMeta};

use crate::agent_accounts::status::AgentStatus as AccountStatus;
use crate::agent_accounts::{unpaid, usage};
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
pub(crate) const LOCAL_KEY: &str = "this";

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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auth_expired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_verified_at: Option<u64>,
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub browser_headless: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailnet_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shed: Option<ShedMeta>,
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
            .filter(|entry| !entry.auth_expired)
            .map(|entry| entry.room_pct)
    }

    pub(crate) fn is_cli_auth_expired(&self, cli: &str) -> bool {
        self.clis
            .iter()
            .any(|entry| entry.cli.eq_ignore_ascii_case(cli) && entry.auth_expired)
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

    pub(crate) fn is_org_shed(&self) -> bool {
        self.shed.is_some()
    }

    pub(crate) fn is_shed_draining(&self) -> bool {
        self.shed
            .as_ref()
            .is_some_and(|shed| shed.drain_state != ShedDrainState::Active)
    }

    pub(crate) fn is_healthy_shed_for_org(&self, org_id: Option<&str>) -> bool {
        self.shed.as_ref().is_some_and(|shed| {
            shed.drain_state == ShedDrainState::Active
                && (org_id.map(str::trim).filter(|id| !id.is_empty()))
                    .is_none_or(|org| shed.is_of(org))
        })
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

#[derive(Serialize, Deserialize)]
pub(super) struct StatusParams {}

#[derive(Clone)]
pub(crate) struct PeerStatus {
    pub status: HostStatus,
    pub heard_at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AuthExpired {
    pub at: u64,
    pub peer_reported: bool,
}

#[derive(Default)]
pub(crate) struct Machines {
    peers: Mutex<HashMap<String, PeerStatus>>,
    incompatible: Mutex<HashMap<String, u32>>,
    auth_expired: Mutex<HashMap<(String, String), AuthExpired>>,
    auth_verified: Mutex<HashMap<(String, String), u64>>,
}

/// Whether `text` describes an unrenewable CLI OAuth / sign-in failure.
pub(crate) fn is_auth_expired_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("payment is past due")
        || lower.contains("pay or renew at")
        || lower.contains("settings/billing")
    {
        return false;
    }
    lower.contains("this login reached its time limit")
        || lower.contains("login reached its time limit")
        || lower.contains("failed to authenticate")
        || lower.contains("claude auth login")
        || lower.contains("please run /login")
        || lower.contains("authentication_failed")
        || lower.contains("oauth token has expired")
        || lower.contains("oauth token expired")
        || (lower.contains("cannot be renewed")
            && (lower.contains("login") || lower.contains("auth") || lower.contains("token")))
}

/// Whether a relayed worker report describes a failed or aborted turn.
pub(crate) fn is_failure_report(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("Its turn failed")
        || trimmed.starts_with("Stopped running")
        || trimmed.starts_with("Could not wake")
}

/// Whether a relayed worker failure report was caused by expired CLI auth.
pub(crate) fn is_failure_report_with_auth_expired(text: &str) -> bool {
    is_failure_report(text) && is_auth_expired_error(text)
}

fn cli_key(cli: &str) -> String {
    cli.trim().to_ascii_lowercase()
}

impl Machines {
    /// Says `host`'s size, such as `8 GB, 4 cores`, once it has said.
    pub(super) fn of(&self, host: &str) -> Option<String> {
        self.peers
            .locked()
            .get(host)
            .map(|peer| peer.status.size_label())
    }

    pub(crate) fn get(&self, host: &str) -> Option<HostStatus> {
        let mut status = self
            .peers
            .locked()
            .get(host)
            .map(|peer| peer.status.clone())?;
        self.apply_auth_expired(host, &mut status);
        Some(status)
    }

    pub(crate) fn peer(&self, host: &str) -> Option<PeerStatus> {
        let mut peer = self.peers.locked().get(host).cloned()?;
        self.apply_auth_expired(host, &mut peer.status);
        Some(peer)
    }

    fn apply_auth_expired(&self, host: &str, status: &mut HostStatus) {
        let expired: Vec<String> = self
            .auth_expired
            .locked()
            .keys()
            .filter(|(h, _)| h == host)
            .map(|(_, cli)| cli.clone())
            .collect();
        if expired.is_empty() {
            return;
        }
        for cli in expired {
            if let Some(entry) = status
                .clis
                .iter_mut()
                .find(|entry| entry.cli.eq_ignore_ascii_case(&cli))
            {
                entry.auth_expired = true;
                entry.room_pct = 0;
            } else {
                status.clis.push(CliRoom {
                    cli,
                    room_pct: 0,
                    auth_expired: true,
                    auth_verified_at: None,
                });
            }
        }
        sikemux_base::sort::by(&mut status.clis, |a, b| a.cli.cmp(&b.cli));
    }

    pub(crate) fn mark_auth_expired(&self, host: &str, cli: &str, at: u64) {
        let key = (host.to_owned(), cli_key(cli));
        if key.1.is_empty() {
            return;
        }
        let mut guard = self.auth_expired.locked();
        guard
            .entry(key)
            .and_modify(|existing| {
                existing.at = existing.at.max(at);
            })
            .or_insert(AuthExpired {
                at,
                peer_reported: false,
            });
    }

    pub(crate) fn clear_auth_expired(&self, host: &str, cli: &str) -> bool {
        let key = (host.to_owned(), cli_key(cli));
        self.auth_expired.locked().remove(&key).is_some()
    }

    pub(crate) fn clear_host_auth_expired(&self, host: &str) {
        self.auth_expired.locked().retain(|(h, _), _| h != host);
    }

    pub(crate) fn note_auth_verified(&self, host: &str, cli: &str, at: u64) {
        let key = (host.to_owned(), cli_key(cli));
        if key.1.is_empty() {
            return;
        }
        self.auth_expired.locked().remove(&key);
        self.auth_verified
            .locked()
            .entry(key.clone())
            .and_modify(|prev| *prev = (*prev).max(at))
            .or_insert(at);
        if host != LOCAL_KEY {
            if let Some(peer) = self.peers.locked().get_mut(host) {
                if let Some(entry) = peer
                    .status
                    .clis
                    .iter_mut()
                    .find(|entry| entry.cli.eq_ignore_ascii_case(&key.1))
                {
                    entry.auth_expired = false;
                    entry.auth_verified_at = Some(at);
                    if entry.room_pct == 0 {
                        entry.room_pct = 100;
                    }
                } else {
                    peer.status.clis.push(CliRoom {
                        cli: key.1,
                        room_pct: 100,
                        auth_expired: false,
                        auth_verified_at: Some(at),
                    });
                    sikemux_base::sort::by(&mut peer.status.clis, |a, b| a.cli.cmp(&b.cli));
                }
            }
        }
    }

    pub(crate) fn auth_expired_at(&self, host: &str, cli: &str) -> Option<u64> {
        let key = (host.to_owned(), cli_key(cli));
        self.auth_expired.locked().get(&key).map(|entry| entry.at)
    }

    pub(crate) fn is_local_auth_expired(&self, cli: &str) -> bool {
        self.auth_expired_at(LOCAL_KEY, cli).is_some()
    }

    pub(crate) fn has_local_auth_expired(&self) -> bool {
        self.auth_expired
            .locked()
            .keys()
            .any(|(host, _)| host == LOCAL_KEY)
    }

    pub(crate) fn local_auth_expired_clis(&self) -> Vec<String> {
        let mut clis: Vec<String> = self
            .auth_expired
            .locked()
            .keys()
            .filter(|(host, _)| host == LOCAL_KEY)
            .map(|(_, cli)| cli.clone())
            .collect();
        clis.sort();
        clis
    }

    pub(crate) fn local_auth_verified_at(&self, cli: &str) -> Option<u64> {
        let key = (LOCAL_KEY.to_owned(), cli_key(cli));
        self.auth_verified.locked().get(&key).copied()
    }

    pub(crate) fn incompatible_gen(&self, host: &str) -> Option<u32> {
        self.incompatible.locked().get(host).copied()
    }

    pub(crate) fn record_status_at(&self, host: String, status: HostStatus, requested_at: u64) {
        let now = epoch_ms();
        if status.protocol_gen != PROTOCOL_GEN {
            self.incompatible
                .locked()
                .insert(host.clone(), status.protocol_gen);
        } else {
            self.incompatible.locked().remove(&host);
        }
        {
            let mut expired = self.auth_expired.locked();
            let mut verified = self.auth_verified.locked();
            for entry in &status.clis {
                let key = (host.clone(), cli_key(&entry.cli));
                if key.1.is_empty() {
                    continue;
                }
                if entry.auth_expired {
                    expired.insert(
                        key,
                        AuthExpired {
                            at: now,
                            peer_reported: true,
                        },
                    );
                } else {
                    let prev_verified = verified.get(&key).copied();
                    let verified_advanced = entry
                        .auth_verified_at
                        .is_some_and(|ts| prev_verified.is_none_or(|prev| ts > prev));
                    if let Some(ts) = entry.auth_verified_at {
                        verified.insert(key.clone(), ts.max(prev_verified.unwrap_or(0)));
                    }
                    if let Some(existing) = expired.get(&key).copied() {
                        if existing.peer_reported
                            || (requested_at > existing.at && verified_advanced)
                        {
                            expired.remove(&key);
                        }
                    }
                }
            }
        }
        self.peers.locked().insert(
            host,
            PeerStatus {
                status,
                heard_at: now,
            },
        );
    }

    pub(crate) fn record_incompatible(&self, host: String, gen: u32) {
        self.incompatible.locked().insert(host, gen);
    }

    pub(crate) fn forget(&self, host: &str) {
        self.peers.locked().remove(host);
        self.incompatible.locked().remove(host);
        self.auth_expired.locked().retain(|(h, _), _| h != host);
        self.auth_verified.locked().retain(|(h, _), _| h != host);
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
    let mut changed = false;
    if core.window().is_open() {
        for cap in ["browser", "desk"] {
            if !caps.iter().any(|seen| seen == cap) {
                caps.push(cap.to_owned());
                changed = true;
            }
        }
    } else if core.headless_browser().is_available_for(core)
        && !caps.iter().any(|seen| seen == "browser-headless")
    {
        caps.push("browser-headless".to_owned());
        changed = true;
    }
    if changed {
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

pub(crate) fn active_agents_here(core: &Core) -> u32 {
    core.chats()
        .all()
        .into_iter()
        .filter(|chat| crate::server::swarm_safety::is_chat_actively_working(core, chat))
        .count() as u32
}

pub(crate) fn active_workers_here(core: &Core, caller: Option<&str>) -> u32 {
    let running = core
        .chats()
        .all()
        .into_iter()
        .filter(|chat| {
            if !crate::server::swarm_safety::is_chat_actively_working(core, chat) {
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
        .count() as u32;
    running.saturating_add(crate::server::swarm_safety::pending_local_spawns_count(
        core,
    ))
}

/// Marks `(this, provider)` as auth-expired unless another configured account for `provider`
/// is still ready on this host.
pub(crate) fn mark_local_auth_expired(
    core: &Core,
    provider: &str,
    failed_config_path: Option<&str>,
) {
    let other_ready = core
        .workspaces()
        .chat_launchers()
        .into_iter()
        .any(|launcher| {
            launcher.agent.provider.eq_ignore_ascii_case(provider)
                && launcher.agent.config_path.as_deref() != failed_config_path
                && !crate::agent_accounts::is_unpaid_free_plan(
                    &launcher.agent.provider,
                    launcher.agent.config_path.as_deref(),
                    launcher.status.as_ref(),
                )
                && matches!(launcher.status, Some(AccountStatus::Ready { .. }))
        });
    if !other_ready {
        core.hosts()
            .machines
            .mark_auth_expired(LOCAL_KEY, provider, epoch_ms());
    }
}

fn signed_in_clis_here(core: &Core, now: u64) -> Vec<CliRoom> {
    let mut best: HashMap<String, u8> = HashMap::new();
    let mut expired: HashSet<String> = HashSet::new();
    for launcher in core.workspaces().chat_launchers() {
        let cli = launcher.agent.provider.clone();
        let config_path = launcher.agent.config_path.as_deref();
        let reading = usage::last_reading(&cli, config_path);
        let is_api_key =
            crate::agent_accounts::is_api_key_account(&cli, config_path, launcher.status.as_ref());
        if unpaid::is_unpaid(&cli, config_path)
            || (!is_api_key
                && reading
                    .as_ref()
                    .is_some_and(|reading| reading.usage.is_subscription_inactive()))
            || crate::agent_accounts::is_unpaid_free_plan(
                &cli,
                config_path,
                launcher.status.as_ref(),
            )
        {
            continue;
        }
        let cli_expired_at = core.hosts().machines.auth_expired_at(LOCAL_KEY, &cli);
        let ready = match &launcher.status {
            Some(AccountStatus::Ready { .. }) => cli_expired_at.is_none(),
            None | Some(AccountStatus::Unknown) => reading
                .as_ref()
                .is_some_and(|reading| cli_expired_at.is_none_or(|at| reading.read_at > at)),
            Some(AccountStatus::SignedOut { .. }) => false,
            Some(AccountStatus::Missing | AccountStatus::Broken { .. }) => false,
        };
        if !ready {
            if cli_expired_at.is_some()
                && !matches!(
                    launcher.status,
                    Some(AccountStatus::Missing | AccountStatus::Broken { .. })
                )
            {
                expired.insert(cli);
            }
            continue;
        }
        let room = if is_api_key {
            100
        } else {
            reading
                .and_then(|reading| {
                    let stale = now.saturating_sub(reading.read_at) >= READING_STALE_AFTER_MS;
                    let mut plan = reading
                        .usage
                        .windows
                        .iter()
                        .filter(|window| {
                            window.scope.is_none() && !(stale && window.is_past_reset(now))
                        })
                        .map(|window| (100.0 - window.used_at(now)).clamp(0.0, 100.0).round() as u8)
                        .peekable();
                    plan.peek()?;
                    plan.min()
                })
                .unwrap_or(100)
        };
        best.entry(cli)
            .and_modify(|current| *current = (*current).max(room))
            .or_insert(room);
    }
    for cli in core.hosts().machines.local_auth_expired_clis() {
        if !best.keys().any(|name| name.eq_ignore_ascii_case(&cli)) {
            expired.insert(cli);
        }
    }
    let mut clis: Vec<CliRoom> = best
        .into_iter()
        .map(|(cli, room_pct)| {
            let auth_verified_at = core.hosts().machines.local_auth_verified_at(&cli);
            CliRoom {
                cli,
                room_pct,
                auth_expired: false,
                auth_verified_at,
            }
        })
        .collect();
    for cli in expired {
        if !clis
            .iter()
            .any(|entry| entry.cli.eq_ignore_ascii_case(&cli))
        {
            clis.push(CliRoom {
                cli,
                room_pct: 0,
                auth_expired: true,
                auth_verified_at: None,
            });
        }
    }
    sikemux_base::sort::by(&mut clis, |a, b| a.cli.cmp(&b.cli));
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
        kind: Some(core.host_mode().host_kind()),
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
        browser_headless: !core.window().is_open()
            && core.headless_browser().is_available_for(core),
        tailnet_id: core.tailscale().own_node_id(),
        addresses: super::own_addresses(core),
        shed: core.host_mode().shed_meta(),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TailnetIdParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tailnet_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) addresses: Vec<String>,
}

/// Pushes this host's current Tailscale node ID and prioritized direct addresses to currently
/// connected linked hosts so they recognize and direct-dial it over Tailscale without waiting.
pub(crate) fn broadcast_tailnet_id(core: &Core, tailnet_id: Option<String>) {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    let params = params_of::<asks::TailnetId>(&TailnetIdParams {
        tailnet_id,
        addresses: super::own_addresses(core),
    });
    let connections: Vec<iroh::endpoint::Connection> = core
        .hosts()
        .state
        .locked()
        .connections
        .values()
        .cloned()
        .collect();
    for connection in connections {
        let params = params.clone();
        sikemux_base::runtime::spawn_task(async move {
            let _ = super::link::ask(
                &connection,
                asks::TailnetId::METHOD,
                params,
                None,
                ASK_WAIT,
                None,
            )
            .await;
        });
    }
}

pub(crate) fn tailnet_id_here(
    core: &Core,
    host: &str,
    params: TailnetIdParams,
) -> super::link::Answer {
    core.tailscale()
        .note_host_tailnet_id(core, host, params.tailnet_id, true);
    super::remember_host_addresses(core, host, &params.addresses, None);
    Ok(serde_json::Value::Null)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HarnessStateParams {
    pub(crate) kind: String,
    pub(crate) missing: bool,
    pub(crate) signed_in: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) added_account: bool,
    #[serde(default)]
    pub(crate) failed: Option<String>,
}

/// Pushes a local harness install or sign-in update to every own linked host so open remote
/// sign-in cards fold and cached auth-expired flags clear without polling.
pub(crate) fn broadcast_harness_state(
    core: &Core,
    kind: &str,
    missing: bool,
    signed_in: bool,
    added_account: bool,
    failed: Option<String>,
) {
    let params = params_of::<asks::HarnessState>(&HarnessStateParams {
        kind: kind.to_owned(),
        missing,
        signed_in,
        added_account,
        failed,
    });
    let about = if added_account {
        format!("harness:{kind}:add")
    } else {
        format!("harness:{kind}")
    };
    for link in core.servers().all_links() {
        super::post(
            core,
            &link.id,
            super::Sending::new(asks::HarnessState::METHOD, params.clone())
                .keyed(about.clone())
                .about(&about),
        );
    }
}

pub(crate) fn harness_state_here(
    core: &Core,
    host: &str,
    params: HarnessStateParams,
) -> super::link::Answer {
    if params.signed_in {
        core.hosts()
            .machines
            .note_auth_verified(host, &params.kind, epoch_ms());
        core.changed(What::Read(Topic::Hosts));
    }
    let state = match (params.signed_in, params.failed) {
        (true, _) => sikemux_view::chat::SignInState::SignedIn,
        (false, Some(reason)) => sikemux_view::chat::SignInState::Failed { reason },
        (false, None) => sikemux_view::chat::SignInState::Waiting,
    };
    super::super::sign_in_asks::harness_moved(
        core,
        &params.kind,
        Some(host),
        params.missing,
        state,
        params.added_account,
    );
    if let Some(core_arc) = core.arc() {
        if tokio::runtime::Handle::try_current().is_ok() {
            ask_status(&core_arc, host);
        }
    }
    Ok(serde_json::Value::Null)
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
    sikemux_base::runtime::spawn_task(async move {
        fetch_status(&core, &host).await;
    });
}

async fn fetch_status(core: &Arc<Core>, host: &str) {
    let requested_at = epoch_ms();
    let params = params_of::<asks::Status>(&StatusParams {});
    match ask(core, host, asks::Status::METHOD, params, None, ASK_WAIT).await {
        Ok(answer) => {
            if let Ok(status) = serde_json::from_value::<HostStatus>(answer) {
                if let Some(kind) = status.kind {
                    if core.servers().set_link_kind_any(host, kind) {
                        core.changed(What::Read(Topic::Hosts));
                    }
                }
                core.tailscale()
                    .note_host_tailnet_id(core, host, status.tailnet_id.clone(), true);
                super::remember_host_addresses(core, host, &status.addresses, None);
                core.hosts()
                    .machines
                    .record_status_at(host.to_owned(), status, requested_at);
            }
        }
        Err(Failed::Refused(why)) if why.starts_with(UNKNOWN_ASK) => {
            core.hosts()
                .machines
                .record_incompatible(host.to_owned(), 1);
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
        if core.hosts().machines.has_local_auth_expired() {
            super::super::agent_accounts::recheck_auth_expired(&core).await;
        }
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
