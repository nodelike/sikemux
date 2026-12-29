//! The commands that run this host from a terminal: `status`, `login`,
//! `logout`, `start`, `stop`, `restart`, `enable` and `disable`. They are all
//! a host with no window needs to join an account and keep its core running.

use sikemux_wire::protocol::ask;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};
use sikemux_client::client::{ClientError, ClientEvent, CoreClient};
use sikemux_core::client::{self, probe, wait_for_core, ProbeError};
use sikemux_core::waiting;
use sikemux_wire::protocol::{AccountLinkState, Event, RemoteStatus, Request, Response};

use crate::core_start;
use crate::login_item::{self, CoreLaunch, IDENTIFIER};
use crate::style;

pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const SETTLE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long `stop` waits for the core to stop its terminals and agents and answer, before it
/// counts the core as stuck and ends it by signal.
const SHUT_DOWN_ANSWER: Duration = Duration::from_secs(20);
/// How long a restart may take to answer and then to come back: the core first checks its
/// binary starts, then lets its terminals' output and its chats settle.
const RESTART_TIMEOUT: Duration = Duration::from_secs(20);
/// What `status` exits with while the core is not running, as `systemctl status` does.
const NOT_RUNNING: i32 = 3;

pub const COMMANDS: &[&str] = &[
    "status", "login", "logout", "start", "stop", "restart", "enable", "disable", "plugins",
    "update",
];

pub fn run(command: &str, args: &[String]) -> i32 {
    crate::install_tls_crypto();
    let result = match command {
        "status" => return status(args.iter().any(|arg| arg == "--json")),
        "login" => with_core(Work::Login {
            json: args.iter().any(|arg| arg == "--json"),
        }),
        "logout" => with_core(Work::Logout),
        "start" => start(true).map(|_| ()),
        "stop" => stop(),
        "restart" => restart(),
        "enable" => enable(),
        "disable" => disable(),
        "plugins" => plugins(args),
        #[cfg(target_os = "linux")]
        "update" if args == ["--install"] => return crate::update::root::serve(),
        "update" => crate::update::run(args),
        _ => Err(format!("no command named {command}")),
    };
    match result {
        Ok(()) => 0,
        Err(message) => {
            sikemux_hostkit::errln!("  {} {message}", style::red("✗"));
            1
        }
    }
}

enum Work {
    /// With `json`, says the code and the outcome as one JSON line each, for a core signing
    /// this host in over SSH.
    Login {
        json: bool,
    },
    Logout,
}

pub(crate) fn launch() -> Result<CoreLaunch, String> {
    login_item::headless_launch().ok_or_else(|| "HOME is not set".into())
}

pub(crate) fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())
}

fn starts_at_boot() -> Option<PathBuf> {
    #[cfg(windows)]
    if sikemux_trust_service::service::auto_starts() {
        return Some(PathBuf::from(format!(
            "Windows service ({})",
            sikemux_trust_service::service::NAME
        )));
    }
    login_item::path(IDENTIFIER).filter(|path| path.exists())
}

fn running_pid(socket: &Path) -> Option<u32> {
    probe(socket, PROBE_TIMEOUT).ok().map(|hello| hello.pid)
}

/// Whether the core at `socket` stopped, released its lock, and exited within the time a core takes to settle.
fn stopped(socket: &Path, pid: u32) -> bool {
    let deadline = Instant::now() + SETTLE_TIMEOUT;
    let settled = waiting::wait_until(socket, deadline, || {
        (running_pid(socket).is_none() && core_start::stuck(socket).is_none()).then_some(())
    })
    .is_ok_and(|stopped| stopped.is_some());
    settled && core_start::wait_for_exit(pid, deadline)
}

/// Starts the core, through the service that starts it at boot when there is
/// one, so it is never a second core outside it, saying so when `tell` is set. Answers with
/// its socket.
fn start(tell: bool) -> Result<PathBuf, String> {
    let launch = launch()?;
    if let Some(pid) = running_pid(&launch.socket) {
        if tell {
            style::done("The core is already running", &format!("pid {pid}"));
        }
        return Ok(launch.socket);
    }
    if let Some(logs) = launch.log.parent() {
        std::fs::create_dir_all(logs).map_err(|error| error.to_string())?;
    }
    let hello = login_item::start_core(IDENTIFIER, &launch).map_err(|error| error.to_string())?;
    if tell {
        style::done("Started the core", &format!("pid {}", hello.pid));
    }
    Ok(launch.socket)
}

