#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration test harness"
)]

//! Verifies that PDFs opened in `Document` start at the top of page 1,
//! keep the reader's scroll position across tab switches and resizes,
//! and start at the top when opening a new PDF.

use std::process::ExitCode;

#[cfg(target_os = "macos")]
mod macos_cases {
    use std::path::PathBuf;

    use gpui::{bounds, point, px, size};
    use gpui_native_view::document::Document;
    use gpui_native_view::{Frame, Surface};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{msg_send, MainThreadMarker, MainThreadOnly, Message};
    use objc2_app_kit::{
        NSApplication, NSBackingStoreType, NSClipView, NSScrollView, NSView, NSWindow,
        NSWindowStyleMask,
    };
    use objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize};

    fn write_test_pdf(name: &str, page_count: usize, rotate: usize) -> PathBuf {
        let mut out = Vec::<u8>::new();
        let mut offsets = Vec::<usize>::new();
        out.extend_from_slice(b"%PDF-1.4\n");

        offsets.push(out.len());
        out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

        offsets.push(out.len());
        let kids: Vec<String> = (0..page_count).map(|i| format!("{} 0 R", 3 + i)).collect();
        out.extend_from_slice(
            format!(
                "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
                kids.join(" "),
                page_count
            )
            .as_bytes(),
        );

        for _ in 0..page_count {
            let id = offsets.len() + 1;
            offsets.push(out.len());
            out.extend_from_slice(
                format!(
                    "{id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Rotate {rotate} >>\nendobj\n"
                )
                .as_bytes(),
            );
        }

        let xref_offset = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n", offsets.len() + 1).as_bytes());
        out.extend_from_slice(b"0000000000 65535 f \n");
        for offset in &offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
                offsets.len() + 1
            )
            .as_bytes(),
        );

        let path = std::env::temp_dir().join(format!(
            "gpui-native-view-{}-{}.pdf",
            std::process::id(),
            name
        ));
        std::fs::write(&path, out).expect("write test pdf");
        path
    }

    fn spin(seconds: f64) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs_f64(seconds);
        while std::time::Instant::now() < end {
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.02));
        }
    }

    fn find_scroll_view(view: &NSView) -> Option<Retained<NSScrollView>> {
        let class = AnyClass::get(c"NSScrollView")?;
        // SAFETY: main thread, live view.
        let is_scroll: bool = unsafe { msg_send![view, isKindOfClass: class] };
        if is_scroll {
            return view.retain().downcast::<NSScrollView>().ok();
        }
        view.subviews()
            .iter()
            .find_map(|child| find_scroll_view(&child))
    }

    fn make_window(mtm: MainThreadMarker) -> Retained<NSWindow> {
        // SAFETY: fresh window on the main thread; owned for the test's lifetime.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(1000.0, 800.0)),
                NSWindowStyleMask::Titled | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: owned here, so AppKit must not release it on close.
        unsafe { window.setReleasedWhenClosed(false) };
        window.orderFront(None);
        window
    }

    fn frame_rect(x: f32, y: f32, w: f32, h: f32) -> Frame {
        let b = bounds(point(px(x), px(y)), size(px(w), px(h)));
        Frame {
            bounds: b,
            visible: b,
            scale: 2.0,
        }
    }

    fn clipped_frame(x: f32, y: f32, full_w: f32, visible_w: f32, h: f32) -> Frame {
        Frame {
            bounds: bounds(point(px(x), px(y)), size(px(full_w), px(h))),
            visible: bounds(point(px(x), px(y)), size(px(visible_w), px(h))),
            scale: 2.0,
        }
    }

    fn inspect(pdf_view: &NSView) -> (usize, f64) {
        // SAFETY: `pdf_view` is a live PDFView on the main thread.
        unsafe {
            let doc: Option<Retained<AnyObject>> = msg_send![pdf_view, document];
            let doc = doc.expect("PDFView has a PDFDocument");
            let current_page: Option<Retained<AnyObject>> = msg_send![pdf_view, currentPage];
            let page_index: usize = match &current_page {
                Some(page) => msg_send![&*doc, indexForPage: &**page],
                None => usize::MAX,
            };
            let scroll = find_scroll_view(pdf_view).expect("PDFView has an NSScrollView");
            let clip: Retained<NSClipView> = scroll.contentView();
            let clip_bounds = clip.bounds();
            let doc_view = scroll.documentView().expect("scroll has documentView");
            let doc_frame = doc_view.frame();
            let dist_from_top = if doc_view.isFlipped() {
                clip_bounds.origin.y
            } else {
                (doc_frame.size.height - (clip_bounds.origin.y + clip_bounds.size.height)).max(0.0)
            };
            (page_index, dist_from_top)
        }
    }

    fn go_to_page(pdf_view: &NSView, index: usize) {
        // SAFETY: `pdf_view` is a live PDFView with a loaded PDFDocument.
        unsafe {
            let doc: Option<Retained<AnyObject>> = msg_send![pdf_view, document];
            let doc = doc.expect("PDFView has a PDFDocument");
            let page: Option<Retained<AnyObject>> = msg_send![&*doc, pageAtIndex: index];
            let page = page.expect("requested page exists");
            let _: () = msg_send![pdf_view, goToPage: &*page];
        }
    }

    pub const TEST_OPENS_AT_TOP: &str = "pdf_opens_at_top_of_page_one";
    pub const TEST_PRESERVES_SCROLL: &str = "pdf_preserves_scroll_across_tab_switch_and_resize";
    pub const TEST_REOPEN_AT_TOP: &str = "pdf_reopen_resets_to_top_of_page_one";

    pub fn run_opens_at_top() {
        let mtm = MainThreadMarker::new().expect("runs on main thread");
        let _app = NSApplication::sharedApplication(mtm);
        let window = make_window(mtm);
        let content = window.contentView().expect("window has contentView");

        let pdf5 = write_test_pdf("open5", 5, 0);
        let pdf1 = write_test_pdf("open1", 1, 0);
        let pdf_rot = write_test_pdf("open_rot90", 3, 90);

        // Multi-page PDF in a wide Desk pane (autoScales > 1.0)
        {
            let doc = Document::in_view(&pdf5, &content).expect("Document::in_view");
            let pdf_view = doc.responder().expect("Document has responder");
            doc.place(Some(frame_rect(100.0, 40.0, 800.0, 600.0)));
            content.layoutSubtreeIfNeeded();
            spin(0.2);

            let (page, dist) = inspect(&pdf_view);
            assert_eq!(page, 0, "multi-page PDF must open on page 1");
            assert!(
                dist <= 2.0,
                "multi-page PDF must open at top of page 1, got {dist:.1}pt down"
            );
        }

        // Single-page PDF in a wide short pane (still taller than viewport once auto-scaled)
        {
            let doc = Document::in_view(&pdf1, &content).expect("Document::in_view");
            let pdf_view = doc.responder().expect("Document has responder");
            doc.place(Some(frame_rect(0.0, 0.0, 800.0, 400.0)));
            content.layoutSubtreeIfNeeded();
            spin(0.2);

            let (page, dist) = inspect(&pdf_view);
            assert_eq!(page, 0, "single-page PDF must open on page 1");
            assert!(
                dist <= 2.0,
                "single-page PDF must open at top of page 1, got {dist:.1}pt down"
            );
        }

        // Multi-page PDF during a Desk slide-open animation (full bounds, narrow clip)
        {
            let doc = Document::in_view(&pdf5, &content).expect("Document::in_view");
            let pdf_view = doc.responder().expect("Document has responder");
            doc.place(Some(clipped_frame(100.0, 40.0, 800.0, 60.0, 600.0)));
            spin(0.05);
            doc.place(Some(clipped_frame(100.0, 40.0, 800.0, 400.0, 600.0)));
            spin(0.05);
            doc.place(Some(frame_rect(100.0, 40.0, 800.0, 600.0)));
            content.layoutSubtreeIfNeeded();
            spin(0.2);

            let (page, dist) = inspect(&pdf_view);
            assert_eq!(page, 0, "PDF opened during Desk slide must stay on page 1");
            assert!(
                dist <= 2.0,
                "PDF opened during Desk slide must stay at top of page 1, got {dist:.1}pt down"
            );
        }

        // Narrow pane (autoScales < 1.0) and rotated PDF
        {
            let doc = Document::in_view(&pdf_rot, &content).expect("Document::in_view");
            let pdf_view = doc.responder().expect("Document has responder");
            doc.place(Some(frame_rect(0.0, 0.0, 400.0, 600.0)));
            content.layoutSubtreeIfNeeded();
            spin(0.2);

            let (page, dist) = inspect(&pdf_view);
            assert_eq!(page, 0, "rotated PDF must open on page 1");
            assert!(
                dist <= 2.0,
                "rotated PDF must open at top of page 1, got {dist:.1}pt down"
            );
        }

        let _ = std::fs::remove_file(&pdf5);
        let _ = std::fs::remove_file(&pdf1);
        let _ = std::fs::remove_file(&pdf_rot);
        println!("test {TEST_OPENS_AT_TOP} ... ok");
    }

    pub fn run_preserves_scroll() {
        let mtm = MainThreadMarker::new().expect("runs on main thread");
        let _app = NSApplication::sharedApplication(mtm);
        let window = make_window(mtm);
        let content = window.contentView().expect("window has contentView");

        let pdf5 = write_test_pdf("preserve5", 5, 0);
        let doc = Document::in_view(&pdf5, &content).expect("Document::in_view");
        let pdf_view = doc.responder().expect("Document has responder");
        doc.place(Some(frame_rect(100.0, 40.0, 800.0, 600.0)));
        content.layoutSubtreeIfNeeded();
        spin(0.2);

        let (page, dist) = inspect(&pdf_view);
        assert_eq!(page, 0);
        assert!(dist <= 2.0);

        // User scrolls to page 3 (index 2)
        go_to_page(&pdf_view, 2);
        spin(0.15);
        let (page_scrolled, dist_scrolled) = inspect(&pdf_view);
        assert_eq!(page_scrolled, 2);
        assert!(dist_scrolled > 500.0);

        // Switch Desk tab away and back at the same size
        doc.place(None);
        spin(0.1);
        doc.place(Some(frame_rect(100.0, 40.0, 800.0, 600.0)));
        content.layoutSubtreeIfNeeded();
        spin(0.2);
        let (page_after_tab, dist_after_tab) = inspect(&pdf_view);
        assert_eq!(page_after_tab, 2, "tab switch must not reset page");
        assert!(
            (dist_after_tab - dist_scrolled).abs() <= 10.0,
            "tab switch must preserve scroll offset: was {dist_scrolled:.1}, now {dist_after_tab:.1}"
        );

        // Resize pane while visible
        doc.place(Some(frame_rect(100.0, 40.0, 900.0, 650.0)));
        content.layoutSubtreeIfNeeded();
        spin(0.2);
        let (page_after_resize, _) = inspect(&pdf_view);
        assert_eq!(page_after_resize, 2, "resize must not reset to page 1");

        // Switch tab away, resize window, switch back
        doc.place(None);
        spin(0.1);
        doc.place(Some(frame_rect(100.0, 40.0, 750.0, 550.0)));
        content.layoutSubtreeIfNeeded();
        spin(0.2);
        let (page_after_hide_resize, _) = inspect(&pdf_view);
        assert_eq!(
            page_after_hide_resize, 2,
            "hide + resize + show must not reset to page 1"
        );

        let _ = std::fs::remove_file(&pdf5);
        println!("test {TEST_PRESERVES_SCROLL} ... ok");
    }

    pub fn run_reopen_at_top() {
        let mtm = MainThreadMarker::new().expect("runs on main thread");
        let _app = NSApplication::sharedApplication(mtm);
        let window = make_window(mtm);
        let content = window.contentView().expect("window has contentView");

        let pdf5 = write_test_pdf("reopen5", 5, 0);
        let pdf3 = write_test_pdf("reopen3", 3, 0);

        let doc = Document::in_view(&pdf5, &content).expect("Document::in_view");
        let pdf_view = doc.responder().expect("Document has responder");
        doc.place(Some(frame_rect(100.0, 40.0, 800.0, 600.0)));
        content.layoutSubtreeIfNeeded();
        spin(0.2);

        // Scroll to page 3, then open another PDF while visible
        go_to_page(&pdf_view, 2);
        spin(0.15);
        doc.open(&pdf3);
        content.layoutSubtreeIfNeeded();
        spin(0.2);
        let (page_visible, dist_visible) = inspect(&pdf_view);
        assert_eq!(
            page_visible, 0,
            "opening a new PDF while visible must land on page 1"
        );
        assert!(
            dist_visible <= 2.0,
            "opening a new PDF while visible must land at top, got {dist_visible:.1}pt down"
        );

        // Scroll to page 3 of pdf3, hide tab, open pdf5 while hidden, then show tab
        go_to_page(&pdf_view, 2);
        spin(0.15);
        doc.place(None);
        spin(0.1);
        doc.open(&pdf5);
        spin(0.1);
        doc.place(Some(frame_rect(100.0, 40.0, 800.0, 600.0)));
        content.layoutSubtreeIfNeeded();
        spin(0.2);
        let (page_hidden, dist_hidden) = inspect(&pdf_view);
        assert_eq!(
            page_hidden, 0,
            "opening a new PDF while hidden must land on page 1 when shown"
        );
        assert!(
            dist_hidden <= 2.0,
            "opening a new PDF while hidden must land at top when shown, got {dist_hidden:.1}pt down"
        );

        let _ = std::fs::remove_file(&pdf5);
        let _ = std::fs::remove_file(&pdf3);
        println!("test {TEST_REOPEN_AT_TOP} ... ok");
    }
}

