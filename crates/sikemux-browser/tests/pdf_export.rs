//! Reproduces the macOS PDF export timeout where AppKit invokes
//! `printOperationDidRun:success:contextInfo:` on a background thread and verifies paged PDF
//! exports complete, restore preferences, clean up temp files, and allow consecutive exports.
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failing test helper is meant to panic"
)]

const TEST: &str = "pdf_export_completes_for_visible_hidden_and_consecutive_exports";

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
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize};

    use sikemux_browser::macos::{export_pdf, forget, open, place, Parent, Start};
    use sikemux_browser::{DocumentEvent, Opener, PageDialog, PageLoad, Tab, TabEvents, TabStall};

    struct ExportEvents;

    impl TabEvents for ExportEvents {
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

    fn pdf_page_count(bytes: &[u8]) -> usize {
        let marker = b"/Type /Page";
        bytes
            .windows(marker.len() + 1)
            .filter(|window| {
                window.starts_with(marker)
                    && window
                        .get(marker.len())
                        .is_some_and(|byte| !byte.is_ascii_alphabetic())
            })
            .count()
    }

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        while let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 1024];
            let read = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(buf.get(..read).unwrap_or(&[]));
            let body = if request.starts_with("GET /html ") {
                "<!doctype html><html><head><title>HTML Artifact</title>\
                 <style>body{font-family:-apple-system,sans-serif;background:#111;color:#eee;padding:32px;}</style>\
                 </head><body><h1>Custom HTML Artifact</h1><p>Single-page styled export.</p></body></html>"
                    .to_owned()
            } else {
                let mut sections = String::new();
                for i in 1..=70 {
                    sections.push_str(&format!(
                        "<p>Section {i}: Paged artifact content verifying macOS PDF export completes cleanly.</p>"
                    ));
                }
                format!(
                    "<!doctype html><html><head><title>Markdown Artifact</title>\
                     <style>@page{{size:auto;margin:18mm 16mm}}@media print{{body{{background:#fff;color:#111}}}}</style>\
                     </head><body><h1>Markdown Artifact</h1>{sections}</body></html>"
                )
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });

    let mtm = MainThreadMarker::new().expect("runs on the main thread");
    let _app = NSApplication::sharedApplication(mtm);
    // SAFETY: a fresh window on the main thread; kept behind other apps and never freed on close.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(900.0, 700.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: the window is owned here, so AppKit must not free it on close.
    unsafe { window.setReleasedWhenClosed(false) };
    window.orderBack(None);
    let content = window.contentView().expect("content view");

    let start_url = format!("http://127.0.0.1:{port}/markdown");
    let tab_id = "test-pdf-export".to_owned();
    let webview = open(
        Parent {
            view: &content,
            beneath: true,
        },
        "agent-pdf".into(),
        tab_id.clone(),
        Start::Load(&start_url),
        sikemux_browser::user_agent(),
        (900.0, 700.0),
        Arc::new(ExportEvents),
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
            &|| {
                // SAFETY: `isLoading` is a plain getter on a live WKWebView on the main thread.
                unsafe { !webview.isLoading() }
            },
            Duration::from_secs(10),
        ),
        "markdown artifact did not finish loading"
    );

    webview.setHidden(false);
    place(
        &webview,
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(900.0, 700.0)),
        None,
    );

    type ExportSlot = Arc<Mutex<Option<Result<Vec<u8>, String>>>>;

    let run_export = |label: &str| -> Vec<u8> {
        let out: ExportSlot = Arc::default();
        let sink = Arc::clone(&out);
        export_pdf(
            &webview,
            2400.0,
            20000.0,
            Box::new(move |result| {
                *sink.lock().expect("lock") = Some(result);
            }),
        );
        assert!(
            spin(
                &|| out.lock().expect("lock").is_some(),
                Duration::from_secs(10),
            ),
            "{label}: PDF export timed out"
        );
        let bytes = out
            .lock()
            .expect("lock")
            .take()
            .expect("export result")
            .unwrap_or_else(|err| panic!("{label}: PDF export failed: {err}"));
        assert!(
            bytes.starts_with(b"%PDF-"),
            "{label}: output does not start with %PDF-"
        );
        bytes
    };

    // SAFETY: main thread, and `webview` is live.
    let prefs = unsafe { webview.configuration().preferences() };
    // SAFETY: main thread, and `prefs` is live.
    unsafe { prefs.setShouldPrintBackgrounds(false) };

    // 1. Visible multi-page markdown artifact produces a paged PDF and restores preferences.
    let first = run_export("visible-markdown");
    let first_pages = pdf_page_count(&first);
    assert!(
        first_pages > 1,
        "expected multi-page paged PDF, got {first_pages} page(s) ({} bytes)",
        first.len()
    );
    // SAFETY: main thread, and `prefs` is live.
    let backgrounds_after = unsafe { prefs.shouldPrintBackgrounds() };
    assert!(
        !backgrounds_after,
        "shouldPrintBackgrounds was not restored after PDF export"
    );

    // 2. Second consecutive export succeeds immediately (proving PRINTING was cleared on main).
    let html_url = format!("http://127.0.0.1:{port}/html");
    sikemux_browser::macos::load(&webview, &html_url);
    assert!(
        spin(
            &|| {
                // SAFETY: main thread, and `webview` is live.
                unsafe { !webview.isLoading() }
            },
            Duration::from_secs(10),
        ),
        "html artifact did not finish loading"
    );
    let second = run_export("consecutive-html");
    assert!(
        pdf_page_count(&second) >= 1,
        "expected valid PDF for consecutive html export ({} bytes)",
        second.len()
    );

    // 3. Hidden tab still exports without timing out.
    webview.setHidden(true);
    let hidden = run_export("hidden-tab");
    assert!(pdf_page_count(&hidden) >= 1);

    // 4. Detached webview (no window) falls back to single tall PDF cleanly.
    webview.removeFromSuperview();
    let detached = run_export("detached-fallback");
    assert!(pdf_page_count(&detached) >= 1);

    // Verify no leftover temp PDFs from this process remain.
    let prefix = format!("sikemux-export-{}-", std::process::id());
    let leftovers: Vec<_> = std::fs::read_dir(std::env::temp_dir())
        .expect("read temp dir")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| entry.path())
        .collect();
    assert!(
        leftovers.is_empty(),
        "leftover temp PDF files were not cleaned up: {leftovers:?}"
    );

    forget(&tab_id);
    window.orderOut(None);
    println!(
        "test {TEST} ... ok (markdown={} bytes/{first_pages} pages, html={} bytes, hidden={} bytes, detached={} bytes)",
        first.len(),
        second.len(),
        hidden.len(),
        detached.len()
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {
    if listing() {
        return;
    }
    println!("test {TEST} ... ok");
}
