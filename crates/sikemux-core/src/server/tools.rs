//! The loopback TCP endpoint the `sikemux` CLI and agents' tool server call.
//! One request per connection, one JSON object per line. The endpoint file
//! names the port and a token; before a client sends the token it makes the
//! core prove it holds the same one.

use crate::server::parts::Parts;
use crate::server::serving::ServeParts;
use std::net::{Ipv4Addr, SocketAddrV4};
#[cfg(unix)]
use std::os::fd::{AsRawFd, RawFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::cli::auth::{same_secret, server_proof};
use crate::cli::endpoint::{remove_owned_endpoint, write_endpoint};
use crate::cli::protocol::{
    CliClientCommand, CliClientHello, CliCloseReason, CliEndpointDescriptor, CliOpenOutcome,
    CliServerResponse, CLI_PROTOCOL_VERSION, CUT_BY_UPDATE, MAX_CLI_FRAME_BYTES,
    MAX_CLI_RESPONSE_BYTES,
};
use sikemux_wire::protocol::WindowCall;

use super::{harness, Core};

const MAX_CONNECTIONS: usize = 4096;
/// One deadline for the whole request, so a client sending a byte every few
/// seconds cannot hold its connection forever.
const REQUEST_READ_DEADLINE: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const OPEN_ACCEPT_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) struct ToolEndpoint {
    path: PathBuf,
    token: String,
    #[cfg(unix)]
    fd: RawFd,
    #[cfg(unix)]
    open: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(super) fn new_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn descriptor(core: &Core, port: u16, token: &str) -> CliEndpointDescriptor {
    CliEndpointDescriptor {
        protocol: CLI_PROTOCOL_VERSION,
        pid: std::process::id(),
        port,
        token: token.to_owned(),
        version: core.config().build.version.clone(),
    }
}

impl ToolEndpoint {
    /// Listens on a free loopback port and publishes it at `path`.
    pub(crate) async fn start(core: Arc<Core>, path: PathBuf) -> std::io::Result<Self> {
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let token = new_token();
        let published = descriptor(&core, port, &token);
        let publish = path.clone();
        sikemux_base::runtime::spawn_blocking(move || write_endpoint(&publish, &published))
            .await
            .map_err(std::io::Error::other)??;
        Ok(Self::serve(core, listener, path, port, token))
    }

    #[cfg(unix)]
    /// Keeps serving a listener an earlier core handed over, with its port and
    /// token, and publishes it again if the endpoint file no longer says so.
    pub(crate) async fn adopt(
        core: Arc<Core>,
        listener: std::net::TcpListener,
        path: PathBuf,
        token: String,
    ) -> std::io::Result<Self> {
        listener.set_nonblocking(true)?;
        let listener = TcpListener::from_std(listener)?;
        let port = listener.local_addr()?.port();
        let published = descriptor(&core, port, &token);
        let publish = path.clone();
        sikemux_base::runtime::spawn_blocking(move || {
            let current = std::fs::read(&publish).ok().and_then(|bytes| {
                sikemux_base::json::from_slice::<CliEndpointDescriptor>(&bytes).ok()
            });
            if current.as_ref() == Some(&published) {
                return Ok(());
            }
            write_endpoint(&publish, &published)
        })
        .await
        .map_err(std::io::Error::other)??;
        Ok(Self::serve(core, listener, path, port, token))
    }

    fn serve(
        core: Arc<Core>,
        listener: TcpListener,
        path: PathBuf,
        port: u16,
        token: String,
    ) -> Self {
        #[cfg(unix)]
        let fd = listener.as_raw_fd();
        let secret: Arc<str> = token.clone().into();
        let open = Arc::new(AtomicUsize::new(0));
        let counted = open.clone();
        let task = sikemux_base::runtime::spawn_task(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                if counted
                    .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                        (count < MAX_CONNECTIONS).then_some(count + 1)
                    })
                    .is_err()
                {
                    continue;
                }
                let slot = Slot(counted.clone());
                let core = core.clone();
                let secret = secret.clone();
                sikemux_base::runtime::spawn_task(async move {
                    serve(core, stream, &secret, port).await;
                    drop(slot);
                });
            }
        });
        Self {
            path,
            token,
            #[cfg(unix)]
            fd,
            #[cfg(unix)]
            open,
            task,
        }
    }

    #[cfg(unix)]
    pub(crate) fn path(&self) -> &std::path::Path {
        &self.path
    }

    #[cfg(unix)]
    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    #[cfg(unix)]
    pub(crate) fn fd(&self) -> RawFd {
        self.fd
    }

    /// How many calls are being answered right now.
    #[cfg(unix)]
    pub(crate) fn open_calls(&self) -> Arc<AtomicUsize> {
        self.open.clone()
    }

    /// Stops listening and removes the endpoint file, unless another process
    /// has published its own since.
    pub(crate) fn stop(self) {
        self.task.abort();
        remove_owned_endpoint(&self.path, &self.token);
    }
}

