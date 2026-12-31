#[cfg(unix)]
use std::collections::HashMap;
#[cfg(unix)]
use std::os::fd::RawFd;
use std::path::PathBuf;
use std::time::Duration;

#[cfg(unix)]
use sikemux_process::vars::{self, OPTIONAL_PTY_ENV};

use crate::frozen::{UpgradeInfo, UPGRADE_INFO_ARG};
use sikemux_wire::protocol::BuildIdentity;
#[cfg(unix)]
use sikemux_wire::protocol::SessionId;

#[cfg(unix)]
use super::handover::{self, Recovery};
use super::host_mode::HostMode;
use super::{ServerConfig, ServerError, DEFAULT_IDLE_EXIT, NEVER_IDLE_EXIT};

const USAGE: &str = "usage: sikemux core [--socket <path>] [--cli-endpoint <path>] [--data-dir <path>] [--mode <personal|org-shed>] [--org-id <id>] [--health-bind <addr>] [--idle-exit-secs N | --no-idle-exit] | --upgrade-info";

#[derive(Default)]
struct CoreArgs {
    socket: Option<PathBuf>,
    idle_exit: Option<Duration>,
    handover_settle: Option<Duration>,
    update_patience: Option<Duration>,
    cli_endpoint: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    mode: HostMode,
    org_id: Option<String>,
    health_bind: Option<String>,
    /// A core a film starts for a while: it reaches other hosts on this computer alone, keeps
    /// its key beside its socket, out of the person's Keychain, shows no island over the notch
    /// and stops everything with the process that started it.
    #[cfg(debug_assertions)]
    throwaway: bool,
    upgrade_info: bool,
    #[cfg(target_os = "macos")]
    watch_handover: Option<PathBuf>,
    #[cfg(unix)]
    resume: Option<PathBuf>,
    #[cfg(unix)]
    listener_fd: Option<RawFd>,
    #[cfg(unix)]
    lock_fd: Option<RawFd>,
    #[cfg(unix)]
    tools_fd: Option<RawFd>,
    #[cfg(unix)]
    model_proxy_fd: Option<RawFd>,
    #[cfg(unix)]
    egress_proxy_fd: Option<RawFd>,
    #[cfg(unix)]
    sessions: Vec<(SessionId, RawFd, Option<u32>)>,
    #[cfg(unix)]
    chat_fds: Vec<RawFd>,
}

fn number<T: std::str::FromStr>(value: Option<String>, flag: &str) -> Result<T, String> {
    value
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| format!("{flag} needs a whole number"))
}

