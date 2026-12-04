//! Burst-safe host placement for `agent_spawn(host: "auto" | "<selector>")`:
//! hard-filters connected hosts on protocol compatibility, signed-in CLI room,
//! stall pressure, disk headroom and capability/tool selectors, reserves in-flight
//! dispatches locally (30 s TTL) to stop parallel bursts from dogpiling one peer,
//! and ranks candidates by fractional slot utilization, warm repo match (with trunk
//! root-commit fallback), warm build cache, free RAM ratio and local stall shedding.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::Core;

use super::super::remote::StoredLink;
use super::machine::{status_here, HostStatus, PressureLevel, PROTOCOL_GEN};

const PENDING_TTL_MS: u64 = 30_000;
const MIN_DISK_FREE: u64 = 10 << 30;
const GIB: u64 = 1 << 30;
const LOCAL_KEY: &str = "this";

const KNOWN_CAPS: [&str; 5] = ["browser", "desk", "sim", "xcode", "gpu"];
const KNOWN_TOOLS: [&str; 12] = [
    "cargo", "rustc", "node", "pnpm", "bun", "docker", "kache", "sccache", "python3", "go", "gh",
    "adb",
];

#[derive(Default)]
pub(crate) struct PendingDispatches {
    next_token: AtomicU64,
    entries: Mutex<HashMap<String, Vec<(u64, u64)>>>,
}

impl PendingDispatches {
    pub(crate) fn reserve(core: &Arc<Core>, host: &str) -> PendingGuard {
        let now = epoch_ms();
        let dispatches = &core.hosts().pending_dispatches;
        let token = dispatches.next_token.fetch_add(1, Ordering::Relaxed);
        let mut map = dispatches.entries.locked();
        let list = map.entry(host.to_owned()).or_default();
        list.retain(|(_, expires)| *expires > now);
        list.push((token, now + PENDING_TTL_MS));
        PendingGuard {
            core: core.clone(),
            host: host.to_owned(),
            token,
        }
    }

    pub(crate) fn count(&self, host: &str) -> u32 {
        let now = epoch_ms();
        let mut map = self.entries.locked();
        let Some(list) = map.get_mut(host) else {
            return 0;
        };
        list.retain(|(_, expires)| *expires > now);
        list.len() as u32
    }

    fn release(&self, host: &str, token: u64) {
        let now = epoch_ms();
        let mut map = self.entries.locked();
        if let Some(list) = map.get_mut(host) {
            list.retain(|(seen, expires)| *seen != token && *expires > now);
            if list.is_empty() {
                map.remove(host);
            }
        }
    }
}