async fn read_line<T: DeserializeOwned>(
    reader: &mut BufReader<OwnedReadHalf>,
    deadline: Instant,
) -> Result<T, String> {
    let mut frame = Vec::new();
    let read = tokio::time::timeout_at(
        deadline,
        (&mut *reader)
            .take(MAX_CLI_FRAME_BYTES + 1)
            .read_until(b'\n', &mut frame),
    )
    .await;
    if !matches!(read, Ok(Ok(_))) {
        return Err("could not read the CLI request".into());
    }
    if frame.len() as u64 > MAX_CLI_FRAME_BYTES {
        return Err("CLI request is too large".into());
    }
    sikemux_base::json::from_slice(&frame).map_err(|_| "invalid CLI request".into())
}

async fn write(writer: &mut OwnedWriteHalf, response: &CliServerResponse) -> bool {
    let mut bytes = match serde_json::to_vec(response) {
        Ok(bytes) if (bytes.len() as u64) < MAX_CLI_RESPONSE_BYTES => bytes,
        Ok(_) => serde_json::to_vec(&CliServerResponse::Error {
            message: "Response exceeds 4 MiB; reduce the requested output".into(),
        })
        .unwrap_or_default(),
        Err(_) => return false,
    };
    bytes.push(b'\n');
    matches!(
        tokio::time::timeout(WRITE_TIMEOUT, async {
            writer.write_all(&bytes).await?;
            writer.flush().await
        })
        .await,
        Ok(Ok(()))
    )
}

fn authenticate(protocol: u16, token: &str, secret: &str) -> Result<(), String> {
    if protocol != CLI_PROTOCOL_VERSION {
        return Err(format!(
            "CLI protocol mismatch (client {protocol}, app {CLI_PROTOCOL_VERSION}); update or restart Sikemux"
        ));
    }
    if !same_secret(token, secret) {
        return Err("CLI authentication failed".into());
    }
    Ok(())
}