#[cfg(unix)]
fn handed_over_session(value: Option<String>) -> Result<(SessionId, RawFd, Option<u32>), String> {
    let value = value.ok_or("--session needs id:fd:pid")?;
    let mut parts = value.split(':');
    let mut next = || parts.next().ok_or("--session needs id:fd:pid");
    let id = next()?.parse().map_err(|_| "--session has a bad id")?;
    let fd = next()?
        .parse()
        .map_err(|_| "--session has a bad descriptor")?;
    let pid = match next()? {
        "-" => None,
        pid => Some(pid.parse().map_err(|_| "--session has a bad pid")?),
    };
    Ok((id, fd, pid))
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<CoreArgs, String> {
    let mut parsed = CoreArgs::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => {
                parsed.socket = Some(args.next().ok_or("--socket needs a path")?.into());
            }
            "--cli-endpoint" => {
                parsed.cli_endpoint =
                    Some(args.next().ok_or("--cli-endpoint needs a path")?.into());
            }
            "--data-dir" => {
                parsed.data_dir = Some(args.next().ok_or("--data-dir needs a path")?.into());
            }
            "--mode" => {
                let raw = args.next().ok_or("--mode needs 'personal' or 'org-shed'")?;
                parsed.mode = HostMode::parse(&raw)?;
            }
            flag if flag.starts_with("--mode=") => {
                parsed.mode = HostMode::parse(flag.trim_start_matches("--mode="))?;
            }
            "--org-id" => {
                parsed.org_id = Some(args.next().ok_or("--org-id needs an org id")?);
            }
            "--health-bind" => {
                parsed.health_bind = Some(args.next().ok_or("--health-bind needs host:port")?);
            }
            "--idle-exit-secs" => {
                parsed.idle_exit = Some(Duration::from_secs(number(
                    args.next(),
                    "--idle-exit-secs",
                )?));
            }
            "--no-idle-exit" => parsed.idle_exit = Some(NEVER_IDLE_EXIT),
            #[cfg(debug_assertions)]
            "--throwaway" => parsed.throwaway = true,
            "--idle-exit-ms" => {
                parsed.idle_exit = Some(Duration::from_millis(number(
                    args.next(),
                    "--idle-exit-ms",
                )?));
            }
            "--handover-settle-ms" => {
                parsed.handover_settle = Some(Duration::from_millis(number(
                    args.next(),
                    "--handover-settle-ms",
                )?));
            }
            "--update-patience-ms" => {
                parsed.update_patience = Some(Duration::from_millis(number(
                    args.next(),
                    "--update-patience-ms",
                )?));
            }
            #[cfg(unix)]
            "--resume" => {
                parsed.resume = Some(args.next().ok_or("--resume needs a directory")?.into());
            }
            #[cfg(unix)]
            "--listen-fd" => parsed.listener_fd = Some(number(args.next(), "--listen-fd")?),
            #[cfg(unix)]
            "--lock-fd" => parsed.lock_fd = Some(number(args.next(), "--lock-fd")?),
            #[cfg(unix)]
            "--tools-fd" => parsed.tools_fd = Some(number(args.next(), "--tools-fd")?),
            #[cfg(unix)]
            "--model-proxy-fd" => {
                parsed.model_proxy_fd = Some(number(args.next(), "--model-proxy-fd")?)
            }
            #[cfg(unix)]
            "--egress-proxy-fd" => {
                parsed.egress_proxy_fd = Some(number(args.next(), "--egress-proxy-fd")?)
            }
            #[cfg(unix)]
            "--session" => parsed.sessions.push(handed_over_session(args.next())?),
            #[cfg(unix)]
            "--chat-fd" => parsed.chat_fds.push(number(args.next(), "--chat-fd")?),
            flag if flag == UPGRADE_INFO_ARG => parsed.upgrade_info = true,
            #[cfg(target_os = "macos")]
            flag if flag == super::rollback::WATCH_ARG => {
                parsed.watch_handover =
                    Some(args.next().ok_or("--watch-handover needs the app")?.into());
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    Ok(parsed)
}

/// `sikemux core …`: runs the background core in the foreground until it is
/// shut down or sits idle, publishing agents' tool endpoint at
/// `--cli-endpoint`, by default where the CLI looks for it. `args` are the
/// ones after `core`. Returns the exit code.
pub fn main(
    args: impl Iterator<Item = String>,
    build: BuildIdentity,
    plugins: Option<super::plugins::Provided>,
) -> i32 {
    // Read before the environment forgets it, so a core its harness only named this way keeps it.
    let default_socket = crate::default_socket_path();
    // Nothing else runs yet, so the process environment is safe to change.
    #[cfg(unix)]
    forget_starting_terminal();
    #[cfg(unix)]
    if let Some(path) = with_system_path(&std::env::var("PATH").unwrap_or_default()) {
        std::env::set_var("PATH", path);
    }
    #[cfg(unix)]
    sikemux_process::files::raise_open_file_limit();
    let args = match parse_args(args) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("sikemux core: {message}");
            eprintln!("{USAGE}");
            return 2;
        }
    };
    if args.upgrade_info {
        return match serde_json::to_string(&UpgradeInfo::of(&build)) {
            Ok(info) => {
                println!("{info}");
                0
            }
            Err(error) => {
                eprintln!("sikemux core: {error}");
                1
            }
        };
    }
    #[cfg(target_os = "macos")]
    if let Some(bundle) = args.watch_handover {
        let Some(socket) = args.socket else {
            eprintln!(
                "sikemux core: {} needs --socket",
                super::rollback::WATCH_ARG
            );
            return 2;
        };
        return super::rollback::watch(super::rollback::Watch {
            bundle,
            socket,
            cli_endpoint: args.cli_endpoint,
            data_dir: args.data_dir,
            idle_exit: args.idle_exit.unwrap_or(DEFAULT_IDLE_EXIT),
        });
    }
    super::updates::roll_back_a_failing_update(&build.version);
    #[cfg(unix)]
    if let Some(directory) = args.resume {
        let mut recovery = Recovery {
            directory,
            socket: args.socket,
            listener_fd: args.listener_fd,
            lock_fd: args.lock_fd,
            tools_fd: args.tools_fd,
            model_proxy_fd: args.model_proxy_fd,
            egress_proxy_fd: args.egress_proxy_fd,
            cli_endpoint: args.cli_endpoint,
            data_dir: args.data_dir,
            idle_exit: args.idle_exit.unwrap_or(DEFAULT_IDLE_EXIT),
            sessions: args.sessions,
            chat_fds: args.chat_fds,
            inherited: HashMap::new(),
            children: Vec::new(),
            plugins,
        };
        // Taken before anything opens a descriptor of its own.
        recovery.inherited = recovery
            .listed_fds()
            .into_iter()
            .filter_map(|fd| Some((fd, handover::file_type(fd)?)))
            .collect();
        recovery.children = super::reaper::children_now();
        super::log_times::start();
        std::thread::spawn(sikemux_process::user_shell::warm_login_shell_environment);
        sikemux_process::jobs::own();
        let exit = exit_code(super::on_runtime(handover::resume(recovery, build)));
        sikemux_process::jobs::leave();
        super::log_times::flush();
        return exit;
    }
    super::log_times::start();
    let Some(socket) = args.socket.or(default_socket) else {
        eprintln!("sikemux core: HOME is not set, so pass --socket");
        return 2;
    };
    std::thread::spawn(sikemux_process::user_shell::warm_login_shell_environment);
    sikemux_process::jobs::own();
    #[cfg(debug_assertions)]
    let throwaway = args.throwaway;
    let default_idle = match args.mode {
        HostMode::OrgShed => NEVER_IDLE_EXIT,
        HostMode::Personal => DEFAULT_IDLE_EXIT,
    };
    let production = ServerConfig::production(
        socket,
        args.idle_exit.unwrap_or(default_idle),
        args.cli_endpoint
            .or_else(crate::cli::endpoint::default_endpoint_path),
        args.data_dir,
        build,
        plugins,
    );
    let production = ServerConfig {
        notch: production.notch && args.mode != HostMode::OrgShed,
        host_mode: args.mode,
        shed_org_id: args.org_id,
        shed_health_bind: args.health_bind,
        ..production
    };
    #[cfg(debug_assertions)]
    let production = apply_throwaway(production, throwaway);
    let exit = exit_code(super::run(ServerConfig {
        handover_settle: args.handover_settle.unwrap_or(production.handover_settle),
        update_patience: args.update_patience.unwrap_or(production.update_patience),
        ..production
    }));
    sikemux_process::jobs::leave();
    super::log_times::flush();
    exit
}

