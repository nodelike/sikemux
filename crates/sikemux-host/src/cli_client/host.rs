//! `sikemux host doctor` and `sikemux host browser` — host readiness audit, live
//! post-install smoke & headless browser self-tests (`--smoke`, `--self-test`), opt-in
//! always-on Linux host tuning (`--tune`), and standalone headless browser lifecycle
//! (`install`, `status`, `restart`).

use std::io::{self, IsTerminal, Write};
use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};
#[cfg(any(target_os = "linux", test))]
use sha2::{Digest, Sha256};
use sikemux_client::client::CoreClient;
use sikemux_core::client::{probe, ProbeError};
use sikemux_core::server::headless_browser;
use sikemux_core::server::host_doctor::{
    self, CheckStatus, DoctorCheck, DoctorReport, RuntimeFacts, TunePlan,
};
use sikemux_wire::protocol::{AccountLinkState, Request, Response};

use crate::headless;
use crate::login_item::{self, IDENTIFIER};
use crate::style;

const CORE_RPC_TIMEOUT: Duration = Duration::from_secs(3);
const BROWSER_RESTART_TIMEOUT: Duration = Duration::from_secs(25);
#[cfg(target_os = "linux")]
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
#[cfg(target_os = "linux")]
const RELEASE_REPO: &str = "https://github.com/nodelike/sikemux";

pub(super) fn host(args: &[String]) -> Result<i32, String> {
    let Some((sub, rest)) = args.split_first() else {
        return Err(
            "usage: sikemux host <doctor|browser> [options] (run `sikemux help host` for options)"
                .into(),
        );
    };
    match sub.as_str() {
        "doctor" => doctor(rest),
        "browser" => browser(rest),
        other => Err(format!(
            "no host command named {other}; run `sikemux help host` for options"
        )),
    }
}

fn doctor(args: &[String]) -> Result<i32, String> {
    let mut json_out = false;
    let mut smoke = false;
    let mut self_test = false;
    let mut tune = false;
    let mut dry_run = false;
    let mut yes = false;

    for arg in args {
        match arg.as_str() {
            "--json" => json_out = true,
            "--smoke" => smoke = true,
            "--self-test" => self_test = true,
            "--tune" => tune = true,
            "--dry-run" => dry_run = true,
            "-y" | "--yes" => yes = true,
            other => {
                return Err(format!("unknown option for `sikemux host doctor`: {other}"));
            }
        }
    }

    if (dry_run || yes) && !tune {
        return Err("`--dry-run` and `--yes` only apply with `--tune`".into());
    }
    if self_test && tune {
        return Err("`--self-test` cannot be combined with `--tune`".into());
    }

    crate::install_tls_crypto();
    let rt = headless::runtime()?;

    if tune {
        return rt.block_on(run_tune(dry_run, yes, json_out));
    }

    let report = rt.block_on(async {
        let mut runtime_facts = collect_runtime_facts().await;
        if self_test {
            runtime_facts.browser_self_test_check =
                Some(host_doctor::run_browser_self_test().await);
        }
        if smoke {
            host_doctor::run_smoke(runtime_facts).await
        } else {
            host_doctor::run_doctor(runtime_facts).await
        }
    });

    if json_out {
        let text =
            sikemux_base::json::to_string_pretty(&report).map_err(|error| error.to_string())?;
        sikemux_hostkit::outln!("{text}");
    } else {
        print_report(&report);
    }

    Ok(if report.summary.fail > 0 { 1 } else { 0 })
}

async fn collect_runtime_facts() -> RuntimeFacts {
    let Ok(launch) = headless::launch() else {
        return RuntimeFacts {
            core_check: Some(DoctorCheck {
                id: "core_daemon".into(),
                category: "runtime".into(),
                label: "Host daemon".into(),
                status: CheckStatus::Warn,
                summary: "HOME is not set; cannot locate core socket".into(),
                detail: None,
                fix: None,
            }),
            browser_mesh_check: None,
            ..RuntimeFacts::default()
        };
    };

    let starts_at_boot = login_item::path(IDENTIFIER).is_some_and(|path| path.exists());

    match probe(&launch.socket, headless::PROBE_TIMEOUT) {
        Err(ProbeError::NotRunning(_)) => RuntimeFacts {
            core_check: Some(DoctorCheck {
                id: "core_daemon".into(),
                category: "runtime".into(),
                label: "Host daemon".into(),
                status: CheckStatus::Fail,
                summary: if starts_at_boot {
                    "not running (enabled at boot)".into()
                } else {
                    "not running".into()
                },
                detail: None,
                fix: Some("run `sikemux start` (or `sikemux enable` to start at boot)".into()),
            }),
            browser_mesh_check: Some(DoctorCheck {
                id: "browser_mesh".into(),
                category: "runtime".into(),
                label: "Browser mesh".into(),
                status: CheckStatus::Skip,
                summary: "unavailable while host daemon is stopped".into(),
                detail: None,
                fix: None,
            }),
            ..RuntimeFacts::default()
        },
        Err(ProbeError::Rejected { pid, .. }) => RuntimeFacts {
            core_check: Some(DoctorCheck {
                id: "core_daemon".into(),
                category: "runtime".into(),
                label: "Host daemon".into(),
                status: CheckStatus::Warn,
                summary: format!("running (pid {pid}) from another release"),
                detail: None,
                fix: Some("run `sikemux restart` to hand over to this version".into()),
            }),
            browser_mesh_check: Some(DoctorCheck {
                id: "browser_mesh".into(),
                category: "runtime".into(),
                label: "Browser mesh".into(),
                status: CheckStatus::Skip,
                summary: "core protocol mismatch; restart to inspect".into(),
                detail: None,
                fix: None,
            }),
            ..RuntimeFacts::default()
        },
        Err(ProbeError::Unanswered(error)) => RuntimeFacts {
            core_check: Some(DoctorCheck {
                id: "core_daemon".into(),
                category: "runtime".into(),
                label: "Host daemon".into(),
                status: CheckStatus::Fail,
                summary: format!("unresponsive ({error})"),
                detail: None,
                fix: Some("run `sikemux restart` or inspect `sikemux doctor`".into()),
            }),
            browser_mesh_check: Some(DoctorCheck {
                id: "browser_mesh".into(),
                category: "runtime".into(),
                label: "Browser mesh".into(),
                status: CheckStatus::Skip,
                summary: "host daemon did not answer".into(),
                detail: None,
                fix: None,
            }),
            ..RuntimeFacts::default()
        },
        Ok(hello) => {
            query_running_core(
                &launch.socket,
                hello.pid,
                &hello.build.version,
                starts_at_boot,
            )
            .await
        }
    }
}

