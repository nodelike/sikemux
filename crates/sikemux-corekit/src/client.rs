//! The core's client, and finding or starting the core on this machine.

#[cfg(not(target_os = "macos"))]
use sikemux_process::command::Stdio;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::frozen::{FrozenReply, FrozenRequest};
use crate::waiting;
use sikemux_client::client::{hello_frame, hello_reply, ClientError, CoreHello};
use sikemux_client::local::{connect_sync, SyncStream};
use sikemux_wire::protocol::{
    encode_frozen, read_frame_sync, BuildIdentity, FrameKind, ServerMessage, PROTOCOL_VERSION,
};

const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const START_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum ProbeError {
    NotRunning(io::Error),
    Rejected { version: u32, pid: u32 },
    Unanswered(String),
}

pub fn probe(socket: &Path, timeout: Duration) -> Result<CoreHello, ProbeError> {
    let mut stream = connect_sync(socket, timeout).map_err(ProbeError::NotRunning)?;
    let unanswered = |error: &dyn std::fmt::Display| ProbeError::Unanswered(error.to_string());
    let hello = hello_frame().map_err(|error| unanswered(&error))?;
    stream
        .write_all(&hello)
        .map_err(|error| unanswered(&error))?;
    let frame = read_frame_sync(&mut stream)
        .map_err(|error| unanswered(&error))?
        .ok_or_else(|| ProbeError::Unanswered("closed without answering".into()))?;
    if frame.kind != FrameKind::Control {
        return Err(ProbeError::Unanswered("unexpected frame".into()));
    }
    let message = sikemux_base::json::from_slice::<ServerMessage>(&frame.payload)
        .map_err(|error| unanswered(&error))?;
    match hello_reply(message) {
        Ok(hello) => Ok(hello),
        Err(ClientError::VersionMismatch { version, pid, .. }) => {
            Err(ProbeError::Rejected { version, pid })
        }
        Err(error) => Err(unanswered(&error)),
    }
}

/// Sends one of the requests every core answers, whatever protocol it speaks.
/// An upgrade is answered before the core replaces itself.
pub fn frozen_request(
    socket: &Path,
    request: &FrozenRequest,
    timeout: Duration,
) -> Result<FrozenReply, ClientError> {
    send_frozen(socket, request, timeout).map(|(reply, _)| reply)
}

/// [`frozen_request`], keeping the connection open for what the core says after.
fn send_frozen(
    socket: &Path,
    request: &FrozenRequest,
    timeout: Duration,
) -> Result<(FrozenReply, SyncStream), ClientError> {
    let mut stream = connect_sync(socket, timeout)?;
    stream.write_all(&encode_frozen(request)?)?;
    let reply = read_frozen(&mut stream)?
        .ok_or_else(|| ClientError::Handshake("the core closed without answering".into()))?;
    Ok((reply, stream))
}

fn read_frozen(stream: &mut SyncStream) -> Result<Option<FrozenReply>, ClientError> {
    let Some(frame) = read_frame_sync(stream)? else {
        return Ok(None);
    };
    if frame.kind != FrameKind::Frozen {
        return Err(ClientError::Handshake(
            "the core answered with another kind of frame".into(),
        ));
    }
    Ok(Some(sikemux_base::json::from_slice(&frame.payload)?))
}

pub enum Restart {
    /// The core at `pid` runs again from its own binary, with every session and chat.
    Done { pid: u32 },
    /// The core restarts once its chats can carry their agents over.
    Deferred,
}

/// Asks the core at `socket` to restart from its own binary in the same process,
/// keeping every session and chat, and waits up to `timeout` for each step.
pub fn restart(socket: &Path, timeout: Duration) -> Result<Restart, ClientError> {
    let (reply, mut stream) = send_frozen(socket, &FrozenRequest::Restart, timeout)?;
    match reply {
        FrozenReply::Accepted => {}
        FrozenReply::Deferred { .. } => return Ok(Restart::Deferred),
        FrozenReply::Refused { message } => return Err(ClientError::Core(message)),
        FrozenReply::UpdateBlockers { .. } => {
            return Err(ClientError::Handshake(
                "the core answered another request".into(),
            ))
        }
    }
    // Once the new binary runs, the connection closes without a word; the
    // core speaks again only to say the restart failed.
    if let Ok(Some(FrozenReply::Refused { message })) = read_frozen(&mut stream) {
        return Err(ClientError::Core(format!(
            "the core carried on as it was: {message}"
        )));
    }
    wait_for_core(socket, timeout).map(|hello| Restart::Done { pid: hello.pid })
}

