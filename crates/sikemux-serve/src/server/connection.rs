use crate::server::serving::ServeCore;
use crate::server::serving::ServeParts;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sikemux_client::local::{Connection, Split};
use sikemux_process::sync::Locked;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, BufWriter};
use tokio::sync::{mpsc, Notify};

use sikemux_wire::protocol::{
    ask::Ask, compress_frame, decode_input, encode_control, fits, read_frame, read_frame_with,
    ClientMessage, FrameCompression, FrameKind, Request, RequestId, Response, ServerMessage,
    SessionId, StreamId, OLDEST_PROTOCOL_VERSION, PROTOCOL, PROTOCOL_VERSION,
};

use super::access::{self, Peer};
use super::older_phones;
use super::session;
use super::{local_peer, Core, CoreError, CoreResult};

pub type ClientId = u64;
pub type FrameReader = BufReader<Box<dyn AsyncRead + Send + Unpin>>;
pub type FrameWriter = BufWriter<Box<dyn AsyncWrite + Send + Unpin>>;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// A client that stops reading entirely is cut off rather than buffered for.
const MAX_CLIENT_BACKLOG: usize = 64 * 1024 * 1024;
const WRITE_BATCH_BYTES: usize = 64 * 1024;
const WRITE_BATCH_FRAMES: usize = 64;
const MAX_PENDING_REQUESTS: usize = 1024;
pub const SHUTDOWN_FLUSH: Duration = Duration::from_secs(1);

/// One request read from a client connection, tagged with its monotonic arrival sequence.
pub struct QueuedRequest {
    pub seq: u64,
    pub request_id: RequestId,
    pub request: Request,
    pub received_at: Instant,
}

/// Split control and data-plane request queues for a single client connection.
pub struct RequestQueues {
    pub control: mpsc::Receiver<QueuedRequest>,
    pub data: mpsc::Receiver<QueuedRequest>,
}