async fn query_running_core(
    socket: &Path,
    pid: u32,
    version: &str,
    starts_at_boot: bool,
) -> RuntimeFacts {
    let connect = tokio::time::timeout(CORE_RPC_TIMEOUT, CoreClient::connect(socket)).await;
    let Ok(Ok((core, _events))) = connect else {
        return RuntimeFacts {
            core_check: Some(DoctorCheck {
                id: "core_daemon".into(),
                category: "runtime".into(),
                label: "Host daemon".into(),
                status: CheckStatus::Warn,
                summary: format!("running (pid {pid}, v{version}) · RPC timed out"),
                detail: None,
                fix: Some("check `sikemux status`".into()),
            }),
            browser_mesh_check: Some(DoctorCheck {
                id: "browser_mesh".into(),
                category: "runtime".into(),
                label: "Browser mesh".into(),
                status: CheckStatus::Skip,
                summary: "could not query running core".into(),
                detail: None,
                fix: None,
            }),
            ..RuntimeFacts::default()
        };
    };

    let remote = tokio::time::timeout(CORE_RPC_TIMEOUT, core.remote_status())
        .await
        .ok()
        .and_then(Result::ok);

    let signed_in = remote.as_ref().is_some_and(|status| status.owner.is_some());
    let link_state = remote
        .as_ref()
        .and_then(|status| status.account.as_ref())
        .map(|link| link.state);
    let boot_label = if starts_at_boot {
        "boot on"
    } else {
        "boot off"
    };

    let core_check = match (signed_in, link_state) {
        (true, Some(AccountLinkState::Live)) => DoctorCheck {
            id: "core_daemon".into(),
            category: "runtime".into(),
            label: "Host daemon".into(),
            status: CheckStatus::Ok,
            summary: format!("running (pid {pid}, v{version}) · signed in · {boot_label}"),
            detail: None,
            fix: None,
        },
        (true, Some(AccountLinkState::Connecting)) => DoctorCheck {
            id: "core_daemon".into(),
            category: "runtime".into(),
            label: "Host daemon".into(),
            status: CheckStatus::Ok,
            summary: format!(
                "running (pid {pid}, v{version}) · signed in (connecting) · {boot_label}"
            ),
            detail: None,
            fix: None,
        },
        (true, Some(AccountLinkState::Offline)) => DoctorCheck {
            id: "core_daemon".into(),
            category: "runtime".into(),
            label: "Host daemon".into(),
            status: CheckStatus::Warn,
            summary: format!(
                "running (pid {pid}, v{version}) · signed in (offline) · {boot_label}"
            ),
            detail: Some("account link is offline and retrying".into()),
            fix: Some("check outbound network connectivity or `sikemux status`".into()),
        },
        (true, Some(AccountLinkState::Removed)) => DoctorCheck {
            id: "core_daemon".into(),
            category: "runtime".into(),
            label: "Host daemon".into(),
            status: CheckStatus::Warn,
            summary: format!("running (pid {pid}, v{version}) · taken off account · {boot_label}"),
            detail: Some("this host was removed from the account".into()),
            fix: Some("run `sikemux login` to reconnect this host".into()),
        },
        (true, None) => DoctorCheck {
            id: "core_daemon".into(),
            category: "runtime".into(),
            label: "Host daemon".into(),
            status: CheckStatus::Ok,
            summary: format!("running (pid {pid}, v{version}) · signed in · {boot_label}"),
            detail: None,
            fix: None,
        },
        (false, _) => DoctorCheck {
            id: "core_daemon".into(),
            category: "runtime".into(),
            label: "Host daemon".into(),
            status: CheckStatus::Warn,
            summary: format!("running (pid {pid}, v{version}) · not signed in · {boot_label}"),
            detail: None,
            fix: Some("run `sikemux login` to connect this host to your account".into()),
        },
    };

    let browser_mesh_check = probe_browser_mesh(&core, signed_in).await;

    RuntimeFacts {
        core_check: Some(core_check),
        browser_mesh_check: Some(browser_mesh_check),
        ..RuntimeFacts::default()
    }
}

