//! Native macOS printing for visible desk browser tabs via `NSPrintOperation`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use objc2::AnyThread;
use objc2_app_kit::{
    NSPrintInfo, NSPrintJobSavingURL, NSPrintOperation, NSPrintSaveJob, NSPrintingPaginationMode,
    NSWindow,
};
use objc2_foundation::NSCopying;
use objc2_web_kit::WKPreferences;

use super::*;

pub(super) type PdfDone = Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>;

struct PdfExport {
    path: PathBuf,
    done: PdfDone,
    fallback: Box<dyn FnOnce(PdfDone)>,
    preferences: Retained<WKPreferences>,
    printed_backgrounds: Option<bool>,
    started: Instant,
    token: usize,
}

impl PdfExport {
    fn restore_backgrounds(&self) {
        if let Some(printed) = self.printed_backgrounds {
            // SAFETY: main thread, `preferences` is retained, and the selector check passed on entry.
            unsafe { self.preferences.setShouldPrintBackgrounds(printed) };
        }
    }
}

const STUCK_EXPORT: Duration = crate::tools::FULL_PAGE_SHOT_TIMEOUT;

thread_local! {
    static PRINTING: Cell<bool> = const { Cell::new(false) };
    static PRINT_DELEGATE: RefCell<Option<Retained<PrintDelegate>>> = const { RefCell::new(None) };
    static PDF_EXPORT: RefCell<Option<PdfExport>> = const { RefCell::new(None) };
    static STALE_EXPORT_PATHS: RefCell<HashMap<usize, PathBuf>> = RefCell::new(HashMap::new());
    static LAST_EXPORT_TOKEN: Cell<usize> = const { Cell::new(0) };
}

define_class!(
    // SAFETY: a plain NSObject subclass with no ivars and no dealloc; AppKit invokes its
    // `didRunSelector` on a background thread when the print operation runs off the main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = AnyThread]
    struct PrintDelegate;

    // SAFETY: every NSObject subclass conforms to NSObjectProtocol.
    unsafe impl NSObjectProtocol for PrintDelegate {}

    impl PrintDelegate {
        // SAFETY: matches AppKit's `didRunSelector` signature for `NSPrintOperation`.
        #[unsafe(method(printOperationDidRun:success:contextInfo:))]
        fn did_run(
            &self,
            _operation: Option<&AnyObject>,
            success: Bool,
            context_info: *mut c_void,
        ) {
            let token = context_info.addr();
            let success = success.as_bool();
            if MainThreadMarker::new().is_some() {
                handle_did_run(token, success);
            } else {
                dispatch2::DispatchQueue::main().exec_async(move || {
                    handle_did_run(token, success);
                });
            }
        }
    }
);

fn handle_did_run(token: usize, success: bool) {
    let export = PDF_EXPORT.with(|slot| {
        let mut slot = slot.borrow_mut();
        match slot.as_ref() {
            Some(export) if export.token == token => slot.take(),
            _ => None,
        }
    });
    if let Some(export) = export {
        PRINTING.with(|active| active.set(false));
        finish_export(export, success);
    } else if token == 0 {
        PRINTING.with(|active| active.set(false));
    } else if let Some(path) = STALE_EXPORT_PATHS.with(|stale| stale.borrow_mut().remove(&token)) {
        let _ = std::fs::remove_file(path);
    }
}

impl PrintDelegate {
    fn shared(_mtm: MainThreadMarker) -> Retained<Self> {
        PRINT_DELEGATE.with(|slot| {
            slot.borrow_mut()
                .get_or_insert_with(|| {
                    let delegate = PrintDelegate::alloc().set_ivars(());
                    // SAFETY: NSObject's `init` takes nothing and returns the object it was sent to.
                    unsafe { msg_send![super(delegate), init] }
                })
                .clone()
        })
    }
}

fn printable_window(webview: &WKWebView) -> Option<Retained<NSWindow>> {
    let window = webview.window()?;
    if !window.isVisible() || window.isMiniaturized() || window.attachedSheet().is_some() {
        return None;
    }
    if webview.isHiddenOrHasHiddenAncestor() || webview.alphaValue() <= 0.0 {
        return None;
    }
    // SAFETY: main thread, and `webview` is alive for this call.
    let superview = unsafe { webview.superview() }?;
    intersection(webview.frame(), superview.bounds())?;
    Some(window)
}

pub(super) fn can_print(webview: &WKWebView, from_page: bool) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    if from_page && crate::input::agent_input_is_latest() {
        return false;
    }
    drop_stuck_export();
    if PRINTING.with(Cell::get) || NSPrintOperation::currentOperation(mtm).is_some() {
        return false;
    }
    printable_window(webview).is_some()
}

pub(super) fn print_webview(webview: &WKWebView) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    drop_stuck_export();
    if PRINTING.with(Cell::get) || NSPrintOperation::currentOperation(mtm).is_some() {
        return;
    }
    let Some(window) = printable_window(webview) else {
        return;
    };
    let print_info = NSPrintInfo::sharedPrintInfo().copy();
    // SAFETY: main thread, and both `webview` and `print_info` are live.
    let operation = unsafe { webview.printOperationWithPrintInfo(&print_info) };
    operation.setShowsPrintPanel(true);
    operation.setShowsProgressPanel(true);
    // SAFETY: main thread, and `webview` is live.
    if let Some(title) = unsafe { webview.title() } {
        if !title.is_empty() {
            operation.setJobTitle(Some(&title));
        }
    }
    size_print_view(&operation, webview);
    let delegate = PrintDelegate::shared(mtm);
    PRINTING.with(|active| active.set(true));
    // SAFETY: main thread; `window` and the singleton `delegate` stay alive while the sheet runs,
    // and `printOperationDidRun:success:contextInfo:` matches AppKit's expected signature.
    unsafe {
        operation.runOperationModalForWindow_delegate_didRunSelector_contextInfo(
            &window,
            Some(delegate.as_ref()),
            Some(sel!(printOperationDidRun:success:contextInfo:)),
            std::ptr::null_mut(),
        );
    }
}

