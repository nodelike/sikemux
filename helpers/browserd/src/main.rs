//! Standalone headless Linux browser daemon (`sikemux-browserd`).
//!
//! Runs WebKitGTK 4.1 (`crates/sikemux-browser`) inside a private `Xvfb` display,
//! registers with the local `sikemux-host` core via `registerHeadlessBrowser`, and exits
//! automatically after an idle period so Linux hosts pay `0 MiB` at rest.

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("sikemux-browserd is only supported on Linux hosts");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
mod host;
#[cfg(target_os = "linux")]
mod ipc;
#[cfg(target_os = "linux")]
mod sandbox;
#[cfg(target_os = "linux")]
mod xvfb;

#[cfg(target_os = "linux")]
fn main() {
    if let Err(error) = linux_main() {
        eprintln!("sikemux-browserd: {error}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "linux")]
enum CliAction {
    Help,
    Version,
    Run(CliArgs),
}

#[cfg(target_os = "linux")]
struct CliArgs {
    socket: Option<std::path::PathBuf>,
    data_dir: Option<std::path::PathBuf>,
    idle_timeout: std::time::Duration,
    allow_container_no_userns: bool,
    self_test: bool,
}

#[cfg(target_os = "linux")]
const HELP: &str = "\
Usage: sikemux-browserd --socket <path> [options]
       sikemux-browserd --self-test [--allow-container-no-userns]

Options:
  --socket <path>               Local Unix socket of the sikemux-host core
  --data-dir <path>             Core data directory for persistent browser profiles
  --idle-timeout <secs>         Seconds with no tabs/streams before exiting (default: 900)
  --allow-container-no-userns   Allow running without bubblewrap userns inside containers
  --self-test                   Run an offline WebKitGTK + Xvfb smoke check and exit
  -h, --help                    Show this help message
  -V, --version                 Show the version
";

#[cfg(target_os = "linux")]
fn parse_args<I: IntoIterator<Item = String>>(iter: I) -> Result<CliAction, String> {
    let mut socket = None;
    let mut data_dir = None;
    let mut idle_timeout_secs: u64 = 15 * 60;
    let mut allow_container_no_userns = false;
    let mut self_test = false;

    let mut args = iter.into_iter().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(CliAction::Help),
            "-V" | "--version" => return Ok(CliAction::Version),
            "--socket" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--socket requires a path".to_owned())?;
                socket = Some(std::path::PathBuf::from(value));
            }
            "--data-dir" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--data-dir requires a path".to_owned())?;
                data_dir = Some(std::path::PathBuf::from(value));
            }
            "--idle-timeout" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--idle-timeout requires seconds".to_owned())?;
                idle_timeout_secs = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --idle-timeout value: {raw}"))?
                    .clamp(30, 24 * 60 * 60);
            }
            "--allow-container-no-userns" => {
                allow_container_no_userns = true;
            }
            "--self-test" => {
                self_test = true;
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
    }

    if !self_test && socket.is_none() {
        return Err("missing required --socket <path> (or pass --self-test)".to_owned());
    }

    Ok(CliAction::Run(CliArgs {
        socket,
        data_dir,
        idle_timeout: std::time::Duration::from_secs(idle_timeout_secs),
        allow_container_no_userns,
        self_test,
    }))
}