async fn probe_browser_mesh(core: &CoreClient, signed_in: bool) -> DoctorCheck {
    if let Ok(Ok(mesh)) =
        tokio::time::timeout(CORE_RPC_TIMEOUT, core.call("browserMeshStatus", json!({}))).await
    {
        return browser_mesh_from_json(&mesh, signed_in);
    }

    // Fallback for an older running core that does not yet expose `browserMeshStatus`.
    let window_open = matches!(
        tokio::time::timeout(CORE_RPC_TIMEOUT, core.request(Request::Host)).await,
        Ok(Ok(Response::Host { host })) if host.get("window") == Some(&Value::Bool(true))
    );
    if window_open {
        return DoctorCheck {
            id: "browser_mesh".into(),
            category: "runtime".into(),
            label: "Browser mesh".into(),
            status: CheckStatus::Ok,
            summary: "local desk browser active".into(),
            detail: None,
            fix: None,
        };
    }

    if let Ok(Ok(hosts)) =
        tokio::time::timeout(CORE_RPC_TIMEOUT, core.call("hosts", json!({}))).await
    {
        let connected = hosts
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter(|row| row.get("reach").and_then(Value::as_str) == Some("connected"))
                    .count()
            })
            .unwrap_or(0);
        if connected > 0 {
            return DoctorCheck {
                id: "browser_mesh".into(),
                category: "runtime".into(),
                label: "Browser mesh".into(),
                status: CheckStatus::Ok,
                summary: format!("{connected} linked host(s) connected"),
                detail: Some("restart core to report active Browser Home directly".into()),
                fix: None,
            };
        }
    }

    DoctorCheck {
        id: "browser_mesh".into(),
        category: "runtime".into(),
        label: "Browser mesh".into(),
        status: if signed_in {
            CheckStatus::Warn
        } else {
            CheckStatus::Skip
        },
        summary: if signed_in {
            "no active Browser Home online".into()
        } else {
            "inactive until signed in".into()
        },
        detail: None,
        fix: Some(if signed_in {
            "open Sikemux on a desktop host to serve browser tools over the mesh".into()
        } else {
            "run `sikemux login` and open Sikemux on a desktop host".into()
        }),
    }
}

fn browser_mesh_from_json(mesh: &Value, signed_in: bool) -> DoctorCheck {
    let mode = mesh.get("mode").and_then(Value::as_str).unwrap_or("none");
    let linked = mesh.get("linkedHosts").and_then(Value::as_u64).unwrap_or(0);
    let connected = mesh
        .get("connectedHosts")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let headless_available = mesh
        .get("headlessAvailable")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    match mode {
        "local" => DoctorCheck {
            id: "browser_mesh".into(),
            category: "runtime".into(),
            label: "Browser mesh".into(),
            status: CheckStatus::Ok,
            summary: format!(
                "local desk browser active ({connected}/{linked} linked hosts online)"
            ),
            detail: None,
            fix: None,
        },
        "local-headless" => DoctorCheck {
            id: "browser_mesh".into(),
            category: "runtime".into(),
            label: "Browser mesh".into(),
            status: CheckStatus::Ok,
            summary: format!(
                "local headless browser fallback ready (sikemux-browserd) · {connected}/{linked} linked hosts online"
            ),
            detail: None,
            fix: None,
        },
        "remote" => {
            let host_name = mesh
                .get("hostName")
                .and_then(Value::as_str)
                .unwrap_or("linked host");
            let os = mesh.get("os").and_then(Value::as_str).unwrap_or_default();
            let target = if os.is_empty() {
                host_name.to_owned()
            } else {
                format!("{host_name} ({os})")
            };
            let fallback = if headless_available {
                " (local headless fallback ready)"
            } else {
                ""
            };
            DoctorCheck {
                id: "browser_mesh".into(),
                category: "runtime".into(),
                label: "Browser mesh".into(),
                status: CheckStatus::Ok,
                summary: format!(
                    "routed via {target}{fallback} · {connected}/{linked} linked hosts online"
                ),
                detail: None,
                fix: None,
            }
        }
        "remote-headless" => {
            let host_name = mesh
                .get("hostName")
                .and_then(Value::as_str)
                .unwrap_or("linked host");
            let os = mesh.get("os").and_then(Value::as_str).unwrap_or_default();
            let target = if os.is_empty() {
                host_name.to_owned()
            } else {
                format!("{host_name} ({os})")
            };
            DoctorCheck {
                id: "browser_mesh".into(),
                category: "runtime".into(),
                label: "Browser mesh".into(),
                status: CheckStatus::Ok,
                summary: format!(
                    "routed via headless peer {target} · {connected}/{linked} linked hosts online"
                ),
                detail: None,
                fix: None,
            }
        }
        _ => DoctorCheck {
            id: "browser_mesh".into(),
            category: "runtime".into(),
            label: "Browser mesh".into(),
            status: if signed_in {
                CheckStatus::Warn
            } else {
                CheckStatus::Skip
            },
            summary: if signed_in {
                format!("no active Browser Home ({connected}/{linked} linked hosts online)")
            } else {
                "inactive until signed in".into()
            },
            detail: None,
            fix: Some(if signed_in {
                "open Sikemux on your Mac or desktop host to serve browser tools for headless agents"
                    .into()
            } else {
                "run `sikemux login` to join your host mesh".into()
            }),
        },
    }
}

