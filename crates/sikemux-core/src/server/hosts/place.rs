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
use sikemux_view::org_catalog::ProjectExecutionPolicy;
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

const KNOWN_CAPS: [&str; 6] = ["browser", "browser-headless", "desk", "sim", "xcode", "gpu"];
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
    /// Stable project identity (`org:...` or `ws:...`) for per-repo copy lookup.
    pub project_identity: Option<&'a str>,
    /// Normalized git identity of an attached repo so placement can route to a peer/Shed that
    /// holds a local checkout of that repo.
    pub repo_identity: Option<&'a str>,
    /// Display alias of that attached repo for per-repo copy lookup and placement diagnostics.
    pub repo_alias: Option<&'a str>,
    /// True when the target repo is not cloned locally on this host.
    pub target_repo_uncloned: bool,
    /// True when an uncloned target repo has a remote URL so an Org Shed can auto-clone it.
    pub target_repo_has_remote_url: bool,
    /// Optional org project execution policy (`Any | ShedPreferred | ShedOnly`).
    pub execution_policy: Option<ProjectExecutionPolicy>,
    /// Optional owning org ID for Org Shed matching.
    pub org_id: Option<&'a str>,
    /// True for read-only shared-checkout workers (exempt from build-disk pressure gates).
    pub read_only: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Requirements {
    pub os: Option<&'static str>,
    pub arch: Option<&'static str>,
    pub capabilities: Vec<String>,
    pub tools: Vec<String>,
    /// True when the prompt inferred browser/vault work and no mesh Browser Home is online,
    /// so either a desktop Browser Home or a standalone `browser-headless` host satisfies it.
    pub needs_any_browser: bool,
    /// True for read-only shared workers that do not allocate worktrees or build artifacts.
    pub read_only: bool,
    /// True for read-only git repo sweeps that require a warm remote checkout rather than streaming
    /// a bundle onto a cold peer.
    pub require_warm_repo: bool,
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

fn infer_interactive_caps(prompt: &str, title: Option<&str>) -> Vec<&'static str> {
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
    let needs_desk = [
        "ui_open",
        "page_show",
        "page_preview",
        "desk tab",
        "desktop_drive",
        "desk window",
    ]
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
        "browser_type",
        "browser_find",
        "browser_upload",
        "browser_dialog",
        "browser_handoff",
        "browser_wait",
        "browser_evaluate",
        "browser_scroll",
        "browser_press",
        "browser_drag",
        "browser_annotate",
        "browser_record",
        "browser_close_tab",
        "browser_network",
        "browser_console",
        "browser_viewport",
        "browser(",
        "browser (",
        "`browser`",
        "desk browser",
        "signed-in browser",
        "signed in browser",
        "sikemux browser",
        "webkit desk",
        "browser tab",
        "browser profile",
        "browser session",
        "gmail",
        "mail.google.com",
        "webmail",
    ]
    .iter()
    .any(|needle| text.contains(needle));
    if needs_browser {
        caps.push("browser");
    }
    let needs_vault = [
        "vault_list",
        "vault_fill",
        "vault_request",
        "vault:",
        "vault(",
        "vault (",
        "`vault`",
        "blind-fill",
        "blind fill",
        "sikemux vault",
        "vault secret",
        "vault secrets",
        "vault entry",
        "vault entries",
        "vault document",
        "vault card",
        "vault inspection",
        "in vault",
        "from vault",
        "to vault",
    ]
    .iter()
    .any(|needle| text.contains(needle));
    if needs_vault {
        caps.push("vault");
    }
    if text.contains("xcodebuild") {
        caps.push("xcode");
    }
    caps
}

fn has_desktop_browser(status: &HostStatus) -> bool {
    status.browser_home || status.has_capability("browser")
}

fn has_headless_browser(status: &HostStatus) -> bool {
    status.browser_headless || status.has_capability("browser-headless")
}

fn has_any_browser(status: &HostStatus) -> bool {
    has_desktop_browser(status) || has_headless_browser(status)
}

fn local_can_serve_interactive(status: &HostStatus, inferred_caps: &[&str]) -> bool {
    let needs_browser_or_vault = inferred_caps
        .iter()
        .any(|cap| matches!(*cap, "browser" | "vault"));
    if needs_browser_or_vault {
        return has_any_browser(status);
    }
    inferred_caps
        .iter()
        .any(|cap| matches!(*cap, "desk" | "sim"))
}