#[cfg(target_os = "linux")]
fn linux_main() -> Result<(), String> {
    use std::sync::Arc;

    let args = match parse_args(std::env::args())? {
        CliAction::Help => {
            print!("{HELP}");
            return Ok(());
        }
        CliAction::Version => {
            println!("sikemux-browserd {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        CliAction::Run(args) => args,
    };

    // Strict startup order before GTK or Tokio spawns any threads:
    // 1. Verify bubblewrap userns sandbox (or apply explicit container opt-in).
    sandbox::check_and_configure(args.allow_container_no_userns)?;

    // 2. Start private Xvfb and bind GTK exclusively to it.
    let xvfb = xvfb::Xvfb::start(1920, 1200)?;
    std::env::set_var("DISPLAY", xvfb.display());
    std::env::set_var("GDK_BACKEND", "x11");
    std::env::remove_var("WAYLAND_DISPLAY");

    // 3. Configure WebKitGTK rendering before any WebView is constructed.
    sikemux_browser::choose_page_rendering();

    // 4. Create off-screen GTK parent window on our Xvfb display and boot BrowserManager.
    let host = Arc::new(host::HeadlessHost::new(1920, 1200, args.data_dir)?);
    let engine = sikemux_browser::BrowserManager::new(host.clone());
    host.attach_manager(&engine);
    engine.set_window_draws_in(0, true);

    let outcome = if args.self_test {
        run_self_test(&engine, &host)
    } else {
        let socket = args
            .socket
            .ok_or_else(|| "missing required --socket <path>".to_owned())?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("sikemux-browserd")
            .build()
            .map_err(|error| format!("failed to build tokio runtime: {error}"))?;
        runtime.block_on(ipc::run(&socket, args.idle_timeout, engine, host))
    };

    drop(xvfb);
    outcome
}

#[cfg(target_os = "linux")]
fn run_self_test(
    engine: &sikemux_browser::BrowserManager,
    host: &host::HeadlessHost,
) -> Result<(), String> {
    use serde_json::json;
    use sikemux_base::cli::protocol::HarnessRequest;

    let agent_id = "browserd-self-test";
    host.ensure_bounds(agent_id);

    let nav = HarnessRequest {
        id: "self-test-nav".into(),
        project: "/".into(),
        agent_id: Some(agent_id.into()),
        method: "browser.navigate".into(),
        params: json!({
            "url": "data:text/html,<!doctype html><html><head><title>browserd-ok</title></head><body><h1>sikemux-browserd-ok</h1></body></html>"
        }),
    };
    let nav_res = sikemux_browser::tools::execute_with_host(engine, &nav, None, None, &[])?;

    let eval = HarnessRequest {
        id: "self-test-eval".into(),
        project: "/".into(),
        agent_id: Some(agent_id.into()),
        method: "browser.evaluate".into(),
        params: json!({
            "script": "({ heading: document.querySelector('h1')?.textContent || '', title: document.title })"
        }),
    };
    let eval_res = sikemux_browser::tools::execute_with_host(engine, &eval, None, None, &[])?;

    let state = HarnessRequest {
        id: "self-test-state".into(),
        project: "/".into(),
        agent_id: Some(agent_id.into()),
        method: "browser.state".into(),
        params: json!({}),
    };
    let state_res = sikemux_browser::tools::execute_with_host(engine, &state, None, None, &[])?;

    let shot_path = std::env::temp_dir().join(format!(
        "sikemux-browserd-selftest-{}.png",
        std::process::id()
    ));
    let shot = HarnessRequest {
        id: "self-test-shot".into(),
        project: "/".into(),
        agent_id: Some(agent_id.into()),
        method: "browser.screenshot".into(),
        params: json!({ "path": shot_path.to_string_lossy() }),
    };
    let shot_res = sikemux_browser::tools::execute_with_host(engine, &shot, None, None, &[])?;
    let shot_bytes = std::fs::metadata(&shot_path).map(|m| m.len()).unwrap_or(0);
    let _ = std::fs::remove_file(&shot_path);

    let close = HarnessRequest {
        id: "self-test-close".into(),
        project: "/".into(),
        agent_id: Some(agent_id.into()),
        method: "browser.tab.close".into(),
        params: json!({}),
    };
    let _ = sikemux_browser::tools::execute_with_host(engine, &close, None, None, &[]);

    let summary = json!({
        "ok": true,
        "navigate": nav_res,
        "evaluate": eval_res,
        "stateTitle": state_res.get("title"),
        "screenshotBytes": shot_bytes,
        "screenshotPathReported": shot_res.get("path").is_some(),
        "idleForReap": engine.is_idle_for_reap(),
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&summary).unwrap_or_else(|_| "{\"ok\":true}".into())
    );
    if shot_bytes == 0 {
        return Err("self-test screenshot produced 0 bytes".into());
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{parse_args, CliAction};

    #[test]
    fn parses_daemon_and_self_test_flags() {
        let CliAction::Run(daemon) = parse_args([
            "sikemux-browserd".into(),
            "--socket".into(),
            "/tmp/core.sock".into(),
            "--idle-timeout".into(),
            "600".into(),
            "--data-dir".into(),
            "/tmp/data".into(),
            "--allow-container-no-userns".into(),
        ])
        .expect("daemon args") else {
            panic!("expected Run");
        };
        assert_eq!(
            daemon.socket.as_deref(),
            Some(std::path::Path::new("/tmp/core.sock"))
        );
        assert_eq!(daemon.idle_timeout.as_secs(), 600);
        assert!(daemon.allow_container_no_userns);
        assert!(!daemon.self_test);

        let CliAction::Run(selftest) =
            parse_args(["sikemux-browserd".into(), "--self-test".into()]).expect("self-test args")
        else {
            panic!("expected Run");
        };
        assert!(selftest.self_test);
        assert!(selftest.socket.is_none());

        assert!(matches!(
            parse_args(["sikemux-browserd".into(), "--help".into()]).expect("help"),
            CliAction::Help
        ));
        assert!(matches!(
            parse_args(["sikemux-browserd".into(), "--version".into()]).expect("version"),
            CliAction::Version
        ));

        assert!(parse_args(["sikemux-browserd".into()]).is_err());
    }
}