fn print_report(report: &DoctorReport) {
    let title = if report.mode == "smoke" {
        "sikemux host smoke"
    } else {
        "sikemux host doctor"
    };
    let host_tag = if report.is_laptop {
        format!("{} · {} {} (laptop)", report.host, report.os, report.arch)
    } else {
        format!("{} · {} {}", report.host, report.os, report.arch)
    };
    sikemux_hostkit::outln!(
        "\n  {}  {}\n",
        style::bold(&style::accent(title)),
        style::dim(&host_tag)
    );

    let width = report
        .checks
        .iter()
        .map(|check| check.label.len())
        .max()
        .unwrap_or(16)
        .max(16);

    for check in &report.checks {
        let mark = match check.status {
            CheckStatus::Ok => style::accent("✓"),
            CheckStatus::Warn => style::yellow("!"),
            CheckStatus::Fail => style::red("✗"),
            CheckStatus::Skip => style::dim("·"),
        };
        let label = format!("{:<width$}", check.label);
        sikemux_hostkit::outln!("  {mark} {}  {}", style::bold(&label), check.summary);
        if let Some(detail) = check.detail.as_deref() {
            sikemux_hostkit::outln!("    {:width$}  {}", "", style::dim(detail));
        }
    }

    if report.mode != "smoke" {
        let installed: Vec<&host_doctor::DetectedCli> =
            report.clis.iter().filter(|cli| cli.installed).collect();
        if !installed.is_empty() {
            sikemux_hostkit::outln!("\n  {}", style::bold("Detected CLIs"));
            for cli in installed {
                let ver = cli.version.as_deref().unwrap_or("installed");
                let tag = format!("[{}]", cli.kind);
                sikemux_hostkit::outln!(
                    "    {:<14} {}  {}",
                    cli.name,
                    style::dim(&format!("{tag:<7}")),
                    style::dim(ver)
                );
            }
        }
    }

    let fixes: Vec<&DoctorCheck> = report
        .checks
        .iter()
        .filter(|check| {
            matches!(check.status, CheckStatus::Warn | CheckStatus::Fail) && check.fix.is_some()
        })
        .collect();
    if !fixes.is_empty() {
        sikemux_hostkit::outln!("\n  {}", style::bold("Next steps"));
        for check in fixes {
            if let Some(fix) = check.fix.as_deref() {
                sikemux_hostkit::outln!("    {} {}: {fix}", style::dim("→"), check.label);
            }
        }
    }

    sikemux_hostkit::outln!(
        "\n  {}\n",
        style::dim(&format!(
            "{} ok · {} warn · {} fail · {} skipped",
            report.summary.ok, report.summary.warn, report.summary.fail, report.summary.skip
        ))
    );
}

async fn run_tune(dry_run: bool, yes: bool, json_out: bool) -> Result<i32, String> {
    let plan = host_doctor::build_tune_plan().await;

    if json_out && (dry_run || !plan.supported || plan.actions.is_empty()) {
        let text =
            sikemux_base::json::to_string_pretty(&plan).map_err(|error| error.to_string())?;
        sikemux_hostkit::outln!("{text}");
        return Ok(0);
    }

    if !plan.supported {
        if let Some(note) = plan.note.as_deref() {
            style::note(note);
        }
        return Ok(0);
    }

    if plan.actions.is_empty() {
        style::done("Host already tuned", "no changes needed");
        for note in &plan.skipped_notes {
            style::note(note);
        }
        return Ok(0);
    }

    print_tune_plan(&plan);

    if dry_run {
        style::note("Dry run — no changes were applied.");
        return Ok(0);
    }

    if !yes {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            style::note("Non-interactive terminal — re-run with `--tune --yes` to apply.");
            return Ok(0);
        }
        if !confirm_apply()? {
            style::note("Cancelled — no changes were applied.");
            return Ok(0);
        }
    }

    let outcomes = host_doctor::apply_tune_plan(&plan);
    let mut failed = 0usize;
    sikemux_hostkit::outln!("");
    for outcome in &outcomes {
        if outcome.ok {
            style::done(&outcome.title, &outcome.detail);
        } else {
            failed += 1;
            sikemux_hostkit::outln!(
                "  {} {}  {}",
                style::red("✗"),
                outcome.title,
                style::dim(&outcome.detail)
            );
        }
    }

    if outcomes.iter().any(|outcome| outcome.ok) {
        sikemux_hostkit::outln!("\n  {}", style::bold("Rollback commands"));
        for outcome in outcomes.iter().filter(|outcome| outcome.ok) {
            sikemux_hostkit::outln!("    {}", style::dim(&outcome.rollback));
        }
        sikemux_hostkit::outln!("");
    }

    Ok(if failed > 0 { 1 } else { 0 })
}

fn print_tune_plan(plan: &TunePlan) {
    sikemux_hostkit::outln!(
        "\n  {}  {}\n",
        style::bold(&style::accent("sikemux host doctor --tune")),
        style::dim("opt-in always-on tuning (never alters sudoers or AppArmor)")
    );
    for (idx, action) in plan.actions.iter().enumerate() {
        sikemux_hostkit::outln!(
            "  {}. {}",
            style::bold(&(idx + 1).to_string()),
            style::bold(&action.title)
        );
        sikemux_hostkit::outln!("     {} {}", style::dim("Why:"), action.reason);
        sikemux_hostkit::outln!("     {} {}", style::dim("Run:"), action.command_preview);
        if let (Some(path), Some(content)) =
            (action.file_path.as_deref(), action.file_content.as_deref())
        {
            sikemux_hostkit::outln!("     {} {path}", style::dim("File:"));
            for line in content.lines() {
                sikemux_hostkit::outln!("       {}", style::dim(line));
            }
        }
        sikemux_hostkit::outln!("     {} {}\n", style::dim("Rollback:"), action.rollback);
    }
    for note in &plan.skipped_notes {
        style::note(note);
    }
}

fn confirm_apply() -> Result<bool, String> {
    sikemux_hostkit::out!("  {} Apply these changes? [y/N] ", style::accent("›"));
    let _ = io::stdout().flush();
    let mut input = String::new();
    io::stdin()
        .read_line(&mut input)
        .map_err(|error| error.to_string())?;
    let trimmed = input.trim().to_ascii_lowercase();
    Ok(matches!(trimmed.as_str(), "y" | "yes"))
}