/// The core's socket, starting the core first when none runs.
pub(crate) fn running() -> Result<PathBuf, String> {
    running_telling(true)
}

/// [`running`], saying it started the core only when `tell` is set, as a command whose output
/// another program reads keeps quiet.
fn running_telling(tell: bool) -> Result<PathBuf, String> {
    let socket = launch()?.socket;
    if running_pid(&socket).is_some() {
        return Ok(socket);
    }
    start(tell)
}

/// Stops the core and everything it runs. A core from another release cannot
/// take the request, so it is told by signal.
fn stop() -> Result<(), String> {
    let socket = launch()?.socket;
    login_item::stop_restarting(IDENTIFIER);
    let pid = match probe(&socket, PROBE_TIMEOUT) {
        Err(ProbeError::Rejected { pid, .. }) => return terminate(pid, &socket),
        Err(probed @ (ProbeError::NotRunning(_) | ProbeError::Unanswered(_))) => {
            return match (core_start::stuck(&socket), probed) {
                (Some(pid), _) => end_stuck(pid, &socket),
                (None, ProbeError::Unanswered(error)) => Err(error),
                (None, _) => {
                    style::note("The core is not running.");
                    Ok(())
                }
            };
        }
        Ok(hello) => hello.pid,
    };
    match runtime()?
        .block_on(async { tokio::time::timeout(SHUT_DOWN_ANSWER, shut_down(&socket)).await })
    {
        Ok(Ok(())) => {}
        Ok(Err(ClientError::VersionMismatch { pid, .. })) => return terminate(pid, &socket),
        Ok(Err(error)) => return Err(error.to_string()),
        Err(_) => return end_stuck(pid, &socket),
    }
    if !stopped(&socket, pid) {
        return Err(format!("the core, pid {pid}, is still running"));
    }
    style::done(
        "Stopped the core",
        &format!("pid {pid}, and everything it ran"),
    );
    Ok(())
}

async fn shut_down(socket: &Path) -> Result<(), ClientError> {
    let (client, _events) = CoreClient::connect(socket).await?;
    client.ask(ask::Shutdown { stop_all: true }).await
}

fn end_stuck(pid: u32, socket: &Path) -> Result<(), String> {
    if !core_start::end(socket, pid) {
        return Err(format!("the core, pid {pid}, is still running"));
    }
    style::done(
        "Stopped the core",
        &format!("pid {pid}, which had stopped answering"),
    );
    Ok(())
}

fn terminate(pid: u32, socket: &Path) -> Result<(), String> {
    if !core_start::end(socket, pid) {
        return Err(format!("the core, pid {pid}, is still running"));
    }
    style::done("Stopped the core", &format!("pid {pid}"));
    Ok(())
}

/// Restarts the core from its binary in the same process, as an update does,
/// so its terminals and agents run on through it. Starts it when none runs.
fn restart() -> Result<(), String> {
    let socket = launch()?.socket;
    if let Err(ProbeError::NotRunning(_)) = probe(&socket, PROBE_TIMEOUT) {
        return start(true).map(drop);
    }
    match client::restart(&socket, RESTART_TIMEOUT).map_err(|error| error.to_string())? {
        client::Restart::Done { pid } => style::done(
            "Restarted the core",
            &format!("pid {pid}, with its terminals and agents still running"),
        ),
        client::Restart::Deferred => style::note(
            "The core restarts once its chats can hand their agents over; they run on until then.",
        ),
    }
    Ok(())
}

fn enable() -> Result<(), String> {
    let launch = launch()?;
    let path = login_item::install(IDENTIFIER, &launch).map_err(|error| error.to_string())?;
    style::done("The core starts at boot", &path.display().to_string());
    match running_pid(&launch.socket) {
        None => {
            login_item::start(IDENTIFIER)?;
            wait_for_core(&launch.socket, SETTLE_TIMEOUT).map_err(|error| error.to_string())?;
        }
        Some(_) if cfg!(windows) => login_item::start(IDENTIFIER)?,
        Some(pid) if starts_by_service(pid) => {}
        Some(pid) => style::note(&format!(
            "The core running now, pid {pid}, was started another way; `sikemux stop` and `sikemux start` hand it to the service."
        )),
    }
    Ok(())
}

