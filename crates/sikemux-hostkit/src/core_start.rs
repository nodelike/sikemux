//! Starting the core for an app, and keeping it on the app's build: a core of
//! another build is moved to this one in place, keeping every session and
//! chat. Every app that talks to the core starts it here, then connects to it
//! its own way.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sikemux_client::client::{ClientError, CoreHello};
use sikemux_corekit::build::older_version;
use sikemux_corekit::client::await_deferred_upgrade;
use sikemux_corekit::client::await_upgrade;
use sikemux_corekit::client::frozen_request;
use sikemux_corekit::client::{probe, ProbeError};
use sikemux_corekit::frozen::FrozenReply;
use sikemux_corekit::frozen::FrozenRequest;
use sikemux_wire::protocol::{BuildIdentity, PROTOCOL_VERSION};

use crate::login_item::{start_core, CoreLaunch};

#[cfg(unix)]
#[path = "core_start/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "core_start/windows.rs"]
mod platform;

/// The core first checks that the new binary starts, which can take a while
/// the first time macOS sees it.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(15);
const RETURN_TIMEOUT: Duration = Duration::from_secs(20);
/// A core with chat turns running updates once they end, which it gives two
/// minutes.
const DEFERRED_RETURN_TIMEOUT: Duration = Duration::from_secs(150);
/// How long a core that holds its lock gets to answer before it counts as stuck.
const STUCK_PROBE: Duration = Duration::from_millis(1500);