fn browser(args: &[String]) -> Result<i32, String> {
    let Some((sub, rest)) = args.split_first() else {
        return Err(
            "usage: sikemux host browser <install|status|restart> [options] (run `sikemux help host`)"
                .into(),
        );
    };
    match sub.as_str() {
        "status" => browser_status(rest),
        "restart" => browser_restart(rest),
        "install" => browser_install(rest),
        other => Err(format!(
            "unknown `sikemux host browser` command {other:?}; expected install, status, or restart"
        )),
    }
}

fn browser_status(args: &[String]) -> Result<i32, String> {
    let mut json_out = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json_out = true,
            other => {
                return Err(format!(
                    "unknown option for `sikemux host browser status`: {other}"
                ));
            }
        }
    }

    crate::install_tls_crypto();
    let rt = headless::runtime()?;
    let status = rt.block_on(query_browser_status());

    if json_out {
        let text =
            sikemux_base::json::to_string_pretty(&status).map_err(|error| error.to_string())?;
        sikemux_hostkit::outln!("{text}");
    } else {
        print_browser_status(&status);
    }
    Ok(0)
}

async fn query_browser_status() -> Value {
    if let Ok(launch) = headless::launch() {
        if probe(&launch.socket, headless::PROBE_TIMEOUT).is_ok() {
            if let Ok(Ok((core, _events))) =
                tokio::time::timeout(CORE_RPC_TIMEOUT, CoreClient::connect(&launch.socket)).await
            {
                if let Ok(Ok(status)) = tokio::time::timeout(
                    CORE_RPC_TIMEOUT,
                    core.call("headlessBrowserStatus", json!({})),
                )
                .await
                {
                    return status;
                }
            }
        }
    }
    headless_browser::local_status_json()
}

fn print_browser_status(status: &Value) {
    let supported = status
        .get("supported")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let available = status
        .get("available")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let core_running = status
        .get("coreRunning")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let running = status
        .get("running")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let pid = status.get("pid").and_then(Value::as_u64);
    let binary = status.get("binaryPath").and_then(Value::as_str);
    let xvfb = status.get("xvfbPath").and_then(Value::as_str);
    let idle_secs = status
        .get("idleTimeoutSecs")
        .and_then(Value::as_u64)
        .unwrap_or(900);
    let max_mem = status.get("maxMemoryMb").and_then(Value::as_u64);
    let prefer_local = status
        .get("preferLocal")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let no_userns = status
        .get("allowContainerNoUserns")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    sikemux_hostkit::outln!(
        "\n  {}  {}\n",
        style::bold(&style::accent("sikemux host browser")),
        style::dim("standalone headless Linux browser fallback")
    );

    if !supported {
        sikemux_hostkit::outln!(
            "  {} {}  standalone headless browser is Linux-only (macOS/desktop runs the built-in browser)\n",
            style::dim("·"),
            style::bold("Platform      ")
        );
        return;
    }

    let state_mark = if running || available {
        style::accent("✓")
    } else {
        style::yellow("!")
    };
    let state_summary = if running {
        match pid {
            Some(pid) => format!("running (pid {pid})"),
            None => "running".into(),
        }
    } else if available && core_running {
        "ready (lazy on-demand, 0 MiB at rest)".into()
    } else if available {
        "installed (core daemon stopped)".into()
    } else {
        "not ready".into()
    };
    sikemux_hostkit::outln!(
        "  {state_mark} {}  {state_summary}",
        style::bold("State         ")
    );

    let bin_mark = if binary.is_some() {
        style::accent("✓")
    } else {
        style::red("✗")
    };
    sikemux_hostkit::outln!(
        "  {bin_mark} {}  {}",
        style::bold("Binary        "),
        binary.unwrap_or("sikemux-browserd not installed")
    );

    let xvfb_mark = if xvfb.is_some() {
        style::accent("✓")
    } else {
        style::red("✗")
    };
    sikemux_hostkit::outln!(
        "  {xvfb_mark} {}  {}",
        style::bold("Xvfb          "),
        xvfb.unwrap_or("not installed")
    );

    let mem_label = max_mem
        .map(|mb| format!("{mb} MiB max"))
        .unwrap_or_else(|| "auto cgroup v2 fence".into());
    sikemux_hostkit::outln!(
        "  {} {}  idle reap {}s · {} · prefer-local={} · container-no-userns={}",
        style::dim("·"),
        style::bold("Policy        "),
        idle_secs,
        mem_label,
        prefer_local,
        no_userns
    );

    if !available {
        sikemux_hostkit::outln!(
            "\n  {}\n    {} run `sikemux host browser install` (or `curl -fsSL https://sikemux.com/install | sh -s -- --host --browser`)\n",
            style::bold("Next steps"),
            style::dim("→")
        );
    } else {
        sikemux_hostkit::outln!(
            "\n  {}\n",
            style::dim("verify end-to-end with: sikemux host doctor --self-test")
        );
    }
}