/// Lightweight control and recovery RPCs routed to the dedicated control queue so they
/// bypass data-plane saturation.
///
/// `Detach` and `AcpDetach` intentionally remain on the data plane so `Attach`/`Detach`
/// and `AcpAttach`/`AcpDetach` stay strictly FIFO.
pub fn is_control_request(request: &Request) -> bool {
    matches!(
        request,
        Request::SetForeground(_)
            | Request::WatchView
            | Request::AcpCancel(_)
            | Request::AcpStop(_)
            | Request::AcpStopTask(_)
            | Request::AcpPermissionReply(_)
            | Request::Shutdown(_)
            | Request::Unpair
    )
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub struct ClientConn {
    pub id: ClientId,
    pub peer: Peer,
    /// The process on the other end, for a client on this host.
    pub pid: Option<u32>,
    frames: mpsc::UnboundedSender<Arc<[u8]>>,
    /// Coalesced latest `DeviceView` snapshot so periodic view pushes cannot pile up into the
    /// backlog limit if writes stall briefly.
    latest_view: Mutex<Option<Arc<[u8]>>>,
    view_ready: Notify,
    queued: AtomicUsize,
    closed: AtomicBool,
    kick: Notify,
    /// The session each of this client's terminal streams shows.
    streams: Mutex<HashMap<StreamId, SessionId>>,
    /// A local client that asked for the device view.
    pub watches_view: AtomicBool,
    /// A phone's app is in front, as far as it last said.
    pub foreground: AtomicBool,
}

impl ClientConn {
    fn new(
        core: &Core,
        peer: Peer,
        pid: Option<u32>,
        frames: mpsc::UnboundedSender<Arc<[u8]>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            id: core.next_client_id().fetch_add(1, Ordering::Relaxed),
            peer,
            pid,
            frames,
            latest_view: Mutex::new(None),
            view_ready: Notify::new(),
            queued: AtomicUsize::new(0),
            closed: AtomicBool::new(false),
            kick: Notify::new(),
            streams: Mutex::new(HashMap::new()),
            watches_view: AtomicBool::new(false),
            foreground: AtomicBool::new(true),
        })
    }

    pub fn watches_view(&self) -> bool {
        self.watches_view.load(Ordering::Acquire)
    }

    pub fn in_front(&self) -> bool {
        self.foreground.load(Ordering::Acquire)
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn set_foreground(&self, foreground: bool) {
        self.foreground.store(foreground, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        id: ClientId,
        peer: Peer,
        frames: mpsc::UnboundedSender<Arc<[u8]>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            id,
            peer,
            pid: None,
            frames,
            latest_view: Mutex::new(None),
            view_ready: Notify::new(),
            queued: AtomicUsize::new(0),
            closed: AtomicBool::new(false),
            kick: Notify::new(),
            streams: Mutex::new(HashMap::new()),
            watches_view: AtomicBool::new(false),
            foreground: AtomicBool::new(true),
        })
    }

    /// A client inside the core, such as a shared chat's link, that reads the
    /// frames sent to it from `frames` itself. The core does not list it, so
    /// it hears only what it attaches to.
    pub fn inside(core: &Core, peer: Peer) -> (Arc<Self>, mpsc::UnboundedReceiver<Arc<[u8]>>) {
        let (frames, queue) = mpsc::unbounded_channel();
        (Self::new(core, peer, None, frames), queue)
    }

    /// The reader of a client [`inside`](Self::inside) the core took a frame.
    pub fn took(&self, bytes: usize) {
        self.queued.fetch_sub(bytes, Ordering::AcqRel);
    }

    /// A client with nobody on the other end, registered with the core.
    #[cfg(any(test, feature = "testing"))]
    pub fn stand_in(core: &Core, peer: Peer) -> Arc<Self> {
        let (frames, _) = mpsc::unbounded_channel();
        let client = Self::new(core, peer, None, frames);
        core.register_client(client.clone());
        client
    }

    pub fn is_subscribed(&self, id: SessionId) -> bool {
        self.streams.locked().values().any(|session| *session == id)
    }

    pub fn stream_session(&self, stream: StreamId) -> Option<SessionId> {
        self.streams.locked().get(&stream).copied()
    }

    pub fn send(&self, frame: Arc<[u8]>) -> bool {
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        let queued = self.queued.fetch_add(frame.len(), Ordering::AcqRel) + frame.len();
        if queued > MAX_CLIENT_BACKLOG {
            if !self.closed.swap(true, Ordering::AcqRel) {
                eprintln!(
                    "sikemux core: closing client {} ({:?}, pid={:?}) after backlog reached {} bytes",
                    self.id, self.peer, self.pid, queued
                );
            }
            self.kick.notify_one();
            return false;
        }
        if self.frames.send(frame).is_err() {
            self.closed.store(true, Ordering::Release);
            return false;
        }
        true
    }

    pub fn send_device_view(&self, frame: Arc<[u8]>) -> bool {
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        if !fits(&frame) {
            eprintln!(
                "sikemux core: a device view of {} bytes is too large to send",
                frame.len()
            );
            return false;
        }
        *self.latest_view.locked() = Some(frame);
        self.view_ready.notify_one();
        true
    }

    fn take_device_view(&self) -> Option<Arc<[u8]>> {
        self.latest_view.locked().take()
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.kick.notify_one();
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// The bytes sent to the client that it has not read yet.
    pub fn backlog(&self) -> usize {
        self.queued.load(Ordering::Acquire)
    }

    pub fn send_message(&self, message: &ServerMessage) {
        let Ok(frame) = encode_control(message) else {
            return;
        };
        if fits(&frame) {
            self.send(frame.into());
            return;
        }
        // The client would drop the connection over a frame it cannot read, and
        // ask again for the same thing once it reconnects.
        if let ServerMessage::Response { request_id, .. } = message {
            self.send_message(&ServerMessage::Error {
                request_id: Some(*request_id),
                message: "the answer is larger than a connection to the core carries".into(),
                kind: None,
                detail: None,
            });
        } else {
            eprintln!(
                "sikemux core: a message of {} bytes is too large to send",
                frame.len()
            );
        }
    }

    pub fn respond(&self, request_id: RequestId, result: CoreResult<Response>) {
        self.send_message(&match result {
            Ok(response) => ServerMessage::Response {
                request_id,
                response,
            },
            Err(error) => ServerMessage::Error {
                request_id: Some(request_id),
                message: error.message,
                kind: error.kind,
                detail: error.detail,
            },
        });
    }

    pub fn answer<A: Ask>(&self, request_id: RequestId, result: CoreResult<A::Answer>) {
        self.respond(request_id, result.map(A::reply));
    }

    pub fn note_stream(&self, stream: StreamId, id: SessionId) -> bool {
        let mut streams = self.streams.locked();
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        streams.insert(stream, id);
        true
    }

    pub fn forget_stream(&self, stream: StreamId) {
        self.streams.locked().remove(&stream);
    }

    pub fn take_streams(&self) -> HashMap<StreamId, SessionId> {
        std::mem::take(&mut *self.streams.locked())
    }

    pub async fn wait_flushed(&self, limit: Duration) {
        let deadline = Instant::now() + limit;
        while (self.queued.load(Ordering::Acquire) > 0 || self.latest_view.locked().is_some())
            && Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

async fn write_direct(writer: &mut FrameWriter, message: &ServerMessage) {
    if let Ok(frame) = encode_control(message) {
        let _ = writer.write_all(&frame).await;
        let _ = writer.flush().await;
    }
}

/// The newest version both sides speak. The app and its own core ship
/// together and must match, so a local client that differs is told to
/// replace the core.
fn agreed_version(peer: &Peer, oldest: u32, newest: u32) -> Option<u32> {
    let core_oldest = if peer.is_local() {
        PROTOCOL_VERSION
    } else {
        OLDEST_PROTOCOL_VERSION
    };
    let agreed = newest.min(PROTOCOL_VERSION);
    (agreed >= oldest.max(core_oldest)).then_some(agreed)
}

async fn handshake(
    core: &Arc<Core>,
    peer: &Peer,
    sikemux_binary: bool,
    reader: &mut FrameReader,
    writer: &mut FrameWriter,
) -> Option<(u32, FrameCompression)> {
    let frame = match tokio::time::timeout(HANDSHAKE_TIMEOUT, read_frame(reader)).await {
        Ok(Ok(Some(frame))) if frame.kind == FrameKind::Control => frame,
        Ok(Ok(Some(frame))) if frame.kind == FrameKind::Frozen && peer.is_local() => {
            (core.above().frozen_request)(core, peer, sikemux_binary, &frame.payload, writer).await;
            return None;
        }
        _ => return None,
    };
    // A client that connected while the core hands itself over talks to the
    // replacement instead.
    if core.updating().is_frozen() {
        return None;
    }
    let pid = std::process::id();
    match serde_json::from_slice::<ClientMessage>(&frame.payload) {
        Ok(ClientMessage::Hello {
            protocol,
            version,
            newest,
            compress,
        }) => {
            let newest = newest.unwrap_or(version);
            let agreed = (protocol == PROTOCOL)
                .then(|| agreed_version(peer, version, newest))
                .flatten();
            let compression = if peer.is_local() {
                FrameCompression::None
            } else {
                FrameCompression::negotiate(&compress)
            };
            let reply = match agreed {
                Some(agreed) => ServerMessage::HelloAck {
                    protocol: PROTOCOL.into(),
                    version: agreed,
                    pid,
                    build: Box::new(core.build().clone()),
                    compress: compression.as_str().map(str::to_owned),
                },
                None => ServerMessage::HelloRejected {
                    protocol: PROTOCOL.into(),
                    version: PROTOCOL_VERSION,
                    pid,
                    message: format!(
                        "this core speaks {PROTOCOL} version {PROTOCOL_VERSION}, the client asked for {protocol} versions {version} to {newest}"
                    ),
                },
            };
            write_direct(writer, &reply).await;
            agreed.map(|version| (version, compression))
        }
        _ => {
            write_direct(
                writer,
                &ServerMessage::Error {
                    request_id: None,
                    message: "expected a hello".into(),
                    kind: None,
                    detail: None,
                },
            )
            .await;
            None
        }
    }
}

pub async fn serve_local(core: Arc<Core>, stream: Connection) {
    let identity = local_peer::identify_local(&stream).await;
    let pid = local_peer::pid(&stream);
    let (read_half, write_half) = stream.split();
    serve_client_with_auth(
        core,
        identity.peer,
        identity.sikemux_binary,
        pid,
        Box::new(read_half),
        Box::new(write_half),
    )
    .await;
}

pub async fn serve_client(
    core: Arc<Core>,
    peer: Peer,
    pid: Option<u32>,
    read_half: Box<dyn AsyncRead + Send + Unpin>,
    write_half: Box<dyn AsyncWrite + Send + Unpin>,
) {
    let sikemux_binary = peer == Peer::App;
    serve_client_with_auth(core, peer, sikemux_binary, pid, read_half, write_half).await;
}

async fn serve_client_with_auth(
    core: Arc<Core>,
    peer: Peer,
    sikemux_binary: bool,
    pid: Option<u32>,
    read_half: Box<dyn AsyncRead + Send + Unpin>,
    write_half: Box<dyn AsyncWrite + Send + Unpin>,
) {
    let mut reader = BufReader::new(read_half);
    let mut writer = BufWriter::with_capacity(64 * 1024, write_half);
    let Some((version, compression)) =
        handshake(&core, &peer, sikemux_binary, &mut reader, &mut writer).await
    else {
        return;
    };
    let (frames, queue) = mpsc::unbounded_channel();
    let client = ClientConn::new(&core, peer, pid, frames);
    core.register_client(client.clone());
    if !client.peer.is_local() {
        let send = core.above().send_device_view;
        let (core, client) = (core.clone(), client.clone());
        sikemux_process::lanes::spawn(
            sikemux_process::lanes::Lane::View,
            "connection.device_view",
            move || send(&core, &client),
        );
    }
    let (control_work, control_queue) = mpsc::channel(MAX_PENDING_REQUESTS);
    let (data_work, data_queue) = mpsc::channel(MAX_PENDING_REQUESTS);
    let request_queues = RequestQueues {
        control: control_queue,
        data: data_queue,
    };
    let mut reader_task = AbortOnDrop(sikemux_base::runtime::spawn_task({
        let (core, client) = (core.clone(), client.clone());
        async move {
            read_requests(
                &core,
                &client,
                &mut reader,
                control_work,
                data_work,
                compression,
            )
            .await;
        }
    }));
    let mut writer_task = AbortOnDrop(sikemux_base::runtime::spawn_task({
        let client = client.clone();
        async move {
            if let Err(error) =
                write_frames(&mut writer, queue, &client, version, compression).await
            {
                if !client.is_closed() {
                    eprintln!(
                        "sikemux core: closing client {} ({:?}, pid={:?}) after write error: {error}",
                        client.id, client.peer, client.pid
                    );
                }
            }
        }
    }));
    let mut requests_task = AbortOnDrop(sikemux_base::runtime::spawn_task({
        let (core, client) = (core.clone(), client.clone());
        async move {
            (core.above().run_requests)(&core, &client, request_queues).await;
        }
    }));
    enum Stopped {
        Reader,
        Writer,
        Requests,
        Kicked,
    }
    let stopped = tokio::select! {
        _ = &mut reader_task.0 => Stopped::Reader,
        _ = &mut writer_task.0 => Stopped::Writer,
        _ = &mut requests_task.0 => Stopped::Requests,
        _ = client.kick.notified() => Stopped::Kicked,
    };
    client.close();
    if !matches!(stopped, Stopped::Reader) {
        reader_task.0.abort();
        let _ = (&mut reader_task.0).await;
    }
    if !matches!(stopped, Stopped::Writer) {
        writer_task.0.abort();
        let _ = (&mut writer_task.0).await;
    }
    if !matches!(stopped, Stopped::Requests) {
        requests_task.0.abort();
        let _ = (&mut requests_task.0).await;
    }
    core.unregister_client(&client);
}

async fn write_frames(
    writer: &mut FrameWriter,
    mut queue: mpsc::UnboundedReceiver<Arc<[u8]>>,
    client: &ClientConn,
    version: u32,
    compression: FrameCompression,
) -> std::io::Result<()> {
    let compat = older_phones::compat(version);
    loop {
        let first = tokio::select! {
            frame = queue.recv() => match frame {
                Some(frame) => Some((frame, true)),
                None => break,
            },
            _ = client.view_ready.notified() => {
                client.take_device_view().map(|frame| (frame, false))
            }
        };
        let Some((frame, counted)) = first else {
            continue;
        };
        let mut written = frame.len();
        let mut counted_written = if counted { frame.len() } else { 0 };
        let mut frames = 1usize;
        let fitted = older_phones::fit(compat, &frame);
        writer
            .write_all(&compress_frame(compression, &fitted))
            .await?;
        while written < WRITE_BATCH_BYTES && frames < WRITE_BATCH_FRAMES {
            let next = if let Ok(frame) = queue.try_recv() {
                Some((frame, true))
            } else {
                client.take_device_view().map(|frame| (frame, false))
            };
            let Some((frame, is_counted)) = next else {
                break;
            };
            written += frame.len();
            if is_counted {
                counted_written += frame.len();
            }
            frames += 1;
            let fitted = older_phones::fit(compat, &frame);
            writer
                .write_all(&compress_frame(compression, &fitted))
                .await?;
        }
        writer.flush().await?;
        if counted_written > 0 {
            client.queued.fetch_sub(counted_written, Ordering::AcqRel);
        }
    }
    Ok(())
}

async fn read_requests(
    core: &Arc<Core>,
    client: &Arc<ClientConn>,
    reader: &mut FrameReader,
    control_work: mpsc::Sender<QueuedRequest>,
    data_work: mpsc::Sender<QueuedRequest>,
    compression: FrameCompression,
) {
    let mut next_seq: u64 = 0;
    loop {
        let frame = match read_frame_with(reader, compression).await {
            Ok(Some(frame)) => frame,
            Ok(None) => return,
            Err(error) => {
                if !client.is_closed() {
                    eprintln!(
                        "sikemux core: closing client {} ({:?}, pid={:?}) after read error: {error}",
                        client.id, client.peer, client.pid
                    );
                }
                return;
            }
        };
        match frame.kind {
            FrameKind::Control => match serde_json::from_slice::<ClientMessage>(&frame.payload) {
                Ok(ClientMessage::Ack { stream, frame }) => {
                    if let Some(session) = client
                        .stream_session(stream)
                        .and_then(|id| core.session(id))
                    {
                        session::ack(&session, stream, frame);
                    }
                }
                Ok(ClientMessage::Request {
                    request_id,
                    request,
                }) => {
                    next_seq = next_seq.wrapping_add(1);
                    let queued = QueuedRequest {
                        seq: next_seq,
                        request_id,
                        request,
                        received_at: Instant::now(),
                    };
                    let send = if is_control_request(&queued.request) {
                        control_work.send(queued).await
                    } else {
                        data_work.send(queued).await
                    };
                    if send.is_err() {
                        return;
                    }
                }
                Ok(ClientMessage::WindowReply { call_id, answer }) => {
                    core.window().answer(client.id, call_id, answer);
                }
                Ok(ClientMessage::WindowOpenClosed { call_id }) => {
                    core.window().open_closed(client.id, call_id);
                }
                Ok(ClientMessage::Hello { .. }) => client.send_message(&ServerMessage::Error {
                    request_id: None,
                    message: "the handshake is already done".into(),
                    kind: None,
                    detail: None,
                }),
                Err(error) => client.send_message(&ServerMessage::Error {
                    request_id: unreadable_request_id(&frame.payload),
                    message: format!("unreadable message: {error}"),
                    kind: None,
                    detail: None,
                }),
            },
            FrameKind::Input => {
                let Some((request_id, id, bytes)) = decode_input(&frame.payload) else {
                    return;
                };
                if let Err(refused) =
                    (core.above().admit)(core, client, &access::Rule::TERMINAL_INPUT)
                {
                    client.respond(request_id, Err(refused));
                    continue;
                }
                let Some(target) = core.session(id) else {
                    client.respond(request_id, Err("invalid argument: pty not found".into()));
                    continue;
                };
                (core.above().write_to_program)(core, client, request_id, &target, bytes.to_vec());
            }
            FrameKind::Grid | FrameKind::Snapshot | FrameKind::Lines | FrameKind::Frozen => return,
        }
    }
}

async fn spawn_blocking_erased(
    work: Box<dyn FnOnce() -> Box<dyn std::any::Any + Send> + Send + 'static>,
) -> Result<Box<dyn std::any::Any + Send>, tokio::task::JoinError> {
    tokio::task::spawn_blocking(work).await
}

pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> CoreResult<T> {
    let boxed = spawn_blocking_erased(Box::new(move || {
        Box::new(work()) as Box<dyn std::any::Any + Send>
    }))
    .await
    .map_err(|error| CoreError::from(format!("pty: worker failed: {error}")))?;
    boxed
        .downcast::<CoreResult<T>>()
        .map(|result| *result)
        .map_err(|_| CoreError::from("pty: worker failed: result type mismatch"))?
}

/// The id of a request this core cannot read, such as one added in a later
/// release, so the client hears it was refused instead of waiting.
fn unreadable_request_id(payload: &[u8]) -> Option<RequestId> {
    let message: serde_json::Value = serde_json::from_slice(payload).ok()?;
    if message.get("type")?.as_str()? != "request" {
        return None;
    }
    message.get("requestId")?.as_u64()
}

/// The connection a call came on, for a stream to send its parts down.
pub fn connection_of(core: &Core, client: &ClientConn) -> CoreResult<Arc<ClientConn>> {
    core.client_conn(client.id)
        .ok_or_else(|| CoreError::from("this connection is closing"))
}

#[cfg(test)]
#[path = "connection_tests.rs"]
mod tests;