pub(crate) struct PendingGuard {
    core: Arc<Core>,
    host: String,
    token: u64,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.core
            .hosts()
            .pending_dispatches
            .release(&self.host, self.token);
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Requirements {
    pub os: Option<&'static str>,
    pub arch: Option<&'static str>,
    pub capabilities: Vec<String>,
    pub tools: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) enum Selector {
    Auto,
    Local,
    Match(Requirements),
}

impl Selector {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("auto") {
            return Some(Self::Auto);
        }
        if trimmed.eq_ignore_ascii_case("this") || trimmed.eq_ignore_ascii_case("local") {
            return Some(Self::Local);
        }
        let tokens: Vec<String> = trimmed
            .split(['/', ',', '+', ' '])
            .map(str::trim)
            .filter(|tok| !tok.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        if tokens.is_empty() {
            return None;
        }
        let mut req = Requirements::default();
        for tok in tokens {
            match tok.as_str() {
                "linux" => req.os = Some("linux"),
                "macos" | "mac" | "darwin" => req.os = Some("macos"),
                "windows" | "win" => req.os = Some("windows"),
                "x86_64" | "amd64" => req.arch = Some("x86_64"),
                "arm64" | "aarch64" => req.arch = Some("arm64"),
                "browser-home" | "browser_home" | "browserhome" => {
                    if !req.capabilities.iter().any(|seen| seen == "browser") {
                        req.capabilities.push("browser".to_owned());
                    }
                }
                cap if KNOWN_CAPS.contains(&cap) => {
                    if !req.capabilities.iter().any(|seen| seen == cap) {
                        req.capabilities.push(cap.to_owned());
                    }
                }
                tool if KNOWN_TOOLS.contains(&tool) => {
                    if !req.tools.iter().any(|seen| seen == tool) {
                        req.tools.push(tool.to_owned());
                    }
                }
                _ => return None,
            }
        }
        Some(Self::Match(req))
    }
}

fn infer_interactive_caps(
    prompt: &str,
    title: Option<&str>,
    has_mesh_browser_home: bool,
) -> Vec<&'static str> {
    let mut text = prompt.to_ascii_lowercase();
    if let Some(title) = title {
        text.push(' ');
        text.push_str(&title.to_ascii_lowercase());
    }
    let mut caps = Vec::new();
    let needs_sim = [
        "sim attach",
        "sim tap",
        "sim state",
        "sim screenshot",
        "sim install",
        "sim launch",
        "simctl",
        "ios simulator",
        "android emulator",
    ]
    .iter()
    .any(|needle| text.contains(needle));
    if needs_sim {
        caps.push("sim");
    }
    let needs_desk = ["ui_open", "page_show", "page_preview", "desk tab"]
        .iter()
        .any(|needle| text.contains(needle));
    if needs_desk {
        caps.push("desk");
    }
    let needs_browser = [
        "browser_navigate",
        "browser_drive",
        "browser_screenshot",
        "browser_click",
        "browser_state",
    ]
    .iter()
    .any(|needle| text.contains(needle));
    if needs_browser && !has_mesh_browser_home {
        caps.push("browser");
    }
    if text.contains("xcodebuild") {
        caps.push("xcode");
    }
    caps
}

pub(crate) enum Target {
    ExplicitRemote {
        link: StoredLink,
        _guard: PendingGuard,
    },
    PlacedRemote {
        link: StoredLink,
        placed_because: String,
        _guard: PendingGuard,
    },
    PlacedLocal {
        placed_because: String,
        _guard: PendingGuard,
    },
}

struct Candidate {
    key: String,
    name: String,
    link: Option<StoredLink>,
    status: HostStatus,
    warm_repo: bool,
    pending: u32,
}

fn total_slots(status: &HostStatus) -> u32 {
    let by_cores = (status.cores / 2).max(2);
    let by_ram = if status.memory_total > 0 {
        ((status.memory_total / (4 * GIB)) as u32).max(1)
    } else {
        by_cores
    };
    by_cores.min(by_ram).max(1)
}

fn filter_reason(status: &HostStatus, cli: &str, req: &Requirements) -> Option<String> {
    if status.protocol_gen != PROTOCOL_GEN {
        return Some(format!(
            "update peer (protocolGen {} != {PROTOCOL_GEN})",
            status.protocol_gen
        ));
    }
    match status.cli_room(cli) {
        None => return Some(format!("{cli} not signed in")),
        Some(0) => return Some(format!("{cli} at 0% room")),
        Some(_) => {}
    }
    if status.pressure.memory == PressureLevel::Severe {
        return Some("memory pressure severe".into());
    }
    if status.pressure.disk == PressureLevel::Severe {
        return Some("disk pressure severe".into());
    }
    if status.disk_free > 0 && status.disk_free < MIN_DISK_FREE {
        let free_gb = status.disk_free / GIB;
        return Some(format!("only {free_gb} GB disk free (<10 GB)"));
    }
    if let Some(os) = req.os {
        if !status.os.eq_ignore_ascii_case(os) {
            return Some(format!("os {} != {os}", status.os));
        }
    }
    if let Some(arch) = req.arch {
        if !status.arch.eq_ignore_ascii_case(arch) {
            return Some(format!("arch {} != {arch}", status.arch));
        }
    }
    for cap in &req.capabilities {
        if !status.has_capability(cap) {
            return Some(format!("missing capability {cap}"));
        }
    }
    for tool in &req.tools {
        if !status.has_tool(tool) {
            return Some(format!("missing tool {tool}"));
        }
    }
    None
}