/// Waits for the core at `socket`, which accepted an upgrade while it was
/// `pid` running `old`, to answer again from the same process with another
/// build. The same build answering means the upgrade failed and the old core
/// carried on. Without `old`, the old core spoke another protocol, so any
/// answer from the same process is the new build.
pub fn await_upgrade(
    socket: &Path,
    pid: u32,
    old: Option<&BuildIdentity>,
    timeout: Duration,
) -> Result<CoreHello, ClientError> {
    wait_for_new_build(socket, pid, old, timeout, false)
}

/// Like [`await_upgrade`] for an upgrade the core deferred: it goes on
/// answering as the old build until its chats can be carried over.
pub fn await_deferred_upgrade(
    socket: &Path,
    pid: u32,
    old: Option<&BuildIdentity>,
    timeout: Duration,
) -> Result<CoreHello, ClientError> {
    wait_for_new_build(socket, pid, old, timeout, true)
}

fn wait_for_new_build(
    socket: &Path,
    pid: u32,
    old: Option<&BuildIdentity>,
    timeout: Duration,
    deferred: bool,
) -> Result<CoreHello, ClientError> {
    let deadline = Instant::now() + timeout;
    let is_old = |hello: &CoreHello| old.is_some_and(|old| hello.build.same_build(old));
    let settled = waiting::wait_until(socket, deadline, || {
        let timed_out = Instant::now() >= deadline;
        match probe(socket, PROBE_TIMEOUT) {
            Ok(hello) if hello.pid != pid => Some(Err(ClientError::Core(format!(
                "a new core (pid {}) answered instead of the upgraded one (pid {pid})",
                hello.pid
            )))),
            Ok(hello) if !is_old(&hello) => Some(Ok(hello)),
            Ok(_) if !deferred || timed_out => Some(Err(ClientError::Core(
                "the core could not replace itself and carried on as it was".into(),
            ))),
            Err(ProbeError::Rejected {
                pid: answered,
                version,
            }) if answered == pid && version != PROTOCOL_VERSION && (!deferred || timed_out) => {
                Some(Err(ClientError::VersionMismatch {
                    version,
                    pid,
                    message: format!(
                        "the upgraded core speaks protocol version {version}, not {PROTOCOL_VERSION}"
                    ),
                }))
            }
            _ => None,
        }
    })?;
    settled.unwrap_or_else(|| {
        Err(ClientError::Core(format!(
            "the core did not come back within {timeout:?} of accepting an upgrade"
        )))
    })
}

/// `<binary> core --socket <socket> <args>`, and `log` open for its output to be added to.
fn core_command(
    socket: &Path,
    binary: &Path,
    log: &Path,
    args: &[OsString],
) -> io::Result<(sikemux_process::command::Command, std::fs::File)> {
    if let Some(folder) = log.parent() {
        sikemux_process::files::private_folder(folder)?;
    }
    let mut options = sikemux_process::files::private_options();
    options.create(true).append(true);
    let log = options.open(log)?;
    let mut command = sikemux_process::user_environment::command(binary);
    command.arg("core").arg("--socket").arg(socket).args(args);
    Ok((command, log))
}

/// Starts the core in its own session, detached from the caller.
fn start_detached(socket: &Path, binary: &Path, log: &Path, args: &[OsString]) -> io::Result<()> {
    let (command, log) = core_command(socket, binary, log, args)?;
    #[cfg(target_os = "macos")]
    return spawn_responsible(&command, &log);
    #[cfg(all(unix, not(target_os = "macos")))]
    return spawn_double_forked(command, log);
    #[cfg(windows)]
    return spawn_detached(command, log).map(drop);
}