fn browser_restart(args: &[String]) -> Result<i32, String> {
    let mut json_out = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json_out = true,
            other => {
                return Err(format!(
                    "unknown option for `sikemux host browser restart`: {other}"
                ));
            }
        }
    }

    if !cfg!(target_os = "linux") {
        return Err("`sikemux host browser restart` is only supported on Linux hosts".into());
    }

    crate::install_tls_crypto();
    let rt = headless::runtime()?;
    let result = rt.block_on(async {
        let launch = headless::launch()?;
        match probe(&launch.socket, headless::PROBE_TIMEOUT) {
            Ok(_) => {}
            Err(ProbeError::NotRunning(_)) => {
                return Err("host daemon is not running; start it with `sikemux start`".into());
            }
            Err(ProbeError::Rejected { pid, .. }) => {
                return Err(format!(
                    "host daemon (pid {pid}) is from another release; run `sikemux restart` first"
                ));
            }
            Err(ProbeError::Unanswered(error)) => {
                return Err(format!("host daemon did not answer: {error}"));
            }
        }
        let (core, _events) =
            tokio::time::timeout(CORE_RPC_TIMEOUT, CoreClient::connect(&launch.socket))
                .await
                .map_err(|_| "timed out connecting to host daemon".to_owned())?
                .map_err(|error| format!("could not connect to host daemon: {error}"))?;
        tokio::time::timeout(
            BROWSER_RESTART_TIMEOUT,
            core.call("headlessBrowserRestart", json!({})),
        )
        .await
        .map_err(|_| "timed out restarting sikemux-browserd".to_owned())?
        .map_err(|error| error.to_string())
    })?;

    if json_out {
        let text =
            sikemux_base::json::to_string_pretty(&result).map_err(|error| error.to_string())?;
        sikemux_hostkit::outln!("{text}");
    } else {
        let pid = result
            .get("pid")
            .and_then(Value::as_u64)
            .map(|pid| format!("pid {pid}"))
            .unwrap_or_else(|| "registered".into());
        style::done("Restarted sikemux-browserd", &pid);
    }
    Ok(0)
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
struct BrowserInstallArgs {
    yes: bool,
    dry_run: bool,
    channel: String,
    version: Option<String>,
}

#[cfg(any(target_os = "linux", test))]
fn parse_browser_install_args(args: &[String]) -> Result<BrowserInstallArgs, String> {
    let mut yes = false;
    let mut dry_run = false;
    let mut channel = std::env::var("SIKEMUX_CHANNEL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "stable".to_owned());
    let mut version = None;

    let mut idx = 0;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-y" | "--yes" => yes = true,
            "--dry-run" => dry_run = true,
            "--channel" => {
                idx += 1;
                let value = args
                    .get(idx)
                    .ok_or_else(|| "`--channel` requires `stable` or `nightly`".to_owned())?;
                if value != "stable" && value != "nightly" {
                    return Err(format!(
                        "`--channel` must be `stable` or `nightly`, not {value:?}"
                    ));
                }
                channel = value.clone();
            }
            "--version" => {
                idx += 1;
                let value = args
                    .get(idx)
                    .ok_or_else(|| "`--version` requires a release version".to_owned())?;
                version = Some(value.trim_start_matches('v').to_owned());
            }
            other => {
                return Err(format!(
                    "unknown option for `sikemux host browser install`: {other}"
                ));
            }
        }
        idx += 1;
    }

    Ok(BrowserInstallArgs {
        yes,
        dry_run,
        channel,
        version,
    })
}

#[cfg(any(target_os = "linux", test))]
fn browserd_asset_arch(arch: &str) -> Result<&'static str, String> {
    match arch {
        "x86_64" | "amd64" => Ok("x86_64"),
        "aarch64" | "arm64" => Ok("arm64"),
        other => Err(format!(
            "sikemux-browserd is only built for x86_64 and arm64 Linux hosts (found {other})"
        )),
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_sha256_manifest(manifest: &str, expected_file: &str) -> Result<String, String> {
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let file = parts.next().map(|name| name.trim_start_matches('*'));
        if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            if let Some(file) = file {
                if file != expected_file {
                    return Err(format!(
                        "checksum file targets {file:?}, expected {expected_file:?}"
                    ));
                }
            }
            return Ok(hash.to_ascii_lowercase());
        }
    }
    Err(format!(
        "could not parse a SHA256 digest for {expected_file}"
    ))
}

#[cfg(any(target_os = "linux", test))]
fn verify_sha256_bytes(bytes: &[u8], expected_hex: &str) -> Result<(), String> {
    let actual = hex::encode(Sha256::digest(bytes));
    if actual != expected_hex.to_ascii_lowercase() {
        return Err(format!(
            "SHA256 mismatch: expected {expected_hex}, got {actual}"
        ));
    }
    Ok(())
}