/// Whether the service started the core with this pid. Only systemd can say;
/// a LaunchAgent's core is the app's own while the app runs.
fn starts_by_service(pid: u32) -> bool {
    if cfg!(target_os = "macos") {
        return true;
    }
    sikemux_process::user_environment::command("systemctl")
        .args(["--user", "show", "-p", "MainPID", "--value"])
        .arg(format!("{}.service", login_item::label(IDENTIFIER)))
        .output()
        .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).trim() == pid.to_string())
}

fn disable() -> Result<(), String> {
    match login_item::remove(IDENTIFIER).map_err(|error| error.to_string())? {
        true => {
            style::done("The core no longer starts at boot", "");
            if running_pid(&launch()?.socket).is_some() {
                style::note("It keeps running until `sikemux stop`.");
            }
        }
        false => style::note("The core was not set to start at boot."),
    }
    Ok(())
}

/// Under sudo it acts for the person who ran sudo, on their core, which it
/// never starts as root.
fn with_core(work: Work) -> Result<(), String> {
    let socket = if crate::update::as_person_of_sudo() {
        let socket = launch()?.socket;
        if running_pid(&socket).is_none() {
            return Err(
                "no core runs for you; run `sikemux start` without sudo, then try again".into(),
            );
        }
        if let Some(uid) = crate::update::sudo_uid() {
            if socket_owner(&socket) != Some(uid) {
                return Err(format!("the core at {} is not yours", socket.display()));
            }
        }
        socket
    } else {
        running_telling(!matches!(work, Work::Login { json: true }))?
    };
    runtime()?.block_on(async {
        let (core, _events) = CoreClient::connect(&socket)
            .await
            .map_err(|error| error.to_string())?;
        match work {
            Work::Login { json: false } => login(&core).await,
            Work::Login { json: true } => login_json(&core).await,
            Work::Logout => {
                let status = core
                    .remote_status()
                    .await
                    .map_err(|error| error.to_string())?;
                if status.owner.is_none() {
                    style::note("This host is not signed in.");
                    return Ok(());
                }
                core.set_owner(None)
                    .await
                    .map_err(|error| app_only_hint("logout", error.to_string()))?;
                style::done("Signed out", "devices already paired stay paired");
                Ok(())
            }
        }
    })
}

/// The user whose process answers at `socket`, as the kernel says.
#[cfg(unix)]
fn socket_owner(socket: &Path) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let stream = std::os::unix::net::UnixStream::connect(socket).ok()?;
    let fd = stream.as_raw_fd();
    #[cfg(target_os = "macos")]
    {
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: fd is a connected socket and both outputs are writable.
        let read = unsafe { libc::getpeereid(fd, &mut uid, &mut gid) } == 0;
        read.then_some(uid)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut credentials = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: credentials and length are valid for the size given, which is
        // what SO_PEERCRED writes.
        let read = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut credentials).cast(),
                &mut length,
            )
        } == 0;
        read.then_some(credentials.uid)
    }
}

#[cfg(windows)]
fn socket_owner(_socket: &Path) -> Option<u32> {
    None
}

fn app_only_hint(command: &str, error: String) -> String {
    if error.contains(sikemux_core::server::APP_ONLY) {
        let action = if command == "logout" {
            "sign out"
        } else {
            "sign in"
        };
        return format!(
            "{error} — {action} from Sikemux's window, or run `sudo sikemux {command}` here"
        );
    }
    error
}

async fn login(core: &CoreClient) -> Result<(), String> {
    let owner = core
        .remote_status()
        .await
        .map_err(|error| error.to_string())?
        .owner;
    if let Some(owner) = owner {
        style::done("Already signed in", &owner);
        style::note("To use another account, run `sikemux logout` first.");
        return Ok(());
    }
    let account = crate::account::sign_in_by_code(core, |signing| {
        sikemux_hostkit::outln!(
            "\n  Open this link to add the host to your account:\n\n    {}\n\n  and enter the code {}, or enter it in Sikemux on your phone.\n",
            style::accent(&signing.url),
            style::bold(&signing.code)
        );
        style::note("Waiting for approval…");
    })
    .await
    .map_err(|error| app_only_hint("login", error))?;
    style::done("Signed in", &account);
    style::note(
        "Your devices and hosts on this account reach it now: it shows in Sikemux on each of them.",
    );
    style::note(
        "This host sends usage and crash reports. To turn that off, set DO_NOT_TRACK=1 in the core's environment.",
    );
    Ok(())
}

