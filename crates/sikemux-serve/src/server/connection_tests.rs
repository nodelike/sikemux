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
        latest_view: std::sync::Mutex::new(None),
        view_ready: tokio::sync::Notify::new(),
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

#[tokio::test]
async fn device_view_frames_coalesce_without_growing_backlog_or_closing_client() {
    let (client, queue) = test_client();

    // Push > 64 MiB of repeated DeviceView snapshots while the writer is paused.
    let stale: std::sync::Arc<[u8]> = vec![b'a'; 1024 * 1024].into();
    for _ in 0..80 {
        assert!(client.send_device_view(stale.clone()));
    }
    let latest: std::sync::Arc<[u8]> = b"latest-view-frame".to_vec().into();
    assert!(client.send_device_view(latest.clone()));

    assert!(!client.is_closed());
    assert_eq!(client.backlog(), 0);

    // An oversized DeviceView frame is dropped cleanly without closing the client.
    let oversized: std::sync::Arc<[u8]> =
        vec![b'x'; sikemux_wire::protocol::MAX_FRAME_BYTES + 6].into();
    assert!(!client.send_device_view(oversized));
    assert!(!client.is_closed());

    let written = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let written_sink = written.clone();
    struct CaptureWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl tokio::io::AsyncWrite for CaptureWriter {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            self.0.lock().unwrap().extend_from_slice(buf);
            std::task::Poll::Ready(Ok(buf.len()))
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    let mut writer: super::FrameWriter =
        tokio::io::BufWriter::with_capacity(64 * 1024, Box::new(CaptureWriter(written_sink)));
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
        while written.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("latest device view flushed");
    writer_task.abort();
    let _ = writer_task.await;

    assert_eq!(*written.lock().unwrap(), latest.as_ref());
    assert!(!client.is_closed());
}

#[tokio::test]
async fn abort_on_drop_cancels_spawned_task_cleanly() {
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    struct MarkOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl Drop for MarkOnDrop {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::Release);
        }
    }
    let started = std::sync::Arc::new(tokio::sync::Notify::new());
    let started_task = started.clone();
    let flag = cancelled.clone();
    let guard = super::AbortOnDrop(sikemux_base::runtime::spawn_task(async move {
        let _mark = MarkOnDrop(flag);
        started_task.notify_one();
        std::future::pending::<()>().await;
    }));
    started.notified().await;
    drop(guard);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !cancelled.load(std::sync::atomic::Ordering::Acquire) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("aborted task dropped cleanly");
}

#[test]
fn control_request_classification_keeps_detach_on_data_plane() {
    use sikemux_wire::protocol::{ask, Request};

    assert!(super::is_control_request(&Request::SetForeground(
        ask::SetForeground { foreground: true },
    )));
    assert!(super::is_control_request(&Request::WatchView));
    assert!(super::is_control_request(&Request::AcpCancel(
        ask::AcpCancel {
            agent_id: "a".into(),
        },
    )));
    assert!(super::is_control_request(&Request::AcpStop(ask::AcpStop {
        agent_id: "a".into(),
    })));
    assert!(super::is_control_request(&Request::AcpStopTask(
        ask::AcpStopTask {
            agent_id: "a".into(),
            task_id: "t".into(),
        },
    )));
    assert!(super::is_control_request(&Request::AcpPermissionReply(
        ask::AcpPermissionReply {
            agent_id: "a".into(),
            request_id: "p".into(),
            option_id: Some("allow".into()),
        },
    )));
    assert!(super::is_control_request(&Request::Shutdown(
        ask::Shutdown { stop_all: false },
    )));
    assert!(super::is_control_request(&Request::Unpair));

    // Attach/Detach and AcpAttach/AcpDetach must stay on the data plane to preserve FIFO order.
    assert!(!super::is_control_request(&Request::Detach(ask::Detach {
        stream: 1,
    })));
    assert!(!super::is_control_request(&Request::AcpDetach(
        ask::AcpDetach {
            agent_id: "a".into(),
        },
    )));
    assert!(!super::is_control_request(&Request::AcpAttach(
        ask::AcpAttach {
            agent_id: "a".into(),
            since: None,
        },
    )));
    assert!(!super::is_control_request(&Request::List));
}
