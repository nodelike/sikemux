//! Reproduces the runaway `com.apple.WebKit.WebContent` leak where closing a `WKWebView`
//! while `evaluateJavaScript` is blocked in a synchronous JS loop (or while the page itself
//! runs an infinite loop) left its orphaned `WebContent` XPC process alive indefinitely at
//! 100% CPU because WebKit holds `m_shutdownPreventingScopeCounter = 1` and ignores `_close`.
//! Verifies that `macos::close_tab` and `PageView::drop` terminate hung `WebContent` processes.
pub const TEST: &str = "closing_hung_webview_terminates_webcontent_process";

pub fn run() {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize};
    use objc2_web_kit::WKWebView;

    use sikemux_browser::macos::{
        call_async, close_tab, open, web_process_pid, Parent, Start, World,
    };
    use sikemux_browser::page_view::{PageView, Room};
    use sikemux_browser::{DocumentEvent, Opener, PageDialog, PageLoad, Tab, TabEvents, TabStall};

    struct TestEvents;
    impl TabEvents for TestEvents {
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
        fn document(&self, _event: DocumentEvent) {}
        fn health(&self, _stall: Option<TabStall>) {}
    }

    struct PidGuard(i32);
    impl Drop for PidGuard {
        fn drop(&mut self) {
            if self.0 > 0 && pid_alive(self.0) {
                // SAFETY: only targets the test WebContent PID we observed, preventing
                // runaway processes if an assertion fails.
                unsafe {
                    libc::kill(self.0, libc::SIGKILL);
                }
            }
        }
    }

    fn pid_alive(pid: i32) -> bool {
        // SAFETY: `kill(pid, 0)` probes process existence without sending a signal.
        pid > 0 && unsafe { libc::kill(pid, 0) } == 0
    }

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

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        while let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 1024];
            let read = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(buf.get(..read).unwrap_or_default());
            let body = if req.starts_with("GET /page-hang") {
                "<!doctype html><html><body><script>setTimeout(() => { while (true) {} }, 20);</script></body></html>"
            } else {
                "<!doctype html><html><body><h1>Ready</h1></body></html>"
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });

    let mtm = MainThreadMarker::new().expect("runs on the main thread");
    let _app = NSApplication::sharedApplication(mtm);
    // SAFETY: a fresh window on the main thread; kept alive to the end and never closed.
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

    // 1. Hung `evaluateJavaScript` (reproduces `m_shutdownPreventingScopeCounter = 1` incident).
    {
        let url = format!("http://127.0.0.1:{port}/");
        let tab_id = "test-hung-eval".to_owned();
        let webview = open(
            Parent {
                view: &content,
                beneath: false,
            },
            "agent-test".into(),
            tab_id.clone(),
            Start::Private(&url),
            sikemux_browser::user_agent(),
            (800.0, 600.0),
            Arc::new(TestEvents),
        );
        assert!(
            spin(
                &|| {
                    // SAFETY: `isLoading` is a plain getter on a live WKWebView on the main thread.
                    let loaded = unsafe { !webview.isLoading() };
                    loaded && web_process_pid(&webview) > 0
                },
                Duration::from_secs(10),
            ),
            "initial private preview did not finish loading"
        );
        let pid = web_process_pid(&webview);
        let _guard = PidGuard(pid);
        assert!(pid_alive(pid), "expected live WebContent pid {pid}");

        call_async(&webview, "while (true) {}", World::Page, Box::new(|_| {}));
        spin(&|| false, Duration::from_millis(250));

        close_tab(&webview, &tab_id);
        drop(webview);

        assert!(
            spin(&|| !pid_alive(pid), Duration::from_secs(3)),
            "WebContent pid {pid} survived close_tab while evaluateJavaScript was hung"
        );
    }

    // 2. Page-initiated infinite loop without any `evaluateJavaScript` in flight.
    {
        let url = format!("http://127.0.0.1:{port}/page-hang");
        let tab_id = "test-page-hang".to_owned();
        let webview = open(
            Parent {
                view: &content,
                beneath: false,
            },
            "agent-test".into(),
            tab_id.clone(),
            Start::Private(&url),
            sikemux_browser::user_agent(),
            (800.0, 600.0),
            Arc::new(TestEvents),
        );
        assert!(
            spin(
                &|| {
                    // SAFETY: `isLoading` is a plain getter on a live WKWebView on the main thread.
                    let loaded = unsafe { !webview.isLoading() };
                    loaded && web_process_pid(&webview) > 0
                },
                Duration::from_secs(10),
            ),
            "page-hang preview did not finish loading"
        );
        let pid = web_process_pid(&webview);
        let _guard = PidGuard(pid);
        assert!(pid_alive(pid), "expected live WebContent pid {pid}");

        spin(&|| false, Duration::from_millis(250));

        close_tab(&webview, &tab_id);
        drop(webview);

        assert!(
            spin(&|| !pid_alive(pid), Duration::from_secs(3)),
            "WebContent pid {pid} survived close_tab during page-initiated infinite loop"
        );
    }

    // 3. `PageView` drop with a hung script and isolated `PERSON_LINKS_WORLD` handler.
    {
        let page = PageView::new(
            mtm,
            "<!doctype html><html><body><script>setTimeout(() => { while (true) {} }, 20);</script></body></html>",
            Room::Panel,
            |_| {},
        );
        let ns_view = page.view();
        let wk = ns_view
            .downcast_ref::<WKWebView>()
            .expect("PageView backs a WKWebView");
        assert!(
            spin(&|| web_process_pid(wk) > 0, Duration::from_secs(10)),
            "PageView did not launch WebContent"
        );
        let pid = web_process_pid(wk);
        let _guard = PidGuard(pid);
        assert!(
            pid_alive(pid),
            "expected live PageView WebContent pid {pid}"
        );

        spin(&|| false, Duration::from_millis(250));
        drop(ns_view);
        drop(page);

        assert!(
            spin(&|| !pid_alive(pid), Duration::from_secs(3)),
            "PageView WebContent pid {pid} survived PageView::drop"
        );
    }

    println!("test {TEST} ... ok");
}