async fn login_json(core: &CoreClient) -> Result<(), String> {
    let owner = core
        .remote_status()
        .await
        .map_err(|error| error.to_string())?
        .owner;
    if owner.is_none() {
        crate::account::sign_in_by_code(core, |signing| {
            sikemux_hostkit::outln!("{}", json!({ "code": signing.code, "url": signing.url }));
        })
        .await
        .map_err(|error| app_only_hint("login", error))?;
    }
    let account = core
        .remote_status()
        .await
        .map_err(|error| error.to_string())?
        .owner;
    sikemux_hostkit::outln!(
        "{}",
        json!({ "signedIn": account.is_some(), "account": account })
    );
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    running: bool,
    pid: Option<u32>,
    version: Option<String>,
    socket: PathBuf,
    starts_at_boot: Option<PathBuf>,
    /// Whether the app's window is open, when the app runs at all.
    window: Option<bool>,
    /// That `login --json` signs this host in, which releases before it lack.
    login_json: bool,
    account: Option<String>,
    /// The host's public key, which the account and its devices know it by.
    core_id: Option<String>,
    /// The host's own name, which it signs in to the account under.
    name: Option<String>,
    account_connection: Option<&'static str>,
    remote_access: Option<bool>,
    /// The oldest release the account works with, when this one is older.
    update_required: Option<String>,
    devices: usize,
    connected: usize,
    waiting: usize,
    /// How this host keeps its core current, on a host that updates itself.
    updates: Option<Value>,
    /// On Windows, the integrity the core runs at, the libraries it loaded and its
    /// environment's names.
    #[serde(skip_serializing_if = "Option::is_none")]
    trust: Option<Value>,
    /// What is wrong with this host, worst first, each with what fixes it.
    problems: Vec<crate::problems::Problem>,
}

fn status(json: bool) -> i32 {
    let Some(status) = gather_status() else {
        sikemux_hostkit::errln!("sikemux status: HOME is not set");
        return 1;
    };
    if json {
        sikemux_hostkit::outln!(
            "{}",
            sikemux_base::json::to_string_pretty(&status).unwrap_or_default()
        );
    } else {
        print_status(&status);
    }
    if status.running {
        0
    } else {
        NOT_RUNNING
    }
}

/// What `status --json` says, without the account, the host's name or its key.
pub(crate) fn status_without_identity() -> Value {
    let Some(status) = gather_status() else {
        return json!({ "error": "HOME is not set" });
    };
    serde_json::to_value(Status {
        account: None,
        core_id: None,
        name: None,
        ..status
    })
    .unwrap_or_default()
}

fn gather_status() -> Option<Status> {
    let launch = launch().ok()?;
    let probed = probe(&launch.socket, PROBE_TIMEOUT);
    let older = match probed {
        Err(ProbeError::Rejected { pid, .. }) => Some(pid),
        _ => None,
    };
    let hello = probed.ok();
    let about = hello
        .as_ref()
        .and_then(|_| runtime().ok()?.block_on(about(&launch.socket)).ok());
    let (remote, name, updates, trust) = about.map_or(
        (None, None, None, None),
        |(remote, name, updates, trust)| (Some(remote), Some(name), updates, trust),
    );
    let status = Status {
        running: hello.is_some() || older.is_some(),
        pid: hello.as_ref().map(|hello| hello.pid).or(older),
        version: hello.as_ref().map(|hello| hello.build.version.clone()),
        socket: launch.socket,
        starts_at_boot: starts_at_boot(),
        window: hello
            .as_ref()
            .and_then(|_| crate::cli_client::window_open()),
        login_json: true,
        account: remote.as_ref().and_then(|remote| remote.owner.clone()),
        core_id: remote
            .as_ref()
            .map(|remote| remote.core_id.clone())
            .filter(|id| !id.is_empty()),
        name,
        account_connection: remote
            .as_ref()
            .and_then(|remote| remote.account.as_ref())
            .map(|link| match link.state {
                AccountLinkState::Connecting => "connecting",
                AccountLinkState::Live => "connected",
                AccountLinkState::Offline => "offline, trying again",
                AccountLinkState::Removed => "taken off the account",
            }),
        remote_access: remote.as_ref().map(|remote| remote.enabled),
        devices: remote.as_ref().map_or(0, |remote| remote.devices.len()),
        connected: remote.as_ref().map_or(0, |remote| remote.connected.len()),
        waiting: remote.as_ref().map_or(0, |remote| remote.pending.len()),
        update_required: remote
            .as_ref()
            .and_then(|remote| remote.update_required.as_ref())
            .map(|required| required.minimum.clone()),
        updates,
        trust,
        problems: Vec::new(),
    };
    let status = Status {
        problems: crate::problems::find(&crate::problems::Found {
            running: status.running,
            other_release: older.is_some(),
            account: status.account.as_deref(),
            account_connection: status.account_connection,
            remote_access: status.remote_access,
            update_required: status.update_required.as_deref(),
            updates: status.updates.as_ref(),
        }),
        ..status
    };
    Some(status)
}

