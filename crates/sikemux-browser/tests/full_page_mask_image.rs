//! Live WKWebView regression test for full-page screenshots with CSS `mask-image`.
//! Verifies that `full_page_jpeg` and `snapshot_png(..., full_page: true, ...)`:
//! 1. Render `mask-image` / `-webkit-mask-image` elements faithfully (not solid black) above and below the fold
//! 2. Keep `100vh` sections at viewport height without reflow
//! 3. Do not repeat `position: fixed` or `position: sticky` bars across stitched tiles
//! 4. Restore scroll position and inline styles after capture
//! 5. Handle single-viewport short pages on the fast path
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failing test helper is meant to panic"
)]

const TEST: &str = "full_page_snapshot_renders_mask_image_and_stitches_cleanly";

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
        NSApplication, NSBackingStoreType, NSBitmapImageRep, NSWindow, NSWindowStyleMask,
    };
    use objc2_foundation::{NSData, NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString};
    use objc2_web_kit::WKWebView;

    use sikemux_browser::macos::{
        call_async, forget, full_page_jpeg, keep_running_when_covered, load, open, snapshot_png,
        Parent, Start, World,
    };
    use sikemux_browser::{DocumentEvent, Opener, PageDialog, PageLoad, Tab, TabEvents, TabStall};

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

    let eval_helper = |webview: &WKWebView, body: &str| -> String {
        let answer: Arc<Mutex<Option<Result<String, String>>>> = Arc::default();
        let sink = Arc::clone(&answer);
        call_async(
            webview,
            body,
            World::Helper,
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
        let deadline = Instant::now() + Duration::from_millis(120);
        while Instant::now() < deadline {
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.01));
        }
    };

    let sample_rgb =
        |rep: &NSBitmapImageRep, css_x: f64, css_y: f64, css_w: f64| -> (f64, f64, f64) {
            let px_per_css = rep.pixelsWide() as f64 / css_w;
            let x = ((css_x * px_per_css).round() as isize).clamp(0, rep.pixelsWide() - 1);
            let y = ((css_y * px_per_css).round() as isize).clamp(0, rep.pixelsHigh() - 1);
            let color = rep.colorAtX_y(x, y).expect("pixel in bounds");
            (
                color.redComponent(),
                color.greenComponent(),
                color.blueComponent(),
            )
        };

    // SAFETY: main thread, owned window never released on close.
    let win: Retained<NSWindow> = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(800.0, 600.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: the window is owned here, so AppKit must not release it on close.
    unsafe { win.setReleasedWhenClosed(false) };
    win.orderBack(None);
    let content = win.contentView().expect("content view");

    let finished: Arc<Mutex<HashSet<usize>>> = Arc::default();
    let tab_id = "test-fullpage-mask".to_owned();
    let wv = open(
        Parent {
            view: &content,
            beneath: true,
        },
        "agent-test".into(),
        tab_id.clone(),
        Start::Load("about:blank"),
        sikemux_browser::user_agent(),
        (800.0, 600.0),
        Arc::new(TestEvents(Arc::clone(&finished))),
    );
    keep_running_when_covered(&wv, true);
    wv.setHidden(false);

    let tall_html = r#"<!doctype html>
<html>
<head><style>
  html { scroll-behavior: smooth; }
  * { box-sizing: border-box; margin: 0; padding: 0; }
  body { background: #141418; }
  .fixed-nav { position: fixed; top: 0; left: 0; width: 800px; height: 40px; background: rgb(230, 30, 30); z-index: 10; }
  .hero { height: 100vh; padding-top: 80px; background: #1c2434; }
  .masked-top {
    width: 600px; height: 160px; margin-left: 40px;
    background: rgb(40, 220, 120);
    mask-image: linear-gradient(to right, transparent 0%, black 20%, black 80%, transparent 100%);
    -webkit-mask-image: linear-gradient(to right, transparent 0%, black 20%, black 80%, transparent 100%);
  }
  .sticky-bar { position: sticky; top: 0; width: 800px; height: 40px; background: rgb(30, 120, 240); }
  .spacer { height: 900px; background: #222230; }
  .masked-bottom {
    width: 600px; height: 160px; margin-left: 40px;
    background: rgb(245, 160, 20);
    mask-image: linear-gradient(to right, transparent 0%, black 20%, black 80%, transparent 100%);
    -webkit-mask-image: linear-gradient(to right, transparent 0%, black 20%, black 80%, transparent 100%);
  }
  .tail { height: 200px; background: #141418; }
</style></head>
<body>
  <div class="fixed-nav"></div>
  <div class="hero"><div class="masked-top"></div></div>
  <div class="sticky-bar"></div>
  <div class="spacer"></div>
  <div class="masked-bottom"></div>
  <div class="tail"></div>
</body>
</html>"#;

    load_html(&wv, &finished, tall_html);

    // Pre-scroll to verify scroll position is restored after full-page capture.
    eval_helper(
        &wv,
        "window.scrollTo({ left: 0, top: 250, behavior: 'instant' }); return String(window.scrollY);",
    );
    let page_height: f64 = eval_helper(
        &wv,
        "return String(Math.max(document.documentElement.scrollHeight, document.body.scrollHeight));",
    )
    .parse()
    .expect("page height");
    assert!(
        (page_height - 1900.0).abs() < 2.0,
        "expected ~1900px page height, got {page_height}"
    );

    type BytesSlot = Arc<Mutex<Option<Result<Vec<u8>, String>>>>;

    // 1. Capture full_page_jpeg
    let jpg_slot: BytesSlot = Arc::default();
    let jpg_sink = Arc::clone(&jpg_slot);
    full_page_jpeg(
        &wv,
        page_height,
        14_400.0,
        Box::new(move |res| {
            *jpg_sink.lock().expect("lock") = Some(res);
        }),
    );
    assert!(
        spin(
            &|| jpg_slot.lock().expect("lock").is_some(),
            Duration::from_secs(10)
        ),
        "full_page_jpeg timed out"
    );
    let jpg = jpg_slot
        .lock()
        .expect("lock")
        .take()
        .expect("jpg")
        .expect("jpg bytes");
    let jpg_rep =
        NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&jpg)).expect("jpeg bitmap rep");
    assert!(
        (jpg_rep.pixelsWide() - 800).abs() <= 2 && (jpg_rep.pixelsHigh() - 1900).abs() <= 4,
        "expected ~800x1900 1x JPEG, got {}x{}",
        jpg_rep.pixelsWide(),
        jpg_rep.pixelsHigh()
    );

    // Verify top masked card (y = 80..240) is bright green, NOT solid black.
    let (r, g, b) = sample_rgb(&jpg_rep, 340.0, 160.0, 800.0);
    assert!(
        g > 0.7 && r < 0.3 && b < 0.6,
        "expected green top masked card in full_page_jpeg, got rgb({r:.2}, {g:.2}, {b:.2})"
    );
    // Verify below-the-fold masked card (y = 1540..1700) is bright orange, NOT solid black.
    let (r, g, b) = sample_rgb(&jpg_rep, 340.0, 1620.0, 800.0);
    assert!(
        r > 0.8 && g > 0.45 && b < 0.25,
        "expected orange bottom masked card in full_page_jpeg, got rgb({r:.2}, {g:.2}, {b:.2})"
    );
    // Verify fixed red navbar appears on tile 0 (y = 20) and does NOT repeat on tile 1 (y = 620) or tile 2 (y = 1220).
    let (r, g, b) = sample_rgb(&jpg_rep, 200.0, 20.0, 800.0);
    assert!(
        r > 0.75 && g < 0.25 && b < 0.25,
        "expected red fixed navbar at y=20, got rgb({r:.2}, {g:.2}, {b:.2})"
    );
    let (r, g, b) = sample_rgb(&jpg_rep, 200.0, 620.0, 800.0);
    assert!(
        b > 0.7 && r < 0.3,
        "expected blue sticky bar (not repeated red fixed nav) at y=620, got rgb({r:.2}, {g:.2}, {b:.2})"
    );
    let (r, g, b) = sample_rgb(&jpg_rep, 200.0, 1220.0, 800.0);
    assert!(
        r < 0.25 && g < 0.25 && b < 0.3,
        "expected dark spacer (not repeated fixed/sticky bar) at y=1220, got rgb({r:.2}, {g:.2}, {b:.2})"
    );

    // Wait briefly for fire-and-forget restore script, then verify scrollY & hero height.
    let restored_y: f64 = eval_helper(&wv, "return String(window.scrollY);")
        .parse()
        .expect("restored scrollY");
    assert!(
        (restored_y - 250.0).abs() < 2.0,
        "expected scrollY restored to 250, got {restored_y}"
    );
    let hero_h: f64 = eval_helper(
        &wv,
        "return String(document.querySelector('.hero').getBoundingClientRect().height);",
    )
    .parse()
    .expect("hero height");
    assert!(
        (hero_h - 600.0).abs() < 2.0,
        "expected 100vh hero height to stay 600px, got {hero_h}"
    );

    // 2. Capture full_page PNG
    let png_slot: BytesSlot = Arc::default();
    let png_sink = Arc::clone(&png_slot);
    snapshot_png(
        &wv,
        true,
        page_height,
        14_400.0,
        None,
        Box::new(move |res| {
            *png_sink.lock().expect("lock") = Some(res);
        }),
    );
    assert!(
        spin(
            &|| png_slot.lock().expect("lock").is_some(),
            Duration::from_secs(10)
        ),
        "full_page snapshot_png timed out"
    );
    let png = png_slot
        .lock()
        .expect("lock")
        .take()
        .expect("png")
        .expect("png bytes");
    assert_eq!(png.get(0..8), Some(b"\x89PNG\r\n\x1a\n".as_slice()));
    let png_rep =
        NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&png)).expect("png bitmap rep");
    let (r, g, b) = sample_rgb(&png_rep, 340.0, 160.0, 800.0);
    assert!(
        g > 0.7 && r < 0.3 && b < 0.6,
        "expected green top masked card in full_page PNG, got rgb({r:.2}, {g:.2}, {b:.2})"
    );
    let (r, g, b) = sample_rgb(&png_rep, 340.0, 1620.0, 800.0);
    assert!(
        r > 0.8 && g > 0.45 && b < 0.25,
        "expected orange bottom masked card in full_page PNG, got rgb({r:.2}, {g:.2}, {b:.2})"
    );

    // 3. Single-viewport short page fast path with mask-image
    let short_html = r#"<!doctype html>
<html>
<head><style>
  * { margin: 0; padding: 0; }
  body { background: #ffffff; }
  .masked {
    width: 600px; height: 200px; margin: 40px;
    background: rgb(220, 40, 180);
    mask-image: linear-gradient(to right, transparent 0%, black 20%, black 80%, transparent 100%);
    -webkit-mask-image: linear-gradient(to right, transparent 0%, black 20%, black 80%, transparent 100%);
  }
</style></head>
<body><div class="masked"></div></body>
</html>"#;
    load_html(&wv, &finished, short_html);
    let short_slot: BytesSlot = Arc::default();
    let short_sink = Arc::clone(&short_slot);
    full_page_jpeg(
        &wv,
        600.0,
        14_400.0,
        Box::new(move |res| {
            *short_sink.lock().expect("lock") = Some(res);
        }),
    );
    assert!(
        spin(
            &|| short_slot.lock().expect("lock").is_some(),
            Duration::from_secs(5)
        ),
        "short full_page_jpeg timed out"
    );
    let short_jpg = short_slot
        .lock()
        .expect("lock")
        .take()
        .expect("short jpg")
        .expect("short jpg bytes");
    let short_rep = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&short_jpg))
        .expect("short jpeg rep");
    let (r, g, b) = sample_rgb(&short_rep, 340.0, 140.0, 800.0);
    assert!(
        r > 0.75 && g < 0.3 && b > 0.6,
        "expected magenta masked card on short page fast path, got rgb({r:.2}, {g:.2}, {b:.2})"
    );

    // 4. Off-viewport large CSS background-images served over HTTP (matching page_preview) must
    // finish decoding before tiled capture, both inside WebKit's near-viewport tile margin and
    // far below the fold.
    let bg_png = make_large_magenta_png(3600, 1800);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let html_body = format!(
        r#"<!doctype html>
<html>
<head><style>
  * {{ margin: 0; padding: 0; box-sizing: border-box; }}
  body {{ background: #141418; }}
  .spacer-top {{ height: 700px; background: #181820; }}
  .near-bg {{
    width: 600px; height: 200px; margin-left: 40px;
    background: url("http://{addr}/bg-near.png") 0 0 / 600px 200px no-repeat;
  }}
  .spacer-mid {{ height: 1600px; background: #181820; }}
  .far-bg {{
    width: 600px; height: 200px; margin-left: 40px;
    background: url("http://{addr}/bg-far.png") 0 0 / 600px 200px no-repeat;
  }}
</style></head>
<body>
  <div class="spacer-top"></div>
  <div class="near-bg"></div>
  <div class="spacer-mid"></div>
  <div class="far-bg"></div>
</body>
</html>"#
    );
    let server = std::thread::spawn(move || {
        use std::io::{Read as _, Write as _};
        let _ = listener.set_nonblocking(false);
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut req = [0u8; 2048];
            let n = stream.read(&mut req).unwrap_or(0);
            let head = String::from_utf8_lossy(req.get(..n).unwrap_or_default());
            let (status, content_type, body): (&str, &str, &[u8]) =
                if head.starts_with("GET /bg-near.png ") || head.starts_with("GET /bg-far.png ") {
                    ("200 OK", "image/png", &bg_png)
                } else if head.starts_with("GET /page.html ") {
                    ("200 OK", "text/html; charset=utf-8", html_body.as_bytes())
                } else {
                    ("404 Not Found", "text/plain", b"not found")
                };
            let header = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body);
            let _ = stream.flush();
        }
    });
    let page_url = format!("http://{addr}/page.html");
    load(&wv, &page_url);
    assert!(
        spin(
            &|| {
                // SAFETY: main thread, and `wv` is alive for this call.
                let url = unsafe { wv.URL() }
                    .and_then(|u| u.absoluteString())
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                // SAFETY: main thread, and `wv` is alive for this call.
                let loading = unsafe { wv.isLoading() };
                url.contains("/page.html") && !loading
            },
            Duration::from_secs(5),
        ),
        "bg webview did not finish loading"
    );
    assert_eq!(
        eval_helper(
            &wv,
            "return document.querySelector('.far-bg') ? document.readyState : 'missing';",
        ),
        "complete"
    );
    let bg_slot: BytesSlot = Arc::default();
    let bg_sink = Arc::clone(&bg_slot);
    full_page_jpeg(
        &wv,
        2700.0,
        14_400.0,
        Box::new(move |res| {
            *bg_sink.lock().expect("lock") = Some(res);
        }),
    );
    assert!(
        spin(
            &|| bg_slot.lock().expect("lock").is_some(),
            Duration::from_secs(10)
        ),
        "offscreen background-image full_page_jpeg timed out"
    );
    drop(server);
    let bg_jpg = bg_slot
        .lock()
        .expect("lock")
        .take()
        .expect("bg jpg")
        .expect("bg jpg bytes");
    let bg_rep = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&bg_jpg))
        .expect("bg jpeg bitmap rep");
    let (r, g, b) = sample_rgb(&bg_rep, 340.0, 800.0, 800.0);
    assert!(
        r > 0.7 && g < 0.35 && b > 0.55,
        "expected decoded magenta near-off-viewport CSS background-image at y=800, got rgb({r:.2}, {g:.2}, {b:.2})"
    );
    let (r, g, b) = sample_rgb(&bg_rep, 340.0, 2600.0, 800.0);
    assert!(
        r > 0.7 && g < 0.35 && b > 0.55,
        "expected decoded magenta far-off-viewport CSS background-image at y=2600, got rgb({r:.2}, {g:.2}, {b:.2})"
    );

    forget(&tab_id);
    wv.removeFromSuperview();
    win.orderOut(None);
    println!("test {TEST} ... ok");
}

#[cfg(target_os = "macos")]
fn make_large_magenta_png(width: usize, height: usize) -> Vec<u8> {
    use objc2::AnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGImageAlphaInfo,
        CGImageByteOrderInfo,
    };
    use objc2_foundation::{NSDictionary, NSString};

    let mut rgba = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for x in 0..width {
            let jitter = ((x.wrapping_mul(31) ^ y.wrapping_mul(17)) & 31) as u8;
            rgba.extend_from_slice(&[
                220u8.saturating_add(jitter),
                20u8.saturating_add(jitter),
                180u8.saturating_add(jitter),
                255,
            ]);
        }
    }
    let space = CGColorSpace::new_device_rgb();
    let bitmap_info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
    // SAFETY: `rgba` stays alive through `CGBitmapContextCreateImage`, which copies the pixels.
    let ctx = unsafe {
        CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            space.as_deref(),
            bitmap_info,
        )
    }
    .expect("bitmap context");
    let cg = CGBitmapContextCreateImage(Some(&ctx)).expect("cg image");
    let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &cg);
    let props: objc2::rc::Retained<NSDictionary<NSString, objc2::runtime::AnyObject>> =
        NSDictionary::new();
    // SAFETY: empty properties dictionary is valid for PNG encoding.
    let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props) }
        .expect("png bytes");
    png.to_vec()
}

#[cfg(not(target_os = "macos"))]
fn main() {
    let _ = listing();
}
