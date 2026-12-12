use std::sync::atomic::AtomicUsize;

use super::*;
use crate::host::Host;
use crate::manager::TabPage;
use crate::{BrowserDownload, BrowserShortcut, ParentView};

struct TestHost;

impl Host for TestHost {
    fn window(&self) -> Result<ParentView, String> {
        Err("headless".into())
    }
    fn state_dir(&self) -> Option<PathBuf> {
        None
    }
    fn cache_dir(&self) -> Option<PathBuf> {
        None
    }
    fn videos_dir(&self) -> Option<PathBuf> {
        None
    }
    fn tabs_changed(&self) {}
    fn downloaded(&self, _: &BrowserDownload) {}
    fn acting(&self, _: &str) {}
    fn shortcut(&self, _: BrowserShortcut) {}
}

fn test_manager(agent_id: &str, tabs: &[&str]) -> Arc<BrowserManager> {
    let manager = BrowserManager::new(Arc::new(TestHost));
    let mut agents = manager.agents.locked();
    let agent = agents.entry(agent_id.to_owned()).or_default();
    for tab_id in tabs {
        agent.strip.insert(
            (*tab_id).to_owned(),
            TabPage {
                url: "https://example.test/".into(),
                ..TabPage::default()
            },
        );
    }
    drop(agents);
    manager
}

fn insert_test_session(
    manager: &BrowserManager,
    agent_id: &str,
    pinned_tab: Option<&str>,
    current_tab: &str,
    queue: Arc<FrameQueue<()>>,
    finished: mpsc::Receiver<Result<Summary, String>>,
) {
    manager.recordings.locked().insert(
        agent_id.to_owned(),
        Session {
            id: NEXT_SESSION.fetch_add(1, Ordering::Relaxed),
            path: PathBuf::from("/tmp/test-recording.mp4"),
            width: 1280,
            height: 720,
            pinned_tab: pinned_tab.map(str::to_owned),
            current_tab: Arc::new(Mutex::new(current_tab.to_owned())),
            stopping: false,
            completed: false,
            queue,
            finished: Some(finished),
        },
    );
}

#[test]
fn frame_sides_are_even_and_never_empty() {
    assert_eq!(even(1201.4), 1200);
    assert_eq!(even(801.0), 800);
    assert_eq!(even(0.0), 2);
}

#[test]
fn a_recording_is_named_after_its_page() {
    let folder = std::env::temp_dir().join("sikemux-recording-names");
    assert_eq!(
        default_path(&folder, "Sign in: Acme/Admin"),
        folder.join(format!("Sign in_ Acme_Admin.{}", platform::extension()))
    );
    assert_eq!(
        default_path(&folder, "  "),
        folder.join(format!("Recording.{}", platform::extension()))
    );
}

#[tokio::test]
async fn stopping_a_recorder_immediately_halts_new_frame_scheduling_and_enforces_single_in_flight()
{
    let queue = FrameQueue::<()>::new();
    let in_flight = Arc::new(AtomicUsize::new(0));
    let max_in_flight = Arc::new(AtomicUsize::new(0));
    let scheduled = Arc::new(AtomicUsize::new(0));
    let hung_started = Arc::new(tokio::sync::Notify::new());
    let hung_sender = Arc::new(Mutex::new(None::<tokio::sync::oneshot::Sender<Option<()>>>));

    let loop_queue = Arc::clone(&queue);
    let loop_in_flight = Arc::clone(&in_flight);
    let loop_max = Arc::clone(&max_in_flight);
    let loop_scheduled = Arc::clone(&scheduled);
    let loop_hung_started = Arc::clone(&hung_started);
    let loop_hung_sender = Arc::clone(&hung_sender);

    let task = tokio::spawn(async move {
        film_loop(
            loop_queue,
            Duration::from_millis(10),
            Duration::from_secs(10),
            move |_| {
                let count = loop_scheduled.fetch_add(1, Ordering::AcqRel) + 1;
                let now_in_flight = loop_in_flight.fetch_add(1, Ordering::AcqRel) + 1;
                loop_max.fetch_max(now_in_flight, Ordering::AcqRel);
                let (tx, rx) = tokio::sync::oneshot::channel();
                if count <= 2 {
                    let done_in_flight = Arc::clone(&loop_in_flight);
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(45)).await;
                        done_in_flight.fetch_sub(1, Ordering::AcqRel);
                        let _ = tx.send(Some(()));
                    });
                } else {
                    // Simulate a stalled WKWebView snapshot that never answers before stop.
                    *loop_hung_sender.locked() = Some(tx);
                    loop_hung_started.notify_one();
                }
                Some(rx)
            },
        )
        .await;
    });

    tokio::time::timeout(Duration::from_secs(2), hung_started.notified())
        .await
        .expect("third capture should start after first two slow captures complete");

    assert_eq!(
        max_in_flight.load(Ordering::Acquire),
        1,
        "at most one snapshot may be in flight even when capture is slower than frame interval"
    );
    let count_at_stop = scheduled.load(Ordering::Acquire);
    assert_eq!(count_at_stop, 3);

    queue.close_frames();
    tokio::time::timeout(Duration::from_millis(500), task)
        .await
        .expect("capture loop must exit immediately on stop even with a hung in-flight capture")
        .expect("capture task should not panic");

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        scheduled.load(Ordering::Acquire),
        count_at_stop,
        "no new frames may be scheduled after stop"
    );

    assert!(matches!(queue.next_frame(), NextFrame::Frame(_)));
    assert!(matches!(queue.next_frame(), NextFrame::Frame(_)));
    assert!(matches!(queue.next_frame(), NextFrame::Finish));
    drop(hung_sender);
}

