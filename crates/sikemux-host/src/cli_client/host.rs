//! `sikemux host doctor` — read-only host readiness audit, live post-install smoke checks
//! (`--smoke`), and strictly opt-in always-on Linux host tuning (`--tune`).

use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::time::Duration;

use serde_json::{json, Value};
use sikemux_client::client::CoreClient;
use sikemux_core::client::{probe, ProbeError};
use sikemux_core::server::host_doctor::{
    self, CheckStatus, DoctorCheck, DoctorReport, RuntimeFacts, TunePlan,
};
use sikemux_wire::protocol::{AccountLinkState, Request, Response};

use crate::headless;
use crate::login_item::{self, IDENTIFIER};
use crate::style;

const CORE_RPC_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) fn host(args: &[String]) -> Result<i32, String> {
    let Some((sub, rest)) = args.split_first() else {
        return Err(
            "usage: sikemux host doctor [--smoke] [--json] [--tune [--dry-run] [--yes]]".into(),
        );
    };
    match sub.as_str() {
        "doctor" => doctor(rest),
        other => Err(format!(
            "no host command named {other}; run `sikemux help host` for options"
        )),
    }
}

fn doctor(args: &[String]) -> Result<i32, String> {
    let mut json_out = false;
    let mut smoke = false;
    let mut tune = false;
    let mut dry_run = false;
    let mut yes = false;

    for arg in args {
        match arg.as_str() {
            "--json" => json_out = true,
            "--smoke" => smoke = true,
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

    crate::install_tls_crypto();
    let rt = headless::runtime()?;

    if tune {
        return rt.block_on(run_tune(dry_run, yes, json_out));
    }

    let report = rt.block_on(async {
        let runtime_facts = collect_runtime_facts().await;
        if smoke {
            host_doctor::run_smoke(runtime_facts).await
        } else {
            host_doctor::run_doctor(runtime_facts).await
        }
    });

    if json_out {
        let text = serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?;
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
        let text = serde_json::to_string_pretty(&plan).map_err(|error| error.to_string())?;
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