fn has_heavy_cargo_test(text: &str, light_packages: &[String]) -> bool {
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
                if !light_packages
                    .iter()
                    .any(|pkg| pkg.eq_ignore_ascii_case(clean))
                {
                    return true;
                }
            }
            None => return true,
        }
    }
    false
}

#[cfg(test)]
pub(crate) fn infer_heavy_build(prompt: &str, title: Option<&str>, role: Option<&str>) -> bool {
    infer_heavy_build_with_profile(prompt, title, role, None)
}

pub(crate) fn infer_heavy_build_with_profile(
    prompt: &str,
    title: Option<&str>,
    role: Option<&str>,
    profile: Option<&crate::tasks::config::ComputeProfile>,
) -> bool {
    let text = combined_text(prompt, title);
    let light_packages = profile
        .map(|profile| profile.light_packages.as_slice())
        .unwrap_or(&[]);
    let direct_build = [
        "cargo build",
        "cargo clippy",
        "cargo check",
        "cargo nextest",
        "xcodebuild",
        "gradlew",
        "swift build",
        "docker build",
        "make build",
    ]
    .iter()
    .any(|needle| text.contains(needle))
        || has_heavy_cargo_test(&text, light_packages);
    if direct_build {
        return true;
    }
    if role_routing::is_light_role(role) {
        return false;
    }
    let Some(profile) = profile else {
        return false;
    };
    let touches_heavy_target = profile.heavy_patterns.iter().any(|pattern| {
        let lower = pattern.trim().to_ascii_lowercase();
        !lower.is_empty() && text.contains(&lower)
    });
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
        "run",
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

fn small_ram_busy_reason(
    status: &HostStatus,
    active: u32,
    heavy_build: bool,
    role: Option<&str>,
) -> Option<String> {
    if !is_small_ram(status) {
        return None;
    }
    let needs_exclusive = heavy_build || !role_routing::is_light_role(role);
    if needs_exclusive && (active >= 1 || status.builds_in_use >= 1) {
        return Some("<=8 GB RAM concurrency cap (1 active worker/build)".into());
    }
    None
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

#[derive(Debug)]
pub(crate) struct SignInNeeded {
    pub(crate) link: StoredLink,
    pub(crate) cli: String,
    pub(crate) auth_expired: bool,
    pub(crate) detail: String,
}

#[derive(Debug)]
pub(crate) enum PlaceError {
    NeedsSignIn(Box<SignInNeeded>),
    Other(String),
}

impl std::fmt::Display for PlaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NeedsSignIn(needed) => f.write_str(&needed.detail),
            Self::Other(detail) => f.write_str(detail),
        }
    }
}

#[derive(Clone)]
struct PickedCli {
    candidate: RoleCandidate,
    chain_index: usize,
    room: u8,
    first_skip: Option<String>,
}

struct CliReject {
    reason: String,
    /// First non-custom candidate blocked by auth-expired or signed-out when no candidate
    /// on this host was merely at 0% quota room. Holds `(cli, auth_expired)`.
    sign_in_needed: Option<(String, bool)>,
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
) -> Result<PickedCli, CliReject> {
    let mut first_skip: Option<String> = None;
    let mut rejections: Vec<String> = Vec::new();
    let mut first_auth_issue: Option<(String, bool)> = None;
    let mut any_quota_full = false;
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
        if status.is_cli_auth_expired(&candidate.cli) {
            if first_skip.is_none() {
                first_skip = Some("auth expired".into());
            }
            if first_auth_issue.is_none() {
                first_auth_issue = Some((candidate.cli.clone(), true));
            }
            rejections.push(format!("{} auth expired", candidate.cli));
            continue;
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
                any_quota_full = true;
                if first_skip.is_none() {
                    first_skip = Some("0% room".into());
                }
                rejections.push(format!("{} at 0% room", candidate.cli));
            }
            None => {
                if first_skip.is_none() {
                    first_skip = Some("not signed in".into());
                }
                if first_auth_issue.is_none() {
                    first_auth_issue = Some((candidate.cli.clone(), false));
                }
                rejections.push(format!("{} not signed in", candidate.cli));
            }
            Some(_) => {}
        }
    }
    let reason = if rejections.is_empty() {
        "no cli candidates".into()
    } else {
        rejections.join(", ")
    };
    Err(CliReject {
        reason,
        sign_in_needed: (!any_quota_full).then_some(first_auth_issue).flatten(),
    })
}

