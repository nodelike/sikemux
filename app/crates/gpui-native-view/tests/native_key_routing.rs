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
    use objc2::runtime::{Bool, Sel};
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

            #[unsafe(method(performKeyEquivalent:))]
            fn perform_key_equivalent(&self, _event: &NSEvent) -> Bool {
                let n = self.ivars().perform_key_equivalent.get();
                self.ivars().perform_key_equivalent.set(n + 1);
                Bool::YES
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
            let this = mtm.alloc::<Self>().set_ivars(HostCounters::default());
            // SAFETY: `initWithFrame:` is NSView's designated initializer.
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }

        fn reset(&self) {
            self.ivars().perform_key_equivalent.set(0);
            self.ivars().key_down.set(0);
            self.ivars().key_up.set(0);
            self.ivars().do_command.set(0);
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
        let null_ctx: *const objc2::runtime::AnyObject = std::ptr::null();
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

        gpui_native_view::install_key_guards_on_class(MockGpuiHostView::class());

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

        let host = MockGpuiHostView::new(mtm, frame);
        let native_clip = NSView::initWithFrame(mtm.alloc(), frame);
        let native_text = NSTextView::initWithFrame(mtm.alloc(), frame);
        native_clip.addSubview(&native_text);
        host.addSubview(&native_clip);
        window.setContentView(Some(&host));

        let win_num = window.windowNumber();
        let arrow_flags = NSEventModifierFlags::Function | NSEventModifierFlags::NumericPad;

        // 1. Focus inside the native subview (NSTextView): arrow/edit keys and bubbling stay out of host.
        assert!(
            window.makeFirstResponder(Some(&native_text)),
            "native text view should become first responder"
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
            "arrow and edit key equivalents must not reach guarded host view"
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

        // 2. App shortcut chords still forward to the host view even when native subview is focused.
        let shortcuts = [
            (NSEventModifierFlags::Command, "k", 40),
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
        ];
        for (flags, chars, key_code) in shortcuts {
            let ev = key_event(NSEventType::KeyDown, flags, chars, key_code, win_num);
            assert!(
                window.performKeyEquivalent(&ev),
                "app shortcut key_code={key_code} flags={flags:?} should reach host view"
            );
        }
        assert_eq!(
            host.ivars().perform_key_equivalent.get(),
            u32::try_from(shortcuts.len()).expect("shortcut count"),
            "all app shortcuts should reach host view"
        );

        // 3. When the host view itself is first responder, all key events reach it normally.
        assert!(
            window.makeFirstResponder(Some(&host)),
            "host view should become first responder"
        );
        host.reset();

        let up = key_event(NSEventType::KeyDown, arrow_flags, "\u{F700}", 126, win_num);
        assert!(window.performKeyEquivalent(&up));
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

        println!("test {} ... ok", super::TEST_NAME);
    }
}