#[tokio::test]
async fn stop_timeout_cancels_writer_and_clears_session() {
    let agent = "agent-timeout";
    let manager = test_manager(agent, &["tab-1"]);
    let queue = FrameQueue::<()>::new();
    let writer_cancelled = Arc::new(AtomicBool::new(false));
    let (done_tx, done_rx) = mpsc::channel();

    let encoder_queue = Arc::clone(&queue);
    let encoder_cancelled = Arc::clone(&writer_cancelled);
    let handle = std::thread::spawn(move || loop {
        match encoder_queue.next_frame() {
            NextFrame::Frame(_) => {}
            NextFrame::Finish => {
                let wait = encoder_queue.wait_finish(Duration::from_secs(30));
                if wait == FinishWait::Cancelled {
                    encoder_cancelled.store(true, Ordering::Release);
                    let _ = done_tx.send(Err(CANCELLED_ERROR.into()));
                } else {
                    let _ = done_tx.send(Ok(Summary {
                        frames: 0,
                        seconds: 0.0,
                    }));
                }
                return;
            }
            NextFrame::Cancel => {
                encoder_cancelled.store(true, Ordering::Release);
                let _ = done_tx.send(Err(CANCELLED_ERROR.into()));
                return;
            }
        }
    });

    insert_test_session(
        &manager,
        agent,
        Some("tab-1"),
        "tab-1",
        Arc::clone(&queue),
        done_rx,
    );

    let err = stop_with_timeout(
        &manager,
        agent,
        Duration::from_millis(40),
        Duration::from_secs(2),
    )
    .await
    .expect_err("stalled writer must time out");
    assert_eq!(err, "the video did not finish in time");
    assert!(queue.is_cancelled(), "timeout must trigger hard cancel");
    assert!(
        writer_cancelled.load(Ordering::Acquire),
        "timeout must cancel the native writer before returning"
    );
    handle.join().expect("encoder thread must exit cleanly");
    assert!(
        !manager.recordings.locked().contains_key(agent),
        "session must be cleared after timeout cancellation"
    );
    assert_eq!(
        stop(&manager, agent).await.expect_err("nothing left"),
        "nothing is recording"
    );
}

