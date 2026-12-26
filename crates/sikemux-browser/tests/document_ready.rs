//! Reproduces the bug where local Sikemux artifacts stayed masked behind "Loading artifact…"
//! indefinitely while slow remote images held WKWebView's `didFinishNavigation` open.
//! Verifies `DocumentEvent::Ready` fires promptly on DOMContentLoaded before stalled `<img>`
//! subresources finish.
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failing test helper is meant to panic"
)]

const TEST: &str = "document_ready_fires_before_stalled_image_subresources_finish";

fn listing() -> bool {
    let args: Vec<String> = std::env::args().collect();
    if !args.iter().any(|arg| arg == "--list") {
        return false;
    }
    if cfg!(target_os = "macos") && !args.iter().any(|arg| arg == "--ignored") {
        println!("{TEST}: test");
    }
    true
}

#[cfg(target_os = "macos")]
fn main() {
    if listing() {
        return;
    }

    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize};

    use sikemux_browser::macos::{forget, open, Parent, Start};
    use sikemux_browser::{DocumentEvent, Opener, PageDialog, PageLoad, Tab, TabEvents, TabStall};

    struct ReadyEvents {
        ready: AtomicBool,
        finished: AtomicBool,
    }

    impl TabEvents for ReadyEvents {
        fn may_load(&self, _url: &str) -> bool {
            true
        }
        fn loaded(&self, _load: PageLoad) {}
        fn titled(&self, _title: String) {}
        fn moved(&self, _url: String, _can_go_back: bool, _can_go_forward: bool) {}
        fn new_window(&self, _url: String, _opener: Option<Opener>) -> Option<Tab> {
            None
        }
        fn closed(&self) {}
        fn download_started(&self, _url: String, _suggested: &Path) -> Option<PathBuf> {
            None
        }
        fn download_finished(&self, _url: String, _saved: bool) {}
        fn dialog(&self, _dialog: Option<PageDialog>) {}
        fn upload(&self, _cross_origin_frame: bool) -> Option<Vec<PathBuf>> {
            None
        }
        fn document(&self, event: DocumentEvent) {
            match event {
                DocumentEvent::Ready => self.ready.store(true, Ordering::Release),
                DocumentEvent::Finished { .. } => self.finished.store(true, Ordering::Release),
                _ => {}
            }
        }
        fn health(&self, _stall: Option<TabStall>) {}
    }

    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let server_gate = Arc::clone(&gate);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        while let Ok((mut stream, _)) = listener.accept() {
            let gate = Arc::clone(&server_gate);
            std::thread::spawn(move || {
                let mut buf = [0u8; 1024];
                let read = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(buf.get(..read).unwrap_or_default());
                if req.starts_with("GET /slow.png") {
                    let (lock, cvar) = &*gate;
                    let mut release = lock.lock().expect("lock");
                    while !*release {
                        let (guard, timeout) = cvar
                            .wait_timeout(release, Duration::from_secs(15))
                            .expect("wait");
                        release = guard;
                        if timeout.timed_out() {
                            break;
                        }
                    }
                    let reply =
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(reply.as_bytes());
                } else {
                    let body = "<!doctype html><html><body><h1>Artifact</h1><img src='/slow.png'></body></html>";
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(reply.as_bytes());
                }
            });
        }
    });

    let mtm = MainThreadMarker::new().expect("runs on the main thread");
    let _app = NSApplication::sharedApplication(mtm);
    // SAFETY: a fresh window on the main thread; it is kept alive to the end and never closed.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(800.0, 600.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: the window is owned here, so AppKit must not free it on close.
    unsafe { window.setReleasedWhenClosed(false) };
    let content = window.contentView().expect("content view");

    let events = Arc::new(ReadyEvents {
        ready: AtomicBool::new(false),
        finished: AtomicBool::new(false),
    });
    let start_url = format!("http://127.0.0.1:{port}/");
    let tab_id = "test-document-ready".to_owned();
    let webview = open(
        Parent {
            view: &content,
            beneath: false,
        },
        "agent-test".into(),
        tab_id.clone(),
        Start::Load(&start_url),
        sikemux_browser::user_agent(),
        (800.0, 600.0),
        events.clone(),
    );

    let spin = |until: &dyn Fn() -> bool, limit: Duration| {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if until() {
                return true;
            }
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.02));
        }
        false
    };

    assert!(
        spin(
            &|| events.ready.load(Ordering::Acquire),
            Duration::from_secs(5)
        ),
        "DocumentEvent::Ready did not fire while image subresource was stalled"
    );
    assert!(
        !events.finished.load(Ordering::Acquire),
        "didFinishNavigation should still be waiting on /slow.png"
    );
    // SAFETY: `isLoading` is a plain getter on a live WKWebView on the main thread.
    let still_loading = unsafe { webview.isLoading() };
    assert!(
        still_loading,
        "WKWebView.isLoading should remain true while /slow.png is pending"
    );

    // Release the stalled image and verify full load completes afterward.
    {
        let (lock, cvar) = &*gate;
        *lock.lock().expect("lock") = true;
        cvar.notify_all();
    }
    assert!(
        spin(
            &|| events.finished.load(Ordering::Acquire),
            Duration::from_secs(5),
        ),
        "DocumentEvent::Finished did not fire after releasing /slow.png"
    );

    forget(&tab_id);
    println!("test {TEST} ... ok");
}

#[cfg(not(target_os = "macos"))]
fn main() {
    if listing() {
        return;
    }
    println!("test {TEST} ... ok");
}
