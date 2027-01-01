//! Read-only host readiness checks (`sikemux host doctor`), live post-install smoke checks
//! (`--smoke`), and strictly opt-in always-on Linux host tuning (`--tune`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sikemux_process::command::Stdio;
use sikemux_process::machine;
use sikemux_view::tailscale::TailscaleState;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

#[cfg(target_os = "linux")]
const MIN_INOTIFY_WATCHES: u64 = 524_288;
#[cfg(target_os = "linux")]
const MIN_INOTIFY_INSTANCES: u64 = 512;
#[cfg(target_os = "linux")]
const TUNED_INOTIFY_INSTANCES: u64 = 1_024;
#[cfg(target_os = "linux")]
const MIN_MAX_MAP_COUNT: u64 = 1_048_576;

const TMPFS_FAIL_FREE_BYTES: u64 = GIB;
const TMPFS_WARN_FREE_BYTES: u64 = 2 * GIB;
const DISK_FAIL_FREE_BYTES: u64 = 2 * GIB;
const DISK_WARN_FREE_BYTES: u64 = 10 * GIB;

const TAILSCALE_EXPIRY_WARN_DAYS: i64 = 14;
const CMD_TIMEOUT: Duration = Duration::from_secs(2);

pub const SYSCTL_DROPIN_PATH: &str = "/etc/sysctl.d/90-sikemux-host.conf";

