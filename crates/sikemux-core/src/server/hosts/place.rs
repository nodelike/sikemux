//! Burst-safe host placement for `agent_spawn` (omitted `host`, `"auto"`, or selector):
//! hard-filters connected hosts on protocol compatibility, signed-in CLI room (walking
//! the role's ordered candidate chain when `cli` is not explicitly pinned), stall pressure,
//! disk headroom, heavy-build RAM limits, and capability/tool selectors; reserves in-flight
//! dispatches locally (30 s TTL) to stop parallel bursts from dogpiling one host; and ranks
//! candidates so idle linked peers share parallel load while a solitary spawn on an idle
//! local host stays local.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::playbook::RoleCandidate;
use sikemux_wire::protocol::AgentStatus;

use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::role_routing::{self, PlacementPlan, ResolvedRole};
use crate::server::Core;

use super::super::remote::StoredLink;
use super::machine::{active_workers_here, status_here, HostStatus, PressureLevel, PROTOCOL_GEN};
use super::team::Role as ForeignRole;

const PENDING_TTL_MS: u64 = 30_000;
const MIN_DISK_FREE: u64 = 10 << 30;
const GIB: u64 = 1 << 30;
const SMALL_RAM_LIMIT: u64 = 8 * GIB;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AutoMode {
    /// Caller omitted `host`: keep a solitary spawn on an idle local host, but burst
    /// parallel workers, builds, pressure, or OS-targeted work onto healthy linked peers.
    Omitted,
    /// Caller explicitly passed `host: "auto"` or a capability/OS/tool selector.
    Explicit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChosenCli {
    pub cli: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub resolved_role: Option<ResolvedRole>,
}

pub(crate) struct PlaceRequest<'a> {
    pub host: &'a str,
    pub mode: AutoMode,
    pub plan: &'a PlacementPlan,
    pub caller_id: Option<&'a str>,
    pub cwd: &'a Path,
    pub prompt: &'a str,
    pub title: Option<&'a str>,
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

fn combined_text(prompt: &str, title: Option<&str>) -> String {
    let mut text = prompt.to_ascii_lowercase();
    if let Some(title) = title {
        text.push(' ');
        text.push_str(&title.to_ascii_lowercase());
    }
    text
}

fn contains_token(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    haystack.match_indices(needle).any(|(start, matched)| {
        let before_ok = start
            .checked_sub(1)
            .and_then(|idx| bytes.get(idx))
            .is_none_or(|b| !b.is_ascii_alphanumeric());
        let after_ok = bytes
            .get(start + matched.len())
            .is_none_or(|b| !b.is_ascii_alphanumeric());
        before_ok && after_ok
    })
}

fn infer_interactive_caps(
    prompt: &str,
    title: Option<&str>,
    has_mesh_browser_home: bool,
) -> Vec<&'static str> {
    let text = combined_text(prompt, title);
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

fn has_heavy_cargo_test(text: &str) -> bool {
    const LIGHT_CRATES: [&str; 5] = [
        "sikemux-wire",
        "sikemux-client",
        "sikemux-process",
        "sikemux-view",
        "sikemux-protocol",
    ];
    for (pos, matched) in text.match_indices("cargo test") {
        let Some(rest) = text.get(pos + matched.len()..) else {
            continue;
        };
        let segment = rest.split(['\n', ';', '`', '|', '&']).next().unwrap_or("");
        let mut tokens = segment.split_whitespace().take(12);
        let mut pkg: Option<&str> = None;
        while let Some(tok) = tokens.next() {
            if tok == "-p" || tok == "--package" {
                pkg = tokens.next();
                break;
            }
            if let Some(value) = tok.strip_prefix("--package=") {
                pkg = Some(value);
                break;
            }
        }
        match pkg {
            Some(name) => {
                let clean = name
                    .trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-' && ch != '_');
                if !LIGHT_CRATES.contains(&clean) {
                    return true;
                }
            }
            None => return true,
        }
    }
    false
}

pub(crate) fn infer_heavy_build(prompt: &str, title: Option<&str>, role: Option<&str>) -> bool {
    let text = combined_text(prompt, title);
    let direct_build = [
        "cargo build",
        "cargo clippy",
        "cargo check",
        "cargo nextest",
        "check-rust",
        "scripts/release.sh",
        "xcodebuild",
        "gradlew",
        "swift build",
        "docker build",
        "make build",
        "pnpm build:app",
    ]
    .iter()
    .any(|needle| text.contains(needle))
        || has_heavy_cargo_test(&text);
    if direct_build {
        return true;
    }
    if matches!(role, Some("research" | "writing" | "triage")) {
        return false;
    }
    let touches_heavy_target = [
        "crates/sikemux-core",
        "crates/sikemux-app",
        "crates/sikemux-chat",
        "crates/sikemux-cli",
        "sikemux-core",
        "sikemux-app",
        "rust core",
        "native app",
        "mobile/android",
        "mobile/ios",
    ]
    .iter()
    .any(|needle| text.contains(needle));
    if !touches_heavy_target {
        return false;
    }
    let build_or_edit_verb = [
        "fix",
        "implement",
        "refactor",
        "build",
        "compile",
        "rebuild",
        "overhaul",
        "land",
        "wire",
        "add",
        "edit",
        "update",
    ]
    .iter()
    .any(|verb| contains_token(&text, verb));
    build_or_edit_verb
}

pub(crate) fn infer_os_affinity(prompt: &str, title: Option<&str>) -> Option<&'static str> {
    let text = combined_text(prompt, title);
    let linux = [
        "linux",
        "arch linux",
        "ubuntu",
        "debian",
        "fedora",
        "systemd",
        "appimage",
        "wayland",
        "webkitgtk",
        "flatpak",
        "pacman",
    ]
    .iter()
    .any(|needle| contains_token(&text, needle));
    let macos = [
        "macos",
        "darwin",
        "xcode",
        "xcodebuild",
        "appkit",
        "swiftui",
        "coregraphics",
        "notarize",
        "homebrew",
    ]
    .iter()
    .any(|needle| contains_token(&text, needle));
    let windows = [
        "windows",
        "win32",
        "powershell",
        "winget",
        "msvc",
        "webview2",
        "nsis",
    ]
    .iter()
    .any(|needle| contains_token(&text, needle));

    match (linux, macos, windows) {
        (true, false, false) => Some("linux"),
        (false, true, false) => Some("macos"),
        (false, false, true) => Some("windows"),
        _ => None,
    }
}