#[tokio::test]
async fn closing_recorded_tab_cancels_active_and_stopping_recordings() {
    let agent = "agent-close";
    let manager = test_manager(agent, &["tab-rec", "tab-other"]);

    // Part A: active recording cancels when its tab closes, not when an unrelated tab closes.
    let queue = FrameQueue::<()>::new();
    let writer_cancelled = Arc::new(AtomicBool::new(false));
    let (done_tx, done_rx) = mpsc::channel();
    let encoder_queue = Arc::clone(&queue);
    let encoder_cancelled = Arc::clone(&writer_cancelled);
    let handle = std::thread::spawn(move || {
        if matches!(encoder_queue.next_frame(), NextFrame::Cancel) {
            encoder_cancelled.store(true, Ordering::Release);
            let _ = done_tx.send(Err(CANCELLED_ERROR.into()));
        }
    });

    insert_test_session(
        &manager,
        agent,
        None,
        "tab-rec",
        Arc::clone(&queue),
        done_rx,
    );

    manager.close_tab(agent, "tab-other").unwrap();
    assert!(
        !queue.is_stopped() && !queue.is_cancelled(),
        "closing an unrelated background tab must not cancel the active recording"
    );
    assert!(manager.recordings.locked().contains_key(agent));

    manager.close_tab(agent, "tab-rec").unwrap();
    assert!(queue.is_stopped() && queue.is_cancelled());
    handle
        .join()
        .expect("encoder thread must exit on tab close");
    assert!(writer_cancelled.load(Ordering::Acquire));
    assert!(!manager.recordings.locked().contains_key(agent));
    assert_eq!(
        stop(&manager, agent).await.expect_err("nothing left"),
        "nothing is recording"
    );

    // Part B: closing a tab while stop() is blocked in writer finalization cancels immediately.
    {
        let mut agents = manager.agents.locked();
        agents.entry(agent.to_owned()).or_default().strip.insert(
            "tab-stopping".into(),
            TabPage {
                url: "https://example.test/".into(),
                ..TabPage::default()
            },
        );
    }
    let queue_b = FrameQueue::<()>::new();
    let writer_cancelled_b = Arc::new(AtomicBool::new(false));
    let (done_tx_b, done_rx_b) = mpsc::channel();
    let encoder_queue_b = Arc::clone(&queue_b);
    let encoder_cancelled_b = Arc::clone(&writer_cancelled_b);
    let handle_b = std::thread::spawn(move || {
        let outcome = match encoder_queue_b.next_frame() {
            NextFrame::Finish => {
                if encoder_queue_b.wait_finish(Duration::from_secs(30)) == FinishWait::Cancelled {
                    encoder_cancelled_b.store(true, Ordering::Release);
                    Err(CANCELLED_ERROR.into())
                } else {
                    Ok(Summary {
                        frames: 0,
                        seconds: 0.0,
                    })
                }
            }
            NextFrame::Cancel => {
                encoder_cancelled_b.store(true, Ordering::Release);
                Err(CANCELLED_ERROR.into())
            }
            NextFrame::Frame(_) => Err("unexpected frame".into()),
        };
        let _ = done_tx_b.send(outcome);
    });

    insert_test_session(
        &manager,
        agent,
        Some("tab-stopping"),
        "tab-stopping",
        Arc::clone(&queue_b),
        done_rx_b,
    );

    let stop_manager = Arc::clone(&manager);
    let stop_task = tokio::spawn(async move {
        stop_with_timeout(
            &stop_manager,
            agent,
            Duration::from_secs(30),
            Duration::from_secs(2),
        )
        .await
    });

    let wait_deadline = Instant::now() + Duration::from_secs(2);
    while !queue_b.is_stopped() && Instant::now() < wait_deadline {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        queue_b.is_stopped(),
        "stop should have signaled the recorder"
    );

    manager.close_tab(agent, "tab-stopping").unwrap();
    let stop_res = tokio::time::timeout(Duration::from_secs(2), stop_task)
        .await
        .expect("closing tab must unblock in-flight stop immediately")
        .expect("stop task should not panic");
    assert_eq!(stop_res.expect_err("cancelled"), CANCELLED_ERROR);
    handle_b
        .join()
        .expect("stopping encoder thread must exit immediately");
    assert!(writer_cancelled_b.load(Ordering::Acquire));
    assert!(!manager.recordings.locked().contains_key(agent));
}

#[cfg(target_os = "macos")]
#[test]
fn macos_writer_cancel_closes_and_removes_partial_mp4() {
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGImageAlphaInfo,
        CGImageByteOrderInfo,
    };

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cancelled.mp4");
    let queue = FrameQueue::<Picture>::new();
    let encoder_queue = Arc::clone(&queue);
    let (ready_tx, ready_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let writer_path = path.clone();

    let handle = std::thread::spawn(move || match Writer::open(&writer_path, 64, 64) {
        Ok(writer) => {
            let _ = ready_tx.send(Ok(()));
            let _ = done_tx.send(writer.write(encoder_queue));
        }
        Err(error) => {
            let _ = ready_tx.send(Err(error));
        }
    });
    ready_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();

    let mut pixels = vec![0x80u8; 64 * 64 * 4];
    let space = CGColorSpace::new_device_rgb();
    // SAFETY: `pixels` holds 64x64 32-bit BGRA pixels (stride 64 * 4) for the lifetime of `context`.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            64,
            64,
            8,
            64 * 4,
            space.as_deref(),
            CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
        )
    }
    .expect("bitmap context");
    let image = CGBitmapContextCreateImage(Some(&context)).expect("cgimage");

    assert!(queue.push_frame(Frame {
        image,
        at: Duration::from_millis(100),
    }));
    std::thread::sleep(Duration::from_millis(50));

    queue.cancel();

    let outcome = done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("AVAssetWriter cancel must finish promptly");
    assert_eq!(outcome.err().as_deref(), Some(CANCELLED_ERROR));
    handle.join().expect("encoder thread must exit");
    assert!(
        !path.exists(),
        "AVAssetWriter::cancelWriting must close and remove the incomplete mp4"
    );
}