#[cfg(target_os = "linux")]
const SLEEP_TARGETS: [&str; 4] = [
    "sleep.target",
    "suspend.target",
    "hibernate.target",
    "hybrid-sleep.target",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
    Skip,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorCheck {
    pub id: String,
    pub category: String,
    pub label: String,
    pub status: CheckStatus,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedCli {
    pub name: String,
    pub kind: String,
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportSummary {
    pub ok: usize,
    pub warn: usize,
    pub fail: usize,
    pub skip: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorReport {
    pub host: String,
    pub os: String,
    pub arch: String,
    pub is_laptop: bool,
    pub mode: String,
    pub checks: Vec<DoctorCheck>,
    pub clis: Vec<DetectedCli>,
    pub summary: ReportSummary,
}

impl DoctorReport {
    pub fn from_parts(mode: &str, checks: Vec<DoctorCheck>, clis: Vec<DetectedCli>) -> Self {
        let mut summary = ReportSummary::default();
        for check in &checks {
            match check.status {
                CheckStatus::Ok => summary.ok += 1,
                CheckStatus::Warn => summary.warn += 1,
                CheckStatus::Fail => summary.fail += 1,
                CheckStatus::Skip => summary.skip += 1,
            }
        }
        let host = crate::server::host::info().name;
        let about = machine::about();
        Self {
            host,
            os: about.system,
            arch: machine::native_arch().to_owned(),
            is_laptop: machine::is_laptop(),
            mode: mode.to_owned(),
            checks,
            clis,
            summary,
        }
    }
}

/// Optional live daemon/mesh facts supplied by `sikemux-host` when probing a running core.
#[derive(Clone, Debug, Default)]
pub struct RuntimeFacts {
    pub core_check: Option<DoctorCheck>,
    pub browser_mesh_check: Option<DoctorCheck>,
    pub browser_self_test_check: Option<DoctorCheck>,
}

/// Runs the full read-only host readiness audit.
pub async fn run_doctor(runtime: RuntimeFacts) -> DoctorReport {
    let (tailscale, clock, clis, sandbox) = tokio::join!(
        check_tailscale(),
        check_clock_sync(),
        probe_clis(false),
        sikemux_base::runtime::spawn_blocking(check_sandbox),
    );
    let sandbox = sandbox.unwrap_or_else(|error| DoctorCheck {
        id: "sandbox".into(),
        category: "sandbox".into(),
        label: "Sandbox".into(),
        status: CheckStatus::Warn,
        summary: format!("probe interrupted: {error}"),
        detail: None,
        fix: None,
    });

    let mut checks = Vec::new();
    if let Some(core_check) = runtime.core_check {
        checks.push(core_check);
    }
    if let Some(browser_mesh_check) = runtime.browser_mesh_check {
        checks.push(browser_mesh_check);
    }
    if let Some(browser_self_test_check) = runtime.browser_self_test_check {
        checks.push(browser_self_test_check);
    }

    #[cfg(target_os = "linux")]
    {
        checks.extend(check_linux_sysctls());
    }

    checks.push(sandbox);

    #[cfg(target_os = "linux")]
    {
        checks.push(check_linux_sleep_policy().await);
    }

    checks.push(tailscale);
    checks.push(clock);
    checks.push(check_tmp_storage());
    checks.push(check_disk_and_reflink());
    checks.push(summarize_clis(&clis));

    DoctorReport::from_parts("doctor", checks, clis)
}

/// Runs the crisp 5-check live post-install smoke verification (host daemon, CLIs, sandbox,
/// Tailscale, browser mesh).
pub async fn run_smoke(runtime: RuntimeFacts) -> DoctorReport {
    let (tailscale, clis, sandbox) = tokio::join!(
        check_tailscale(),
        probe_clis(true),
        sikemux_base::runtime::spawn_blocking(check_sandbox),
    );
    let sandbox = sandbox.unwrap_or_else(|error| DoctorCheck {
        id: "sandbox".into(),
        category: "sandbox".into(),
        label: "Sandbox".into(),
        status: CheckStatus::Warn,
        summary: format!("probe interrupted: {error}"),
        detail: None,
        fix: None,
    });

    let mut checks = vec![
        runtime.core_check.unwrap_or_else(|| DoctorCheck {
            id: "core_daemon".into(),
            category: "runtime".into(),
            label: "Host daemon".into(),
            status: CheckStatus::Fail,
            summary: "not running".into(),
            detail: None,
            fix: Some("run `sikemux start` or `sikemux enable`".into()),
        }),
        summarize_clis(&clis),
        sandbox,
        tailscale,
        runtime.browser_mesh_check.unwrap_or_else(|| DoctorCheck {
            id: "browser_mesh".into(),
            category: "runtime".into(),
            label: "Browser mesh".into(),
            status: CheckStatus::Skip,
            summary: "core not running".into(),
            detail: None,
            fix: Some("start and sign in this host to connect to a Browser Home".into()),
        }),
    ];
    if let Some(browser_self_test_check) = runtime.browser_self_test_check {
        checks.push(browser_self_test_check);
    }

    DoctorReport::from_parts("smoke", checks, clis)
}

/// Runs a live offline smoke test of `sikemux-browserd` (sandbox + private Xvfb + WebKitGTK
/// navigation, JS evaluation, and PNG screenshot capture).
pub async fn run_browser_self_test() -> DoctorCheck {
    if !cfg!(target_os = "linux") {
        return DoctorCheck {
            id: "headless_browser_self_test".into(),
            category: "browser".into(),
            label: "Headless browser".into(),
            status: CheckStatus::Skip,
            summary: "standalone headless browser is Linux-only".into(),
            detail: None,
            fix: None,
        };
    }

    let binary = crate::server::headless_browser::resolve_binary_path();
    let xvfb = crate::server::headless_browser::resolve_xvfb_path();

    if binary.is_none() {
        return DoctorCheck {
            id: "headless_browser_self_test".into(),
            category: "browser".into(),
            label: "Headless browser".into(),
            status: CheckStatus::Fail,
            summary: "sikemux-browserd is not installed".into(),
            detail: xvfb
                .as_ref()
                .map(|path| format!("Xvfb found at {}", path.display()))
                .or_else(|| Some("Xvfb is also missing".into())),
            fix: Some(
                "run `sikemux host browser install` (or `curl -fsSL https://sikemux.com/install | sh -s -- --host --browser`)"
                    .into(),
            ),
        };
    }

    if xvfb.is_none() {
        return DoctorCheck {
            id: "headless_browser_self_test".into(),
            category: "browser".into(),
            label: "Headless browser".into(),
            status: CheckStatus::Fail,
            summary: "Xvfb is not installed".into(),
            detail: binary.map(|path| format!("sikemux-browserd found at {}", path.display())),
            fix: Some(
                "run `sikemux host browser install` or install `xvfb` (`apt install xvfb` / `pacman -S xorg-server-xvfb`)"
                    .into(),
            ),
        };
    }

    match crate::server::headless_browser::run_self_test().await {
        Ok(report) => {
            let elapsed_ms = report
                .get("elapsedMs")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let shot_bytes = report
                .get("screenshotBytes")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let title = report
                .get("stateTitle")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("browserd-ok");
            let detail = report
                .get("binaryPath")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            DoctorCheck {
                id: "headless_browser_self_test".into(),
                category: "browser".into(),
                label: "Headless browser".into(),
                status: CheckStatus::Ok,
                summary: format!(
                    "self-test passed in {:.2}s (title: {title}, screenshot: {:.1} KB)",
                    elapsed_ms as f64 / 1000.0,
                    shot_bytes as f64 / 1024.0
                ),
                detail,
                fix: None,
            }
        }
        Err(error) => {
            let fix = if error.contains("userns") || error.contains("CLONE_NEWUSER") {
                "allow unprivileged user namespaces for bubblewrap, or inside an isolated container set `SIKEMUX_BROWSER_ALLOW_CONTAINER_NO_USERNS=1`"
            } else {
                "verify `xvfb`, `libwebkit2gtk-4.1`, and fonts are installed (`sikemux host browser install`)"
            };
            DoctorCheck {
                id: "headless_browser_self_test".into(),
                category: "browser".into(),
                label: "Headless browser".into(),
                status: CheckStatus::Fail,
                summary: "self-test failed".into(),
                detail: Some(error),
                fix: Some(fix.into()),
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn read_sysctl_u64(path: &str) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(target_os = "linux")]
fn check_linux_sysctls() -> Vec<DoctorCheck> {
    let specs: [(&str, &str, &str, u64, &str); 3] = [
        (
            "inotify_watches",
            "inotify watches",
            "/proc/sys/fs/inotify/max_user_watches",
            MIN_INOTIFY_WATCHES,
            "fs.inotify.max_user_watches",
        ),
        (
            "inotify_instances",
            "inotify instances",
            "/proc/sys/fs/inotify/max_user_instances",
            MIN_INOTIFY_INSTANCES,
            "fs.inotify.max_user_instances",
        ),
        (
            "vm_max_map_count",
            "vm.max_map_count",
            "/proc/sys/vm/max_map_count",
            MIN_MAX_MAP_COUNT,
            "vm.max_map_count",
        ),
    ];

    specs
        .into_iter()
        .map(
            |(id, label, path, min_recommended, key)| match read_sysctl_u64(path) {
                Some(value) if value >= min_recommended => DoctorCheck {
                    id: id.into(),
                    category: "kernel".into(),
                    label: label.into(),
                    status: CheckStatus::Ok,
                    summary: format!("{value} (>= {min_recommended})"),
                    detail: None,
                    fix: None,
                },
                Some(value) => DoctorCheck {
                    id: id.into(),
                    category: "kernel".into(),
                    label: label.into(),
                    status: CheckStatus::Warn,
                    summary: format!("{value} (recommended >= {min_recommended})"),
                    detail: Some(format!(
                        "low {key} can break file watchers or large agent toolchains"
                    )),
                    fix: Some(
                        "run `sikemux host doctor --tune` to raise kernel limits safely".into(),
                    ),
                },
                None => DoctorCheck {
                    id: id.into(),
                    category: "kernel".into(),
                    label: label.into(),
                    status: CheckStatus::Skip,
                    summary: format!("could not read {path}"),
                    detail: None,
                    fix: None,
                },
            },
        )
        .collect()
}

fn check_sandbox() -> DoctorCheck {
    let cap = sikemux_sandbox::probe_capability();
    #[cfg(target_os = "linux")]
    let apparmor_restricted =
        read_sysctl_u64("/proc/sys/kernel/apparmor_restrict_unprivileged_userns") == Some(1);
    #[cfg(not(target_os = "linux"))]
    let apparmor_restricted = false;

    if cap.available {
        let summary = if cap.detail.is_empty() {
            "ready".to_owned()
        } else {
            format!("ready ({})", cap.detail)
        };
        let detail = apparmor_restricted.then(|| {
            "AppArmor restricts unprivileged user namespaces, but the sandbox probe passed".into()
        });
        return DoctorCheck {
            id: "sandbox".into(),
            category: "sandbox".into(),
            label: "Sandbox".into(),
            status: CheckStatus::Ok,
            summary,
            detail,
            fix: None,
        };
    }

    let fix = if cfg!(target_os = "linux") && apparmor_restricted {
        Some(
            "AppArmor restricts unprivileged userns; add a targeted `/etc/apparmor.d/bwrap` profile allowing `userns` rather than disabling AppArmor globally"
                .into(),
        )
    } else if cfg!(target_os = "linux") && cap.detail.to_ascii_lowercase().contains("bwrap") {
        Some("install bubblewrap (`apt install bubblewrap` or `pacman -S bubblewrap`)".into())
    } else if cfg!(target_os = "linux") {
        Some(
            "ensure `bubblewrap` is installed and unprivileged user namespaces are allowed for bwrap"
                .into(),
        )
    } else {
        None
    };

    DoctorCheck {
        id: "sandbox".into(),
        category: "sandbox".into(),
        label: "Sandbox".into(),
        status: CheckStatus::Warn,
        summary: if cap.detail.is_empty() {
            "unavailable".into()
        } else {
            cap.detail
        },
        detail: None,
        fix,
    }
}

#[cfg(target_os = "linux")]
struct LinuxPowerState {
    systemd_running: bool,
    unmasked_sleep_targets: Vec<String>,
    linger_enabled: Option<bool>,
    lid_switch: Option<String>,
    idle_action: Option<String>,
    sleep_block_inhibitors: Vec<String>,
    lid_block_inhibitors: Vec<String>,
    is_laptop: bool,
}

#[cfg(target_os = "linux")]
async fn inspect_linux_power() -> LinuxPowerState {
    let systemd_running = Path::new("/run/systemd/system").is_dir();
    let is_laptop = machine::is_laptop();
    let mut unmasked_sleep_targets = Vec::new();
    let mut linger_enabled = None;
    let mut sleep_block_inhibitors = Vec::new();
    let mut lid_block_inhibitors = Vec::new();

    if systemd_running {
        if let Some(output) = run_command_stdout(
            "systemctl",
            &[
                "is-enabled",
                SLEEP_TARGETS[0],
                SLEEP_TARGETS[1],
                SLEEP_TARGETS[2],
                SLEEP_TARGETS[3],
            ],
        )
        .await
        {
            for (target, line) in SLEEP_TARGETS.iter().zip(output.lines()) {
                let state = line.trim();
                if !state.is_empty() && state != "masked" && state != "masked-runtime" {
                    unmasked_sleep_targets.push((*target).to_owned());
                }
            }
        }
        let user = current_username();
        if let Some(user) = user.as_deref() {
            if let Some(output) =
                run_command_stdout("loginctl", &["show-user", user, "-p", "Linger", "--value"])
                    .await
            {
                let trimmed = output.trim();
                if trimmed == "yes" {
                    linger_enabled = Some(true);
                } else if trimmed == "no" {
                    linger_enabled = Some(false);
                }
            }
        }
        let (sleep_inh, lid_inh) = read_systemd_block_inhibitors().await;
        sleep_block_inhibitors = sleep_inh;
        lid_block_inhibitors = lid_inh;
    }

    let (lid_switch, idle_action) = read_logind_power_settings();

    LinuxPowerState {
        systemd_running,
        unmasked_sleep_targets,
        linger_enabled,
        lid_switch,
        idle_action,
        sleep_block_inhibitors,
        lid_block_inhibitors,
        is_laptop,
    }
}

#[cfg(target_os = "linux")]
async fn read_systemd_block_inhibitors() -> (Vec<String>, Vec<String>) {
    use serde_json::Value;
    let mut sleep_who = Vec::new();
    let mut lid_who = Vec::new();
    let Some(output) = run_command_stdout("systemd-inhibit", &["--list", "--json=short"]).await
    else {
        return (sleep_who, lid_who);
    };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&output) else {
        return (sleep_who, lid_who);
    };
    for item in items {
        if item.get("mode").and_then(Value::as_str) != Some("block") {
            continue;
        }
        let who = item
            .get("who")
            .and_then(Value::as_str)
            .unwrap_or("inhibitor")
            .trim()
            .to_owned();
        let what = item.get("what").and_then(Value::as_str).unwrap_or("");
        for token in what.split(':') {
            if token == "sleep" && !sleep_who.contains(&who) {
                sleep_who.push(who.clone());
            }
            if token == "handle-lid-switch" && !lid_who.contains(&who) {
                lid_who.push(who.clone());
            }
        }
    }
    (sleep_who, lid_who)
}

#[cfg(target_os = "linux")]
fn read_logind_power_settings() -> (Option<String>, Option<String>) {
    let mut files = vec![PathBuf::from("/etc/systemd/logind.conf")];
    if let Ok(entries) = std::fs::read_dir("/etc/systemd/logind.conf.d") {
        let mut dropins: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("conf"))
            .collect();
        dropins.sort();
        files.extend(dropins);
    }

    let mut lid_switch = None;
    let mut idle_action = None;
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            if key == "HandleLidSwitch" {
                lid_switch = Some(value.to_owned());
            } else if key == "IdleAction" {
                idle_action = Some(value.to_owned());
            }
        }
    }
    (lid_switch, idle_action)
}

#[cfg(target_os = "linux")]
async fn check_linux_sleep_policy() -> DoctorCheck {
    let state = inspect_linux_power().await;
    if !state.systemd_running {
        return DoctorCheck {
            id: "sleep_policy".into(),
            category: "power".into(),
            label: "Sleep / linger".into(),
            status: CheckStatus::Skip,
            summary: "systemd not active (container or non-systemd init)".into(),
            detail: None,
            fix: None,
        };
    }

    let mut risks = Vec::new();
    let mut ok_notes = Vec::new();

    if state.linger_enabled == Some(true) {
        ok_notes.push("linger on".to_owned());
    } else if state.linger_enabled == Some(false) {
        risks.push("systemd linger off (user service stops on logout)".to_owned());
    }

    if state.is_laptop {
        let lid_inhibited = !state.lid_block_inhibitors.is_empty();
        let sleep_inhibited = !state.sleep_block_inhibitors.is_empty();
        let lid_safe = state
            .lid_switch
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("ignore"))
            || state.unmasked_sleep_targets.is_empty()
            || (lid_inhibited && sleep_inhibited);
        if lid_safe {
            if lid_inhibited && sleep_inhibited {
                ok_notes.push(format!(
                    "sleep & lid-switch inhibited ({})",
                    state.lid_block_inhibitors.join(", ")
                ));
            } else {
                ok_notes.push("lid/sleep guarded".to_owned());
            }
        } else {
            risks.push(format!(
                "laptop lid/idle may suspend active agents (HandleLidSwitch={})",
                state.lid_switch.as_deref().unwrap_or("default")
            ));
        }
    } else if state.unmasked_sleep_targets.is_empty() {
        ok_notes.push("sleep targets masked".to_owned());
    } else if !state.sleep_block_inhibitors.is_empty() {
        ok_notes.push(format!(
            "sleep inhibited ({})",
            state.sleep_block_inhibitors.join(", ")
        ));
    } else {
        risks.push(format!(
            "sleep targets unmasked ({})",
            state.unmasked_sleep_targets.join(", ")
        ));
    }

    if let Some(idle) = state.idle_action.as_deref() {
        if !idle.eq_ignore_ascii_case("ignore") {
            risks.push(format!("IdleAction={idle}"));
        }
    }

    if risks.is_empty() {
        DoctorCheck {
            id: "sleep_policy".into(),
            category: "power".into(),
            label: "Sleep / linger".into(),
            status: CheckStatus::Ok,
            summary: if ok_notes.is_empty() {
                "always-on ready".into()
            } else {
                ok_notes.join(" · ")
            },
            detail: None,
            fix: None,
        }
    } else {
        let fix = if state.is_laptop {
            if state.linger_enabled == Some(false) {
                "run `loginctl enable-linger` and set `HandleLidSwitch=ignore` (or a `systemd-inhibit` lock) if used as an always-on host"
            } else {
                "set `HandleLidSwitch=ignore` in `/etc/systemd/logind.conf.d/` (or hold a `systemd-inhibit --what=sleep:handle-lid-switch` lock) if used as an always-on host"
            }
        } else {
            "run `sikemux host doctor --tune` to mask sleep targets and enable linger"
        };
        DoctorCheck {
            id: "sleep_policy".into(),
            category: "power".into(),
            label: "Sleep / linger".into(),
            status: CheckStatus::Warn,
            summary: risks.join("; "),
            detail: (!ok_notes.is_empty()).then(|| ok_notes.join(" · ")),
            fix: Some(fix.into()),
        }
    }
}

async fn check_tailscale() -> DoctorCheck {
    let snapshot = crate::server::tailscale::probe_local().await;
    match snapshot.state {
        TailscaleState::NotFound => DoctorCheck {
            id: "tailscale".into(),
            category: "network".into(),
            label: "Tailscale".into(),
            status: CheckStatus::Skip,
            summary: "not installed or tailscaled not running".into(),
            detail: Some("optional — enables direct tailnet routing and Tailnet-only lock".into()),
            fix: None,
        },
        TailscaleState::SignedOut => DoctorCheck {
            id: "tailscale".into(),
            category: "network".into(),
            label: "Tailscale".into(),
            status: CheckStatus::Warn,
            summary: "installed, signed out or stopped".into(),
            detail: None,
            fix: Some("run `sudo tailscale up` to connect this host to your tailnet".into()),
        },
        TailscaleState::Connected => {
            let online_peers = snapshot.peers.iter().filter(|peer| peer.online).count();
            let total_peers = snapshot.peers.len();
            let mut parts = vec!["connected".to_owned()];
            if let Some(tailnet) = snapshot
                .tailnet
                .as_deref()
                .filter(|name| !name.contains('@'))
            {
                parts.push(tailnet.to_owned());
            }
            parts.push(format!("{online_peers}/{total_peers} peers online"));

            if snapshot.self_key_expired {
                return DoctorCheck {
                    id: "tailscale".into(),
                    category: "network".into(),
                    label: "Tailscale".into(),
                    status: CheckStatus::Fail,
                    summary: format!("{} · node key expired", parts.join(" · ")),
                    detail: None,
                    fix: Some(
                        "run `sudo tailscale up` and disable key expiry in Tailscale admin for always-on hosts"
                            .into(),
                    ),
                };
            }

            let mut status = CheckStatus::Ok;
            let mut detail = Some("key expiry disabled".to_owned());
            let mut fix = None;

            if let Some(raw_expiry) = snapshot.self_key_expiry.as_deref() {
                if let Ok(expiry) = OffsetDateTime::parse(raw_expiry, &Rfc3339) {
                    let now = OffsetDateTime::now_utc();
                    let remaining = expiry - now;
                    let days = remaining.whole_days();
                    let date_label = raw_expiry.get(..10).unwrap_or(raw_expiry);
                    if remaining.is_negative() {
                        status = CheckStatus::Fail;
                        detail = Some(format!("node key expired on {date_label}"));
                        fix = Some(
                            "run `sudo tailscale up` and disable key expiry in Tailscale admin"
                                .into(),
                        );
                    } else if days <= TAILSCALE_EXPIRY_WARN_DAYS {
                        status = CheckStatus::Warn;
                        detail = Some(format!("node key expires in {days}d ({date_label})"));
                        fix = Some(
                            "disable key expiry for this host in Tailscale admin so unattended agents never lose reachability"
                                .into(),
                        );
                    } else {
                        detail = Some(format!("key expires {date_label} ({days}d)"));
                    }
                } else {
                    detail = Some(format!("key expiry set ({raw_expiry})"));
                }
            }

            DoctorCheck {
                id: "tailscale".into(),
                category: "network".into(),
                label: "Tailscale".into(),
                status,
                summary: parts.join(" · "),
                detail,
                fix,
            }
        }
    }
}

async fn check_clock_sync() -> DoctorCheck {
    #[cfg(target_os = "linux")]
    {
        if let Some(output) = run_command_stdout(
            "timedatectl",
            &["show", "-p", "NTPSynchronized", "-p", "NTP"],
        )
        .await
        {
            let mut synced = None;
            let mut ntp_enabled = None;
            for line in output.lines() {
                if let Some(value) = line.strip_prefix("NTPSynchronized=") {
                    synced = Some(value.trim() == "yes");
                } else if let Some(value) = line.strip_prefix("NTP=") {
                    ntp_enabled = Some(value.trim() == "yes");
                }
            }
            if let Some(is_synced) = synced {
                if is_synced {
                    return DoctorCheck {
                        id: "clock_sync".into(),
                        category: "network".into(),
                        label: "Clock / NTP".into(),
                        status: CheckStatus::Ok,
                        summary: "NTP synchronized".into(),
                        detail: None,
                        fix: None,
                    };
                }
                let summary = match ntp_enabled {
                    Some(false) => "NTP disabled (clock unsynchronized)".into(),
                    _ => "system clock not NTP-synchronized".into(),
                };
                return DoctorCheck {
                    id: "clock_sync".into(),
                    category: "network".into(),
                    label: "Clock / NTP".into(),
                    status: CheckStatus::Warn,
                    summary,
                    detail: Some(
                        "clock skew breaks TLS verification and short-lived OAuth tokens".into(),
                    ),
                    fix: Some("run `sudo timedatectl set-ntp true` or enable chronyd".into()),
                };
            }
        }

        if let Some(output) = run_command_stdout("chronyc", &["tracking"]).await {
            if let Some(line) = output
                .lines()
                .find(|line| line.trim_start().starts_with("System time"))
            {
                let value = line
                    .split_once(':')
                    .map_or(line.trim(), |(_, rest)| rest.trim());
                let offset_secs = value
                    .split_whitespace()
                    .next()
                    .and_then(|num| num.parse::<f64>().ok());
                let status = match offset_secs {
                    Some(secs) if secs.abs() > 5.0 => CheckStatus::Warn,
                    _ => CheckStatus::Ok,
                };
                return DoctorCheck {
                    id: "clock_sync".into(),
                    category: "network".into(),
                    label: "Clock / NTP".into(),
                    status,
                    summary: format!("chrony ({value})"),
                    detail: None,
                    fix: (status != CheckStatus::Ok)
                        .then(|| "check `chronyc sources` and restore NTP sync".into()),
                };
            }
        }

        DoctorCheck {
            id: "clock_sync".into(),
            category: "network".into(),
            label: "Clock / NTP".into(),
            status: CheckStatus::Skip,
            summary: "timedatectl/chronyc unavailable".into(),
            detail: None,
            fix: None,
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(output) = run_command_stdout("sntp", &["-t", "1", "time.apple.com"]).await {
            let first = output.lines().next().unwrap_or("").trim();
            if !first.is_empty() {
                return DoctorCheck {
                    id: "clock_sync".into(),
                    category: "network".into(),
                    label: "Clock / NTP".into(),
                    status: CheckStatus::Ok,
                    summary: "reachable (time.apple.com)".into(),
                    detail: Some(clip(first, 64)),
                    fix: None,
                };
            }
        }
        DoctorCheck {
            id: "clock_sync".into(),
            category: "network".into(),
            label: "Clock / NTP".into(),
            status: CheckStatus::Skip,
            summary: "skipped (macOS managed time)".into(),
            detail: None,
            fix: None,
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        DoctorCheck {
            id: "clock_sync".into(),
            category: "network".into(),
            label: "Clock / NTP".into(),
            status: CheckStatus::Skip,
            summary: "NTP check unsupported on this OS".into(),
            detail: None,
            fix: None,
        }
    }
}

fn check_tmp_storage() -> DoctorCheck {
    let tmp = std::env::temp_dir();
    let probe_path = if cfg!(unix) {
        Path::new("/tmp")
    } else {
        tmp.as_path()
    };
    let in_memory = machine::tmp_in_memory();
    let var_tmp_disk = machine::var_tmp_on_disk();
    let Some(disk) = machine::disk(probe_path) else {
        return DoctorCheck {
            id: "tmp_storage".into(),
            category: "storage".into(),
            label: "/tmp storage".into(),
            status: CheckStatus::Skip,
            summary: format!("could not stat {}", probe_path.display()),
            detail: None,
            fix: None,
        };
    };

    let free = disk.free();
    let kind = if in_memory { "tmpfs (RAM)" } else { "disk" };
    let summary = format!(
        "{kind} · {} free of {}",
        format_bytes(free),
        format_bytes(disk.total)
    );

    if free < TMPFS_FAIL_FREE_BYTES {
        DoctorCheck {
            id: "tmp_storage".into(),
            category: "storage".into(),
            label: "/tmp storage".into(),
            status: CheckStatus::Fail,
            summary,
            detail: Some("less than 1 GB free in /tmp; builds and agent tools will fail".into()),
            fix: Some(if var_tmp_disk {
                "clear stale files in /tmp or export `TMPDIR=/var/tmp` (disk-backed)".into()
            } else {
                "clear stale files in /tmp or increase /tmp capacity".into()
            }),
        }
    } else if free < TMPFS_WARN_FREE_BYTES {
        DoctorCheck {
            id: "tmp_storage".into(),
            category: "storage".into(),
            label: "/tmp storage".into(),
            status: CheckStatus::Warn,
            summary,
            detail: Some("tight /tmp headroom can fail parallel Cargo/Node builds".into()),
            fix: Some(if in_memory && var_tmp_disk {
                "export `TMPDIR=/var/tmp` for heavy builds or grow `/tmp` tmpfs".into()
            } else {
                "free space in /tmp".into()
            }),
        }
    } else {
        DoctorCheck {
            id: "tmp_storage".into(),
            category: "storage".into(),
            label: "/tmp storage".into(),
            status: CheckStatus::Ok,
            summary,
            detail: (in_memory && var_tmp_disk)
                .then(|| "/var/tmp is disk-backed for large build artifacts".into()),
            fix: None,
        }
    }
}

fn check_disk_and_reflink() -> DoctorCheck {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .unwrap_or_else(|| PathBuf::from("."));

    let Some(disk) = machine::disk(&home) else {
        return DoctorCheck {
            id: "disk_reflink".into(),
            category: "storage".into(),
            label: "Disk & CoW".into(),
            status: CheckStatus::Skip,
            summary: format!("could not stat {}", home.display()),
            detail: None,
            fix: None,
        };
    };

    let free = disk.free();
    let fs_kind = filesystem_type(&home);
    let reflink = probe_reflink(&home);

    let reflink_label = match reflink {
        Some(true) => "CoW reflinks supported",
        Some(false) => "no CoW reflinks",
        None => "reflink probe skipped",
    };

    let summary = match fs_kind.as_deref() {
        Some(fs) => format!("{fs} · {} free · {reflink_label}", format_bytes(free)),
        None => format!("{} free · {reflink_label}", format_bytes(free)),
    };

    let reflink_detail = (reflink == Some(false)).then(|| {
        "worktree warm-clones fall back to symlinks/copies; Btrfs, XFS (reflink=1), or APFS enables instant O(1) clones"
            .to_owned()
    });

    if free < DISK_FAIL_FREE_BYTES {
        DoctorCheck {
            id: "disk_reflink".into(),
            category: "storage".into(),
            label: "Disk & CoW".into(),
            status: CheckStatus::Fail,
            summary,
            detail: Some("critically low free disk space (< 2 GB)".into()),
            fix: Some(
                "free disk space or run `sikemux prune-target` on stale Cargo targets".into(),
            ),
        }
    } else if free < DISK_WARN_FREE_BYTES {
        DoctorCheck {
            id: "disk_reflink".into(),
            category: "storage".into(),
            label: "Disk & CoW".into(),
            status: CheckStatus::Warn,
            summary,
            detail: Some("under 10 GB free; parallel agent worktrees may run out of space".into()),
            fix: Some("free disk space or prune stale build artifacts".into()),
        }
    } else {
        DoctorCheck {
            id: "disk_reflink".into(),
            category: "storage".into(),
            label: "Disk & CoW".into(),
            status: CheckStatus::Ok,
            summary,
            detail: reflink_detail,
            fix: None,
        }
    }
}

#[cfg(target_os = "linux")]
fn filesystem_type(path: &Path) -> Option<String> {
    let canonical = sikemux_process::files::real_path(path).unwrap_or_else(|_| path.to_path_buf());
    let target = canonical.to_string_lossy();
    let mounts = std::fs::read_to_string("/proc/self/mounts").ok()?;
    let mut best: Option<(usize, String)> = None;
    for line in mounts.lines() {
        let mut fields = line.split_whitespace().skip(1);
        let (Some(mount_point), Some(fs_type)) = (fields.next(), fields.next()) else {
            continue;
        };
        let matches = mount_point == target.as_ref()
            || mount_point == "/"
            || target
                .strip_prefix(mount_point)
                .is_some_and(|rest| rest.starts_with('/'));
        if matches
            && best
                .as_ref()
                .is_none_or(|(len, _)| mount_point.len() >= *len)
        {
            best = Some((mount_point.len(), fs_type.to_owned()));
        }
    }
    best.map(|(_, fs_type)| fs_type)
}

#[cfg(target_os = "macos")]
fn filesystem_type(path: &Path) -> Option<String> {
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::zeroed();
    // SAFETY: `c_path` is NUL-terminated and `stat` is a writable `statfs`.
    if unsafe { libc::statfs(c_path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: initialized by `statfs` returning 0.
    let stat = unsafe { stat.assume_init() };
    // SAFETY: `f_fstypename` is a NUL-terminated C string from the kernel.
    let name = unsafe { CStr::from_ptr(stat.f_fstypename.as_ptr()) };
    name.to_str().ok().map(str::to_owned)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn filesystem_type(_path: &Path) -> Option<String> {
    None
}

#[cfg(target_os = "linux")]
fn probe_reflink(dir: &Path) -> Option<bool> {
    use std::fs::{self, File};
    use std::io::Write;
    use std::os::fd::AsRawFd;

    const FICLONE: libc::c_ulong = 0x4004_9409;

    let probe_dir = dir.join(".cache");
    let base = if probe_dir.is_dir() {
        probe_dir.as_path()
    } else {
        dir
    };
    let pid = std::process::id();
    let src_path = base.join(format!(".sikemux-doctor-reflink-src-{pid}"));
    let dst_path = base.join(format!(".sikemux-doctor-reflink-dst-{pid}"));

    let mut src = File::create(&src_path).ok()?;
    if src.write_all(b"x").is_err() {
        let _ = fs::remove_file(&src_path);
        return None;
    }
    drop(src);

    let result = (|| -> Option<bool> {
        let src_file = File::open(&src_path).ok()?;
        let dst_file = File::create(&dst_path).ok()?;
        // SAFETY: FICLONE takes the source fd by value on Linux filesystems.
        let status = unsafe { libc::ioctl(dst_file.as_raw_fd(), FICLONE, src_file.as_raw_fd()) };
        if status == 0 {
            Some(true)
        } else {
            let err = std::io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::EOPNOTSUPP | libc::EXDEV | libc::EINVAL | libc::ENOSYS) => Some(false),
                _ => None,
            }
        }
    })();

    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&dst_path);
    result
}

#[cfg(target_os = "macos")]
fn probe_reflink(dir: &Path) -> Option<bool> {
    use std::ffi::CString;
    use std::fs::{self, File};
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;

    extern "C" {
        fn clonefile(src: *const libc::c_char, dst: *const libc::c_char, flags: u32)
            -> libc::c_int;
    }

    let pid = std::process::id();
    let src_path = dir.join(format!(".sikemux-doctor-reflink-src-{pid}"));
    let dst_path = dir.join(format!(".sikemux-doctor-reflink-dst-{pid}"));
    let mut src = File::create(&src_path).ok()?;
    if src.write_all(b"x").is_err() {
        let _ = fs::remove_file(&src_path);
        return None;
    }
    drop(src);

    let result = (|| -> Option<bool> {
        let c_src = CString::new(src_path.as_os_str().as_bytes()).ok()?;
        let c_dst = CString::new(dst_path.as_os_str().as_bytes()).ok()?;
        // SAFETY: both paths are valid NUL-terminated C strings.
        let status = unsafe { clonefile(c_src.as_ptr(), c_dst.as_ptr(), 0) };
        if status == 0 {
            Some(true)
        } else {
            let err = std::io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::ENOTSUP | libc::EXDEV | libc::EINVAL) => Some(false),
                _ => None,
            }
        }
    })();

    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&dst_path);
    result
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn probe_reflink(_dir: &Path) -> Option<bool> {
    None
}

async fn probe_clis(smoke_only: bool) -> Vec<DetectedCli> {
    let mut specs: Vec<(&'static str, &'static str, &'static [&'static str])> = vec![
        ("claude", "agent", &["claude"]),
        ("codex", "agent", &["codex"]),
        ("antigravity", "agent", &["agy", "antigravity"]),
        ("opencode", "agent", &["opencode"]),
        ("grok", "agent", &["grok"]),
        ("gemini", "agent", &["gemini"]),
        ("pi", "agent", &["pi"]),
    ];
    if !smoke_only {
        specs.extend([
            ("git", "tool", &["git"][..]),
            ("gh", "tool", &["gh"][..]),
            ("cargo", "tool", &["cargo"][..]),
            ("node", "tool", &["node"][..]),
            ("pnpm", "tool", &["pnpm"][..]),
            ("python3", "tool", &["python3"][..]),
            ("bwrap", "tool", &["bwrap"][..]),
            ("tailscale", "tool", &["tailscale"][..]),
        ]);
    }

    let mut handles = Vec::with_capacity(specs.len());
    for (name, kind, binaries) in specs {
        handles.push(sikemux_base::runtime::spawn_task_value(async move {
            let resolved = binaries.iter().find_map(|bin| find_on_path(bin));
            let Some(path) = resolved else {
                return DetectedCli {
                    name: name.to_owned(),
                    kind: kind.to_owned(),
                    installed: false,
                    version: None,
                };
            };
            let version = probe_version(&path).await;
            DetectedCli {
                name: name.to_owned(),
                kind: kind.to_owned(),
                installed: true,
                version,
            }
        }));
    }

    let mut results = Vec::with_capacity(handles.len());
    for handle in handles {
        if let Ok(cli) = handle.await {
            results.push(cli);
        }
    }
    results
}

fn summarize_clis(clis: &[DetectedCli]) -> DoctorCheck {
    let agents: Vec<&DetectedCli> = clis
        .iter()
        .filter(|cli| cli.kind == "agent" && cli.installed)
        .collect();
    let tools: Vec<&DetectedCli> = clis
        .iter()
        .filter(|cli| cli.kind == "tool" && cli.installed)
        .collect();

    if agents.is_empty() {
        let detail = (!tools.is_empty()).then(|| {
            let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
            format!("dev tools found: {}", names.join(", "))
        });
        return DoctorCheck {
            id: "clis".into(),
            category: "tools".into(),
            label: "Agent CLIs".into(),
            status: CheckStatus::Warn,
            summary: "no agent CLIs found on PATH".into(),
            detail,
            fix: Some("install an agent CLI (e.g. `claude`, `codex`, or `opencode`)".into()),
        };
    }

    let agent_list: Vec<String> = agents
        .iter()
        .map(|cli| match cli.version.as_deref() {
            Some(ver) => format!("{} ({})", cli.name, short_version(ver)),
            None => cli.name.clone(),
        })
        .collect();

    let detail = (!tools.is_empty()).then(|| {
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        format!("tools: {}", names.join(", "))
    });

    DoctorCheck {
        id: "clis".into(),
        category: "tools".into(),
        label: "Agent CLIs".into(),
        status: CheckStatus::Ok,
        summary: agent_list.join(", "),
        detail,
        fix: None,
    }
}

fn find_on_path(binary: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|raw| std::env::split_paths(&raw).collect())
        .unwrap_or_default();

    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for extra in [
            home.join(".local/bin"),
            home.join(".cargo/bin"),
            home.join(".bun/bin"),
            home.join(".opencode/bin"),
        ] {
            if !dirs.contains(&extra) {
                dirs.push(extra);
            }
        }
    }

    for dir in dirs {
        let candidate = dir.join(binary);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

async fn probe_version(binary: &Path) -> Option<String> {
    let mut cmd = sikemux_process::user_environment::command(binary).into_async();
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(CMD_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let first = stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .or_else(|| {
            let stderr = String::from_utf8_lossy(&output.stderr);
            stderr
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map(str::to_owned)
                .map(|_| "")
        });
    if let Some(line) = first.filter(|s| !s.is_empty()) {
        return Some(clip(line, 48));
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| clip(line, 48))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn run_command_stdout(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = sikemux_process::user_environment::command(program).into_async();
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(CMD_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    (!text.trim().is_empty()).then_some(text)
}

#[cfg(target_os = "linux")]
fn current_username() -> Option<String> {
    for key in ["SUDO_USER", "USER", "LOGNAME"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn short_version(raw: &str) -> String {
    let trimmed = raw.trim();
    for token in trimmed.split_whitespace() {
        let cleaned = token.trim_start_matches('v').trim_end_matches([',', ')']);
        if cleaned.chars().next().is_some_and(|c| c.is_ascii_digit()) && cleaned.contains('.') {
            return clip(cleaned, 20);
        }
    }
    clip(trimmed, 24)
}

fn clip(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let prefix: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes >= GIB {
        format!("{:.1} GB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.0} MB", bytes as f64 / MIB as f64)
    } else {
        format!("{bytes} B")
    }
}

// ---------------------------------------------------------------------------
// Opt-in `--tune`: benign always-on Linux host tuning with dry-run & rollback
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TuneAction {
    pub id: String,
    pub title: String,
    pub reason: String,
    pub requires_root: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_content: Option<String>,
    pub command_preview: String,
    pub rollback: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunePlan {
    pub supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub actions: Vec<TuneAction>,
    pub skipped_notes: Vec<String>,
}

/// Computes the exact benign always-on tuning actions needed on this host.
/// Never touches `sudoers`, SSH config, or AppArmor global toggles.
pub async fn build_tune_plan() -> TunePlan {
    #[cfg(not(target_os = "linux"))]
    {
        TunePlan {
            supported: false,
            note: Some(
                "--tune applies Linux kernel limits and systemd always-on settings; nothing to tune on this OS."
                    .into(),
            ),
            actions: Vec::new(),
            skipped_notes: Vec::new(),
        }
    }

    #[cfg(target_os = "linux")]
    {
        let mut actions = Vec::new();
        let mut skipped_notes = Vec::new();

        // 1. Kernel sysctl drop-in (only raise values below recommended floors).
        let watches = read_sysctl_u64("/proc/sys/fs/inotify/max_user_watches");
        let instances = read_sysctl_u64("/proc/sys/fs/inotify/max_user_instances");
        let map_count = read_sysctl_u64("/proc/sys/vm/max_map_count");

        let need_watches = watches.is_some_and(|v| v < MIN_INOTIFY_WATCHES);
        let need_instances = instances.is_some_and(|v| v < MIN_INOTIFY_INSTANCES);
        let need_map = map_count.is_some_and(|v| v < MIN_MAX_MAP_COUNT);

        if need_watches || need_instances || need_map {
            let mut lines = vec![
                "# Managed by `sikemux host doctor --tune`".to_owned(),
                "# Safe always-on limits for file watchers and parallel agents.".to_owned(),
            ];
            let mut reasons = Vec::new();
            if need_watches {
                lines.push(format!(
                    "fs.inotify.max_user_watches = {MIN_INOTIFY_WATCHES}"
                ));
                reasons.push(format!(
                    "inotify watches {} -> {MIN_INOTIFY_WATCHES}",
                    watches.unwrap_or(0)
                ));
            }
            if need_instances {
                lines.push(format!(
                    "fs.inotify.max_user_instances = {TUNED_INOTIFY_INSTANCES}"
                ));
                reasons.push(format!(
                    "inotify instances {} -> {TUNED_INOTIFY_INSTANCES}",
                    instances.unwrap_or(0)
                ));
            }
            if need_map {
                lines.push(format!("vm.max_map_count = {MIN_MAX_MAP_COUNT}"));
                reasons.push(format!(
                    "vm.max_map_count {} -> {MIN_MAX_MAP_COUNT}",
                    map_count.unwrap_or(0)
                ));
            }
            let content = format!("{}\n", lines.join("\n"));
            actions.push(TuneAction {
                id: "sysctl".into(),
                title: format!("Write {SYSCTL_DROPIN_PATH} and reload sysctl"),
                reason: reasons.join(", "),
                requires_root: true,
                file_path: Some(SYSCTL_DROPIN_PATH.into()),
                file_content: Some(content),
                command_preview: format!(
                    "sudo install -d /etc/sysctl.d && sudo tee {SYSCTL_DROPIN_PATH} && sudo sysctl -p {SYSCTL_DROPIN_PATH}"
                ),
                rollback: format!("sudo rm -f {SYSCTL_DROPIN_PATH} && sudo sysctl --system"),
            });
        }

        // 2. Systemd linger & headless sleep masking.
        let power = inspect_linux_power().await;
        if power.systemd_running {
            if power.linger_enabled == Some(false) {
                if let Some(user) = current_username() {
                    actions.push(TuneAction {
                        id: "linger".into(),
                        title: format!("Enable systemd linger for `{user}`"),
                        reason: "keeps the sikemux user service running after SSH logout".into(),
                        requires_root: false,
                        file_path: None,
                        file_content: None,
                        command_preview: format!("loginctl enable-linger {user}"),
                        rollback: format!("loginctl disable-linger {user}"),
                    });
                }
            }

            if power.is_laptop {
                if !power.unmasked_sleep_targets.is_empty() {
                    skipped_notes.push(
                        "Skipping sleep-target masking because this host looks like a laptop; edit `/etc/systemd/logind.conf.d/` manually if you want lid-close to stay awake."
                            .into(),
                    );
                }
            } else if !power.unmasked_sleep_targets.is_empty() {
                actions.push(TuneAction {
                    id: "mask_sleep".into(),
                    title: "Mask systemd sleep/suspend targets on this headless host".into(),
                    reason: format!(
                        "prevents idle suspend from dropping active agents ({})",
                        power.unmasked_sleep_targets.join(", ")
                    ),
                    requires_root: true,
                    file_path: None,
                    file_content: None,
                    command_preview:
                        "sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target"
                            .into(),
                    rollback:
                        "sudo systemctl unmask sleep.target suspend.target hibernate.target hybrid-sleep.target"
                            .into(),
                });
            }
        }

        TunePlan {
            supported: true,
            note: None,
            actions,
            skipped_notes,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TuneOutcome {
    pub id: String,
    pub title: String,
    pub ok: bool,
    pub detail: String,
    pub rollback: String,
}

/// Executes a previously built `TunePlan` on Linux.
#[cfg(target_os = "linux")]
pub fn apply_tune_plan(plan: &TunePlan) -> Vec<TuneOutcome> {
    // SAFETY: `geteuid` is a thread-safe POSIX syscall with no preconditions.
    let is_root = unsafe { libc::geteuid() == 0 };
    let mut outcomes = Vec::with_capacity(plan.actions.len());

    for action in &plan.actions {
        let result = match action.id.as_str() {
            "sysctl" => {
                apply_sysctl_dropin(action.file_content.as_deref().unwrap_or_default(), is_root)
            }
            "linger" => apply_linger(is_root),
            "mask_sleep" => apply_mask_sleep(is_root),
            other => Err(format!("unknown tune action: {other}")),
        };
        match result {
            Ok(detail) => outcomes.push(TuneOutcome {
                id: action.id.clone(),
                title: action.title.clone(),
                ok: true,
                detail,
                rollback: action.rollback.clone(),
            }),
            Err(error) => outcomes.push(TuneOutcome {
                id: action.id.clone(),
                title: action.title.clone(),
                ok: false,
                detail: error,
                rollback: action.rollback.clone(),
            }),
        }
    }

    outcomes
}

#[cfg(not(target_os = "linux"))]
pub fn apply_tune_plan(_plan: &TunePlan) -> Vec<TuneOutcome> {
    Vec::new()
}

#[cfg(target_os = "linux")]
fn run_privileged(is_root: bool, program: &str, args: &[&str]) -> Result<(), String> {
    let mut cmd = if is_root {
        let mut c = sikemux_process::user_environment::command(program);
        c.args(args);
        c
    } else {
        let mut c = sikemux_process::user_environment::command("sudo");
        c.arg(program).args(args);
        c
    };
    let status = cmd
        .status()
        .map_err(|error| format!("could not run {program}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} exited with status {status}"))
    }
}

#[cfg(target_os = "linux")]
fn apply_sysctl_dropin(content: &str, is_root: bool) -> Result<String, String> {
    use std::io::Write;
    if is_root {
        std::fs::create_dir_all("/etc/sysctl.d")
            .map_err(|error| format!("could not create /etc/sysctl.d: {error}"))?;
        std::fs::write(SYSCTL_DROPIN_PATH, content)
            .map_err(|error| format!("could not write {SYSCTL_DROPIN_PATH}: {error}"))?;
    } else {
        run_privileged(false, "install", &["-d", "-m", "755", "/etc/sysctl.d"])?;
        let mut child = sikemux_process::user_environment::command("sudo")
            .args(["tee", SYSCTL_DROPIN_PATH])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .map_err(|error| format!("could not start sudo tee: {error}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(content.as_bytes())
                .map_err(|error| format!("could not write sysctl config: {error}"))?;
        }
        let status = child
            .wait()
            .map_err(|error| format!("sudo tee failed: {error}"))?;
        if !status.success() {
            return Err(format!("sudo tee exited with status {status}"));
        }
    }
    run_privileged(is_root, "sysctl", &["-p", SYSCTL_DROPIN_PATH])?;
    Ok(format!("applied {SYSCTL_DROPIN_PATH}"))
}

#[cfg(target_os = "linux")]
fn apply_linger(is_root: bool) -> Result<String, String> {
    let user = current_username().ok_or_else(|| "could not determine current user".to_owned())?;
    let direct = sikemux_process::user_environment::command("loginctl")
        .args(["enable-linger", &user])
        .status();
    if direct.is_ok_and(|status| status.success()) {
        return Ok(format!("linger enabled for {user}"));
    }
    run_privileged(is_root, "loginctl", &["enable-linger", &user])?;
    Ok(format!("linger enabled for {user}"))
}

#[cfg(target_os = "linux")]
fn apply_mask_sleep(is_root: bool) -> Result<String, String> {
    run_privileged(
        is_root,
        "systemctl",
        &[
            "mask",
            SLEEP_TARGETS[0],
            SLEEP_TARGETS[1],
            SLEEP_TARGETS[2],
            SLEEP_TARGETS[3],
        ],
    )?;
    Ok("masked sleep/suspend/hibernate targets".into())
}