pub enum Upgrade {
    Done,
    /// The core goes on as it is until its chats can be carried over, then
    /// updates and drops its connections, which come back to the updated core.
    Deferred,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Started {
    Ready,
    /// The running core deferred replacing itself until its chats can carry over, so it will
    /// close its connections when it hands over.
    Upgrading,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopPhase {
    Stopping,
    ForceStopping,
}

pub(super) type StopStep = (StopPhase, fn(u32), Duration);

#[derive(Debug)]
pub enum StartError {
    Unreachable(ClientError),
    /// A core holds the single-instance lock at the socket but does not answer probes.
    Stuck {
        pid: u32,
    },
    /// A core of another protocol answers at the socket and could not be
    /// moved to this build, so this app cannot talk to it.
    Incompatible {
        pid: u32,
        reason: String,
    },
}

enum LookupError {
    Client(ClientError),
    Stuck(u32),
}

fn start_or_detect_stuck(identifier: &str, launch: &CoreLaunch) -> Result<CoreHello, LookupError> {
    if let Some(pid) = sikemux_corekit::lock::lock_holder(&launch.socket) {
        match probe(&launch.socket, STUCK_PROBE) {
            Ok(hello) => return Ok(hello),
            Err(ProbeError::Rejected { version, pid }) => {
                return Err(LookupError::Client(ClientError::VersionMismatch {
                    version,
                    pid,
                    message: format!(
                        "core speaks protocol {version}, this client speaks {PROTOCOL_VERSION}"
                    ),
                }));
            }
            Err(_) => {
                if sikemux_corekit::lock::lock_holder(&launch.socket) == Some(pid) {
                    return Err(LookupError::Stuck(pid));
                }
            }
        }
    }
    start_core(identifier, launch).map_err(LookupError::Client)
}

/// Makes sure a core this app can talk to answers at the launch's socket:
/// starts one, through the login item when it is installed, or moves the one
/// running to `build`, unless it runs a newer release. A core with chats that cannot be carried over yet is
/// left on its build until they can, unless `force`.
pub async fn start(
    identifier: &str,
    launch: &CoreLaunch,
    build: &BuildIdentity,
    force: bool,
) -> Result<Started, StartError> {
    let found = {
        let (identifier, launch) = (identifier.to_owned(), launch.clone());
        sikemux_base::runtime::spawn_blocking(move || start_or_detect_stuck(&identifier, &launch))
            .await
            .map_err(|error| StartError::Unreachable(ClientError::Core(error.to_string())))?
    };
    let binary = launch.binary.clone();
    match found {
        Ok(hello) if hello.build.same_build(build) && runs(hello.pid, &binary) => {
            Ok(Started::Ready)
        }
        Ok(hello) if older_version(&build.version, &hello.build.version) => {
            crate::errln!(
                "Sikemux {} uses the newer core already running ({} {}) as it is",
                build.version,
                hello.build.version,
                hello.build.commit
            );
            Ok(Started::Ready)
        }
        Ok(hello) => {
            let old = (!hello.build.same_build(build)).then_some(hello.build);
            match upgrade(&launch.socket, binary, hello.pid, old, force, false).await {
                Ok(Upgrade::Done) => Ok(Started::Ready),
                Ok(Upgrade::Deferred) => {
                    crate::errln!(
                        "Sikemux's core updates once its chats can be carried over; using it as it is until then"
                    );
                    Ok(Started::Upgrading)
                }
                Err(message) => {
                    crate::errln!("Sikemux keeps its core as it is: {message}");
                    Ok(Started::Ready)
                }
            }
        }
        Err(LookupError::Stuck(pid)) => Err(StartError::Stuck { pid }),
        Err(LookupError::Client(ClientError::VersionMismatch {
            version,
            pid,
            message,
        })) if version > PROTOCOL_VERSION => Err(StartError::Incompatible {
            pid,
            reason: message,
        }),
        Err(LookupError::Client(ClientError::VersionMismatch { pid, message, .. })) => {
            upgrade(&launch.socket, binary, pid, None, force, true)
                .await
                .map(|_| Started::Ready)
                .map_err(|reason| StartError::Incompatible {
                    pid,
                    reason: format!("{message}, and it could not be updated: {reason}"),
                })
        }
        Err(LookupError::Client(error)) => Err(StartError::Unreachable(error)),
    }
}

/// Whether the core `pid` runs from `binary`, such as the core the installer set up
/// rather than one inside an AppImage. Where the system cannot tell, it counts as so.
fn runs(pid: u32, binary: &Path) -> bool {
    if cfg!(target_os = "linux") {
        let target =
            sikemux_process::files::real_path(binary).unwrap_or_else(|_| binary.to_path_buf());
        std::fs::read_link(format!("/proc/{pid}/exe")).map_or(true, |exe| exe == target)
    } else {
        true
    }
}

/// Asks the core at `socket` to replace itself with `binary`, and waits for
/// it to answer from the same process again. Without `old`, the core speaks
/// another protocol and could not say which build it runs. A core that defers
/// is waited for only when `wait_if_deferred`.
pub async fn upgrade(
    socket: &Path,
    binary: PathBuf,
    pid: u32,
    old: Option<BuildIdentity>,
    force: bool,
    wait_if_deferred: bool,
) -> Result<Upgrade, String> {
    let socket = socket.to_owned();
    let upgraded = sikemux_base::runtime::spawn_blocking(move || {
        let request = FrozenRequest::Upgrade { binary, force };
        match frozen_request(&socket, &request, ANSWER_TIMEOUT) {
            Ok(FrozenReply::Accepted) => await_upgrade(&socket, pid, old.as_ref(), RETURN_TIMEOUT)
                .map(Some)
                .map_err(|error| error.to_string()),
            Ok(FrozenReply::Deferred { .. }) if wait_if_deferred => {
                await_deferred_upgrade(&socket, pid, old.as_ref(), DEFERRED_RETURN_TIMEOUT)
                    .map(Some)
                    .map_err(|error| error.to_string())
            }
            Ok(FrozenReply::Deferred { .. }) => Ok(None),
            Ok(FrozenReply::Refused { message }) => Err(message),
            Ok(FrozenReply::UpdateBlockers { .. }) => {
                Err("the core answered another request".to_owned())
            }
            Err(error) => Err(error.to_string()),
        }
    })
    .await
    .map_err(|error| error.to_string())??;
    let Some(upgraded) = upgraded else {
        return Ok(Upgrade::Deferred);
    };
    crate::errln!(
        "Sikemux updated its core (pid {pid}) to {} {}",
        upgraded.build.version,
        upgraded.build.commit
    );
    Ok(Upgrade::Done)
}

/// The core that holds the lock at `socket` but does not answer there, by its process id.
pub fn stuck(socket: &Path) -> Option<u32> {
    let pid = sikemux_corekit::lock::lock_holder(socket)?;
    probe(socket, STUCK_PROBE).is_err().then_some(pid)
}

/// Waits until process `pid` has exited, up to `deadline`.
pub fn wait_for_exit(pid: u32, deadline: Instant) -> bool {
    platform::wait_for_exit(pid, deadline)
}

/// Ends core `pid` while it still holds the lock at `socket`: asks it to where the system can,
/// then forces it, so a core that stopped answering cannot keep another from starting. Answers
/// whether it is gone.
pub fn end(socket: &Path, pid: u32) -> bool {
    end_with_progress(socket, pid, |_| {})
}

/// Like [`end`], reporting each escalation phase before sending its signal and cleaning up any
/// stale Unix socket once the lock holder is gone.
pub fn end_with_progress(socket: &Path, pid: u32, mut on_phase: impl FnMut(StopPhase)) -> bool {
    for (phase, stop, grace) in platform::STOPS {
        if sikemux_corekit::lock::lock_holder(socket) != Some(pid) {
            remove_stale_socket(socket);
            return true;
        }
        on_phase(phase);
        stop(pid);
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            if sikemux_corekit::lock::lock_holder(socket) != Some(pid) {
                remove_stale_socket(socket);
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let gone = sikemux_corekit::lock::lock_holder(socket) != Some(pid);
    if gone {
        remove_stale_socket(socket);
    }
    gone
}

fn remove_stale_socket(socket: &Path) {
    #[cfg(unix)]
    if sikemux_corekit::lock::lock_holder(socket).is_none() {
        let _ = std::fs::remove_file(socket);
    }
    #[cfg(not(unix))]
    let _ = socket;
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use super::*;

    #[tokio::test]
    async fn start_detects_stuck_lock_holder_quickly() {
        let dir = tempfile::tempdir().expect("temp dir");
        let socket = dir.path().join("core.sock");
        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(sikemux_corekit::lock::lock_path(&socket))
            .expect("lock file");
        assert!(sikemux_corekit::lock::hold(&lock_file));
        let pid = std::process::id();
        writeln!(&lock_file, "{pid}").expect("write pid");

        let listener = UnixListener::bind(&socket).expect("bind unix socket");
        listener
            .set_nonblocking(true)
            .expect("set listener nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let acceptor = std::thread::spawn(move || {
            let mut held = Vec::new();
            while !stop_thread.load(Ordering::Acquire) {
                if let Ok((stream, _)) = listener.accept() {
                    held.push(stream);
                } else {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        });

        let launch = CoreLaunch {
            binary: dir.path().join("sikemux-host"),
            socket: socket.clone(),
            log: dir.path().join("core.log"),
            args: Vec::new(),
        };
        let started = Instant::now();
        let result = start(
            "com.nodelike.sikemux.stuck-test",
            &launch,
            &BuildIdentity::default(),
            false,
        )
        .await;
        let elapsed = started.elapsed();

        stop.store(true, Ordering::Release);
        let _ = acceptor.join();
        drop(lock_file);

        assert!(
            matches!(result, Err(StartError::Stuck { pid: found }) if found == pid),
            "expected StartError::Stuck({pid}), got {result:?}"
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "stuck detection took {elapsed:?}, expected under 3s"
        );
    }
}
