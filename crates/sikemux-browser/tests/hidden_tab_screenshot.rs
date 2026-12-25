//! Live WKWebView regression tests for hidden/occluded tab visibility and screenshots:
//! 1. Waking an already-unhidden view in an occluded window resumes rAF & visibilityState
//! 2. Waking a parked hidden tab runs rAF so canvas/CSS transition pixels render in snapshots
//! 3. A genuinely hidden view in an ordered-out window still reports visibilityState "hidden"
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failing test helper is meant to panic"
)]

const TEST: &str = "hidden_tab_screenshot_visibility_and_wake";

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

    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSApplication, NSBackingStoreType, NSBitmapImageRep, NSWindow, NSWindowOrderingMode,
        NSWindowStyleMask,
    };
    use objc2_foundation::{NSData, NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString};
    use objc2_web_kit::WKWebView;

    use sikemux_browser::macos::{
        call_async, forget, keep_running_when_covered, open, snapshot_png, Parent, Start, World,
    };
    use sikemux_browser::{
        DocumentEvent, Opener, PageDialog, PageLoad, Tab, TabEvents, TabStall, PAGE_SCRIPT,
    };

    struct TestEvents(Arc<Mutex<HashSet<usize>>>);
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
        fn document(&self, event: DocumentEvent) {
            if let DocumentEvent::Finished { navigation } = event {
                self.0.lock().expect("lock").insert(navigation);
            }
        }
        fn health(&self, _stall: Option<TabStall>) {}
    }

    let mtm = MainThreadMarker::new().expect("runs on the main thread");
    let _app = NSApplication::sharedApplication(mtm);

    let spin = |until: &dyn Fn() -> bool, limit: Duration| {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if until() {
                return true;
            }
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.01));
        }
        false
    };

    let eval_in = |webview: &WKWebView, world: World, body: &str| -> String {
        let answer: Arc<Mutex<Option<Result<String, String>>>> = Arc::default();
        let sink = Arc::clone(&answer);
        call_async(
            webview,
            body,
            world,
            Box::new(move |res| {
                *sink.lock().expect("lock") = Some(res);
            }),
        );
        assert!(
            spin(
                &|| answer.lock().expect("lock").is_some(),
                Duration::from_secs(5)
            ),
            "script timed out"
        );
        let out = answer
            .lock()
            .expect("lock")
            .take()
            .expect("answer")
            .expect("script ok");
        out
    };
    let eval_helper = |webview: &WKWebView, body: &str| eval_in(webview, World::Helper, body);

    let load_html = |webview: &WKWebView, finished: &Arc<Mutex<HashSet<usize>>>, html: &str| {
        finished.lock().expect("lock").clear();
        // SAFETY: main thread, and `webview` is alive.
        let nav = unsafe { webview.loadHTMLString_baseURL(&NSString::from_str(html), None) }
            .expect("loadHTMLString navigation");
        let nav_id = Retained::as_ptr(&nav) as usize;
        assert!(
            spin(
                &|| {
                    finished.lock().expect("lock").contains(&nav_id)
                        // SAFETY: main thread, and `webview` is alive for this call.
                        && unsafe { !webview.isLoading() }
                },
                Duration::from_secs(10),
            ),
            "webview did not finish loading"
        );
        drop(nav);
        let deadline = Instant::now() + Duration::from_millis(100);
        while Instant::now() < deadline {
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.01));
        }
    };

    let html = r#"<!doctype html>