// WebKit can leave the internal printing view at zero size, causing AppKit to fail pagination.
fn size_print_view(operation: &NSPrintOperation, webview: &WKWebView) {
    if let Some(print_view) = operation.view() {
        let frame = print_view.frame();
        if frame.size.width <= 0.0 || frame.size.height <= 0.0 {
            let bounds = webview.bounds();
            if bounds.size.width > 0.0 && bounds.size.height > 0.0 {
                print_view.setFrame(bounds);
            }
        }
    }
}

fn finish_export(export: PdfExport, success: bool) {
    export.restore_backgrounds();
    let PdfExport {
        path,
        done,
        fallback,
        ..
    } = export;
    let written = std::fs::metadata(&path).is_ok_and(|file| file.len() > 0);
    if !success || !written {
        let _ = std::fs::remove_file(&path);
        fallback(done);
        return;
    }
    std::thread::spawn(move || {
        let read = std::fs::read(&path);
        let _ = std::fs::remove_file(&path);
        done(read.map_err(|error| format!("could not export PDF: {error}")));
    });
}

fn drop_stuck_export() {
    let stuck = PDF_EXPORT.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot
            .as_ref()
            .is_some_and(|export| export.started.elapsed() > STUCK_EXPORT)
        {
            slot.take()
        } else {
            None
        }
    });
    if let Some(export) = stuck {
        export.restore_backgrounds();
        let _ = std::fs::remove_file(&export.path);
        STALE_EXPORT_PATHS.with(|stale| {
            stale.borrow_mut().insert(export.token, export.path);
        });
        PRINTING.with(|active| active.set(false));
    }
}

/// Saves the page as a paged PDF on the default paper size, the way printing lays it out.
/// Runs `fallback` instead when the tab has no window to print in or the print fails.
pub(super) fn print_pdf(webview: &WKWebView, done: PdfDone, fallback: Box<dyn FnOnce(PdfDone)>) {
    let Some(mtm) = MainThreadMarker::new() else {
        done(Err("the tab is gone".into()));
        return;
    };
    drop_stuck_export();
    if PRINTING.with(Cell::get) || NSPrintOperation::currentOperation(mtm).is_some() {
        done(Err("another print or PDF export is still running".into()));
        return;
    }
    let Some(window) = webview
        .window()
        .filter(|window| window.attachedSheet().is_none())
    else {
        fallback(done);
        return;
    };
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let path =
        std::env::temp_dir().join(format!("sikemux-export-{}-{stamp}.pdf", std::process::id()));
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let print_info = NSPrintInfo::sharedPrintInfo().copy();
    // SAFETY: AppKit's constant keys and values are live for the whole process, and the
    // dictionary holds print attributes keyed by those strings.
    unsafe {
        print_info.setJobDisposition(NSPrintSaveJob);
        print_info.dictionary().insert(NSPrintJobSavingURL, &url);
    }
    // A page's own CSS @page margins take the place of these.
    print_info.setTopMargin(36.0);
    print_info.setBottomMargin(36.0);
    print_info.setLeftMargin(36.0);
    print_info.setRightMargin(36.0);
    print_info.setHorizontalPagination(NSPrintingPaginationMode::Fit);
    print_info.setVerticalPagination(NSPrintingPaginationMode::Automatic);
    print_info.setHorizontallyCentered(false);
    print_info.setVerticallyCentered(false);
    // SAFETY: main thread, and `webview` is live.
    let preferences = unsafe { webview.configuration().preferences() };
    let printed_backgrounds = (preferences.respondsToSelector(sel!(shouldPrintBackgrounds))
        && preferences.respondsToSelector(sel!(setShouldPrintBackgrounds:)))
    .then(|| {
        // SAFETY: main thread, `preferences` is retained, and both selectors exist.
        unsafe {
            let previous = preferences.shouldPrintBackgrounds();
            preferences.setShouldPrintBackgrounds(true);
            previous
        }
    });
    // SAFETY: main thread, and both `webview` and `print_info` are live.
    let operation = unsafe { webview.printOperationWithPrintInfo(&print_info) };
    operation.setShowsPrintPanel(false);
    operation.setShowsProgressPanel(false);
    size_print_view(&operation, webview);
    let delegate = PrintDelegate::shared(mtm);
    let token = LAST_EXPORT_TOKEN.with(|last| {
        last.set(last.get().wrapping_add(1).max(1));
        last.get()
    });
    PRINTING.with(|active| active.set(true));
    PDF_EXPORT.with(|slot| {
        *slot.borrow_mut() = Some(PdfExport {
            path,
            done,
            fallback,
            preferences,
            printed_backgrounds,
            started: Instant::now(),
            token,
        })
    });
    // SAFETY: main thread; `window` and the singleton `delegate` stay alive while it runs,
    // and `printOperationDidRun:success:contextInfo:` matches AppKit's expected signature.
    unsafe {
        operation.runOperationModalForWindow_delegate_didRunSelector_contextInfo(
            &window,
            Some(delegate.as_ref()),
            Some(sel!(printOperationDidRun:success:contextInfo:)),
            std::ptr::without_provenance_mut(token),
        );
    }
}