struct Case {
    name: &'static str,
    run: fn(),
}

#[cfg(target_os = "macos")]
const CASES: &[Case] = &[
    Case {
        name: macos_cases::TEST_OPENS_AT_TOP,
        run: macos_cases::run_opens_at_top,
    },
    Case {
        name: macos_cases::TEST_PRESERVES_SCROLL,
        run: macos_cases::run_preserves_scroll,
    },
    Case {
        name: macos_cases::TEST_REOPEN_AT_TOP,
        run: macos_cases::run_reopen_at_top,
    },
];

#[cfg(not(target_os = "macos"))]
const CASES: &[Case] = &[];

fn matches(name: &str, pattern: &str, exact: bool) -> bool {
    if exact {
        name == pattern
    } else {
        name.contains(pattern)
    }
}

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
            "--nocapture"
            | "--no-capture"
            | "--show-output"
            | "--quiet"
            | "-q"
            | "--include-ignored"
            | "--ensure-time"
            | "--report-time"
            | "--exclude-should-panic"
            | "--force-run-in-process"
            | "--shuffle"
            | "--no-fail-fast"
            | "--" => {}
            _ if arg.starts_with("--skip=") => {
                if let Some(pat) = arg.strip_prefix("--skip=") {
                    skips.push(pat.to_owned());
                }
            }
            _ if arg.starts_with('-') => {}
            _ => filters.push(arg),
        }
    }

    let selected: Vec<&Case> = CASES
        .iter()
        .filter(|case| {
            (filters.is_empty() || filters.iter().any(|f| matches(case.name, f, exact)))
                && !skips.iter().any(|s| matches(case.name, s, exact))
        })
        .collect();

    if list {
        if !ignored {
            for case in selected {
                println!("{}: test", case.name);
            }
        }
        return ExitCode::SUCCESS;
    }

    if ignored {
        return ExitCode::SUCCESS;
    }

    match selected.as_slice() {
        [] => ExitCode::SUCCESS,
        [only] => {
            (only.run)();
            ExitCode::SUCCESS
        }
        many => {
            let exe = std::env::current_exe().expect("current test binary");
            let mut failed = Vec::new();
            for case in many {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "re-execs this test binary directly by absolute path"
                )]
                let status = std::process::Command::new(&exe)
                    .args(["--exact", case.name])
                    .status()
                    .expect("spawn isolated pdf test");
                if !status.success() {
                    failed.push(case.name);
                }
            }
            if failed.is_empty() {
                ExitCode::SUCCESS
            } else {
                eprintln!("pdf scroll tests failed: {}", failed.join(", "));
                ExitCode::FAILURE
            }
        }
    }
}
