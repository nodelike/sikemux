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
pub const SHUTDOWN_FLUSH: Duration = Duration::from_secs(1);

pub struct ClientConn {
    pub id: ClientId,
    pub peer: Peer,
    /// The process on the other end, for a client on this host.
    pub pid: Option<u32>,
    frames: mpsc::UnboundedSender<Arc<[u8]>>,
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
            self.close();
            return false;
        }
        if self.frames.send(frame).is_err() {
            self.closed.store(true, Ordering::Release);
            return false;
        }
        true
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

    pub fn note_stream(&self, stream: StreamId, id: SessionId) {
        self.streams.locked().insert(stream, id);
    }

    pub fn forget_stream(&self, stream: StreamId) {
        self.streams.locked().remove(&stream);
    }

    pub fn take_streams(&self) -> HashMap<StreamId, SessionId> {
        std::mem::take(&mut *self.streams.locked())
    }

    pub async fn wait_flushed(&self, limit: Duration) {
        let deadline = Instant::now() + limit;
        while self.queued.load(Ordering::Acquire) > 0 && Instant::now() < deadline {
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
                    build: core.build().clone(),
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
        let _ = tokio::task::spawn_blocking(move || send(&core, &client)).await;
    }
    let (work, work_queue) = mpsc::unbounded_channel();
    tokio::select! {
        _ = read_requests(&core, &client, &mut reader, work, compression) => {}
        _ = write_frames(&mut writer, queue, &client, version, compression) => {}
        _ = (core.above().run_requests)(&core, &client, work_queue) => {}
        _ = client.kick.notified() => {}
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
    while let Some(frame) = queue.recv().await {
        let mut written = frame.len();
        let mut frames = 1usize;
        let fitted = older_phones::fit(compat, &frame);
        writer
            .write_all(&compress_frame(compression, &fitted))
            .await?;
        while written < WRITE_BATCH_BYTES && frames < WRITE_BATCH_FRAMES {
            let Ok(frame) = queue.try_recv() else {
                break;
            };
            written += frame.len();
            frames += 1;
            let fitted = older_phones::fit(compat, &frame);
            writer
                .write_all(&compress_frame(compression, &fitted))
                .await?;
        }
        writer.flush().await?;
        client.queued.fetch_sub(written, Ordering::AcqRel);
    }
    Ok(())
}

async fn read_requests(
    core: &Arc<Core>,
    client: &Arc<ClientConn>,
    reader: &mut FrameReader,
    work: mpsc::UnboundedSender<(RequestId, Request)>,
    compression: FrameCompression,
) {
    while let Ok(Some(frame)) = read_frame_with(reader, compression).await {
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
                    if work.send((request_id, request)).is_err() {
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

pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> CoreResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| CoreError::from(format!("pty: worker failed: {error}")))?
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
mod tests {
    #[test]
    fn a_request_from_a_later_release_is_refused_by_its_id() {
        let later = br#"{"type":"request","requestId":12,"request":{"op":"addedLater"}}"#;
        assert_eq!(super::unreadable_request_id(later), Some(12));
        assert_eq!(super::unreadable_request_id(br#"{"type":"ack"}"#), None);
        assert_eq!(super::unreadable_request_id(b"not json"), None);
    }

    #[test]
    fn a_device_is_served_in_the_newest_version_both_sides_speak() {
        use super::{agreed_version, Peer, OLDEST_PROTOCOL_VERSION, PROTOCOL_VERSION};
        let phone = Peer::Device { id: "phone".into() };
        let (oldest, newest) = (OLDEST_PROTOCOL_VERSION, PROTOCOL_VERSION);
        assert_eq!(agreed_version(&phone, oldest, oldest), Some(oldest));
        assert_eq!(agreed_version(&phone, oldest, newest + 3), Some(newest));
        assert_eq!(agreed_version(&phone, newest + 1, newest + 3), None);
        assert_eq!(agreed_version(&phone, oldest - 2, oldest - 1), None);
        assert_eq!(agreed_version(&Peer::Local, newest, newest), Some(newest));
        assert_eq!(agreed_version(&Peer::Local, newest - 1, newest - 1), None);
    }

    #[test]
    fn a_hello_from_before_versions_were_agreed_still_reads() {
        let hello: sikemux_wire::protocol::ClientMessage =
            serde_json::from_str(r#"{"type":"hello","protocol":"sikemux-core","version":9}"#)
                .expect("reads");
        assert!(matches!(
            hello,
            sikemux_wire::protocol::ClientMessage::Hello {
                version: 9,
                newest: None,
                ..
            }
        ));
    }

    struct FlushHookWriter {
        written: Vec<u8>,
        flushes: usize,
        on_flush: Option<Box<dyn FnMut(usize) + Send>>,
    }

    impl tokio::io::AsyncWrite for FlushHookWriter {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            self.written.extend_from_slice(buf);
            std::task::Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            self.flushes += 1;
            let count = self.flushes;
            if let Some(hook) = self.on_flush.as_mut() {
                hook(count);
            }
            std::task::Poll::Ready(Ok(()))
        }

        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    fn test_client() -> (
        std::sync::Arc<super::ClientConn>,
        tokio::sync::mpsc::UnboundedReceiver<std::sync::Arc<[u8]>>,
    ) {
        let (frames, queue) = tokio::sync::mpsc::unbounded_channel();
        let client = std::sync::Arc::new(super::ClientConn {
            id: 1,
            peer: super::Peer::Local,
            pid: None,
            frames,
            queued: std::sync::atomic::AtomicUsize::new(0),
            closed: std::sync::atomic::AtomicBool::new(false),
            kick: tokio::sync::Notify::new(),
            streams: std::sync::Mutex::new(std::collections::HashMap::new()),
            watches_view: std::sync::atomic::AtomicBool::new(false),
            foreground: std::sync::atomic::AtomicBool::new(true),
        });
        (client, queue)
    }

    #[tokio::test]
    async fn queued_decrements_at_byte_and_frame_batch_boundaries_while_queue_stays_non_empty() {
        let (client, queue) = test_client();
        let chunk: std::sync::Arc<[u8]> = vec![b'x'; 32 * 1024].into();
        for _ in 0..6 {
            assert!(client.send(chunk.clone()));
        }
        assert_eq!(client.backlog(), 6 * 32 * 1024);

        let observed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed_hook = observed.clone();
        let client_hook = client.clone();
        let sink = FlushHookWriter {
            written: Vec::new(),
            flushes: 0,
            on_flush: Some(Box::new(move |_| {
                observed_hook.lock().unwrap().push(client_hook.backlog());
            })),
        };
        let mut writer: super::FrameWriter =
            tokio::io::BufWriter::with_capacity(64 * 1024, Box::new(sink));
        let writer_client = client.clone();
        let writer_task = tokio::spawn(async move {
            let _ = super::write_frames(
                &mut writer,
                queue,
                &writer_client,
                super::PROTOCOL_VERSION,
                super::FrameCompression::None,
            )
            .await;
        });

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while client.backlog() > 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("byte-bounded batches drain");
        writer_task.abort();
        let _ = writer_task.await;

        assert_eq!(
            *observed.lock().unwrap(),
            vec![192 * 1024, 128 * 1024, 64 * 1024]
        );
        assert!(!client.is_closed());

        let (client, queue) = test_client();
        let tiny: std::sync::Arc<[u8]> = vec![b'y'; 16].into();
        for _ in 0..130 {
            assert!(client.send(tiny.clone()));
        }
        let observed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed_hook = observed.clone();
        let client_hook = client.clone();
        let sink = FlushHookWriter {
            written: Vec::new(),
            flushes: 0,
            on_flush: Some(Box::new(move |_| {
                observed_hook.lock().unwrap().push(client_hook.backlog());
            })),
        };
        let mut writer: super::FrameWriter =
            tokio::io::BufWriter::with_capacity(64 * 1024, Box::new(sink));
        let writer_client = client.clone();
        let writer_task = tokio::spawn(async move {
            let _ = super::write_frames(
                &mut writer,
                queue,
                &writer_client,
                super::PROTOCOL_VERSION,
                super::FrameCompression::None,
            )
            .await;
        });

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while client.backlog() > 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("frame-bounded batches drain");
        writer_task.abort();
        let _ = writer_task.await;

        assert_eq!(
            *observed.lock().unwrap(),
            vec![130 * 16, (130 - 64) * 16, (130 - 128) * 16]
        );
        assert!(!client.is_closed());
    }

    #[tokio::test]
    async fn sustained_non_empty_flood_past_max_backlog_never_disconnects_client() {
        let (client, queue) = test_client();
        let chunk: std::sync::Arc<[u8]> = vec![b'z'; 64 * 1024].into();
        for _ in 0..4 {
            assert!(client.send(chunk.clone()));
        }

        let remaining = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(1100));
        let peak_backlog = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let remaining_hook = remaining.clone();
        let peak_hook = peak_backlog.clone();
        let client_hook = client.clone();
        let chunk_hook = chunk.clone();
        let sink = FlushHookWriter {
            written: Vec::new(),
            flushes: 0,
            on_flush: Some(Box::new(move |_| {
                let current = client_hook.backlog();
                peak_hook.fetch_max(current, std::sync::atomic::Ordering::Relaxed);
                if remaining_hook.load(std::sync::atomic::Ordering::Relaxed) > 0 {
                    remaining_hook.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                    assert!(
                        client_hook.send(chunk_hook.clone()),
                        "client must stay open while writer keeps up"
                    );
                }
            })),
        };
        let mut writer: super::FrameWriter =
            tokio::io::BufWriter::with_capacity(64 * 1024, Box::new(sink));
        let writer_client = client.clone();
        let writer_task = tokio::spawn(async move {
            let _ = super::write_frames(
                &mut writer,
                queue,
                &writer_client,
                super::PROTOCOL_VERSION,
                super::FrameCompression::None,
            )
            .await;
        });

        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while remaining.load(std::sync::atomic::Ordering::Relaxed) > 0 || client.backlog() > 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("sustained >64MB flood finishes cleanly");
        writer_task.abort();
        let _ = writer_task.await;

        assert!(!client.is_closed());
        assert_eq!(client.backlog(), 0);
        assert!(
            peak_backlog.load(std::sync::atomic::Ordering::Relaxed) < 1024 * 1024,
            "backlog stayed bounded well below MAX_CLIENT_BACKLOG"
        );
    }
}