/// Forgets what Sikemux gave the terminal or agent this core was started
/// from, as when an agent runs `sikemux restart`: that agent's identity, its
/// zsh startup folder and its git shim, which every terminal and agent this
/// core starts would otherwise inherit.
#[cfg(unix)]
fn forget_starting_terminal() {
    // Without the account's folder beside it, the person set it themselves.
    if std::env::var_os(vars::ANTIGRAVITY_HOME).is_some() {
        std::env::remove_var(vars::ANTIGRAVITY_FILE_STORE);
    }
    for name in OPTIONAL_PTY_ENV.iter().chain(&vars::LAUNCHING_SESSION) {
        std::env::remove_var(name);
    }
    sikemux_process::files::forget_stale_tmpdir();
    crate::agent_shell::leave();
    if crate::git_guard::shim::is_browser_shim_env(std::env::var("BROWSER").ok().as_deref()) {
        std::env::remove_var("BROWSER");
    }
    let path = std::env::var("PATH").unwrap_or_default();
    if let Some(path) = crate::git_guard::shim::path_without_shim(&path) {
        std::env::set_var("PATH", path);
    }
    forget_appimage_runtime();
}

/// Forgets what the AppImage set for the app's own GTK and GLib, and hands back the person's
/// `XDG_DATA_DIRS`, which it had put its own folders in front of.
#[cfg(unix)]
fn forget_appimage_runtime() {
    let Ok(appdir) = std::env::var("APPDIR") else {
        return;
    };
    let added = format!("{appdir}/usr/share:/usr/share:");
    if let Some(theirs) = std::env::var("XDG_DATA_DIRS")
        .ok()
        .and_then(|dirs| dirs.strip_prefix(&added).map(str::to_owned))
    {
        match theirs.is_empty() {
            true => std::env::remove_var("XDG_DATA_DIRS"),
            false => std::env::set_var("XDG_DATA_DIRS", theirs),
        }
    }
    for name in vars::APPIMAGE_RUNTIME {
        std::env::remove_var(name);
    }
}