fn host_constraint_reason(status: &HostStatus, req: &Requirements) -> Option<String> {
    if status.protocol_gen != PROTOCOL_GEN {
        return Some(format!(
            "update peer (protocolGen {} != {PROTOCOL_GEN})",
            status.protocol_gen
        ));
    }
    if status.pressure.memory == PressureLevel::Severe {
        return Some("memory pressure severe".into());
    }
    if !req.read_only && status.pressure.disk == PressureLevel::Severe {
        return Some("disk pressure severe".into());
    }
    if !req.read_only && status.disk_free > 0 && status.disk_free < MIN_DISK_FREE {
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
        let satisfied = match cap.as_str() {
            "browser" => has_desktop_browser(status),
            "browser-headless" => has_headless_browser(status),
            _ => status.has_capability(cap),
        };
        if !satisfied {
            return Some(format!("missing capability {cap}"));
        }
    }
    if req.needs_any_browser && !has_any_browser(status) {
        return Some("missing capability browser (or browser-headless)".into());
    }
    for tool in &req.tools {
        if !status.has_tool(tool) {
            return Some(format!("missing tool {tool}"));
        }
    }
    None
}

struct ScoreContext {
    local_pressure: PressureLevel,
    local_builds: u32,
    heavy_build: bool,
    read_only: bool,
    inferred_os: Option<&'static str>,
    prefers_browser_home: bool,
    local_missing_repo: bool,
    execution_policy: Option<ProjectExecutionPolicy>,
    org_id: Option<String>,
    target_repo_uncloned: bool,
    target_repo_has_remote_url: bool,
}