fn browser_install(args: &[String]) -> Result<i32, String> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = args;
        Err(
            "`sikemux host browser install` is only supported on Linux hosts (macOS already includes the built-in browser)"
                .into(),
        )
    }

    #[cfg(target_os = "linux")]
    {
        let opts = parse_browser_install_args(args)?;
        crate::install_tls_crypto();
        let rt = headless::runtime()?;
        rt.block_on(run_linux_browser_install(opts))
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
enum DistroPkgManager {
    Apt,
    Pacman,
    Unknown,
}

#[cfg(target_os = "linux")]
fn detect_distro_pkg_manager() -> DistroPkgManager {
    if command_exists("apt-get") {
        DistroPkgManager::Apt
    } else if command_exists("pacman") {
        DistroPkgManager::Pacman
    } else {
        DistroPkgManager::Unknown
    }
}

#[cfg(target_os = "linux")]
fn command_exists(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn resolve_browserd_install_target(version: &str) -> (PathBuf, bool) {
    let current_link = Path::new("/usr/local/lib/sikemux/current");
    if let Ok(target) = std::fs::read_link(current_link) {
        let dir = if target.is_absolute() {
            target
        } else {
            Path::new("/usr/local/lib/sikemux").join(target)
        };
        if dir.is_dir() {
            return (dir.join("sikemux-browserd"), true);
        }
    }
    if Path::new("/usr/local/lib/sikemux").is_dir() {
        return (
            PathBuf::from(format!(
                "/usr/local/lib/sikemux/versions/{version}/sikemux-browserd"
            )),
            true,
        );
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            return (parent.join("sikemux-browserd"), false);
        }
    }
    (
        PathBuf::from(format!(
            "/usr/local/lib/sikemux/versions/{version}/sikemux-browserd"
        )),
        true,
    )
}

#[cfg(target_os = "linux")]
async fn resolve_release_version(
    client: &reqwest::Client,
    opts: &BrowserInstallArgs,
) -> Result<String, String> {
    if let Some(version) = opts.version.as_deref() {
        return Ok(version.to_owned());
    }
    if opts.channel == "nightly" {
        let resp = client
            .get(format!(
                "{RELEASE_REPO}/releases/download/nightly/latest.json"
            ))
            .send()
            .await
            .map_err(|error| format!("failed to fetch nightly manifest: {error}"))?
            .error_for_status()
            .map_err(|error| format!("nightly manifest returned an error: {error}"))?;
        let manifest: Value = resp
            .json()
            .await
            .map_err(|error| format!("invalid nightly manifest JSON: {error}"))?;
        return manifest
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| "nightly manifest missing `version`".to_owned());
    }
    let resp = client
        .get(format!("{RELEASE_REPO}/releases/latest"))
        .send()
        .await
        .map_err(|error| format!("failed to resolve latest release: {error}"))?
        .error_for_status()
        .map_err(|error| format!("GitHub latest release check failed: {error}"))?;
    let final_url = resp.url().as_str();
    final_url
        .rsplit("/tag/v")
        .next()
        .filter(|ver| !ver.is_empty() && !ver.contains('/'))
        .map(str::to_owned)
        .ok_or_else(|| format!("could not parse release version from {final_url}"))
}

