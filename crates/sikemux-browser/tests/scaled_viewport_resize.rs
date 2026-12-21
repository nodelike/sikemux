//! Live WKWebView regression test for macOS scaled fixed-viewport tabs:
//! 1. Resizing the parent window vertically keeps a scaled tab pinned to the top edge without
//!    clobbering WebKit's internal viewport or clipping the page to the top-left quadrant.
//! 2. Parent vertical resize while hidden or with fractional frame sizes preserves the scaled
//!    viewport.
//! 3. Resizing an already-scaled pane does not transiently inflate bounds or break layout.
//! 4. Switching Desktop <-> Tablet <-> Mobile <-> Fit (including Fit at the exact same frame size)
//!    and parking updates frame, bounds, subviews, and WebKit's viewport cleanly.
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failing test helper is meant to panic"
)]

const TEST: &str = "scaled_viewport_survives_parent_height_resize_and_preset_switches";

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

    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSApplication, NSAutoresizingMaskOptions, NSBackingStoreType, NSBitmapImageRep, NSView,
        NSWindow, NSWindowStyleMask,
    };
    use objc2_foundation::{NSData, NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString};
    use objc2_web_kit::WKWebView;

    use sikemux_browser::macos::{
        call_async, forget, keep_running_when_covered, open, place, snapshot_png, Parent, Start,
        World,
    };
    use sikemux_browser::{
        DocumentEvent, Opener, PageDialog, PageLoad, Tab, TabEvents, TabStall, PARKED_ORIGIN,
    };

    struct NoopEvents;
    impl TabEvents for NoopEvents {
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

    let rest = |ms: u64| {
        let deadline = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < deadline {
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.01));
        }
    };

    type AsyncSlot<T> = Arc<Mutex<Option<Result<T, String>>>>;

    let eval = |webview: &WKWebView, body: &str| -> String {
        let answer: AsyncSlot<String> = Arc::default();
        let sink = Arc::clone(&answer);
        call_async(
            webview,
            body,
            World::Page,
            Box::new(move |res| {
                *sink.lock().expect("lock") = Some(res);
            }),
        );
        assert!(
            spin(
                &|| answer.lock().expect("lock").is_some(),
                Duration::from_secs(5),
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

    let wait_viewport = |webview: &WKWebView, expected: &str, context: &str| {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut last = String::new();
        while Instant::now() < deadline {
            last = eval(webview, "return innerWidth + 'x' + innerHeight;");
            if last == expected {
                return;
            }
            rest(20);
        }
        panic!("{context}: expected viewport {expected}, got {last}");
    };

    let assert_fills_subviews = |webview: &WKWebView, expected: NSSize, context: &str| {
        let view: &NSView = webview;
        let fills = NSAutoresizingMaskOptions::ViewWidthSizable
            | NSAutoresizingMaskOptions::ViewHeightSizable;
        for child in view.subviews() {
            if child.autoresizingMask().contains(fills) {
                let size = child.frame().size;
                assert!(
                    (size.width - expected.width).abs() < 0.5
                        && (size.height - expected.height).abs() < 0.5,
                    "{context}: expected subview size {}x{}, got {}x{}",
                    expected.width,
                    expected.height,
                    size.width,
                    size.height
                );
            }
        }
    };

    let sample_quadrants = |webview: &WKWebView, context: &str| {
        let slot: AsyncSlot<Vec<u8>> = Arc::default();
        let sink = Arc::clone(&slot);
        snapshot_png(
            webview,
            false,
            0.0,
            14_400.0,
            None,
            Box::new(move |res| {
                *sink.lock().expect("lock") = Some(res);
            }),
        );
        assert!(
            spin(
                &|| slot.lock().expect("lock").is_some(),
                Duration::from_secs(5),
            ),
            "{context}: snapshot_png timed out"
        );
        let png = slot
            .lock()
            .expect("lock")
            .take()
            .expect("png")
            .expect("png bytes");
        let rep = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&png))
            .expect("snapshot bitmap rep");
        let w = rep.pixelsWide();
        let h = rep.pixelsHigh();
        let sample = |fx: f64, fy: f64| {
            let x = ((w as f64 * fx).round() as isize).clamp(0, w - 1);
            let y = ((h as f64 * fy).round() as isize).clamp(0, h - 1);
            let c = rep.colorAtX_y(x, y).expect("pixel in bounds");
            (c.redComponent(), c.greenComponent(), c.blueComponent())
        };
        let tl = sample(0.25, 0.25);
        let tr = sample(0.75, 0.25);
        let bl = sample(0.25, 0.75);
        let br = sample(0.75, 0.75);
        assert!(
            tl.0 > 0.7 && tl.1 < 0.25 && tl.2 < 0.25,
            "{context}: top-left should be red, got {tl:?}"
        );
        assert!(
            tr.0 < 0.25 && tr.1 > 0.7 && tr.2 < 0.25,
            "{context}: top-right should be green, got {tr:?}"
        );
        assert!(
            bl.0 < 0.25 && bl.1 < 0.25 && bl.2 > 0.7,
            "{context}: bottom-left should be blue, got {bl:?}"
        );
        assert!(
            br.0 > 0.7 && br.1 > 0.7 && br.2 < 0.25,
            "{context}: bottom-right should be yellow, got {br:?}"
        );
    };

    // SAFETY: main thread, owned window never released on close.
    let win: Retained<NSWindow> = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(900.0, 700.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: the window is owned here, so AppKit must not release it on close.
    unsafe { win.setReleasedWhenClosed(false) };
    win.orderBack(None);
    let content = win.contentView().expect("content view");
    assert!(
        !content.isFlipped(),
        "test expects a non-flipped parent view"
    );

    let tab_id = "test-scaled-viewport".to_owned();
    let wv = open(
        Parent {
            view: &content,
            beneath: true,
        },
        "agent-test".into(),
        tab_id.clone(),
        Start::Load("about:blank"),
        sikemux_browser::user_agent(),
        (1440.0, 900.0),
        Arc::new(NoopEvents),
    );
    keep_running_when_covered(&wv, true);

    let html = r#"<!doctype html>
<html>
<head><style>
  html, body { margin: 0; padding: 0; width: 100vw; height: 100vh; overflow: hidden; }
  .grid { display: grid; grid-template-columns: 1fr 1fr; grid-template-rows: 1fr 1fr; width: 100vw; height: 100vh; }
  .tl { background: rgb(230, 20, 20); }
  .tr { background: rgb(20, 210, 20); }
  .bl { background: rgb(20, 40, 230); }
  .br { background: rgb(235, 220, 20); }
</style></head>
<body>
  <div class="grid">
    <div class="tl"></div><div class="tr"></div>
    <div class="bl"></div><div class="br"></div>
  </div>
  <script>
    window.maxWidth = innerWidth;
    window.addEventListener('resize', () => {
      window.maxWidth = Math.max(window.maxWidth, innerWidth);
    });
  </script>
</body>
</html>"#;

    // SAFETY: main thread, and `wv` is alive.
    unsafe { wv.loadHTMLString_baseURL(&NSString::from_str(html), None) };
    let loaded_deadline = Instant::now() + Duration::from_secs(5);
    let mut ready = false;
    while Instant::now() < loaded_deadline {
        let answer: AsyncSlot<String> = Arc::default();
        let sink = Arc::clone(&answer);
        call_async(
            &wv,
            "return document.querySelector('.grid') && typeof window.maxWidth === 'number' ? 'ready' : '';",
            World::Page,
            Box::new(move |res| {
                *sink.lock().expect("lock") = Some(res);
            }),
        );
        if spin(
            &|| answer.lock().expect("lock").is_some(),
            Duration::from_secs(2),
        ) {
            if let Some(Ok(value)) = answer.lock().expect("lock").take() {
                if value == "ready" {
                    ready = true;
                    break;
                }
            }
        }
        rest(25);
    }
    assert!(ready, "test document did not finish loading");

    // Place Desktop 1440x900 scaled to 0.5x inside a 720x450 pane at top-down (20, 40).
    let desktop = NSSize::new(1440.0, 900.0);
    let pane = NSRect::new(NSPoint::new(20.0, 40.0), NSSize::new(720.0, 450.0));
    place(&wv, pane, Some(desktop));
    wv.setHidden(false);
    wait_viewport(&wv, "1440x900", "initial desktop placement");
    assert_fills_subviews(&wv, desktop, "initial desktop placement");
    assert!(
        (wv.frame().origin.y - (700.0 - 40.0 - 450.0)).abs() < 0.5,
        "initial origin.y should anchor 40pt below top, got {}",
        wv.frame().origin.y
    );
    sample_quadrants(&wv, "initial desktop placement");

    // 1. Primary bug: resize parent window vertically without calling `place`.
    win.setContentSize(NSSize::new(900.0, 860.0));
    rest(150);
    assert_eq!(wv.frame().size, pane.size, "frame size stays 720x450");
    assert_eq!(wv.bounds().size, desktop, "bounds size stays 1440x900");
    assert!(
        (wv.frame().origin.y - (860.0 - 40.0 - 450.0)).abs() < 0.5,
        "ViewMinYMargin must keep view 40pt below top after parent height change, got {}",
        wv.frame().origin.y
    );
    assert_fills_subviews(&wv, desktop, "after parent vertical resize");
    wait_viewport(&wv, "1440x900", "after parent vertical resize");
    sample_quadrants(&wv, "after parent vertical resize");

    // 1b. Direct no-op `setFrame:` on a scaled view must also not clobber WKWebView.
    let current_frame = wv.frame();
    wv.setFrame(current_frame);
    rest(100);
    assert_eq!(wv.frame().size, pane.size, "direct setFrame keeps 720x450");
    assert_eq!(wv.bounds().size, desktop, "direct setFrame keeps 1440x900");
    wait_viewport(&wv, "1440x900", "after direct no-op setFrame");
    sample_quadrants(&wv, "after direct no-op setFrame");

    // 2. Parent vertical resize while hidden, plus fractional pane size.
    let fractional = NSRect::new(
        NSPoint::new(20.0, 40.0),
        NSSize::new(720.3333333333334, 450.20833333333337),
    );
    place(&wv, fractional, Some(desktop));
    wv.setHidden(true);
    win.setContentSize(NSSize::new(900.0, 640.0));
    rest(100);
    wv.setHidden(false);
    rest(100);
    assert!(
        (wv.frame().origin.y - (640.0 - 40.0 - fractional.size.height)).abs() < 0.5,
        "hidden tab must stay anchored 40pt below top after parent height change, got {}",
        wv.frame().origin.y
    );
    assert_eq!(
        wv.frame().size,
        fractional.size,
        "fractional frame size must not be pixel-rounded on parent height change"
    );
    assert!(
        (wv.bounds().size.width - desktop.width).abs() < 1e-6
            && (wv.bounds().size.height - desktop.height).abs() < 1e-6,
        "hidden scaled bounds must stay 1440x900, got {:?}",
        wv.bounds().size
    );
    wait_viewport(&wv, "1440x900", "after hidden fractional vertical resize");
    sample_quadrants(&wv, "after hidden fractional vertical resize");

    // 3. Secondary bug: resize an already-scaled pane without transiently inflating bounds.
    eval(&wv, "window.maxWidth = innerWidth; return '';");
    let wider = NSRect::new(NSPoint::new(20.0, 40.0), NSSize::new(800.0, 500.0));
    place(&wv, wider, Some(desktop));
    rest(100);
    assert_eq!(wv.frame().size, wider.size);
    assert_eq!(wv.bounds().size, desktop);
    assert_fills_subviews(&wv, desktop, "after resizing already-scaled pane");
    wait_viewport(&wv, "1440x900", "after resizing already-scaled pane");
    let max_width: f64 = eval(&wv, "return String(window.maxWidth);")
        .parse()
        .expect("maxWidth");
    assert!(
        max_width <= 1440.5,
        "resizing an already-scaled pane must not inflate viewport above 1440, saw {max_width}"
    );
    sample_quadrants(&wv, "after resizing already-scaled pane");

    // 4. Switch scaled Desktop -> Fit at the exact same frame size (800x500).
    place(&wv, wider, None);
    rest(100);
    assert_eq!(wv.frame().size, wider.size);
    assert_eq!(wv.bounds().size, wider.size);
    assert_fills_subviews(
        &wv,
        wider.size,
        "after switching Desktop -> Fit at same frame",
    );
    wait_viewport(
        &wv,
        "800x500",
        "after switching Desktop -> Fit at same frame",
    );
    sample_quadrants(&wv, "after switching Desktop -> Fit at same frame");

    // 5. Switch Fit -> Tablet -> Mobile -> Desktop -> Parked.
    let tablet = NSSize::new(820.0, 1180.0);
    let tablet_frame = NSRect::new(NSPoint::new(20.0, 40.0), NSSize::new(347.46, 500.0));
    place(&wv, tablet_frame, Some(tablet));
    wait_viewport(&wv, "820x1180", "after switching to Tablet");
    assert_fills_subviews(&wv, tablet, "after switching to Tablet");

    let mobile = NSSize::new(390.0, 844.0);
    let mobile_frame = NSRect::new(NSPoint::new(20.0, 40.0), NSSize::new(231.04, 500.0));
    place(&wv, mobile_frame, Some(mobile));
    wait_viewport(&wv, "390x844", "after switching to Mobile");
    assert_fills_subviews(&wv, mobile, "after switching to Mobile");

    place(&wv, pane, Some(desktop));
    wait_viewport(&wv, "1440x900", "after switching Mobile -> Desktop");
    assert_fills_subviews(&wv, desktop, "after switching Mobile -> Desktop");

    place(
        &wv,
        NSRect::new(NSPoint::new(PARKED_ORIGIN, PARKED_ORIGIN), desktop),
        None,
    );
    assert_eq!(wv.frame().size, desktop);
    assert_eq!(wv.bounds().size, desktop);
    assert_fills_subviews(&wv, desktop, "after parking scaled Desktop tab");
    wait_viewport(&wv, "1440x900", "after parking scaled Desktop tab");

    forget(&tab_id);
    wv.removeFromSuperview();
    win.orderOut(None);
    println!("test {TEST} ... ok");
}

#[cfg(not(target_os = "macos"))]
fn main() {
    let _ = listing();
}