fn score_candidate(candidate: &Candidate, ctx: &ScoreContext) -> (f64, Vec<String>) {
    let slots = total_slots(&candidate.status);
    let active = candidate.effective_active();
    let util = f64::from(active) / f64::from(slots);
    let mut score = (1.0 - (util.min(2.0) / 2.0)) * 30.0;
    score -= f64::from(active) * 8.0;
    let mut reasons = Vec::new();

    if ctx.execution_policy == Some(ProjectExecutionPolicy::ShedPreferred)
        && candidate
            .status
            .is_healthy_shed_for_org(ctx.org_id.as_deref())
    {
        score += 60.0;
        reasons.push("org shed preferred".to_owned());
    }

    let relevant_pressure = if ctx.read_only {
        candidate
            .status
            .pressure
            .memory
            .max(candidate.status.pressure.cpu)
            .max(candidate.status.pressure.io)
    } else {
        candidate.status.pressure.max_level()
    };
    let idle = active == 0
        && candidate.status.builds_in_use == 0
        && relevant_pressure == PressureLevel::None;
    if idle {
        score += 24.0;
        reasons.push("idle".to_owned());
    }

    if candidate.warm_repo {
        if (ctx.local_missing_repo || ctx.target_repo_uncloned) && candidate.is_remote() {
            score += 40.0;
            if candidate.status.is_org_shed() {
                reasons.push("warm org shed checkout".to_owned());
            } else {
                reasons.push("peer has repo checkout".to_owned());
            }
        } else {
            score += 8.0;
            reasons.push("warm repo".to_owned());
        }
    } else if ctx.target_repo_uncloned
        && ctx.target_repo_has_remote_url
        && candidate
            .status
            .is_healthy_shed_for_org(ctx.org_id.as_deref())
    {
        reasons.push("org shed auto-clone".to_owned());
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

    let hot_axes = candidate
        .status
        .pressure
        .hot_axes()
        .into_iter()
        .filter(|(axis, _)| !(ctx.read_only && *axis == "disk"))
        .count() as f64;
    score -= hot_axes * 25.0;
    score -= f64::from(candidate.status.builds_in_use) * 8.0;

    let is_remote = candidate.is_remote();
    let shedding = is_remote
        && relevant_pressure == PressureLevel::None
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
    if ctx.prefers_browser_home {
        if has_desktop_browser(&candidate.status) {
            score += 25.0;
            reasons.push("browser home".to_owned());
        } else if has_headless_browser(&candidate.status) {
            score += 10.0;
            reasons.push("headless browser".to_owned());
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
    execution_policy: Option<ProjectExecutionPolicy>,
    org_id: Option<&'a str>,
    target_repo_uncloned: bool,
    target_repo_has_remote_url: bool,
    repo_alias: Option<&'a str>,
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
) -> Result<SelectedHost, PlaceError> {
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut sign_in_fallbacks: Vec<(StoredLink, String, bool, u64)> = Vec::new();
    for host in hosts {
        let is_remote = host.link.is_some();
        if host.status.is_shed_draining() {
            rejected.push(format!("{}: org shed is draining/standby", host.name));
            continue;
        }
        if params.execution_policy == Some(ProjectExecutionPolicy::ShedOnly)
            && !host.status.is_healthy_shed_for_org(params.org_id)
        {
            let why = if host.status.is_org_shed() {
                "org shed belongs to another org"
            } else {
                "project execution policy requires an Org Shed (shed_only)"
            };
            rejected.push(format!("{}: {why}", host.name));
            continue;
        }
        if params.target_repo_uncloned {
            let repo_label = params.repo_alias.unwrap_or("target repo");
            if !is_remote {
                rejected.push(format!("{}: {repo_label} is not cloned locally", host.name));
                continue;
            }
            if !host.warm_repo {
                let can_shed_autoclone = params.target_repo_has_remote_url
                    && host.status.is_healthy_shed_for_org(params.org_id);
                if !can_shed_autoclone {
                    rejected.push(format!(
                        "{}: does not have a local checkout of {repo_label}",
                        host.name
                    ));
                    continue;
                }
            }
        }
        if params.req.require_warm_repo && is_remote && !host.warm_repo {
            rejected.push(format!(
                "{}: does not have a warm repo checkout for read-only sweep",
                host.name
            ));
            continue;
        }
        if let Some(why) = host_constraint_reason(&host.status, params.req) {
            rejected.push(format!("{}: {why}", host.name));
            continue;
        }
        let host_active = host.active_load.saturating_add(host.pending);
        if let Some(why) = small_ram_busy_reason(
            &host.status,
            host_active,
            params.heavy_build,
            params.plan.role.as_deref(),
        ) {
            rejected.push(format!("{}: {why}", host.name));
            continue;
        }
        match pick_cli_for_host(&host.status, params.plan, is_remote) {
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
            Err(reject) => {
                rejected.push(format!("{}: {}", host.name, reject.reason));
                if let (Some(link), Some((cli, auth_expired))) = (host.link, reject.sign_in_needed)
                {
                    sign_in_fallbacks.push((link, cli, auth_expired, host.status.memory_free()));
                }
            }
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
        let detail = if params.execution_policy == Some(ProjectExecutionPolicy::ShedOnly) {
            format!(
                "Project execution policy is shed_only and no healthy active Org Shed is available for {wanted}: {}",
                rejected.join("; ")
            )
        } else {
            format!(
                "No eligible host matched {} for {wanted}: {}",
                params.selector_label,
                rejected.join("; ")
            )
        };
        if !sign_in_fallbacks.is_empty() {
            sign_in_fallbacks.sort_by(|a, b| {
                b.2.cmp(&a.2)
                    .then_with(|| b.3.cmp(&a.3))
                    .then_with(|| a.0.name.cmp(&b.0.name))
            });
            let (link, cli, auth_expired, _) = sign_in_fallbacks.remove(0);
            return Err(PlaceError::NeedsSignIn(Box::new(SignInNeeded {
                link,
                cli,
                auth_expired,
                detail,
            })));
        }
        return Err(PlaceError::Other(detail));
    }

    let soft_os = params
        .req
        .os
        .is_none()
        .then_some(params.inferred_os)
        .flatten();

    // Keep browser/vault/desk/simulator work on the spawning local desk host when it is eligible
    // (even under elevated pressure) so auto-burst never lands signed-in browser or Vault tasks
    // onto cap-lacking headless hosts or unrelated idle peers.
    let explicit_selector =
        params.req.os.is_some() || params.req.arch.is_some() || !params.req.tools.is_empty();
    let wants_local_desk = !explicit_selector
        && params
            .inferred_caps
            .iter()
            .any(|cap| matches!(*cap, "browser" | "vault" | "desk" | "sim"));
    if wants_local_desk {
        if let Some(idx) = candidates.iter().position(|cand| {
            !cand.is_remote() && local_can_serve_interactive(&cand.status, params.inferred_caps)
        }) {
            let winner = candidates.remove(idx);
            let reasons = vec![
                format!("{} required", params.inferred_caps.join("/")),
                "kept on local desk host".to_owned(),
            ];
            return Ok(build_selected(winner, params, soft_os, reasons));
        }
    }

    let local_missing_repo = candidates
        .iter()
        .find(|cand| !cand.is_remote())
        .is_some_and(|local| !local.warm_repo);

    if params.mode == AutoMode::Omitted {
        let peer_wants_os = soft_os.is_some_and(|os| {
            !params.local_os.eq_ignore_ascii_case(os)
                && candidates
                    .iter()
                    .any(|cand| cand.is_remote() && cand.status.os.eq_ignore_ascii_case(os))
        });
        let peer_has_uncloned_repo = local_missing_repo
            && candidates
                .iter()
                .any(|cand| cand.is_remote() && cand.warm_repo);
        let prefers_remote_shed = params.execution_policy
            == Some(ProjectExecutionPolicy::ShedPreferred)
            && candidates
                .iter()
                .any(|cand| cand.is_remote() && cand.status.is_healthy_shed_for_org(params.org_id));
        let local_idx = candidates.iter().position(|cand| !cand.is_remote());
        if let Some(idx) = local_idx {
            if let Some(local) = candidates.get(idx) {
                let local_relevant_pressure = if params.req.read_only {
                    local
                        .status
                        .pressure
                        .memory
                        .max(local.status.pressure.cpu)
                        .max(local.status.pressure.io)
                } else {
                    local.status.pressure.max_level()
                };
                let local_idle = local.effective_active() == 0
                    && local.status.builds_in_use == 0
                    && local_relevant_pressure == PressureLevel::None;
                let best_remote_chain = candidates
                    .iter()
                    .filter(|cand| cand.is_remote())
                    .map(|cand| cand.picked.chain_index)
                    .min();
                let local_has_best_cli = best_remote_chain
                    .is_none_or(|remote_idx| local.picked.chain_index <= remote_idx);
                if local_idle
                    && local_has_best_cli
                    && !peer_wants_os
                    && !peer_has_uncloned_repo
                    && !prefers_remote_shed
                {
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
        read_only: params.req.read_only,
        inferred_os: soft_os,
        prefers_browser_home: params
            .inferred_caps
            .iter()
            .any(|cap| matches!(*cap, "browser" | "vault")),
        local_missing_repo,
        execution_policy: params.execution_policy,
        org_id: params.org_id.map(str::to_owned),
        target_repo_uncloned: params.target_repo_uncloned,
        target_repo_has_remote_url: params.target_repo_has_remote_url,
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
    core.servers()
        .all_links()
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
                && matches!(worker.status, AgentStatus::Working | AgentStatus::Starting)
        })
        .count() as u32
}

fn validate_explicit_remote(
    core: &Core,
    link: &StoredLink,
    request: &PlaceRequest<'_>,
) -> Result<(), PlaceError> {
    match core.hosts().machines.get(&link.id) {
        Some(status) => {
            if status.is_shed_draining() {
                return Err(PlaceError::Other(format!(
                    "{} is an Org Shed that is currently draining or in standby and cannot accept new work",
                    link.name
                )));
            }
            if request.execution_policy == Some(ProjectExecutionPolicy::ShedOnly)
                && !status.is_healthy_shed_for_org(request.org_id)
            {
                return Err(PlaceError::Other(format!(
                    "Project execution policy is shed_only; {} is not a healthy Org Shed for this org",
                    link.name
                )));
            }
        }
        None if request.execution_policy == Some(ProjectExecutionPolicy::ShedOnly) => {
            return Err(PlaceError::Other(format!(
                "Project execution policy is shed_only; {} has not reported healthy Org Shed status yet",
                link.name
            )));
        }
        None => {}
    }
    Ok(())
}

/// Resolves an `agent_spawn` `host` parameter (or omitted `host` when peers are connected):
/// an explicit linked host name/key, `"auto"`, `"this"`/`"local"`, or an OS/arch/capability/tool
/// selector such as `"linux"`, `"linux/x86_64"`, `"macos"`, `"gpu"`, or `"docker"`.
///
/// Reserves an in-flight dispatch slot (30 s TTL) on the chosen host before returning so
/// concurrent spawns in the same turn spread across peers instead of dogpiling.
pub(crate) fn resolve(core: &Arc<Core>, request: PlaceRequest<'_>) -> Result<Target, PlaceError> {
    let trimmed = request.host.trim();
    let reserved_word = trimmed.eq_ignore_ascii_case("auto")
        || trimmed.eq_ignore_ascii_case("this")
        || trimmed.eq_ignore_ascii_case("local");
    if !reserved_word {
        if let Ok(link) = super::find(core, trimmed) {
            validate_explicit_remote(core, &link, &request)?;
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
                validate_explicit_remote(core, &link, &request)?;
                let guard = PendingDispatches::reserve(core, &link.id);
                Ok(Target::ExplicitRemote {
                    link,
                    _guard: guard,
                })
            }
            Err(why) => Err(PlaceError::Other(format!(
                "{why}. You can also pass \"auto\" or a selector like \"linux\", \"linux/x86_64\", \"macos\", \"gpu\", or \"docker\""
            ))),
        };
    };
    let mut req = match selector {
        Selector::Local => {
            let local_status = status_here(core);
            if local_status.is_shed_draining() {
                return Err(PlaceError::Other(
                    "this Org Shed is currently draining or in standby and cannot accept new work"
                        .into(),
                ));
            }
            if request.execution_policy == Some(ProjectExecutionPolicy::ShedOnly)
                && !local_status.is_healthy_shed_for_org(request.org_id)
            {
                return Err(PlaceError::Other(
                    "Project execution policy is shed_only and does not allow local execution on a non-Shed host"
                        .into(),
                ));
            }
            if request.target_repo_uncloned {
                let repo_label = request.repo_alias.unwrap_or("target repo");
                return Err(PlaceError::Other(format!(
                    "Repository \"{repo_label}\" is not cloned locally on this host; omit host or pass host: \"auto\" to route to a peer or Org Shed"
                )));
            }
            let guard = PendingDispatches::reserve(core, LOCAL_KEY);
            return Ok(Target::PlacedLocal {
                placed_because: "explicit local host".into(),
                _guard: guard,
            });
        }
        Selector::Auto => Requirements::default(),
        Selector::Match(req) => req,
    };
    req.read_only = request.read_only;
    req.require_warm_repo = request.read_only
        && !request.target_repo_uncloned
        && (crate::git::is_git_repo(request.cwd) || request.repo_identity.is_some());
    let has_mesh_browser_home = super::browser_mesh::active(core).is_some();
    let inferred_caps = infer_interactive_caps(request.prompt, request.title);
    for cap in &inferred_caps {
        match *cap {
            "browser" | "vault" => {
                if !has_mesh_browser_home {
                    req.needs_any_browser = true;
                }
            }
            other => {
                if !req.capabilities.iter().any(|seen| seen == other) {
                    req.capabilities.push(other.to_owned());
                }
            }
        }
    }
    let inferred_os = infer_os_affinity(request.prompt, request.title);
    let workspace_checks = crate::tasks::config::load_workspace_checks(request.cwd);
    let heavy_build = infer_heavy_build_with_profile(
        request.prompt,
        request.title,
        request.plan.role.as_deref(),
        workspace_checks.compute_profile.as_ref(),
    );

    let cwd_str = request.cwd.to_string_lossy();
    let local_has_repo = !request.target_repo_uncloned
        && (request.repo_identity.is_none() || crate::git::is_git_repo(request.cwd));
    let identity = request
        .repo_identity
        .map(str::to_owned)
        .or_else(|| crate::git::remote::project_identity(&cwd_str))
        .or_else(|| {
            super::code::project_for_cwd(core, request.cwd).and_then(|project| project.identity)
        });
    let root_commit = if request.repo_identity.is_some() {
        None
    } else {
        crate::git::remote::root_commit(&cwd_str)
    };

    // Lock around candidate reading + reservation so parallel bursts in one turn never dogpile.
    let _burst = core.hosts().placement_lock.locked();
    let local_status = status_here(core);
    let local_pressure = if request.read_only {
        local_status
            .pressure
            .memory
            .max(local_status.pressure.cpu)
            .max(local_status.pressure.io)
    } else {
        local_status.pressure.max_level()
    };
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
        warm_repo: local_has_repo,
        active_load: local_workers,
        pending: local_pending,
    });

    for link in core.servers().all_links() {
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
        let warm_repo = core.hosts().copies.has_attached_repo(
            &link.id,
            request.project_identity,
            identity.as_deref(),
            root_commit.as_deref(),
            request.repo_alias,
        );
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
            execution_policy: request.execution_policy,
            org_id: request.org_id,
            target_repo_uncloned: request.target_repo_uncloned,
            target_repo_has_remote_url: request.target_repo_has_remote_url,
            repo_alias: request.repo_alias,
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
#[path = "place_tests.rs"]
mod tests;