<html>
<head>
<style>
body { margin: 0; background: rgb(255, 255, 255); }
canvas { display: block; width: 120px; height: 120px; }
</style>
</head>
<body>
<canvas id="c" width="120" height="120"></canvas>
<script>
window.rafCount = 0;
function draw() {
  window.rafCount++;
  const ctx = document.getElementById('c').getContext('2d');
  ctx.fillStyle = 'rgb(255, 0, 0)';
  ctx.fillRect(0, 0, 120, 120);
}
requestAnimationFrame(draw);
</script>
</body>
</html>"#;

    let make_window = |rect: NSRect| -> Retained<NSWindow> {
        // SAFETY: main thread, owned window never released on close.
        let win = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: the window is owned here, so AppKit must not release it on close.
        unsafe { win.setReleasedWhenClosed(false) };
        win
    };

    // Cover window to occlude the host window below it.
    let cover = make_window(NSRect::new(
        NSPoint::new(50.0, 50.0),
        NSSize::new(1100.0, 900.0),
    ));
    cover.orderFront(None);

    let host_win = make_window(NSRect::new(
        NSPoint::new(100.0, 100.0),
        NSSize::new(900.0, 700.0),
    ));
    host_win.orderWindow_relativeTo(NSWindowOrderingMode::Below, cover.windowNumber());
    let content = host_win.contentView().expect("content view");

    // 1. Already-unhidden view in an occluded window: keep_running_when_covered(true) wakes it.
    let finished1: Arc<Mutex<HashSet<usize>>> = Arc::default();
    let tab1 = "test-occluded-wake".to_owned();
    let wv1 = open(
        Parent {
            view: &content,
            beneath: true,
        },
        "agent-test".into(),
        tab1.clone(),
        Start::Load("about:blank"),
        sikemux_browser::user_agent(),
        (600.0, 400.0),
        Arc::new(TestEvents(Arc::clone(&finished1))),
    );
    wv1.setHidden(false);
    keep_running_when_covered(&wv1, false);
    load_html(&wv1, &finished1, html);

    let before_vis = eval_helper(&wv1, "return document.visibilityState;");
    assert_eq!(
        before_vis, "hidden",
        "occluded view starts hidden before keep_running_when_covered(true)"
    );

    keep_running_when_covered(&wv1, true);
    let after_vis = eval_helper(
        &wv1,
        &format!("{PAGE_SCRIPT}\nreturn String(await window.__sikemux.prepareScreenshot(500));"),
    );
    assert_eq!(
        after_vis, "visible",
        "keep_running_when_covered(true) must wake an already-unhidden view in an occluded window"
    );
    let raf_count: i64 = eval_in(&wv1, World::Page, "return String(window.rafCount);")
        .parse()
        .unwrap_or(0);
    assert!(
        raf_count >= 1,
        "expected rAF to fire after occluded wake, got {raf_count}"
    );
    forget(&tab1);
    wv1.removeFromSuperview();

    // 2. Parked hidden tab: wakes cleanly, draws canvas in rAF, and snapshot captures red pixels.
    let finished2: Arc<Mutex<HashSet<usize>>> = Arc::default();
    let tab2 = "test-parked-canvas".to_owned();
    let wv2 = open(
        Parent {
            view: &content,
            beneath: true,
        },
        "agent-test".into(),
        tab2.clone(),
        Start::Load("about:blank"),
        sikemux_browser::user_agent(),
        (600.0, 400.0),
        Arc::new(TestEvents(Arc::clone(&finished2))),
    );
    load_html(&wv2, &finished2, html);
    assert_eq!(
        eval_helper(&wv2, "return document.visibilityState;"),
        "hidden"
    );

    keep_running_when_covered(&wv2, true);
    wv2.setHidden(false);
    let vis2 = eval_helper(
        &wv2,
        &format!("{PAGE_SCRIPT}\nreturn String(await window.__sikemux.prepareScreenshot(500));"),
    );
    assert_eq!(vis2, "visible");

    type PngSlot = Arc<Mutex<Option<Result<Vec<u8>, String>>>>;
    let png_slot: PngSlot = Arc::default();
    let png_sink = Arc::clone(&png_slot);
    snapshot_png(
        &wv2,
        false,
        0.0,
        14_400.0,
        None,
        Box::new(move |res| {
            *png_sink.lock().expect("lock") = Some(res);
        }),
    );
    assert!(
        spin(
            &|| png_slot.lock().expect("lock").is_some(),
            Duration::from_secs(5)
        ),
        "snapshot_png timed out"
    );
    let png = png_slot
        .lock()
        .expect("lock")
        .take()
        .expect("png")
        .expect("png bytes");
    let rep = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&png)).expect("bitmap rep");
    let color = rep.colorAtX_y(20, 20).expect("pixel inside canvas");
    assert!(
        color.redComponent() > 0.8 && color.greenComponent() < 0.2 && color.blueComponent() < 0.2,
        "expected red rAF-drawn canvas pixel after wake, got r={} g={} b={}",
        color.redComponent(),
        color.greenComponent(),
        color.blueComponent()
    );
    forget(&tab2);
    wv2.removeFromSuperview();

    // 3. Ordered-out (non-visible) window: prepareScreenshot reports "hidden" so screenshot warns.
    let hidden_win = make_window(NSRect::new(
        NSPoint::new(100.0, 100.0),
        NSSize::new(600.0, 400.0),
    ));
    hidden_win.orderOut(None);
    let hidden_content = hidden_win.contentView().expect("content view");
    let finished3: Arc<Mutex<HashSet<usize>>> = Arc::default();
    let tab3 = "test-ordered-out".to_owned();
    let wv3 = open(
        Parent {
            view: &hidden_content,
            beneath: true,
        },
        "agent-test".into(),
        tab3.clone(),
        Start::Load("about:blank"),
        sikemux_browser::user_agent(),
        (600.0, 400.0),
        Arc::new(TestEvents(Arc::clone(&finished3))),
    );
    keep_running_when_covered(&wv3, true);
    wv3.setHidden(false);
    load_html(&wv3, &finished3, html);
    let vis3 = eval_helper(
        &wv3,
        &format!("{PAGE_SCRIPT}\nreturn String(await window.__sikemux.prepareScreenshot(80));"),
    );
    assert_eq!(
        vis3, "hidden",
        "an ordered-out window cannot wake WebKit visibility and must still report hidden"
    );
    forget(&tab3);
    wv3.removeFromSuperview();

    host_win.orderOut(None);
    cover.orderOut(None);
    println!("test {TEST} ... ok");
}

#[cfg(not(target_os = "macos"))]
fn main() {
    let _ = listing();
}