fn score_candidate(
    candidate: &Candidate,
    cli: &str,
    local_pressure: PressureLevel,
    local_builds: u32,
) -> (f64, Vec<String>) {
    let slots = total_slots(&candidate.status);
    let active = candidate.status.active_agents + candidate.pending;
    let util = f64::from(active) / f64::from(slots);
    let mut score = (1.0 - (util.min(2.0) / 2.0)) * 40.0;
    let mut reasons = Vec::new();

    if candidate.warm_repo {
        score += 18.0;
        reasons.push("warm repo".to_owned());
    }
    if let Some(cache) = ["kache", "sccache"]
        .into_iter()
        .find(|tool| candidate.status.has_tool(tool))
    {
        score += 12.0;
        reasons.push(format!("{cache} cache"));
    }
    let free_ratio = if candidate.status.memory_total > 0 {
        candidate.status.memory_free() as f64 / candidate.status.memory_total as f64
    } else {
        0.5
    };
    score += free_ratio * 15.0;
    if candidate.status.memory_total >= 16 * GIB {
        score += 5.0;
    }
    let room = candidate.status.cli_room(cli).unwrap_or(100);
    score += f64::from(room) * 0.08;

    let hot_axes = candidate.status.pressure.hot_axes().len() as f64;
    score -= hot_axes * 20.0;
    score -= f64::from(candidate.status.builds_in_use) * 5.0;

    let is_remote = candidate.link.is_some();
    let shedding = is_remote
        && candidate.status.pressure.max_level() == PressureLevel::None
        && local_pressure >= PressureLevel::Elevated;
    if shedding {
        score += 25.0;
    } else if is_remote && local_builds > 0 && candidate.status.builds_in_use == 0 {
        score += 10.0;
    }

    reasons.push(format!("{active}/{slots} slots"));
    let free_gb = (candidate.status.memory_free() + GIB / 2) / GIB;
    if free_gb > 0 {
        reasons.push(format!("{free_gb} GB free RAM"));
    }
    if shedding {
        reasons.push("shedding local pressure".to_owned());
    }
    (score, reasons)
}

/// Whether omitted `host` spawns should automatically consult `"auto"` placement to shed load
/// off this host onto a healthier linked peer.
pub(crate) fn should_auto_burst(core: &Core) -> bool {
    let has_connected_peer = core
        .remote()
        .links()
        .iter()
        .any(|link| core.hosts().is_connected(&link.id));
    if !has_connected_peer {
        return false;
    }
    status_here(core).pressure.max_level() >= PressureLevel::Elevated
}