fn is_small_ram(status: &HostStatus) -> bool {
    status.memory_total > 0 && status.memory_total <= SMALL_RAM_LIMIT
}

pub(crate) enum Target {
    ExplicitRemote {
        link: StoredLink,
        _guard: PendingGuard,
    },
    PlacedRemote {
        link: StoredLink,
        placed_because: String,
        chosen: Box<ChosenCli>,
        _guard: PendingGuard,
    },
    PlacedLocal {
        placed_because: String,
        _guard: PendingGuard,
    },
}

#[derive(Clone)]
struct PickedCli {
    candidate: RoleCandidate,
    chain_index: usize,
    room: u8,
    first_skip: Option<String>,
}

struct Candidate {
    key: String,
    name: String,
    link: Option<StoredLink>,
    status: HostStatus,
    warm_repo: bool,
    active_load: u32,
    pending: u32,
    picked: PickedCli,
}

impl Candidate {
    fn is_remote(&self) -> bool {
        self.link.is_some()
    }

    fn effective_active(&self) -> u32 {
        self.active_load + self.pending
    }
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

fn pick_cli_for_host(
    status: &HostStatus,
    plan: &PlacementPlan,
    is_remote: bool,
) -> Result<PickedCli, String> {
    let mut first_skip: Option<String> = None;
    let mut rejections: Vec<String> = Vec::new();
    for (index, candidate) in plan.candidates.iter().enumerate() {
        if candidate.provider.is_some() {
            if is_remote {
                if first_skip.is_none() {
                    first_skip = Some("custom provider is local-only".into());
                }
                rejections.push(format!("{} custom provider is local-only", candidate.cli));
                continue;
            }
            let room = status.cli_room(&candidate.cli).unwrap_or(100).max(1);
            return Ok(PickedCli {
                candidate: candidate.clone(),
                chain_index: index,
                room,
                first_skip,
            });
        }
        match status.cli_room(&candidate.cli) {
            Some(room) if room > 0 => {
                return Ok(PickedCli {
                    candidate: candidate.clone(),
                    chain_index: index,
                    room,
                    first_skip,
                });
            }
            Some(0) => {
                if first_skip.is_none() {
                    first_skip = Some("0% room".into());
                }
                rejections.push(format!("{} at 0% room", candidate.cli));
            }
            None => {
                if first_skip.is_none() {
                    first_skip = Some("not signed in".into());
                }
                rejections.push(format!("{} not signed in", candidate.cli));
            }
            Some(_) => {}
        }
    }
    if rejections.is_empty() {
        Err("no cli candidates".into())
    } else {
        Err(rejections.join(", "))
    }
}

fn filter_reason(
    status: &HostStatus,
    plan: &PlacementPlan,
    req: &Requirements,
    is_remote: bool,
) -> Result<PickedCli, String> {
    if status.protocol_gen != PROTOCOL_GEN {
        return Err(format!(
            "update peer (protocolGen {} != {PROTOCOL_GEN})",
            status.protocol_gen
        ));
    }
    let picked = pick_cli_for_host(status, plan, is_remote)?;
    if status.pressure.memory == PressureLevel::Severe {
        return Err("memory pressure severe".into());
    }
    if status.pressure.disk == PressureLevel::Severe {
        return Err("disk pressure severe".into());
    }
    if status.disk_free > 0 && status.disk_free < MIN_DISK_FREE {
        let free_gb = status.disk_free / GIB;
        return Err(format!("only {free_gb} GB disk free (<10 GB)"));
    }
    if let Some(os) = req.os {
        if !status.os.eq_ignore_ascii_case(os) {
            return Err(format!("os {} != {os}", status.os));
        }
    }
    if let Some(arch) = req.arch {
        if !status.arch.eq_ignore_ascii_case(arch) {
            return Err(format!("arch {} != {arch}", status.arch));
        }
    }
    for cap in &req.capabilities {
        if !status.has_capability(cap) {
            return Err(format!("missing capability {cap}"));
        }
    }
    for tool in &req.tools {
        if !status.has_tool(tool) {
            return Err(format!("missing tool {tool}"));
        }
    }
    Ok(picked)
}

struct ScoreContext {
    local_pressure: PressureLevel,
    local_builds: u32,
    heavy_build: bool,
    inferred_os: Option<&'static str>,
}

fn score_candidate(candidate: &Candidate, ctx: &ScoreContext) -> (f64, Vec<String>) {
    let slots = total_slots(&candidate.status);
    let active = candidate.effective_active();
    let util = f64::from(active) / f64::from(slots);
    let mut score = (1.0 - (util.min(2.0) / 2.0)) * 30.0;
    score -= f64::from(active) * 8.0;
    let mut reasons = Vec::new();

    let idle = active == 0
        && candidate.status.builds_in_use == 0
        && candidate.status.pressure.max_level() == PressureLevel::None;
    if idle {
        score += 24.0;
        reasons.push("idle".to_owned());
    }

    if candidate.warm_repo {
        score += 8.0;
        reasons.push("warm repo".to_owned());
    }
    if let Some(cache) = ["kache", "sccache"]
        .into_iter()
        .find(|tool| candidate.status.has_tool(tool))
    {
        score += if ctx.heavy_build { 8.0 } else { 2.0 };
        reasons.push(format!("{cache} cache"));
    }
    let free_ratio = if candidate.status.memory_total > 0 {
        candidate.status.memory_free() as f64 / candidate.status.memory_total as f64
    } else {
        0.5
    };
    score += free_ratio * 12.0;
    if candidate.status.memory_total >= 16 * GIB {
        score += if ctx.heavy_build { 4.0 } else { 2.0 };
    }
    score += f64::from(candidate.picked.room) * 0.08;

    if candidate.picked.chain_index > 0 {
        score -= 4.0 * (candidate.picked.chain_index.min(2) as f64);
        reasons.push(format!("fallback {}", candidate.picked.candidate.cli));
    }

    let hot_axes = candidate.status.pressure.hot_axes().len() as f64;
    score -= hot_axes * 25.0;
    score -= f64::from(candidate.status.builds_in_use) * 8.0;

    let is_remote = candidate.is_remote();
    let shedding = is_remote
        && candidate.status.pressure.max_level() == PressureLevel::None
        && ctx.local_pressure >= PressureLevel::Elevated;
    if shedding {
        score += 25.0;
    } else if is_remote && ctx.local_builds > 0 && candidate.status.builds_in_use == 0 {
        score += 10.0;
    }

    if let Some(os) = ctx.inferred_os {
        if candidate.status.os.eq_ignore_ascii_case(os) {
            score += 25.0;
            reasons.push(format!("{os} affinity"));
        }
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

struct HostInput {
    key: String,
    name: String,
    link: Option<StoredLink>,
    status: HostStatus,
    warm_repo: bool,
    active_load: u32,
    pending: u32,
}

struct SelectParams<'a> {
    selector_label: &'a str,
    mode: AutoMode,
    plan: &'a PlacementPlan,
    req: &'a Requirements,
    inferred_caps: &'a [&'static str],
    inferred_os: Option<&'static str>,
    heavy_build: bool,
    local_pressure: PressureLevel,
    local_builds: u32,
    local_os: &'a str,
    local_active_load: u32,
}

struct SelectedHost {
    key: String,
    link: Option<StoredLink>,
    placed_because: String,
    chosen: ChosenCli,
}

fn select_host(
    hosts: Vec<HostInput>,
    mut rejected: Vec<String>,
    params: &SelectParams<'_>,
) -> Result<SelectedHost, String> {
    let mut candidates: Vec<Candidate> = Vec::new();
    for host in hosts {
        let is_remote = host.link.is_some();
        match filter_reason(&host.status, params.plan, params.req, is_remote) {
            Ok(picked) => {
                candidates.push(Candidate {
                    key: host.key,
                    name: host.name,
                    link: host.link,
                    status: host.status,
                    warm_repo: host.warm_repo,
                    active_load: host.active_load,
                    pending: host.pending,
                    picked,
                });
            }
            Err(why) => rejected.push(format!("{}: {why}", host.name)),
        }
    }

    if params.heavy_build && params.req.os.is_none() {
        let has_large_ram = candidates.iter().any(|cand| !is_small_ram(&cand.status));
        if has_large_ram {
            let mut kept = Vec::with_capacity(candidates.len());
            for cand in candidates {
                if is_small_ram(&cand.status) {
                    rejected.push(format!("{}: <=8 GB RAM (heavy build)", cand.name));
                } else {
                    kept.push(cand);
                }
            }
            candidates = kept;
        }
    }

    if candidates.is_empty() {
        let wanted = params
            .plan
            .candidates
            .iter()
            .map(|item| item.cli.as_str())
            .collect::<Vec<_>>()
            .join("/");
        return Err(format!(
            "No eligible host matched {} for {wanted}: {}",
            params.selector_label,
            rejected.join("; ")
        ));
    }

    let soft_os = params
        .req
        .os
        .is_none()
        .then_some(params.inferred_os)
        .flatten();

    if params.mode == AutoMode::Omitted {
        let peer_wants_os = soft_os.is_some_and(|os| {
            !params.local_os.eq_ignore_ascii_case(os)
                && candidates
                    .iter()
                    .any(|cand| cand.is_remote() && cand.status.os.eq_ignore_ascii_case(os))
        });
        let local_idx = candidates.iter().position(|cand| !cand.is_remote());
        if let Some(idx) = local_idx {
            if let Some(local) = candidates.get(idx) {
                let local_idle = local.effective_active() == 0
                    && local.status.builds_in_use == 0
                    && local.status.pressure.max_level() == PressureLevel::None;
                let best_remote_chain = candidates
                    .iter()
                    .filter(|cand| cand.is_remote())
                    .map(|cand| cand.picked.chain_index)
                    .min();
                let local_has_best_cli = best_remote_chain
                    .is_none_or(|remote_idx| local.picked.chain_index <= remote_idx);
                if local_idle && local_has_best_cli && !peer_wants_os {
                    let winner = candidates.remove(idx);
                    return Ok(build_selected(
                        winner,
                        params,
                        soft_os,
                        vec!["idle local host".to_owned()],
                    ));
                }
            }
        }
    }

    let ctx = ScoreContext {
        local_pressure: params.local_pressure,
        local_builds: params.local_builds,
        heavy_build: params.heavy_build,
        inferred_os: soft_os,
    };

    let mut scored: Vec<(Candidate, f64, Vec<String>)> = candidates
        .into_iter()
        .map(|candidate| {
            let (score, reasons) = score_candidate(&candidate, &ctx);
            (candidate, score, reasons)
        })
        .collect();

    scored.sort_by(|(a, sa, _), (b, sb, _)| {
        sb.total_cmp(sa)
            .then_with(|| {
                let a_load = u64::from(a.effective_active()) * u64::from(total_slots(&b.status));
                let b_load = u64::from(b.effective_active()) * u64::from(total_slots(&a.status));
                a_load.cmp(&b_load)
            })
            .then_with(|| b.status.memory_free().cmp(&a.status.memory_free()))
            .then_with(|| a.name.cmp(&b.name))
    });

    let (winner, _, mut reasons) = scored.remove(0);
    if !params.inferred_caps.is_empty() {
        reasons.insert(0, format!("{} required", params.inferred_caps.join("/")));
    }
    Ok(build_selected(winner, params, soft_os, reasons))
}

fn build_selected(
    winner: Candidate,
    params: &SelectParams<'_>,
    soft_os: Option<&'static str>,
    reasons: Vec<String>,
) -> SelectedHost {
    let body = reasons.join(", ");
    let placed_because = if params.mode == AutoMode::Omitted && winner.is_remote() {
        let os_routed = soft_os.is_some_and(|os| {
            !params.local_os.eq_ignore_ascii_case(os) && winner.status.os.eq_ignore_ascii_case(os)
        });
        if params.local_pressure >= PressureLevel::Elevated {
            format!("auto-burst off elevated local pressure ({body})")
        } else if os_routed {
            format!("auto-routed to {} peer ({body})", winner.status.os)
        } else if params.local_builds > 0 {
            format!("auto-burst off local build ({body})")
        } else if params.local_active_load > 0 {
            format!("auto-burst across peers ({body})")
        } else {
            format!("auto-placed ({body})")
        }
    } else {
        body
    };
    let resolved_role = role_routing::resolved_for_host(
        params.plan,
        &winner.name,
        winner.picked.chain_index,
        winner.picked.first_skip.as_deref(),
    );
    let chosen = ChosenCli {
        cli: winner.picked.candidate.cli,
        model: winner.picked.candidate.model,
        effort: winner.picked.candidate.effort,
        resolved_role,
    };
    SelectedHost {
        key: winner.key,
        link: winner.link,
        placed_because,
        chosen,
    }
}

pub(crate) fn has_connected_peer(core: &Core) -> bool {
    core.remote()
        .links()
        .iter()
        .any(|link| core.hosts().is_connected(&link.id))
}

/// Counts live workers this host already started on `host_id` whose start RPC has settled,
/// bridging the 60 s peer `HostStatus` refresh interval without double-counting in-flight
/// `PendingDispatches` (which cover `pending.is_some()`).
fn active_foreign_workers_on(core: &Core, host_id: &str) -> u32 {
    core.hosts()
        .team
        .on(host_id)
        .into_iter()
        .filter(|worker| {
            worker.role == ForeignRole::Worker
                && worker.pending.is_none()
                && matches!(
                    worker.status,
                    AgentStatus::Working | AgentStatus::Starting | AgentStatus::Blocked
                )
        })
        .count() as u32
}

/// Resolves an `agent_spawn` `host` parameter (or omitted `host` when peers are connected):
/// an explicit linked host name/key, `"auto"`, `"this"`/`"local"`, or an OS/arch/capability/tool
/// selector such as `"linux"`, `"linux/x86_64"`, `"macos"`, `"gpu"`, or `"docker"`.
///
/// Reserves an in-flight dispatch slot (30 s TTL) on the chosen host before returning so
/// concurrent spawns in the same turn spread across peers instead of dogpiling.
pub(crate) fn resolve(core: &Arc<Core>, request: PlaceRequest<'_>) -> Result<Target, String> {
    let trimmed = request.host.trim();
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
    let inferred_caps =
        infer_interactive_caps(request.prompt, request.title, has_mesh_browser_home);
    for cap in &inferred_caps {
        if !req.capabilities.iter().any(|seen| seen == cap) {
            req.capabilities.push((*cap).to_owned());
        }
    }
    let inferred_os = infer_os_affinity(request.prompt, request.title);
    let heavy_build =
        infer_heavy_build(request.prompt, request.title, request.plan.role.as_deref());

    let cwd_str = request.cwd.to_string_lossy();
    let identity = crate::git::remote::project_identity(&cwd_str);
    let root_commit = crate::git::remote::root_commit(&cwd_str);

    // Lock around candidate reading + reservation so parallel bursts in one turn never dogpile.
    let _burst = core.hosts().placement_lock.locked();
    let local_status = status_here(core);
    let local_pressure = local_status.pressure.max_level();
    let local_builds = local_status.builds_in_use;
    let local_os = local_status.os.clone();
    let local_workers = active_workers_here(core, request.caller_id);
    let local_pending = core.hosts().pending_dispatches.count(LOCAL_KEY);
    let local_active_load = local_workers + local_pending;

    let mut rejected: Vec<String> = Vec::new();
    let mut inputs: Vec<HostInput> = Vec::new();
    inputs.push(HostInput {
        key: LOCAL_KEY.to_owned(),
        name: "this".to_owned(),
        link: None,
        status: local_status,
        warm_repo: true,
        active_load: local_workers,
        pending: local_pending,
    });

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
        let warm_repo =
            core.hosts()
                .copies
                .has_repo(&link.id, identity.as_deref(), root_commit.as_deref());
        let foreign_active = active_foreign_workers_on(core, &link.id);
        let active_load = status.active_agents.max(foreign_active);
        inputs.push(HostInput {
            pending: core.hosts().pending_dispatches.count(&link.id),
            key: link.id.clone(),
            name: link.name.clone(),
            link: Some(link),
            status,
            warm_repo,
            active_load,
        });
    }