/// Starts the core detached, for a caller that follows its process rather than its answer.
#[cfg(windows)]
pub fn start_core(
    socket: &Path,
    binary: &Path,
    log: &Path,
    args: &[OsString],
) -> io::Result<sikemux_process::command::Child> {
    let (command, log) = core_command(socket, binary, log, args)?;
    spawn_detached(command, log)
}

/// The core outlives the app, so it leaves any job the app runs in when the job lets it.
#[cfg(windows)]
pub fn spawn_detached(
    mut command: sikemux_process::command::Command,
    log: std::fs::File,
) -> io::Result<sikemux_process::command::Child> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS,
    };

    // Windows hands a child every inheritable handle, so a core would otherwise keep
    // the caller's stdout pipe open and whoever reads it would wait for the core to exit.
    let own = [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ];
    for handle in own.into_iter().filter(|handle| !handle.is_null()) {
        // SAFETY: the handle is this process's own standard handle, open for its life;
        // clearing its inherit flag changes nothing else about it.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
    command
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    let detached = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    match command
        .creation_flags(detached | CREATE_BREAKAWAY_FROM_JOB)
        .spawn()
    {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            command.creation_flags(detached).spawn()
        }
        started => started,
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn spawn_double_forked(
    mut command: sikemux_process::command::Command,
    log: std::fs::File,
) -> io::Result<()> {
    command
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    // SAFETY: the hook runs in the forked child before exec and calls only
    // fork, setsid and _exit, which are async-signal-safe. The intermediate
    // child exits at once, so the core is never the caller's child and is
    // never left a zombie.
    unsafe {
        command.pre_exec(|| match libc::fork() {
            -1 => Err(io::Error::last_os_error()),
            0 => {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            }
            _ => libc::_exit(0),
        });
    }
    command.spawn()?.wait()?;
    Ok(())
}

/// macOS charges a permission such as Screen Recording to the process
/// responsible for the one asking. Without this, every shell and agent the
/// core starts answers for itself, and the person's grant to Sikemux never
/// reaches them.
#[cfg(target_os = "macos")]
fn spawn_responsible(
    command: &sikemux_process::command::Command,
    log: &std::fs::File,
) -> io::Result<()> {
    use std::os::fd::AsFd;
    sikemux_process::detached::spawn(
        command,
        sikemux_process::detached::Detached {
            stdout: Some(log.as_fd()),
            stderr: Some(log.as_fd()),
            own_session: true,
            responsible_for_itself: true,
        },
    )
    .map(drop)
}

fn rejected(socket: &Path, version: u32, pid: u32) -> ClientError {
    ClientError::VersionMismatch {
        version,
        pid,
        message: format!(
            "the Sikemux core at {} (pid {pid}) speaks protocol version {version}, not {PROTOCOL_VERSION}",
            socket.display()
        ),
    }
}

/// The core at `socket` once it answers, waiting up to `timeout` for one
/// that is starting.
pub fn wait_for_core(socket: &Path, timeout: Duration) -> Result<CoreHello, ClientError> {
    let found = waiting::wait_until(socket, Instant::now() + timeout, || {
        match probe(socket, PROBE_TIMEOUT) {
            Ok(hello) => Some(Ok(hello)),
            Err(ProbeError::Rejected { version, pid }) => Some(Err(rejected(socket, version, pid))),
            Err(ProbeError::NotRunning(_) | ProbeError::Unanswered(_)) => None,
        }
    })?;
    found.unwrap_or(Err(ClientError::StartTimeout(timeout)))
}

pub fn ensure_running(
    socket: &Path,
    binary: &Path,
    log: &Path,
    args: &[OsString],
) -> Result<CoreHello, ClientError> {
    match probe(socket, PROBE_TIMEOUT) {
        Ok(hello) => return Ok(hello),
        Err(ProbeError::Rejected { version, pid }) => return Err(rejected(socket, version, pid)),
        Err(ProbeError::NotRunning(_) | ProbeError::Unanswered(_)) => {}
    }
    start_detached(socket, binary, log, args)?;
    wait_for_core(socket, START_TIMEOUT)
}