/// `path` with the system folders added when it lacks them. A core keeps
/// the environment it was first started with through every update, and one
/// started without these could never run `security`, `ssh` or `sleep`, so
/// every agent it started read as signed out.
#[cfg(unix)]
fn with_system_path(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = path.split(':').filter(|part| !part.is_empty()).collect();
    let before = parts.len();
    for system in sikemux_process::paths::SYSTEM_PATH {
        if !parts.contains(&system) {
            parts.push(system);
        }
    }
    (parts.len() != before).then(|| parts.join(":"))
}

#[cfg(debug_assertions)]
fn apply_throwaway(production: ServerConfig, throwaway: bool) -> ServerConfig {
    ServerConfig {
        remote_direct_only: production.remote_direct_only || throwaway,
        secret_store: production.secret_store && !throwaway,
        notch: production.notch && !throwaway,
        discover_local_models: production.discover_local_models && !throwaway,
        #[cfg(unix)]
        ends_with: throwaway.then(std::os::unix::process::parent_id),
        ..production
    }
}

#[cfg(all(test, unix))]
mod path_tests {
    use super::with_system_path;

    #[test]
    fn a_path_without_the_system_folders_gets_them_after_its_own() {
        assert_eq!(
            with_system_path("/Users/me/.local/bin:/opt/homebrew/bin").as_deref(),
            Some("/Users/me/.local/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin")
        );
        assert_eq!(with_system_path("/usr/bin:/bin:/usr/sbin:/sbin"), None);
        assert_eq!(
            with_system_path("").as_deref(),
            Some("/usr/bin:/bin:/usr/sbin:/sbin")
        );
    }
}

fn exit_code(result: Result<(), ServerError>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(error @ (ServerError::AlreadyRunning { .. } | ServerError::Unanswering { .. })) => {
            eprintln!("sikemux core: {error}");
            0
        }
        Err(error) => {
            eprintln!("sikemux core: {error}");
            1
        }
    }
}

#[cfg(test)]
mod discovery_gate_tests {
    use std::path::PathBuf;

    use super::{parse_args, ServerConfig};
    use crate::server::is_truthy_env;

    #[test]
    fn server_config_discovers_local_models_by_default() {
        let config = ServerConfig::new(PathBuf::new());
        assert!(config.discover_local_models);
    }

    #[test]
    fn disable_local_model_discovery_env_parses_truthy_values() {
        for truthy in ["1", "true", "TRUE", "True", "yes", "YES", "on", " 1 "] {
            assert!(
                is_truthy_env(Some(truthy)),
                "expected `{truthy}` to disable local model discovery"
            );
        }
        for falsy in [
            None,
            Some(""),
            Some("0"),
            Some("false"),
            Some("no"),
            Some("off"),
        ] {
            assert!(
                !is_truthy_env(falsy),
                "expected `{falsy:?}` to keep local model discovery enabled"
            );
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn throwaway_flag_disables_local_model_discovery() {
        let args = parse_args(["--throwaway".to_owned()].into_iter()).expect("parse --throwaway");
        assert!(args.throwaway);
        let base = ServerConfig::new(PathBuf::new());
        assert!(base.discover_local_models);
        let gated = super::apply_throwaway(base, args.throwaway);
        assert!(!gated.discover_local_models);
    }
}
