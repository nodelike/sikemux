//! Live WKWebView regression test for "Add to chat" on artifacts: words picked on a Markdown
//! artifact and on an agent's own HTML artifact float the pill, and clicking it hands exactly
//! those words to the tab as `sikemux:quote?text=…`, which never loads. The HTML case used to
//! get no pill at all. The pill wears the window's theme, never the page's, even over a white page.
#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing test helper is meant to panic"
)]

const TEST: &str = "artifact_selection_add_to_chat_quotes_markdown_and_html";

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
    use serde_json::Value;

    use sikemux_browser::macos::{call_async, evaluate, forget, open, Parent, Start, World};
    use sikemux_browser::{
        artifact_page_script, DocumentEvent, Opener, PageDialog, PageLoad, QuoteLook, Tab,
        TabEvents, TabStall,
    };

    const MARKDOWN: &str = r#"<!doctype html><html><head><style>
:root{--md-bg:#0b0b0d;--md-ink:#e7e5ef;--md-line-strong:#323137;--md-accent:#b69aff}
body{margin:0;background:var(--md-bg);color:var(--md-ink);font:16px/1.6 sans-serif}
main{max-width:620px;margin:0 auto;padding:4px 24px}</style></head><body>
<main class="md-doc"><p id="top">Edge words sit on the very first line of the page.</p>
<p id="mid">The walnut board at 62 is what people buy it for. Keep it there.</p>
<p><a id="link" href="/next">a link</a></p><div style="height:1600px"></div></main></body></html>"#;
    const HTML: &str = r#"<!doctype html><html><head><style>
body{margin:0;padding:120px 28px;background:#fff;color:#1d1d1f;font:15px sans-serif}
</style></head><body><h1>Autumn prices</h1>
<p id="mid">The walnut board comes down by six.</p></body></html>"#;

    struct Quotes {
        asked: Arc<Mutex<Vec<String>>>,
    }
    impl TabEvents for Quotes {
        fn may_load(&self, url: &str) -> bool {
            self.asked.lock().expect("lock").push(url.to_owned());
            !url.starts_with("sikemux:")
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

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        while let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 1024];
            let read = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(buf.get(..read).unwrap_or_default());
            let body = if req.starts_with("GET /html") {
                HTML
            } else {
                MARKDOWN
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

    // Words picked by a drag that ends on the page, as the person's mouse-up would.
    let pick = |id: &str, words: &str| {
        format!(
            r#"const node = document.getElementById({id:?}).firstChild;
            const at = node.data.indexOf({words:?});
            const range = document.createRange();
            range.setStart(node, at);
            range.setEnd(node, at + {length});
            getSelection().removeAllRanges();
            document.dispatchEvent(new MouseEvent("mousedown", {{ bubbles: true, button: 0 }}));
            getSelection().addRange(range);
            document.dispatchEvent(new MouseEvent("mouseup", {{ bubbles: true, button: 0 }}));
            await new Promise((done) => setTimeout(done, 30));"#,
            length = words.encode_utf16().count(),
        )
    };
    const PILL: &str = r#"const host = document.querySelector("[data-sikemux-quote]");
        const box = host.getBoundingClientRect();
        const line = getSelection().rangeCount ? getSelection().getRangeAt(0).getBoundingClientRect() : null;
        return JSON.stringify({
          shown: host.style.display !== "none",
          left: box.left, top: box.top, right: box.right, bottom: box.bottom,
          lineTop: line && line.top, lineBottom: line && line.bottom,
          width: innerWidth, ground: getComputedStyle(host).getPropertyValue("--bg").trim(),
          picked: getSelection().toString(),
        });"#;

    let look = QuoteLook {
        ground: "rgba(22,21,27,1)".into(),
        hover: "rgba(255,255,255,0.06)".into(),
        line: "rgba(58,56,66,1)".into(),
        ink: "rgba(236,235,242,1)".into(),
        accent: "rgba(162,119,255,1)".into(),
        font: "\"Figtree\", system-ui".into(),
    };
    for path in ["/md", "/html"] {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let tab_id = format!("test-quote{}", path.replace('/', "-"));
        let webview = open(
            Parent {
                view: &content,
                beneath: false,
            },
            "agent-test".into(),
            tab_id.clone(),
            Start::Load(&format!("http://127.0.0.1:{port}{path}")),
            sikemux_browser::user_agent(),
            (800.0, 600.0),
            Arc::new(Quotes {
                asked: Arc::clone(&asked),
            }),
        );
        assert!(
            spin(
                // SAFETY: `isLoading` is a plain getter on a live WKWebView on the main thread.
                &|| unsafe { !webview.isLoading() },
                Duration::from_secs(10),
            ),
            "{path} did not finish loading"
        );

        let run = |body: &str| -> Value {
            let slot: Arc<Mutex<Option<Result<String, String>>>> = Arc::default();
            let sink = Arc::clone(&slot);
            call_async(
                &webview,
                body,
                World::Page,
                Box::new(move |answer| *sink.lock().expect("lock") = Some(answer)),
            );
            assert!(
                spin(
                    &|| slot.lock().expect("lock").is_some(),
                    Duration::from_secs(5)
                ),
                "{path}: eval timed out"
            );
            let answer = slot.lock().expect("lock").take().expect("answer");
            let answer = answer.unwrap_or_else(|error| panic!("{path}: eval failed: {error}"));
            let answer: Value = serde_json::from_str(&answer).unwrap_or(Value::Null);
            match answer {
                Value::String(inner) => serde_json::from_str(&inner).unwrap_or(Value::Null),
                other => other,
            }
        };
        let number = |state: &Value, key: &str| state[key].as_f64().unwrap_or(f64::NAN);

        // Injected twice through the tab's own eval, as the app does whenever the room under the
        // page changes. A script that is not one expression never runs there at all.
        for _ in 0..2 {
            let done: Arc<Mutex<bool>> = Arc::default();
            let sink = Arc::clone(&done);
            evaluate(
                &webview,
                &artifact_page_script(0., &look),
                Box::new(move |_| *sink.lock().expect("lock") = true),
            );
            assert!(
                spin(&|| *done.lock().expect("lock"), Duration::from_secs(5)),
                "{path}: the artifact script never finished"
            );
        }

        let words = "walnut board";
        let state = run(&format!("{}\n{PILL}", pick("mid", words)));
        assert_eq!(
            state["shown"], true,
            "{path}: no pill over picked words: {state}"
        );
        assert_eq!(state["picked"], words, "{path}: {state}");
        assert!(
            number(&state, "bottom") <= number(&state, "lineTop"),
            "{path}: the pill should sit above the line: {state}"
        );
        assert!(
            number(&state, "left") >= 8. && number(&state, "right") <= number(&state, "width") - 8.,
            "{path}: the pill should stay inside the page: {state}"
        );
        assert_eq!(state["ground"], look.ground.as_str(), "{path}: {state}");
        let state = run(&format!(
            "window.__sikemuxQuote.restyle({{\"--bg\":\"rgba(250,250,250,1)\"}});\n{PILL}"
        ));
        assert_eq!(
            state["ground"], "rgba(250,250,250,1)",
            "{path}: a theme switch should restyle the pill: {state}"
        );

        if path == "/md" {
            // Words on the first line leave no room above, so the pill goes under them.
            let state = run(&format!("{}\n{PILL}", pick("top", "Edge")));
            assert_eq!(state["shown"], true, "{path}: {state}");
            assert!(
                number(&state, "top") >= number(&state, "lineBottom"),
                "{path}: the pill should flip under the first line: {state}"
            );
            assert!(
                number(&state, "left") >= 8.,
                "{path}: clamped left: {state}"
            );

            // A right click keeps the pill and the words for the page's own menu.
            let state = run(&format!(
                "{}\ndocument.dispatchEvent(new MouseEvent(\"mousedown\", {{ bubbles: true, button: 2 }}));\n{PILL}",
                pick("mid", words)
            ));
            assert_eq!(
                state["shown"], true,
                "{path}: right click hid the pill: {state}"
            );

            // Escape puts it away and leaves the words picked for ⌘C.
            let state = run(&format!(
                "{}\ndocument.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: \"Escape\", bubbles: true }}));\n{PILL}",
                pick("mid", words)
            ));
            assert_eq!(
                state["shown"], false,
                "{path}: Escape kept the pill: {state}"
            );
            assert_eq!(
                state["picked"], words,
                "{path}: Escape dropped the words: {state}"
            );

            // A scroll moves the pill with the words rather than leaving it behind.
            let before = run(&format!("{}\n{PILL}", pick("mid", words)));
            let after = run(&format!(
                "scrollBy(0, 20); await new Promise((done) => setTimeout(done, 80));\n{PILL}"
            ));
            assert_eq!(
                after["shown"], true,
                "{path}: a scroll hid the pill: {after}"
            );
            assert!(
                (number(&before, "top") - number(&after, "top") - 20.).abs() < 1.5,
                "{path}: the pill should follow the words: {before} then {after}"
            );
            run("scrollTo(0, 0); return \"1\";");
            run(&format!("{}\nreturn \"1\";", pick("mid", words)));
        }

        let state = run(&format!(
            r#"document.querySelector("[data-sikemux-quote]").click();
            await new Promise((done) => setTimeout(done, 30));
            {PILL}"#
        ));
        assert_eq!(
            state["shown"], false,
            "{path}: the pill stayed after a click: {state}"
        );
        assert_eq!(
            state["picked"], "",
            "{path}: the words stayed picked: {state}"
        );
        assert!(
            spin(
                &|| asked
                    .lock()
                    .expect("lock")
                    .iter()
                    .any(|url| url.starts_with("sikemux:")),
                Duration::from_secs(5)
            ),
            "{path}: no quote reached the tab: {:?}",
            asked.lock().expect("lock")
        );
        let quote = (asked.lock().expect("lock").iter())
            .find(|url| url.starts_with("sikemux:"))
            .cloned()
            .expect("quote");
        let url = url::Url::parse(&quote).expect("quote address");
        assert_eq!(url.path(), "quote", "{path}: {quote}");
        let text = url
            .query_pairs()
            .find(|(key, _)| key == "text")
            .map(|(_, text)| text.into_owned());
        assert_eq!(text.as_deref(), Some(words), "{path}: {quote}");
        forget(&tab_id);
    }
    println!("test {TEST} ... ok");
}

#[cfg(not(target_os = "macos"))]
fn main() {
    if listing() {
        return;
    }
    println!("test {TEST} ... ok");
}