    let selected = select_host(
        inputs,
        rejected,
        &SelectParams {
            selector_label: trimmed,
            mode: request.mode,
            plan: request.plan,
            req: &req,
            inferred_caps: &inferred_caps,
            inferred_os,
            heavy_build,
            local_pressure,
            local_builds,
            local_os: &local_os,
            local_active_load,
        },
    )?;

    let guard = PendingDispatches::reserve(core, &selected.key);
    match selected.link {
        Some(link) => Ok(Target::PlacedRemote {
            link,
            placed_because: selected.placed_because,
            chosen: Box::new(selected.chosen),
            _guard: guard,
        }),
        None => Ok(Target::PlacedLocal {
            placed_because: selected.placed_because,
            _guard: guard,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::hosts::machine::{CliRoom, HostPressure};

    fn link(id: &str, name: &str) -> StoredLink {
        StoredLink {
            id: id.to_owned(),
            name: name.to_owned(),
            platform: "linux".to_owned(),
            kind: None,
            linked_at: 0,
            last_seen: None,
            addresses: vec!["127.0.0.1:1".to_owned()],
        }
    }

    fn host_status(
        os: &str,
        cores: u32,
        ram_gb: u64,
        active_agents: u32,
        clis: &[(&str, u8)],
        tools: &[&str],
    ) -> HostStatus {
        HostStatus {
            protocol_gen: PROTOCOL_GEN,
            os: os.to_owned(),
            arch: "arm64".to_owned(),
            kind: None,
            cores,
            memory_total: ram_gb * GIB,
            memory_used: (ram_gb / 2) * GIB,
            disk_free: 200 * GIB,
            pressure: HostPressure::default(),
            active_agents,
            builds_in_use: 0,
            clis: clis
                .iter()
                .map(|(cli, room_pct)| CliRoom {
                    cli: (*cli).to_owned(),
                    room_pct: *room_pct,
                })
                .collect(),
            capabilities: vec!["desk".to_owned()],
            tools: tools.iter().map(|tool| (*tool).to_owned()).collect(),
            heaviest_agent: None,
            browser_home: false,
        }
    }

    fn role_plan(
        role: &str,
        strict_cli: bool,
        entries: &[(&str, Option<&str>, Option<&str>)],
    ) -> PlacementPlan {
        PlacementPlan {
            role: Some(role.to_owned()),
            candidates: entries
                .iter()
                .map(|(cli, model, effort)| RoleCandidate {
                    cli: (*cli).to_owned(),
                    model: model.map(str::to_owned),
                    effort: effort.map(str::to_owned),
                    provider: None,
                })
                .collect(),
            strict_cli,
        }
    }

    #[test]
    fn single_idle_local_spawn_stays_local_even_with_chief_active() {
        let throne = host_status(
            "macos",
            10,
            32,
            1, // @Chief itself is active, but active_workers == 0
            &[("antigravity", 90), ("claude", 90)],
            &["cargo", "kache"],
        );
        let temple = host_status(
            "linux",
            16,
            32,
            0,
            &[("claude", 100), ("opencode", 100)],
            &["cargo"],
        );
        let plan = role_plan(
            "engineering",
            false,
            &[
                ("antigravity", Some("gemini-4-neon"), Some("high")),
                ("claude", None, Some("medium")),
            ],
        );
        let req = Requirements::default();
        let selected = select_host(
            vec![
                HostInput {
                    key: LOCAL_KEY.to_owned(),
                    name: "this".to_owned(),
                    link: None,
                    status: throne,
                    warm_repo: true,
                    active_load: 0,
                    pending: 0,
                },
                HostInput {
                    key: "temple".to_owned(),
                    name: "temple".to_owned(),
                    link: Some(link("temple", "temple")),
                    status: temple,
                    warm_repo: false,
                    active_load: 0,
                    pending: 0,
                },
            ],
            Vec::new(),
            &SelectParams {
                selector_label: "auto",
                mode: AutoMode::Omitted,
                plan: &plan,
                req: &req,
                inferred_caps: &[],
                inferred_os: None,
                heavy_build: false,
                local_pressure: PressureLevel::None,
                local_builds: 0,
                local_os: "macos",
                local_active_load: 0,
            },
        )
        .expect("placement succeeds");

        assert!(selected.link.is_none());
        assert_eq!(selected.key, "this");
        assert_eq!(selected.chosen.cli, "antigravity");
        assert_eq!(selected.placed_because, "idle local host");
    }

    #[test]
    fn parallel_burst_fans_out_to_idle_peers_at_zero_pressure() {
        let throne = host_status(
            "macos",
            10,
            32,
            2,
            &[("antigravity", 90), ("claude", 90)],
            &["cargo", "kache"],
        );
        let temple = host_status(
            "linux",
            16,
            32,
            0,
            &[("claude", 100), ("opencode", 100)],
            &["cargo"],
        );
        let nexus = host_status(
            "macos",
            8,
            8,
            0,
            &[("claude", 100), ("opencode", 100)],
            &["node"],
        );
        let plan = role_plan(
            "research",
            false,
            &[
                ("antigravity", Some("gemini-4-neon"), Some("high")),
                ("claude", None, Some("medium")),
            ],
        );
        let req = Requirements::default();

        // 2nd spawn while 1st is already pending locally -> bursts to idle temple
        let second = select_host(
            vec![
                HostInput {
                    key: LOCAL_KEY.to_owned(),
                    name: "this".to_owned(),
                    link: None,
                    status: throne.clone(),
                    warm_repo: true,
                    active_load: 0,
                    pending: 1,
                },
                HostInput {
                    key: "temple".to_owned(),
                    name: "temple".to_owned(),
                    link: Some(link("temple", "temple")),
                    status: temple.clone(),
                    warm_repo: false,
                    active_load: 0,
                    pending: 0,
                },
                HostInput {
                    key: "nexus".to_owned(),
                    name: "nexus".to_owned(),
                    link: Some(link("nexus", "nexus")),
                    status: nexus.clone(),
                    warm_repo: false,
                    active_load: 0,
                    pending: 0,
                },
            ],
            Vec::new(),
            &SelectParams {
                selector_label: "auto",
                mode: AutoMode::Omitted,
                plan: &plan,
                req: &req,
                inferred_caps: &[],
                inferred_os: None,
                heavy_build: false,
                local_pressure: PressureLevel::None,
                local_builds: 0,
                local_os: "macos",
                local_active_load: 1,
            },
        )
        .expect("2nd spawn places on temple");

        assert_eq!(second.key, "temple");
        assert!(second.link.is_some());
        assert!(second.placed_because.starts_with("auto-burst across peers"));

        // 3rd spawn while temple also has 1 pending -> fans out to idle nexus
        let third = select_host(
            vec![
                HostInput {
                    key: LOCAL_KEY.to_owned(),
                    name: "this".to_owned(),
                    link: None,
                    status: throne,
                    warm_repo: true,
                    active_load: 0,
                    pending: 1,
                },
                HostInput {
                    key: "temple".to_owned(),
                    name: "temple".to_owned(),
                    link: Some(link("temple", "temple")),
                    status: temple,
                    warm_repo: false,
                    active_load: 0,
                    pending: 1,
                },
                HostInput {
                    key: "nexus".to_owned(),
                    name: "nexus".to_owned(),
                    link: Some(link("nexus", "nexus")),
                    status: nexus,
                    warm_repo: false,
                    active_load: 0,
                    pending: 0,
                },
            ],
            Vec::new(),
            &SelectParams {
                selector_label: "auto",
                mode: AutoMode::Omitted,
                plan: &plan,
                req: &req,
                inferred_caps: &[],
                inferred_os: None,
                heavy_build: false,
                local_pressure: PressureLevel::None,
                local_builds: 0,
                local_os: "macos",
                local_active_load: 1,
            },
        )
        .expect("3rd spawn places on nexus");

        assert_eq!(third.key, "nexus");
        assert!(third.link.is_some());
    }

    #[test]
    fn role_routing_falls_back_on_peer_while_explicit_cli_stays_strict() {
        let throne = host_status(
            "macos",
            10,
            32,
            2,
            &[("antigravity", 90), ("claude", 90)],
            &["cargo", "kache"],
        );
        let temple = host_status(
            "linux",
            16,
            32,
            0,
            &[("claude", 100), ("opencode", 100)],
            &["cargo"],
        );
        let req = Requirements::default();

        // Role without explicit cli falls back to claude on idle temple with its model + effort
        let role_chain = role_plan(
            "engineering",
            false,
            &[
                ("antigravity", Some("gemini-4-neon"), Some("high")),
                ("claude", Some("claude-sonnet-4-6"), Some("medium")),
            ],
        );
        let placed = select_host(
            vec![
                HostInput {
                    key: LOCAL_KEY.to_owned(),
                    name: "this".to_owned(),
                    link: None,
                    status: throne.clone(),
                    warm_repo: true,
                    active_load: 1,
                    pending: 0,
                },
                HostInput {
                    key: "temple".to_owned(),
                    name: "temple".to_owned(),
                    link: Some(link("temple", "temple")),
                    status: temple.clone(),
                    warm_repo: false,
                    active_load: 0,
                    pending: 0,
                },
            ],
            Vec::new(),
            &SelectParams {
                selector_label: "auto",
                mode: AutoMode::Omitted,
                plan: &role_chain,
                req: &req,
                inferred_caps: &[],
                inferred_os: None,
                heavy_build: false,
                local_pressure: PressureLevel::None,
                local_builds: 0,
                local_os: "macos",
                local_active_load: 1,
            },
        )
        .expect("role fallback places on temple");

        assert_eq!(placed.key, "temple");
        assert_eq!(placed.chosen.cli, "claude");
        assert_eq!(placed.chosen.model.as_deref(), Some("claude-sonnet-4-6"));
        assert_eq!(placed.chosen.effort.as_deref(), Some("medium"));
        let resolved = placed.chosen.resolved_role.expect("resolved role present");
        assert_eq!(resolved.role, "engineering");
        assert_eq!(
            resolved.failover_from.as_deref(),
            Some("antigravity/gemini-4-neon(high)")
        );
        assert!(resolved.routed_because.contains("not signed in on temple"));

        // Explicit cli: "antigravity" stays strict and never switches temple to claude
        let strict_plan = role_plan(
            "engineering",
            true,
            &[("antigravity", Some("gemini-4-neon"), Some("high"))],
        );
        let strict = select_host(
            vec![
                HostInput {
                    key: LOCAL_KEY.to_owned(),
                    name: "this".to_owned(),
                    link: None,
                    status: throne,
                    warm_repo: true,
                    active_load: 1,
                    pending: 0,
                },
                HostInput {
                    key: "temple".to_owned(),
                    name: "temple".to_owned(),
                    link: Some(link("temple", "temple")),
                    status: temple,
                    warm_repo: false,
                    active_load: 0,
                    pending: 0,
                },
            ],
            Vec::new(),
            &SelectParams {
                selector_label: "auto",
                mode: AutoMode::Omitted,
                plan: &strict_plan,
                req: &req,
                inferred_caps: &[],
                inferred_os: None,
                heavy_build: false,
                local_pressure: PressureLevel::None,
                local_builds: 0,
                local_os: "macos",
                local_active_load: 1,
            },
        )
        .expect("strict cli stays on host that has it");

        assert_eq!(strict.key, "this");
        assert_eq!(strict.chosen.cli, "antigravity");
    }

    #[test]
    fn heavy_build_guard_keeps_heavy_builds_off_8gb_peers_while_routing_light_work_there() {
        assert!(infer_heavy_build(
            "Fix auto-placement in crates/sikemux-core and run cargo clippy -p sikemux-core",
            Some("Fix host placement"),
            Some("engineering"),
        ));
        assert!(infer_heavy_build(
            "Run cargo test --workspace",
            None,
            Some("engineering"),
        ));
        assert!(!infer_heavy_build(
            "Run cargo test -p sikemux-wire and check protocol shapes",
            None,
            Some("engineering"),
        ));
        assert!(!infer_heavy_build(
            "Read crates/sikemux-core/src/server/hosts/place.rs and write a research summary",
            Some("Research placement"),
            Some("research"),
        ));
        assert!(!infer_heavy_build(
            "Update docs-site copy and run pnpm check",
            Some("Docs pass"),
            Some("writing"),
        ));

        let throne = host_status(
            "macos",
            10,
            32,
            2,
            &[("antigravity", 90), ("claude", 90)],
            &["cargo", "kache"],
        );
        let nexus = host_status("macos", 8, 8, 0, &[("claude", 100)], &["cargo", "node"]);
        let plan = role_plan(
            "engineering",
            false,
            &[
                ("antigravity", Some("gemini-4-neon"), Some("high")),
                ("claude", None, Some("medium")),
            ],
        );
        let req = Requirements::default();

        // Heavy build must stay off 8 GB nexus even when throne already has an active worker
        let heavy = select_host(
            vec![
                HostInput {
                    key: LOCAL_KEY.to_owned(),
                    name: "this".to_owned(),
                    link: None,
                    status: throne.clone(),
                    warm_repo: true,
                    active_load: 1,
                    pending: 0,
                },
                HostInput {
                    key: "nexus".to_owned(),
                    name: "nexus".to_owned(),
                    link: Some(link("nexus", "nexus")),
                    status: nexus.clone(),
                    warm_repo: false,
                    active_load: 0,
                    pending: 0,
                },
            ],
            Vec::new(),
            &SelectParams {
                selector_label: "auto",
                mode: AutoMode::Omitted,
                plan: &plan,
                req: &req,
                inferred_caps: &[],
                inferred_os: None,
                heavy_build: true,
                local_pressure: PressureLevel::None,
                local_builds: 0,
                local_os: "macos",
                local_active_load: 1,
            },
        )
        .expect("heavy build stays on 32 GB throne");
        assert_eq!(heavy.key, "this");

        // Light task goes straight to idle 8 GB nexus
        let light = select_host(
            vec![
                HostInput {
                    key: LOCAL_KEY.to_owned(),
                    name: "this".to_owned(),
                    link: None,
                    status: throne,
                    warm_repo: true,
                    active_load: 1,
                    pending: 0,
                },
                HostInput {
                    key: "nexus".to_owned(),
                    name: "nexus".to_owned(),
                    link: Some(link("nexus", "nexus")),
                    status: nexus,
                    warm_repo: false,
                    active_load: 0,
                    pending: 0,
                },
            ],
            Vec::new(),
            &SelectParams {
                selector_label: "auto",
                mode: AutoMode::Omitted,
                plan: &plan,
                req: &req,
                inferred_caps: &[],
                inferred_os: None,
                heavy_build: false,
                local_pressure: PressureLevel::None,
                local_builds: 0,
                local_os: "macos",
                local_active_load: 1,
            },
        )
        .expect("light task bursts to idle nexus");
        assert_eq!(light.key, "nexus");
        assert_eq!(light.chosen.cli, "claude");
    }

    #[test]
    fn os_affinity_routes_linux_tasks_to_linux_peer() {
        assert_eq!(
            infer_os_affinity("Fix Linux AppImage auto-restart on systemd", None),
            Some("linux")
        );
        assert_eq!(
            infer_os_affinity("Compare macOS and Linux updater flows", None),
            None
        );

        let throne = host_status("macos", 10, 32, 0, &[("antigravity", 90)], &["cargo"]);
        let temple = host_status("linux", 16, 32, 0, &[("claude", 100)], &["cargo"]);
        let plan = role_plan(
            "engineering",
            false,
            &[
                ("antigravity", Some("gemini-4-neon"), Some("high")),
                ("claude", None, Some("medium")),
            ],
        );
        let req = Requirements::default();
        let selected = select_host(
            vec![
                HostInput {
                    key: LOCAL_KEY.to_owned(),
                    name: "this".to_owned(),
                    link: None,
                    status: throne,
                    warm_repo: true,
                    active_load: 0,
                    pending: 0,
                },
                HostInput {
                    key: "temple".to_owned(),
                    name: "temple".to_owned(),
                    link: Some(link("temple", "temple")),
                    status: temple,
                    warm_repo: false,
                    active_load: 0,
                    pending: 0,
                },
            ],
            Vec::new(),
            &SelectParams {
                selector_label: "auto",
                mode: AutoMode::Omitted,
                plan: &plan,
                req: &req,
                inferred_caps: &[],
                inferred_os: Some("linux"),
                heavy_build: false,
                local_pressure: PressureLevel::None,
                local_builds: 0,
                local_os: "macos",
                local_active_load: 0,
            },
        )
        .expect("linux affinity routes to temple");

        assert_eq!(selected.key, "temple");
        assert_eq!(selected.chosen.cli, "claude");
        assert!(selected
            .placed_because
            .starts_with("auto-routed to linux peer"));
    }
}
