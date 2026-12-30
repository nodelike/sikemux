//! Parking a focused WKWebView offscreen must resign `NSWindow.firstResponder` back to the
//! host view so keystrokes are never trapped in an invisible tab, while parking an unfocused
//! tab must leave focus intact on another visible tab.
pub const TEST: &str = "parking_a_focused_tab_resigns_first_responder_to_host";

pub fn run() {
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use objc2_web_kit::{WKWebView, WKWebViewConfiguration};

    let mtm = MainThreadMarker::new().expect("runs on the main thread");
    let _app = NSApplication::sharedApplication(mtm);
    sikemux_browser::input::guard_keyboard();

    let window_size = NSSize::new(900.0, 700.0);
    // SAFETY: fresh offscreen window on the main thread, owned for the duration of this test.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), window_size),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: owned by this test, must not be freed on close.
    unsafe { window.setReleasedWhenClosed(false) };

    let content = window.contentView().expect("window has contentView");
    let host = NSView::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::ZERO, window_size));
    content.addSubview(&host);

    let shown = NSRect::new(NSPoint::new(20.0, 20.0), NSSize::new(500.0, 400.0));
    let parked = NSRect::new(
        NSPoint::new(
            sikemux_browser::PARKED_ORIGIN,
            sikemux_browser::PARKED_ORIGIN,
        ),
        NSSize::new(500.0, 400.0),
    );

    // SAFETY: fresh WKWebViews with fresh configurations on the main thread.
    let tab_a: Retained<WKWebView> = unsafe {
        WKWebView::initWithFrame_configuration(
            WKWebView::alloc(mtm),
            shown,
            &WKWebViewConfiguration::new(mtm),
        )
    };
    // SAFETY: fresh WKWebView with a fresh configuration on the main thread.
    let tab_b: Retained<WKWebView> = unsafe {
        WKWebView::initWithFrame_configuration(
            WKWebView::alloc(mtm),
            shown,
            &WKWebViewConfiguration::new(mtm),
        )
    };
    host.addSubview(&tab_a);
    host.addSubview(&tab_b);

    let is_inside = |target: &WKWebView| {
        window.firstResponder().is_some_and(|responder| {
            responder
                .downcast_ref::<NSView>()
                .is_some_and(|view| view.isDescendantOf(target))
        })
    };

    // 1. Focus tab_a, then park it: firstResponder must leave tab_a and return to host.
    assert!(
        window.makeFirstResponder(Some(&tab_a)),
        "visible tab_a should become firstResponder"
    );
    assert!(is_inside(&tab_a), "firstResponder should be inside tab_a");

    sikemux_browser::macos::place(&tab_a, parked, None);
    sikemux_browser::macos::resign_keyboard_if_focused(&tab_a);

    assert!(
        !is_inside(&tab_a),
        "parked tab_a must not keep firstResponder"
    );
    assert!(
        window
            .firstResponder()
            .is_some_and(|responder| std::ptr::eq(&*responder, host.as_ref())),
        "firstResponder should return to host view when focused tab is parked"
    );

    // 2. Focus visible tab_b, then park tab_a again: tab_b must keep firstResponder.
    assert!(
        window.makeFirstResponder(Some(&tab_b)),
        "visible tab_b should become firstResponder"
    );
    assert!(is_inside(&tab_b), "firstResponder should be inside tab_b");

    sikemux_browser::macos::place(&tab_a, parked, None);
    sikemux_browser::macos::resign_keyboard_if_focused(&tab_a);

    assert!(
        is_inside(&tab_b),
        "parking unfocused tab_a must not steal firstResponder from visible tab_b"
    );

    println!("test {TEST} ... ok");
}