async fn serve(core: Arc<Core>, stream: TcpStream, secret: &str, port: u16) {
    let Ok(peer) = stream.peer_addr() else {
        return;
    };
    let (read_half, mut writer) = stream.into_split();
    if core.updating().is_frozen() {
        write(
            &mut writer,
            &CliServerResponse::Error {
                message: super::upgrade::UPDATING.into(),
            },
        )
        .await;
        return;
    }
    let mut reader = BufReader::new(read_half);
    let deadline = Instant::now() + REQUEST_READ_DEADLINE;
    let hello = match read_line::<CliClientHello>(&mut reader, deadline).await {
        Ok(CliClientHello::Hello { protocol, .. }) if protocol != CLI_PROTOCOL_VERSION => Err(format!(
            "CLI protocol mismatch (client {protocol}, app {CLI_PROTOCOL_VERSION}); update or restart Sikemux"
        )),
        Ok(CliClientHello::Hello { nonce, .. }) if nonce.is_empty() || nonce.len() > 256 => {
            Err("invalid CLI hello".into())
        }
        Ok(CliClientHello::Hello { nonce, .. }) => Ok(CliServerResponse::Hello {
            proof: server_proof(secret, port, &nonce),
        }),
        Err(message) => Err(message),
    };
    match hello {
        Ok(response) => {
            if !write(&mut writer, &response).await {
                return;
            }
        }
        Err(message) => {
            write(&mut writer, &CliServerResponse::Error { message }).await;
            return;
        }
    }
    let command = match read_line::<CliClientCommand>(&mut reader, deadline).await {
        Ok(command) => command,
        Err(message) => {
            write(&mut writer, &CliServerResponse::Error { message }).await;
            return;
        }
    };
    let response = match command {
        CliClientCommand::Ping { protocol, token } => {
            authenticate(protocol, &token, secret).map(|()| CliServerResponse::Pong {
                protocol: CLI_PROTOCOL_VERSION,
                version: core.config().build.version.clone(),
                window: core.window().is_open(),
            })
        }
        CliClientCommand::Harness {
            protocol,
            token,
            tools_token,
            request,
        } => match authenticate(protocol, &token, secret) {
            Ok(()) => {
                let answer = tokio::select! {
                    answer = harness::call(&core, request, tools_token.as_deref(), peer, port) => answer,
                    () = core.updating().until_frozen() => Err(CUT_BY_UPDATE.into()),
                    () = closed(&mut reader) => return,
                };
                Ok(match answer {
                    Ok(value) => CliServerResponse::Result { value },
                    Err(message) => CliServerResponse::Error { message },
                })
            }
            Err(message) => Err(message),
        },
        CliClientCommand::Build {
            protocol,
            token,
            request,
        } => {
            if let Err(message) = authenticate(protocol, &token, secret) {
                write(&mut writer, &CliServerResponse::Error { message }).await;
                return;
            }
            tokio::select! {
                () = build(&core, &mut reader, &mut writer, request) => {}
                () = core.updating().until_frozen() => {}
            }
            return;
        }
        CliClientCommand::Open {
            protocol,
            token,
            request,
        } => {
            if let Err(message) =
                authenticate(protocol, &token, secret).and_then(|()| request.validate())
            {
                write(&mut writer, &CliServerResponse::Error { message }).await;
                return;
            }
            let closed = tokio::select! {
                () = open(&core, &mut writer, request) => false,
                () = core.updating().until_frozen() => true,
            };
            if closed {
                write(
                    &mut writer,
                    &CliServerResponse::Error {
                        message: super::upgrade::UPDATING.into(),
                    },
                )
                .await;
            }
            return;
        }
    };
    let response = response.unwrap_or_else(|message| CliServerResponse::Error { message });
    write(&mut writer, &response).await;
}

/// Gives a heavy command its turn once the host has room, saying while it waits, and holds
/// the turn until the command closes the connection. A caller of a command already running
/// follows its output instead, and an agent's own command that would wait long is sent away.
async fn build(
    core: &Arc<Core>,
    reader: &mut BufReader<OwnedReadHalf>,
    writer: &mut OwnedWriteHalf,
    request: crate::cli::protocol::BuildRequest,
) {
    use super::line::Place;
    let typed_by_its_agent = request
        .started_by
        .zip(request.agent_id.as_deref())
        .is_some_and(|((pid, started), agent_id)| {
            super::callers::is_root_of(pid, started, agent_id)
        });
    let may_come_back = request.may_come_back && typed_by_its_agent;
    let turn = super::line::Turn::ask(core, request);
    let mut told = false;
    let mut following = false;
    loop {
        let answer = match turn.place() {
            Place::Running { log } => {
                if write(writer, &CliServerResponse::Building { log }).await {
                    hold(&turn, reader, writer).await;
                }
                return;
            }
            Place::Following { log } if !following => {
                following = true;
                Some(CliServerResponse::Joined { log })
            }
            Place::Following { .. } => None,
            Place::Ended { code, log } => {
                if let (false, Some(log)) = (following, log) {
                    if !write(writer, &CliServerResponse::Joined { log }).await {
                        return;
                    }
                }
                write(writer, &CliServerResponse::Ended { code }).await;
                return;
            }
            Place::Waiting {
                ahead,
                running,
                why,
                expected_ms,
            } if !told => {
                told = true;
                let long = expected_ms.filter(|ms| *ms > super::line::COME_BACK_AFTER_MS);
                match long.filter(|_| may_come_back) {
                    Some(ms) => match turn.send_away(ahead, ms) {
                        Some(said) => {
                            write(writer, &CliServerResponse::Parked { said }).await;
                            return;
                        }
                        None => Some(CliServerResponse::Queued {
                            ahead,
                            building: running,
                            why,
                        }),
                    },
                    None => Some(CliServerResponse::Queued {
                        ahead,
                        building: running,
                        why,
                    }),
                }
            }
            Place::Waiting { .. } => None,
        };
        if let Some(answer) = answer {
            if !write(writer, &answer).await {
                return;
            }
        }
        tokio::select! {
            () = turn.changed() => {}
            () = closed(reader) => return,
        }
    }
}