#[cfg(target_os = "linux")]
async fn run_linux_browser_install(opts: BrowserInstallArgs) -> Result<i32, String> {
    let arch = browserd_asset_arch(std::env::consts::ARCH)?;
    let client = reqwest::Client::builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .user_agent(format!("sikemux-host/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| format!("failed to build HTTP client: {error}"))?;

    let version = resolve_release_version(&client, &opts).await?;
    let asset = format!("sikemux-browserd-linux-{arch}.tar.gz");
    let asset_url = format!("{RELEASE_REPO}/releases/download/v{version}/{asset}");
    let sha_url = format!("{asset_url}.sha256");
    let pkg_mgr = detect_distro_pkg_manager();
    let (install_path, is_overlay) = resolve_browserd_install_target(&version);

    let pkg_preview = match pkg_mgr {
        DistroPkgManager::Apt => {
            "apt-get update && apt-get install -y --no-install-recommends xvfb libwebkit2gtk-4.1-0 fonts-dejavu-core ca-certificates"
        }
        DistroPkgManager::Pacman => {
            "pacman -Sy --needed --noconfirm xorg-server-xvfb webkit2gtk-4.1 ttf-dejavu ca-certificates"
        }
        DistroPkgManager::Unknown => {
            "(manual) install xvfb, libwebkit2gtk-4.1, fonts-dejavu-core, ca-certificates"
        }
    };

    sikemux_hostkit::outln!(
        "\n  {}  {}\n",
        style::bold(&style::accent("sikemux host browser install")),
        style::dim(&format!("v{version} · linux/{arch}"))
    );
    sikemux_hostkit::outln!("  1. {}  {pkg_preview}", style::bold("Runtime packages"));
    sikemux_hostkit::outln!("  2. {}  {asset_url}", style::bold("Download & verify"));
    sikemux_hostkit::outln!(
        "  3. {}  {} (0755, unprivileged)\n",
        style::bold("Install binary   "),
        install_path.display()
    );

    if opts.dry_run {
        style::note("Dry run — no changes were applied.");
        return Ok(0);
    }

    if !opts.yes {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            style::note("Non-interactive terminal — re-run with `--yes` to install.");
            return Ok(0);
        }
        if !confirm_apply()? {
            style::note("Cancelled — no changes were applied.");
            return Ok(0);
        }
    }

    match pkg_mgr {
        DistroPkgManager::Apt => {
            run_privileged_shell(
                "export DEBIAN_FRONTEND=noninteractive; apt-get update -qq && apt-get install -y --no-install-recommends xvfb libwebkit2gtk-4.1-0 fonts-dejavu-core ca-certificates",
            )?;
            style::done("Installed browser runtime", "xvfb + libwebkit2gtk-4.1-0");
        }
        DistroPkgManager::Pacman => {
            run_privileged_shell(
                "pacman -Sy --needed --noconfirm xorg-server-xvfb webkit2gtk-4.1 ttf-dejavu ca-certificates",
            )?;
            style::done(
                "Installed browser runtime",
                "xorg-server-xvfb + webkit2gtk-4.1",
            );
        }
        DistroPkgManager::Unknown => {
            style::note("Unsupported package manager; install xvfb, libwebkit2gtk-4.1, fonts-dejavu-core, and ca-certificates manually.");
        }
    }

    let archive_bytes = client
        .get(&asset_url)
        .send()
        .await
        .map_err(|error| format!("failed to download {asset_url}: {error}"))?
        .error_for_status()
        .map_err(|error| format!("download failed for {asset_url}: {error}"))?
        .bytes()
        .await
        .map_err(|error| format!("failed to read {asset}: {error}"))?;
    let sha_text = client
        .get(&sha_url)
        .send()
        .await
        .map_err(|error| format!("failed to download {sha_url}: {error}"))?
        .error_for_status()
        .map_err(|error| format!("download failed for {sha_url}: {error}"))?
        .text()
        .await
        .map_err(|error| format!("failed to read {asset}.sha256: {error}"))?;

    let expected_sha = parse_sha256_manifest(&sha_text, &asset)?;
    verify_sha256_bytes(&archive_bytes, &expected_sha)?;
    let short_sha = expected_sha.get(..12).unwrap_or(&expected_sha);
    style::done("Verified SHA256", short_sha);

    let work_dir = std::env::temp_dir().join(format!(
        "sikemux-browserd-install-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&work_dir)
        .map_err(|error| format!("failed to create temp dir: {error}"))?;
    struct RemoveDirOnDrop(PathBuf);
    impl Drop for RemoveDirOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = RemoveDirOnDrop(work_dir.clone());
    let archive_path = work_dir.join(&asset);
    std::fs::write(&archive_path, &archive_bytes)
        .map_err(|error| format!("failed to write archive: {error}"))?;

    let extract_status = sikemux_process::user_environment::command("tar")
        .arg("-xzf")
        .arg(&archive_path)
        .arg("-C")
        .arg(&work_dir)
        .arg("sikemux-browserd")
        .status()
        .map_err(|error| format!("failed to run tar: {error}"))?;
    if !extract_status.success() {
        return Err(format!("tar extraction failed ({extract_status})"));
    }

    let extracted = work_dir.join("sikemux-browserd");
    if is_overlay {
        let parent = install_path
            .parent()
            .ok_or_else(|| "invalid install path".to_owned())?;
        let script = format!(
            "set -e; install -d -o root -g root -m 755 '{parent}'; \
             install -o root -g root -m 755 '{src}' '{dst}.new'; \
             mv -f '{dst}.new' '{dst}'; \
             if [ ! -e /usr/local/lib/sikemux/current ]; then ln -sfn 'versions/{version}' /usr/local/lib/sikemux/current; fi; \
             ln -sfn current/sikemux-browserd /usr/local/lib/sikemux/.sikemux-browserd.link; \
             mv -Tf /usr/local/lib/sikemux/.sikemux-browserd.link /usr/local/lib/sikemux/sikemux-browserd",
            parent = parent.display(),
            src = extracted.display(),
            dst = install_path.display(),
        );
        run_privileged_shell(&script)?;
    } else {
        use std::os::unix::fs::PermissionsExt;
        let tmp_dst = install_path.with_extension("new");
        std::fs::copy(&extracted, &tmp_dst)
            .map_err(|error| format!("failed to copy sikemux-browserd: {error}"))?;
        std::fs::set_permissions(&tmp_dst, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| format!("failed to chmod sikemux-browserd: {error}"))?;
        std::fs::rename(&tmp_dst, &install_path)
            .map_err(|error| format!("failed to place sikemux-browserd: {error}"))?;
    }

    style::done(
        "Installed sikemux-browserd",
        &install_path.display().to_string(),
    );
    style::note("Verify end-to-end with: sikemux host doctor --self-test");
    Ok(0)
}

#[cfg(target_os = "linux")]
fn run_privileged_shell(script: &str) -> Result<(), String> {
    // SAFETY: `geteuid` has no preconditions.
    let is_root = unsafe { libc::geteuid() == 0 };
    let status = if is_root {
        sikemux_process::user_environment::command("sh")
            .arg("-c")
            .arg(script)
            .status()
    } else if command_exists("sudo") {
        sikemux_process::user_environment::command("sudo")
            .args(["sh", "-c", script])
            .status()
    } else {
        return Err("root privileges (or sudo) are required for this step".into());
    }
    .map_err(|error| format!("failed to run privileged step: {error}"))?;
    if !status.success() {
        return Err(format!("command exited with {status}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_linux_arches_for_browserd_assets() {
        assert_eq!(browserd_asset_arch("x86_64").unwrap(), "x86_64");
        assert_eq!(browserd_asset_arch("aarch64").unwrap(), "arm64");
        assert_eq!(browserd_asset_arch("arm64").unwrap(), "arm64");
        assert!(browserd_asset_arch("riscv64").is_err());
    }

    #[test]
    fn parses_and_verifies_sha256_manifests() {
        let payload = b"sikemux-browserd-test-archive";
        let digest = hex::encode(Sha256::digest(payload));
        let manifest = format!("{digest}  sikemux-browserd-linux-arm64.tar.gz\n");
        let parsed =
            parse_sha256_manifest(&manifest, "sikemux-browserd-linux-arm64.tar.gz").unwrap();
        assert_eq!(parsed, digest);
        assert!(verify_sha256_bytes(payload, &parsed).is_ok());
        assert!(verify_sha256_bytes(b"tampered", &parsed).is_err());
        assert!(parse_sha256_manifest(&manifest, "other.tar.gz").is_err());
    }

    #[test]
    fn parses_browser_install_args() {
        let parsed = parse_browser_install_args(&[
            "--yes".into(),
            "--dry-run".into(),
            "--channel".into(),
            "nightly".into(),
            "--version".into(),
            "v0.6.5".into(),
        ])
        .unwrap();
        assert!(parsed.yes);
        assert!(parsed.dry_run);
        assert_eq!(parsed.channel, "nightly");
        assert_eq!(parsed.version.as_deref(), Some("0.6.5"));
        assert!(parse_browser_install_args(&["--channel".into(), "beta".into()]).is_err());
    }
}