/// Resolves an `agent_spawn` `host` parameter: an explicit linked host name/key, `"auto"`,
/// `"this"`/`"local"`, or an OS/arch/capability/tool selector such as `"linux"`,
/// `"linux/x86_64"`, `"macos"`, `"gpu"`, or `"docker"`.
///
/// Reserves an in-flight dispatch slot (30 s TTL) on the chosen host before returning so
/// concurrent spawns in the same turn spread across peers instead of dogpiling.
pub(crate) fn resolve(
    core: &Arc<Core>,
    host: &str,
    cli: &str,
    cwd: &Path,
    prompt: &str,
    title: Option<&str>,
) -> Result<Target, String> {
    let trimmed = host.trim();
    let reserved_word = trimmed.eq_ignore_ascii_case("auto")
        || trimmed.eq_ignore_ascii_case("this")
        || trimmed.eq_ignore_ascii_case("local");
    if !reserved_word {
        if let Ok(link) = super::find(core, trimmed) {
            let guard = PendingDispatches::reserve(core, &link.id);
            return Ok(Target::ExplicitRemote {
                link,
                _guard: guard,
            });
        }
    }
    let Some(selector) = Selector::parse(trimmed) else {
        return match super::find(core, trimmed) {
            Ok(link) => {
                let guard = PendingDispatches::reserve(core, &link.id);
                Ok(Target::ExplicitRemote {
                    link,
                    _guard: guard,
                })
            }
            Err(why) => Err(format!(
                "{why}. You can also pass \"auto\" or a selector like \"linux\", \"linux/x86_64\", \"macos\", \"gpu\", or \"docker\""
            )),
        };
    };
    let mut req = match selector {
        Selector::Local => {
            let guard = PendingDispatches::reserve(core, LOCAL_KEY);
            return Ok(Target::PlacedLocal {
                placed_because: "explicit local host".into(),
                _guard: guard,
            });
        }
        Selector::Auto => Requirements::default(),
        Selector::Match(req) => req,
    };
    let has_mesh_browser_home = super::browser_mesh::active(core).is_some();
    let inferred = infer_interactive_caps(prompt, title, has_mesh_browser_home);
    for cap in &inferred {
        if !req.capabilities.iter().any(|seen| seen == cap) {
            req.capabilities.push((*cap).to_owned());
        }
    }

    let cwd_str = cwd.to_string_lossy();
    let identity = crate::git::remote::project_identity(&cwd_str);
    let root_commit = crate::git::remote::root_commit(&cwd_str);
    let local_status = status_here(core);
    let local_pressure = local_status.pressure.max_level();
    let local_builds = local_status.builds_in_use;

    let mut rejected: Vec<String> = Vec::new();
    let mut candidates: Vec<Candidate> = Vec::new();

    // Lock around candidate reading + reservation so parallel bursts in one turn never dogpile.
    let _burst = core.hosts().placement_lock.locked();
    if let Some(why) = filter_reason(&local_status, cli, &req) {
        rejected.push(format!("this: {why}"));
    } else {
        candidates.push(Candidate {
            key: LOCAL_KEY.to_owned(),
            name: "this".to_owned(),
            link: None,
            status: local_status,
            warm_repo: true,
            pending: core.hosts().pending_dispatches.count(LOCAL_KEY),
        });
    }
    for link in core.remote().links() {
        if !core.hosts().is_connected(&link.id) {
            rejected.push(format!("{}: away", link.name));
            continue;
        }
        let Some(status) = core.hosts().machines.get(&link.id) else {
            if let Some(gen) = core.hosts().machines.incompatible_gen(&link.id) {
                rejected.push(format!(
                    "{}: update peer (protocolGen {gen} != {PROTOCOL_GEN})",
                    link.name
                ));
            } else {
                rejected.push(format!("{}: status not yet received", link.name));
            }
            continue;
        };
        if let Some(why) = filter_reason(&status, cli, &req) {
            rejected.push(format!("{}: {why}", link.name));
            continue;
        }
        let warm_repo =
            core.hosts()
                .copies
                .has_repo(&link.id, identity.as_deref(), root_commit.as_deref());
        candidates.push(Candidate {
            pending: core.hosts().pending_dispatches.count(&link.id),
            key: link.id.clone(),
            name: link.name.clone(),
            link: Some(link),
            status,
            warm_repo,
        });
    }

    if candidates.is_empty() {
        return Err(format!(
            "No eligible host matched {trimmed} for {cli}: {}",
            rejected.join("; ")
        ));
    }

    let mut scored: Vec<(Candidate, f64, Vec<String>)> = candidates
        .into_iter()
        .map(|candidate| {
            let (score, reasons) = score_candidate(&candidate, cli, local_pressure, local_builds);
            (candidate, score, reasons)
        })
        .collect();

    scored.sort_by(|(a, sa, _), (b, sb, _)| {
        sb.total_cmp(sa)
            .then_with(|| {
                let a_load = u64::from(a.status.active_agents + a.pending)
                    * u64::from(total_slots(&b.status));
                let b_load = u64::from(b.status.active_agents + b.pending)
                    * u64::from(total_slots(&a.status));
                a_load.cmp(&b_load)
            })
            .then_with(|| b.status.memory_free().cmp(&a.status.memory_free()))
            .then_with(|| a.name.cmp(&b.name))
    });

    let (winner, _, mut reasons) = scored.remove(0);
    if !inferred.is_empty() {
        reasons.insert(0, format!("{} required", inferred.join("/")));
    }
    let placed_because = reasons.join(", ");
    let guard = PendingDispatches::reserve(core, &winner.key);
    match winner.link {
        Some(link) => Ok(Target::PlacedRemote {
            link,
            placed_because,
            _guard: guard,
        }),
        None => Ok(Target::PlacedLocal {
            placed_because,
            _guard: guard,
        }),
    }
}