fn print_status(status: &Status) {
    let row = |label: &str, value: String| {
        sikemux_hostkit::outln!("  {} {value}", style::dim(&format!("{label:<9}")));
    };
    match (status.pid, &status.version) {
        (Some(pid), Some(version)) => row("Core", format!("running, pid {pid}, version {version}")),
        (Some(pid), None) => row(
            "Core",
            format!(
                "running, pid {pid}, from another release; `sikemux restart` brings it to this one"
            ),
        ),
        _ => row("Core", "not running; start it with `sikemux start`".into()),
    }
    row(
        "At boot",
        status
            .starts_at_boot
            .as_ref()
            .map_or("no; turn it on with `sikemux enable`".into(), |path| {
                format!("yes, from {}", path.display())
            }),
    );
    if !status.running {
        return;
    }
    match status.window {
        Some(true) => row("App", "window open".into()),
        Some(false) if cfg!(target_os = "macos") => row("App", "window closed".into()),
        _ => {}
    }
    let account = match (&status.update_required, &status.account) {
        (Some(minimum), _) => {
            let off = status
                .updates
                .as_ref()
                .is_some_and(|updates| updates["automatic"] == Value::Bool(false));
            let how = match off {
                true if cfg!(windows) => "updates are off; turn them on in Sikemux",
                true => {
                    "updates are off; turn them on in Sikemux or with `sudo sikemux update --on`"
                }
                false if cfg!(windows) => "update with the Sikemux installer",
                false => "update with `sikemux update`",
            };
            format!("off: this release is older than {minimum}, the oldest your account works with; {how}")
        }
        (None, Some(account)) => match status.account_connection {
            Some(connection) => format!("{account}, {connection}"),
            None => account.clone(),
        },
        (None, None) => "not signed in; sign in with `sikemux login`".into(),
    };
    row("Account", account);
    if let Some(enabled) = status
        .remote_access
        .filter(|_| status.update_required.is_none())
    {
        row(
            "Devices",
            format!(
                "{} paired, {} connected, {} waiting; remote access {}",
                status.devices,
                status.connected,
                status.waiting,
                if enabled { "on" } else { "off" }
            ),
        );
    }
    if let Some(updates) = &status.updates {
        row("Updates", updates_row(updates));
    }
    if let Some(integrity) = status
        .trust
        .as_ref()
        .and_then(|trust| trust["integrity"].as_str())
    {
        row("Runs at", format!("{integrity} integrity"));
    }
    let rolled_back = (status.problems.iter()).find(|problem| problem.name == "update-rolled-back");
    if let Some(problem) = rolled_back {
        row("Problem", format!("{}; {}", problem.says, problem.fix));
    }
}

fn updates_row(updates: &Value) -> String {
    let text = |key: &str| updates[key].as_str().unwrap_or_default().to_owned();
    if updates["automatic"] == Value::Bool(false) {
        return if cfg!(windows) {
            format!(
                "off, staying on {}; only you turn them on, in Sikemux",
                text("current")
            )
        } else {
            format!(
                "off, staying on {}; only you turn them on, in Sikemux or with `sudo sikemux update --on`",
                text("current")
            )
        };
    }
    let newest = updates
        .get("available")
        .and_then(|available| available.get("version"))
        .and_then(Value::as_str);
    let checked = updates.get("checked");
    let state = match (updates["state"].as_str(), newest) {
        (Some("downloading" | "installing"), Some(newest)) => format!("installing {newest}"),
        (Some("ready"), Some(newest)) => format!("restarting into {newest}"),
        (Some("failed"), _) => format!("the last update failed: {}", text("error")),
        (_, Some(newest)) => format!("{newest} installs at once"),
        (_, None) => match (
            checked
                .and_then(|checked| checked.get("at"))
                .and_then(Value::as_u64),
            checked
                .and_then(|checked| checked.get("error"))
                .and_then(Value::as_str),
        ) {
            (Some(_), Some(error)) => format!("the last check failed: {error}"),
            (Some(at), None) => format!("up to date, checked {}", ago(at)),
            (None, _) => "not checked yet".to_owned(),
        },
    };
    format!("automatic, {}; {state}", text("current"))
}

