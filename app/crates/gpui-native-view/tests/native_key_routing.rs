#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failing test helper is meant to panic"
)]

//! Main-thread AppKit regression test for native-view key routing guards.
//! Verifies that when a native subview (such as a `WKWebView` or `NSTextView`) is the window's
//! first responder, arrow/function/text-edit keys and responder-chain bubbling do not reach the
//! host GPUI view, while app shortcut chords (`Cmd+K`, `Cmd+Option+Arrow`, `Cmd+Ctrl+Arrow`,
//! `Ctrl+Tab`) still forward and host-focused keys keep working normally.

use std::process::ExitCode;

const TEST_NAME: &str = "native_key_guards_keep_arrows_and_bubbling_out_of_host_view";

fn main() -> ExitCode {
    let mut list = false;
    let mut ignored = false;
    let mut exact = false;
    let mut filters = Vec::new();
    let mut skips = Vec::new();

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--list" => list = true,
            "--ignored" => ignored = true,
            "--exact" => exact = true,
            "--skip" => {
                if let Some(pat) = args.next() {
                    skips.push(pat);
                }
            }
            "--format" | "--color" | "--test-threads" | "--logfile" => {
                let _ = args.next();
            }
            _ if arg.starts_with("--skip=") => {
                if let Some(pat) = arg.strip_prefix("--skip=") {
                    skips.push(pat.to_owned());
                }
            }
            _ if arg.starts_with('-') => {}
            _ => filters.push(arg),
        }
    }

    let matches = |pattern: &str| {
        if exact {
            TEST_NAME == pattern
        } else {
            TEST_NAME.contains(pattern)
        }
    };
    let selected = (filters.is_empty() || filters.iter().any(|f| matches(f)))
        && !skips.iter().any(|s| matches(s));

    if list {
        if !ignored && selected {
            println!("{TEST_NAME}: test");
        }
        return ExitCode::SUCCESS;
    }

    if ignored || !selected {
        return ExitCode::SUCCESS;
    }

    #[cfg(target_os = "macos")]
    macos::run();

    ExitCode::SUCCESS
}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::Cell;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, Sel};
    use objc2::{
        define_class, msg_send, sel, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly,
    };
    use objc2_app_kit::{
        NSApplication, NSBackingStoreType, NSEvent, NSEventModifierFlags, NSEventType,
        NSStandardKeyBindingResponding, NSText, NSTextView, NSView, NSWindow, NSWindowStyleMask,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    #[derive(Default)]
    struct HostCounters {
        perform_key_equivalent: Cell<u32>,
        key_down: Cell<u32>,
        key_up: Cell<u32>,
        do_command: Cell<u32>,
        pke_returns_yes: Cell<bool>,
        last_input_context_was_null: Cell<bool>,
    }

    define_class!(
        // SAFETY: plain NSView subclass used only on the main thread for testing.
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[ivars = HostCounters]
        struct MockGpuiHostView;

        impl MockGpuiHostView {
            #[unsafe(method(acceptsFirstResponder))]
            fn accepts_first_responder(&self) -> Bool {
                Bool::YES
            }

            #[unsafe(method(inputContext))]
            fn input_context(&self) -> *mut AnyObject {
                // Non-null sentinel pointer representing an active NSTextInputContext.
                std::ptr::from_ref(self).cast::<AnyObject>().cast_mut()
            }

            #[unsafe(method(performKeyEquivalent:))]
            fn perform_key_equivalent(&self, _event: &NSEvent) -> Bool {
                let n = self.ivars().perform_key_equivalent.get();
                self.ivars().perform_key_equivalent.set(n + 1);
                // SAFETY: querying our own `inputContext` on the main thread mirrors
                // `gpui_macos`'s unhandled `performKeyEquivalent:` fallback.
                let ctx: *mut AnyObject = unsafe { msg_send![self, inputContext] };
                self.ivars().last_input_context_was_null.set(ctx.is_null());
                if self.ivars().pke_returns_yes.get() {
                    Bool::YES
                } else {
                    Bool::NO
                }
            }

            #[unsafe(method(keyDown:))]
            fn key_down(&self, _event: &NSEvent) {
                let n = self.ivars().key_down.get();
                self.ivars().key_down.set(n + 1);
            }

            #[unsafe(method(keyUp:))]
            fn key_up(&self, _event: &NSEvent) {
                let n = self.ivars().key_up.get();
                self.ivars().key_up.set(n + 1);
            }

            #[unsafe(method(doCommandBySelector:))]
            fn do_command_by_selector(&self, _selector: Sel) {
                let n = self.ivars().do_command.get();
                self.ivars().do_command.set(n + 1);
            }
        }
    );

    impl MockGpuiHostView {
        fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
            let counters = HostCounters::default();
            counters.pke_returns_yes.set(true);
            let this = mtm.alloc::<Self>().set_ivars(counters);
            // SAFETY: `initWithFrame:` is NSView's designated initializer.
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }

        fn reset(&self) {
            self.ivars().perform_key_equivalent.set(0);
            self.ivars().key_down.set(0);
            self.ivars().key_up.set(0);
            self.ivars().do_command.set(0);
            self.ivars().pke_returns_yes.set(true);
            self.ivars().last_input_context_was_null.set(false);
        }
    }

    define_class!(
        // SAFETY: plain NSView subclass with NO overrides of key methods; verifies that
        // `install_key_guards_on_class` adds methods on the subclass via `class_addMethod`
        // without clobbering `NSView` / `NSResponder` and supports multiple classes per process.
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        struct InheritedOnlyHostView;

        impl InheritedOnlyHostView {}
    );

    define_class!(
        // SAFETY: plain NSView subclass used on the main thread to test a responder that
        // refuses `resignFirstResponder`.
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        struct StubbornResponderView;

        impl StubbornResponderView {
            #[unsafe(method(acceptsFirstResponder))]
            fn accepts_first_responder(&self) -> Bool {
                Bool::YES
            }

            #[unsafe(method(resignFirstResponder))]
            fn resign_first_responder(&self) -> Bool {
                Bool::NO
            }
        }
    );

    impl StubbornResponderView {
        fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
            let this = mtm.alloc::<Self>().set_ivars(());
            // SAFETY: `initWithFrame:` is NSView's designated initializer.
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }
    }

    fn key_event(
        kind: NSEventType,
        flags: NSEventModifierFlags,
        chars: &str,
        key_code: u16,
        window_number: isize,
    ) -> Retained<NSEvent> {
        let chars = NSString::from_str(chars);
        let null_ctx: *const AnyObject = std::ptr::null();
        // SAFETY: arguments match `+[NSEvent keyEventWithType:location:modifierFlags:timestamp:windowNumber:context:characters:charactersIgnoringModifiers:isARepeat:keyCode:]`.
        let event: Option<Retained<NSEvent>> = unsafe {
            msg_send![
                NSEvent::class(),
                keyEventWithType: kind,
                location: NSPoint::ZERO,
                modifierFlags: flags,
                timestamp: 0.0f64,
                windowNumber: window_number,
                context: null_ctx,
                characters: &*chars,
                charactersIgnoringModifiers: &*chars,
                isARepeat: false,
                keyCode: key_code
            ]
        };
        event.expect("synthetic NSEvent")
    }

    pub fn run() {
        let mtm = MainThreadMarker::new().expect("runs on the main thread");
        let _app = NSApplication::sharedApplication(mtm);

        // Eager startup installation must register the click/key reclaim monitor before any
        // `Placement::new` has ever run.
        assert!(
            !gpui_native_view::has_click_monitor(),
            "click monitor should not be installed before startup hook"
        );
        gpui_native_view::install_keyboard_guards();
        assert!(
            gpui_native_view::has_click_monitor(),
            "install_keyboard_guards must install click monitor eagerly without Placement::new"
        );

        // 0. Guarding a class that inherits key methods must never mutate `NSView`/`NSResponder`,
        //    and per-class storage must allow guarding multiple distinct classes in one process.
        let ns_view_class = NSView::class();
        let selectors = [
            sel!(performKeyEquivalent:),
            sel!(keyDown:),
            sel!(keyUp:),
            sel!(doCommandBySelector:),
            sel!(inputContext),
        ];
        let before_imps: Vec<_> = selectors
            .iter()
            .map(|&sel| {
                ns_view_class
                    .instance_method(sel)
                    .expect("NSView responds to selector")
                    .implementation()
            })
            .collect();

        gpui_native_view::install_key_guards_on_class(InheritedOnlyHostView::class());
        gpui_native_view::install_key_guards_on_class(MockGpuiHostView::class());
        // Calling a second time must remain idempotent.
        gpui_native_view::install_key_guards_on_class(MockGpuiHostView::class());

        for (&sel, &before) in selectors.iter().zip(before_imps.iter()) {
            let after = ns_view_class
                .instance_method(sel)
                .expect("NSView still responds to selector")
                .implementation();
            assert!(
                std::ptr::fn_addr_eq(before, after),
                "guarding a subclass must not clobber NSView's {sel:?} IMP"
            );
        }

        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 300.0));
        // SAFETY: fresh offscreen window on the main thread; never activated or shown.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: window stays owned for the duration of this test.
        unsafe { window.setReleasedWhenClosed(false) };

        // Match GPUI's real view hierarchy: `window.contentView` -> `host` -> `native_clip` -> `native_text`,
        // alongside a sibling native view outside `host`.
        let content_root = NSView::initWithFrame(mtm.alloc(), frame);
        let host = MockGpuiHostView::new(mtm, frame);
        let native_clip = NSView::initWithFrame(mtm.alloc(), frame);
        let native_text = NSTextView::initWithFrame(mtm.alloc(), frame);
        let sibling_text = NSTextView::initWithFrame(mtm.alloc(), frame);
        native_clip.addSubview(&native_text);
        host.addSubview(&native_clip);
        content_root.addSubview(&host);
        content_root.addSubview(&sibling_text);
        window.setContentView(Some(&content_root));

        let win_num = window.windowNumber();
        let arrow_flags = NSEventModifierFlags::Function | NSEventModifierFlags::NumericPad;

        // 1. Focus inside the native subview (NSTextView): arrow/edit/standard-Edit keys and
        //    responder-chain bubbling stay out of host.
        assert!(
            window.makeFirstResponder(Some(&native_text)),
            "native text view should become first responder"
        );
        assert!(
            gpui_native_view::keyboard_is_seen_in_window(&window),
            "visible native text view should count as seen keyboard focus"
        );
        assert!(
            gpui_native_view::native_holds_keyboard_in_view(&host),
            "visible native text view inside host should count as holding keyboard"
        );
        host.reset();

        for (chars, key_code) in [
            ("\u{F700}", 126), // Up
            ("\u{F701}", 125), // Down
            ("\u{F702}", 123), // Left
            ("\u{F703}", 124), // Right
        ] {
            for flags in [
                arrow_flags,
                arrow_flags | NSEventModifierFlags::Shift,
                arrow_flags | NSEventModifierFlags::Option,
                arrow_flags | NSEventModifierFlags::Command,
                arrow_flags | NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
            ] {
                let ev = key_event(NSEventType::KeyDown, flags, chars, key_code, win_num);
                assert!(
                    !window.performKeyEquivalent(&ev),
                    "arrow key_code={key_code} flags={flags:?} must not be intercepted by host"
                );
                // Delivering directly to the native view must not insert U+001C..U+001F.
                native_text.keyDown(&ev);
            }
        }

        // Plain Command+Backspace / Home / End / ForwardDelete stay with the native view.
        for (chars, key_code) in [
            ("\u{7F}", 51),
            ("\u{F729}", 115),
            ("\u{F728}", 117),
            ("\u{F72B}", 119),
        ] {
            let ev = key_event(
                NSEventType::KeyDown,
                NSEventModifierFlags::Command,
                chars,
                key_code,
                win_num,
            );
            assert!(
                !window.performKeyEquivalent(&ev),
                "Cmd+edit key_code={key_code} must not be intercepted by host"
            );
        }

        // Standard Edit chords (Cmd+C/V/X/A/Z and Cmd+Shift+Z, including non-QWERTY keyCode)
        // stay out of host so ancestor GPUI views (e.g. Transcript::copy) cannot steal them.
        for (flags, chars, key_code) in [
            (NSEventModifierFlags::Command, "c", 8),
            (NSEventModifierFlags::Command, "c", 34), // Dvorak physical keyCode for 'c'
            (NSEventModifierFlags::Command, "v", 9),
            (NSEventModifierFlags::Command, "x", 7),
            (NSEventModifierFlags::Command, "a", 0),
            (NSEventModifierFlags::Command, "z", 6),
            (
                NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
                "Z",
                6,
            ),
        ] {
            let ev = key_event(NSEventType::KeyDown, flags, chars, key_code, win_num);
            assert!(
                !window.performKeyEquivalent(&ev),
                "native edit chord {chars:?} flags={flags:?} must not reach host"
            );
        }

        // Responder-chain bubbling from native subview to host must be ignored.
        let esc = key_event(
            NSEventType::KeyDown,
            NSEventModifierFlags::empty(),
            "\u{1B}",
            53,
            win_num,
        );
        host.keyDown(&esc);
        host.keyUp(&key_event(
            NSEventType::KeyUp,
            NSEventModifierFlags::empty(),
            "\u{1B}",
            53,
            win_num,
        ));
        // SAFETY: `cancelOperation:` is a standard NSResponder command selector.
        unsafe { host.doCommandBySelector(sel!(cancelOperation:)) };

        assert_eq!(
            host.ivars().perform_key_equivalent.get(),
            0,
            "arrow, edit, and standard Edit chords must not reach guarded host view"
        );
        assert_eq!(
            host.ivars().key_down.get(),
            0,
            "bubbled keyDown must not reach host"
        );
        assert_eq!(
            host.ivars().key_up.get(),
            0,
            "bubbled keyUp must not reach host"
        );
        assert_eq!(
            host.ivars().do_command.get(),
            0,
            "bubbled doCommandBySelector must not reach host"
        );

        let text: Retained<NSString> = NSText::string(&native_text);
        let text_str = text.to_string();
        assert!(
            text_str.is_empty(),
            "arrow keys must not insert control characters into native text view, got {text_str:?}"
        );

        // 2. App shortcut chords and F6/Shift+F6 area cycling still forward to the host view,
        //    with `inputContext` suppressed while native still holds focus.
        let shortcuts = [
            (NSEventModifierFlags::Command, "k", 40),
            (
                NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
                "X",
                7,
            ),
            (
                arrow_flags | NSEventModifierFlags::Command | NSEventModifierFlags::Option,
                "\u{F702}",
                123,
            ),
            (
                arrow_flags | NSEventModifierFlags::Command | NSEventModifierFlags::Control,
                "\u{F703}",
                124,
            ),
            (NSEventModifierFlags::Control, "\t", 48),
            (NSEventModifierFlags::Function, "\u{F709}", 97), // F6
            (
                NSEventModifierFlags::Function | NSEventModifierFlags::Shift,
                "\u{F709}",
                97,
            ), // Shift+F6
        ];
        for (flags, chars, key_code) in shortcuts {
            let ev = key_event(NSEventType::KeyDown, flags, chars, key_code, win_num);
            assert!(
                window.performKeyEquivalent(&ev),
                "app shortcut key_code={key_code} flags={flags:?} should reach host view"
            );
            assert!(
                host.ivars().last_input_context_was_null.get(),
                "inputContext must be suppressed during forwarded performKeyEquivalent:"
            );
        }
        assert_eq!(
            host.ivars().perform_key_equivalent.get(),
            u32::try_from(shortcuts.len()).expect("shortcut count"),
            "all app shortcuts and F6/Shift+F6 should reach host view"
        );

        // If GPUI declines F6 (e.g. a modal is open), `performKeyEquivalent:` returns false
        // and `inputContext` remains null so TSM is never invoked on the native view.
        host.reset();
        host.ivars().pke_returns_yes.set(false);
        let f6 = key_event(
            NSEventType::KeyDown,
            NSEventModifierFlags::Function,
            "\u{F709}",
            97,
            win_num,
        );
        assert!(!window.performKeyEquivalent(&f6));
        assert_eq!(host.ivars().perform_key_equivalent.get(), 1);
        assert!(host.ivars().last_input_context_was_null.get());

        // 3. Non-NSView firstResponder (`NSWindow` itself) does not block host.
        assert!(
            window.makeFirstResponder(Some(&window)),
            "window should become first responder"
        );
        host.reset();
        let up = key_event(NSEventType::KeyDown, arrow_flags, "\u{F700}", 126, win_num);
        assert!(window.performKeyEquivalent(&up));
        host.keyDown(&up);
        assert_eq!(host.ivars().perform_key_equivalent.get(), 1);
        assert_eq!(host.ivars().key_down.get(), 1);
        assert!(
            !host.ivars().last_input_context_was_null.get(),
            "inputContext must not be suppressed when no native subview holds focus"
        );

        // 4. Sibling native view outside `host` does not block `host`.
        assert!(
            window.makeFirstResponder(Some(&sibling_text)),
            "sibling text view should become first responder"
        );
        host.reset();
        assert!(window.performKeyEquivalent(&up));
        host.keyDown(&up);
        assert_eq!(host.ivars().perform_key_equivalent.get(), 1);
        assert_eq!(host.ivars().key_down.get(), 1);
        assert!(
            !host.ivars().last_input_context_was_null.get(),
            "inputContext must not be suppressed when a sibling outside host holds focus"
        );

        // 5. When the host view itself is first responder, all key events and inputContext work normally.
        assert!(
            window.makeFirstResponder(Some(&host)),
            "host view should become first responder"
        );
        host.reset();

        assert!(window.performKeyEquivalent(&up));
        assert!(
            !host.ivars().last_input_context_was_null.get(),
            "host must see its real inputContext when host itself is first responder"
        );
        host.keyDown(&up);
        host.keyUp(&key_event(
            NSEventType::KeyUp,
            arrow_flags,
            "\u{F700}",
            126,
            win_num,
        ));
        // SAFETY: `moveUp:` is a standard NSResponder command selector.
        unsafe { host.doCommandBySelector(sel!(moveUp:)) };

        assert_eq!(host.ivars().perform_key_equivalent.get(), 1);
        assert_eq!(host.ivars().key_down.get(), 1);
        assert_eq!(host.ivars().key_up.get(), 1);
        assert_eq!(host.ivars().do_command.get(), 1);

        // 6. Parked offscreen native subview at (-32000, -32000) WITHOUT `setHidden(true)` must
        //    NEVER count as seen or holding keyboard focus, must NOT drop keys routed to host,
        //    and must allow reclaiming firstResponder back to host cleanly.
        assert!(
            window.makeFirstResponder(Some(&native_text)),
            "native text view should take first responder before parking"
        );
        native_clip.setFrameOrigin(NSPoint::new(-32_000.0, -32_000.0));
        assert!(
            !native_clip.isHidden(),
            "test verifies offscreen parking without setHidden(true)"
        );
        assert!(
            !gpui_native_view::keyboard_is_seen_in_window(&window),
            "offscreen parked native view must not count as seen keyboard focus"
        );
        assert!(
            !gpui_native_view::native_holds_keyboard_in_view(&host),
            "offscreen parked native view must not count as holding keyboard"
        );
        host.reset();
        assert!(
            window.performKeyEquivalent(&up),
            "key equivalents must reach host when native subview is parked offscreen"
        );
        host.keyDown(&up);
        host.keyUp(&key_event(
            NSEventType::KeyUp,
            arrow_flags,
            "\u{F700}",
            126,
            win_num,
        ));
        // SAFETY: `moveUp:` is a standard NSResponder command selector.
        unsafe { host.doCommandBySelector(sel!(moveUp:)) };
        assert_eq!(host.ivars().perform_key_equivalent.get(), 1);
        assert_eq!(host.ivars().key_down.get(), 1);
        assert_eq!(host.ivars().key_up.get(), 1);
        assert_eq!(host.ivars().do_command.get(), 1);
        assert!(
            gpui_native_view::reclaim_keyboard_in_host(&window, &host),
            "reclaim must succeed from parked native subview"
        );
        assert!(
            window.firstResponder().is_some_and(|r| {
                let host_view: &NSView = &host;
                std::ptr::eq(&*r, host_view.as_ref())
            }),
            "host must be firstResponder after reclaim"
        );

        // 7. Zero-sized parked clip (0x0, unhidden) and hidden clip at on-screen frame must also
        //    not count as seen or holding keyboard focus.
        native_clip.setFrame(NSRect::ZERO);
        assert!(window.makeFirstResponder(Some(&native_text)));
        assert!(!gpui_native_view::keyboard_is_seen_in_window(&window));
        assert!(!gpui_native_view::native_holds_keyboard_in_view(&host));

        native_clip.setFrame(frame);
        native_clip.setHidden(true);
        assert!(!gpui_native_view::keyboard_is_seen_in_window(&window));
        assert!(!gpui_native_view::native_holds_keyboard_in_view(&host));
        native_clip.setHidden(false);

        // 8. A stubborn responder refusing `resignFirstResponder` causes reclaim to return false
        //    cleanly (and logs a rate-limited diagnostic warning).
        let stubborn = StubbornResponderView::new(mtm, frame);
        host.addSubview(&stubborn);
        assert!(window.makeFirstResponder(Some(&stubborn)));
        assert!(
            !gpui_native_view::reclaim_keyboard_in_host(&window, &host),
            "reclaim must report false when stubborn responder refuses resignFirstResponder"
        );

        println!("test {} ... ok", super::TEST_NAME);
    }
}