/// Holds a heavy command's turn while it runs: hears that what it built runs now and how it
/// ended, and tells it when the core stops it.
async fn hold(
    turn: &super::line::Turn,
    reader: &mut BufReader<OwnedReadHalf>,
    writer: &mut OwnedWriteHalf,
) {
    use crate::cli::protocol::BuildNote;
    let mut lines = (&mut *reader).lines();
    let mut told_stop = false;
    loop {
        if let (false, Some(why)) = (told_stop, turn.stopped()) {
            told_stop = true;
            if !write(writer, &CliServerResponse::Stopped { why }).await {
                return;
            }
        }
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(line)) => match sikemux_base::json::from_str::<BuildNote>(&line) {
                    Ok(BuildNote::Released) => turn.released(),
                    Ok(BuildNote::Exited { code }) => turn.exited(code),
                    Err(_) => {}
                },
                _ => return,
            },
            () = turn.changed() => {}
        }
    }
}

async fn closed(reader: &mut BufReader<OwnedReadHalf>) {
    let mut ignored = [0; 64];
    while matches!(reader.read(&mut ignored).await, Ok(read) if read > 0) {}
}

/// Answers once the window has opened every target, and for `--wait` again
/// once their tabs have closed.
async fn open(
    core: &Core,
    writer: &mut OwnedWriteHalf,
    request: crate::cli::protocol::CliOpenRequest,
) {
    let request_id = request.id.clone();
    let wait = request.wait;
    let call = match serde_json::to_value(&request)
        .map_err(|error| error.to_string())
        .and_then(|request| {
            core.window()
                .call(WindowCall::Open { request }, "open files", wait, None)
        }) {
        Ok(call) => call,
        Err(message) => {
            write(writer, &CliServerResponse::Error { message }).await;
            return;
        }
    };
    let call_id = call.id;
    let accepted = match tokio::time::timeout(OPEN_ACCEPT_TIMEOUT, call.answer).await {
        Ok(Ok(Ok(value))) => serde_json::from_value::<CliOpenOutcome>(value)
            .map_err(|_| "Sikemux sent an unreadable open result".to_string()),
        Ok(Ok(Err(message))) => Err(message),
        Ok(Err(_)) => Err("Sikemux closed before the editor accepted the request".into()),
        Err(_) => Err("Sikemux did not finish opening the request within 60 seconds".into()),
    };
    let outcome = match accepted {
        Ok(outcome) => outcome,
        Err(message) => {
            core.window().forget(call_id);
            write(writer, &CliServerResponse::Error { message }).await;
            return;
        }
    };
    let sent = write(
        writer,
        &CliServerResponse::Accepted {
            request_id: request_id.clone(),
            opened: outcome.opened,
            failed: outcome.failed,
        },
    )
    .await;
    if !sent || !wait {
        core.window().forget(call_id);
        return;
    }
    let reason = match call.closed.await {
        Ok(true) => CliCloseReason::TabsClosed,
        _ => CliCloseReason::AppExit,
    };
    write(writer, &CliServerResponse::Closed { request_id, reason }).await;
}