fn ago(at_ms: u64) -> String {
    let minutes = sikemux_process::clock::epoch_ms().saturating_sub(at_ms) / 60_000;
    match minutes {
        0 => "just now".to_owned(),
        1..=59 => format!("{minutes} min ago"),
        _ => format!("{}h ago", minutes / 60),
    }
}

fn plugins(args: &[String]) -> Result<(), String> {
    let [verb, plugin] = args else {
        return Err("usage: sikemux plugins login <plugin>".into());
    };
    if verb != "login" {
        return Err(format!("no plugins command named {verb}"));
    }
    let plugin = match plugin.contains('.') {
        true => plugin.clone(),
        false => format!("sikemux.{plugin}"),
    };
    let socket = running()?;
    runtime()?.block_on(plugin_login(&socket, &plugin))
}

/// Signs the host in to a plugin's service through a browser on any machine.
/// A browser on this host comes back to the core by itself; one elsewhere
/// lands on a page that does not load, whose address is pasted back here.
async fn plugin_login(socket: &Path, plugin: &str) -> Result<(), String> {
    const STREAM: u64 = 1;
    let (core, mut events) = CoreClient::connect(socket)
        .await
        .map_err(|error| error.to_string())?;
    core.call(
        "pluginSignIn",
        json!({ "stream": STREAM, "plugin": plugin }),
    )
    .await
    .map_err(|error| error.to_string())?;
    let (pasted_into, mut pasted) = tokio::sync::mpsc::unbounded_channel();
    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(event) = event else {
                    return Err("the core ended the sign-in".into());
                };
                let ClientEvent::Event(Event::Stream { stream: STREAM, items, done, error }) = event else {
                    continue;
                };
                for url in items.iter().filter_map(|item| item["url"].as_str()) {
                    sikemux_hostkit::outln!(
                        "\n  Open this link in a browser on any machine to sign in:\n\n    {}\n\n  If the browser then lands on a page that does not load, paste its address here.\n",
                        style::accent(url)
                    );
                    style::note("Waiting for the sign-in…");
                    let pasted_into = pasted_into.clone();
                    std::thread::spawn(move || {
                        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                            if pasted_into.send(line).is_err() {
                                break;
                            }
                        }
                    });
                }
                if let Some(error) = error {
                    return Err(error.get("message").and_then(Value::as_str).unwrap_or("the sign-in failed").to_owned());
                }
                if done {
                    style::done("Signed in", plugin);
                    return Ok(());
                }
            },
            Some(landed) = pasted.recv() => {
                if landed.trim().is_empty() {
                    continue;
                }
                if let Err(error) = core.call("signInCallback", json!({ "target": landed })).await {
                    sikemux_hostkit::errln!("  {} {error}", style::red("✗"));
                }
            }
        }
    }
}

/// What the core says of remote access, the host's own name, and how it
/// updates when it updates itself.
async fn about(
    socket: &Path,
) -> Result<(RemoteStatus, String, Option<Value>, Option<Value>), String> {
    let (core, _events) = CoreClient::connect(socket)
        .await
        .map_err(|error| error.to_string())?;
    let remote = core
        .remote_status()
        .await
        .map_err(|error| error.to_string())?;
    match core
        .request(Request::Host)
        .await
        .map_err(|error| error.to_string())?
    {
        Response::Host { host } => {
            let updates = core
                .call("updateStatus", json!({}))
                .await
                .ok()
                .filter(|updates| updates["automatic"].is_boolean());
            let trust = match cfg!(windows) {
                true => core.call("trustReport", json!({})).await.ok(),
                false => None,
            };
            let name = host
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            Ok((remote, name, updates, trust))
        }
        _ => Err("the core answered with something else".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::app_only_hint;

    #[test]
    fn app_only_hint_explains_window_and_sudo_fallback() {
        let login = app_only_hint("login", sikemux_core::server::APP_ONLY.into());
        assert!(login.contains(sikemux_core::server::APP_ONLY));
        assert!(login.contains("sudo sikemux login"));

        let logout = app_only_hint("logout", sikemux_core::server::APP_ONLY.into());
        assert!(logout.contains(sikemux_core::server::APP_ONLY));
        assert!(logout.contains("sudo sikemux logout"));

        assert_eq!(
            app_only_hint("login", "network error".into()),
            "network error"
        );
    }
}
