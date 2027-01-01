//! The parts of a browser tab only AppKit can do: page dialogs as window
//! sheets, history without a script round trip, the address of a page that
//! moved without loading anything, and app shortcuts pressed while the page
//! owns the keyboard. Everything here runs on the main thread.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Once, OnceLock};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, ProtocolObject, Sel};
use objc2::{
    define_class, msg_send, sel, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message,
};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBitmapImageFileType, NSBitmapImageRep, NSDragOperation,
    NSDraggingInfo, NSEvent, NSEventMask, NSEventModifierFlags, NSEventPhase, NSEventType, NSImage,
    NSImageCompressionFactor, NSModalResponseOK, NSOpenPanel, NSPasteboardTypeFileURL, NSView,
    NSWindowOcclusionState, NSWindowOrderingMode,
};
use objc2_core_graphics::{CGColor, CGMutablePath};
use objc2_foundation::{
    NSActivityOptions, NSData, NSDictionary, NSError, NSKeyValueChangeKey,
    NSKeyValueObservingOptions, NSNumber, NSObject, NSObjectNSKeyValueCoding,
    NSObjectNSKeyValueObserverRegistration, NSObjectProtocol, NSPoint, NSProcessInfo, NSRect,
    NSSize, NSString, NSURLAuthenticationChallenge, NSURLAuthenticationMethodHTTPBasic,
    NSURLAuthenticationMethodHTTPDigest, NSURLCredential, NSURLCredentialPersistence, NSURLRequest,
    NSURLResponse, NSURLSessionAuthChallengeDisposition, NSURL,
};
use objc2_quartz_core::{kCAFillRuleEvenOdd, CACornerMask, CALayer, CAShapeLayer, CATransaction};
use objc2_web_kit::{
    WKDownload, WKDownloadDelegate, WKFrameInfo, WKFullscreenState, WKInactiveSchedulingPolicy,
    WKMediaCaptureType, WKNavigation, WKNavigationAction, WKNavigationActionPolicy,
    WKNavigationDelegate, WKNavigationResponse, WKNavigationResponsePolicy, WKOpenPanelParameters,
    WKPDFConfiguration, WKPermissionDecision, WKSecurityOrigin, WKSnapshotConfiguration,
    WKUIDelegate, WKUserScript, WKUserScriptInjectionTime, WKWebView, WKWebViewConfiguration,
    WKWindowFeatures,
};
use sikemux_process::files::real_path;
use sikemux_process::sync::Locked;

mod activation;
mod delegates;
mod dialogs;
mod download;
mod frame;
mod print;
mod scripts;
mod shortcuts;
mod snapshot;
mod store;

pub use activation::*;
use delegates::*;
pub use dialogs::*;
pub(crate) use download::download_asset;
pub use frame::*;
pub use scripts::{call_async, evaluate};
pub use shortcuts::*;
pub use snapshot::*;
pub use store::{clear_data, remove_data_store, save_cookies};

use crate::burst::Burst;
use crate::documents::DocumentEvent;
use crate::{AuthChallenge, BrowserShortcut, Opener, PageDialog, PageLoad, TabEvents, TabStall};

/// The property the tab watches to hear about a page that moved on its own.
const URL_KEY_PATH: &str = "URL";
const TITLE_KEY_PATH: &str = "title";
/// WebKit's own verdict on whether the page's process still answers input.
const RESPONSIVE_KEY_PATH: &str = "_webProcessIsResponsive";
/// WebKit's own flag for a page making sound: media elements and Web Audio alike.
const AUDIO_KEY_PATH: &str = "_isPlayingAudio";

struct NativeTab {
    owner_agent_id: String,
    events: Arc<dyn TabEvents>,
    webview: Retained<WKWebView>,
    _delegate: Retained<TabUiDelegate>,
    _navigation: Retained<TabNavigationDelegate>,
    address_observer: Retained<AddressObserver>,
    watched: Vec<&'static str>,
}

/// How long a recorded OS file drop stays matchable against a follow-up `file://` navigation.
const DROP_MATCH_WINDOW: Duration = Duration::from_secs(2);

type RecordedFileDrop = (Instant, Vec<PathBuf>);

#[derive(Clone, Default)]
pub(super) struct PendingFileDrop(Rc<RefCell<Option<RecordedFileDrop>>>);

impl PendingFileDrop {
    fn record(&self, paths: Vec<PathBuf>) {
        *self.0.borrow_mut() = Some((Instant::now(), paths));
    }

    fn take_all(&self) -> Option<Vec<PathBuf>> {
        let (at, paths) = self.0.borrow_mut().take()?;
        (at.elapsed() <= DROP_MATCH_WINDOW).then_some(paths)
    }

    pub(super) fn take_matching(&self, target: &Path) -> Option<Vec<PathBuf>> {
        let mut slot = self.0.borrow_mut();
        let (at, paths) = slot.as_ref()?;
        if at.elapsed() > DROP_MATCH_WINDOW {
            *slot = None;
            return None;
        }
        let canonical = real_path(target).ok();
        let matches = paths.iter().any(|path| {
            path == target
                || canonical
                    .as_deref()
                    .is_some_and(|wanted| real_path(path).ok().as_deref() == Some(wanted))
        });
        matches
            .then(|| slot.take().map(|(_, paths)| paths))
            .flatten()
    }
}

pub(super) fn file_path_of(url: &NSURL) -> Option<PathBuf> {
    if !url.isFileURL() {
        return None;
    }
    let resolved = url.filePathURL();
    let path = resolved.as_deref().unwrap_or(url).path()?;
    let path = PathBuf::from(path.to_string());
    (!path.as_os_str().is_empty()).then_some(path)
}

fn has_dragged_files(sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
    let pasteboard = sender.draggingPasteboard();
    let Some(items) = pasteboard.pasteboardItems() else {
        return false;
    };
    // SAFETY: `NSPasteboardTypeFileURL` is an immutable AppKit string constant.
    let file_url_type = unsafe { NSPasteboardTypeFileURL };
    items
        .iter()
        .any(|item| item.stringForType(file_url_type).is_some())
}

fn dragged_file_paths(sender: &ProtocolObject<dyn NSDraggingInfo>) -> Vec<PathBuf> {
    let pasteboard = sender.draggingPasteboard();
    let Some(items) = pasteboard.pasteboardItems() else {
        return Vec::new();
    };
    // SAFETY: `NSPasteboardTypeFileURL` is an immutable AppKit string constant.
    let file_url_type = unsafe { NSPasteboardTypeFileURL };
    items
        .iter()
        .filter_map(|item| item.stringForType(file_url_type))
        .filter_map(|raw| NSURL::URLWithString(&raw))
        .filter_map(|url| file_path_of(&url))
        .collect()
}

struct TabWebViewIvars {
    events: Arc<dyn TabEvents>,
    pending_drop: PendingFileDrop,
    drop_passthrough: Cell<Option<(f64, f64, f64, f64)>>,
    forwarding_to_window: Cell<bool>,
    conclude_with_window: Cell<bool>,
}

fn point_in_passthrough(x: f64, y: f64, rect: (f64, f64, f64, f64)) -> bool {
    let (rx, ry, rw, rh) = rect;
    rw > 0.0 && rh > 0.0 && x >= rx && x <= rx + rw && y >= ry && y <= ry + rh
}

pub fn set_drop_passthrough(webview: &WKWebView, rect: Option<(f64, f64, f64, f64)>) {
    if let Some(tab) = webview.downcast_ref::<TabWebView>() {
        tab.ivars().drop_passthrough.set(rect);
    }
}

pub(super) fn events_for_view(webview: &WKWebView) -> Option<Arc<dyn TabEvents>> {
    webview
        .downcast_ref::<TabWebView>()
        .map(|tab| tab.ivars().events.clone())
}

fn sizes_match(a: NSSize, b: NSSize) -> bool {
    (a.width - b.width).abs() < 1e-6 && (a.height - b.height).abs() < 1e-6
}

define_class!(
    /// A tab's page as a child of the app's window. App chords go on to the
    /// window's menu rather than stopping in the page, and the first click on
    /// a page in a window that is not key reaches the page.
    // SAFETY: WKWebView subclassed with plain ivars and no dealloc, used on the main thread.
    #[unsafe(super(WKWebView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TabWebViewIvars]
    struct TabWebView;

    impl TabWebView {
        // SAFETY: matches NSView's `resizeWithOldSuperviewSize:`: an NSSize in, nothing out.
        #[unsafe(method(resizeWithOldSuperviewSize:))]
        fn resize_with_old_superview_size(&self, old_size: NSSize) {
            // Keep the view pinned to a non-flipped parent's top edge via origin
            // alone; AppKit's default `ViewMinYMargin` calls `setFrame:` and can
            // pixel-round fractional frame sizes, triggering a WKWebView resize.
            if self.autoresizingMask() == NSAutoresizingMaskOptions::ViewMinYMargin {
                // SAFETY: main thread, and `self` is alive during AppKit layout.
                if let Some(parent) = unsafe { self.superview() } {
                    if !parent.isFlipped() {
                        let delta_y = parent.bounds().size.height - old_size.height;
                        if delta_y != 0.0 {
                            let mut origin = self.frame().origin;
                            origin.y += delta_y;
                            self.setFrameOrigin(origin);
                        }
                        return;
                    }
                }
            }
            // SAFETY: forwards other masks or flipped parents to WKWebView on the main thread.
            let _: () = unsafe { msg_send![super(self), resizeWithOldSuperviewSize: old_size] };
        }

        // SAFETY: matches NSView's `setFrameSize:`: an NSSize in, nothing out.
        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, new_size: NSSize) {
            // AppKit's `ViewMinYMargin` re-applies the frame size on parent height
            // changes; forwarding that no-op to WKWebView clips a scaled page.
            if sizes_match(new_size, self.frame().size)
                && !sizes_match(self.bounds().size, new_size)
            {
                return;
            }
            // SAFETY: hands the size change on to WKWebView's own handler on the main thread.
            let _: () = unsafe { msg_send![super(self), setFrameSize: new_size] };
        }

        // SAFETY: matches NSView's `performKeyEquivalent:`: an event in, a BOOL out.
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, _event: &NSEvent) -> Bool {
            Bool::NO
        }

        // SAFETY: matches NSView's `acceptsFirstMouse:`: an event in, a BOOL out.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> Bool {
            Bool::YES
        }

        // SAFETY: matches NSResponder's `otherMouseDown:`: an event in, nothing out.
        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            if !history_button(self, event, true) {
                // SAFETY: hands the event on to WKWebView's own handler, on the main thread.
                let _: () = unsafe { msg_send![super(self), otherMouseDown: event] };
            }
        }

        // SAFETY: matches NSResponder's `otherMouseUp:`: an event in, nothing out.
        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            if !history_button(self, event, false) {
                // SAFETY: as above.
                let _: () = unsafe { msg_send![super(self), otherMouseUp: event] };
            }
        }

        // SAFETY: matches NSView's `print:`: an optional sender in, nothing out.
        #[unsafe(method(print:))]
        fn print_page(&self, _sender: Option<&AnyObject>) {
            if print::can_print(self, false) {
                print::print_webview(self);
            }
        }

        // SAFETY: matches NSDraggingDestination's `draggingEntered:`: dragging info in, operation out.
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.ivars().conclude_with_window.set(false);
            if self.over_drop_passthrough(sender) {
                self.ivars().forwarding_to_window.set(true);
                return self.forward_dragging_entered(sender);
            }
            self.ivars().forwarding_to_window.set(false);
            // SAFETY: hands the drag to WKWebView's own handler on the main thread.
            let op: NSDragOperation = unsafe { msg_send![super(self), draggingEntered: sender] };
            if op == NSDragOperation::None && has_dragged_files(sender) {
                NSDragOperation::Copy
            } else {
                op
            }
        }

        // SAFETY: matches NSDraggingDestination's `draggingUpdated:`: dragging info in, operation out.
        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            let over = self.over_drop_passthrough(sender);
            let was_forwarding = self.ivars().forwarding_to_window.get();
            match (was_forwarding, over) {
                (true, true) => self.forward_dragging_updated(sender),
                (false, true) => {
                    // SAFETY: notifies WKWebView the drag moved over an app overlay on the main thread.
                    let _: () = unsafe { msg_send![super(self), draggingExited: sender] };
                    self.ivars().forwarding_to_window.set(true);
                    self.forward_dragging_entered(sender)
                }
                (true, false) => {
                    self.forward_dragging_exited(sender);
                    self.ivars().forwarding_to_window.set(false);
                    // SAFETY: hands the drag back to WKWebView after leaving the overlay.
                    let op: NSDragOperation =
                        unsafe { msg_send![super(self), draggingEntered: sender] };
                    if op == NSDragOperation::None && has_dragged_files(sender) {
                        NSDragOperation::Copy
                    } else {
                        op
                    }
                }
                (false, false) => {
                    // SAFETY: hands the drag to WKWebView's own handler on the main thread.
                    let op: NSDragOperation =
                        unsafe { msg_send![super(self), draggingUpdated: sender] };
                    if op == NSDragOperation::None && has_dragged_files(sender) {
                        NSDragOperation::Copy
                    } else {
                        op
                    }
                }
            }
        }

        // SAFETY: matches NSDraggingDestination's `draggingExited:`: dragging info in, nothing out.
        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, sender: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            if self.ivars().forwarding_to_window.replace(false) {
                if let Some(sender) = sender {
                    self.forward_dragging_exited(sender);
                }
                return;
            }
            // SAFETY: hands the drag exit to WKWebView's own handler on the main thread.
            let _: () = unsafe { msg_send![super(self), draggingExited: sender] };
        }

        // SAFETY: matches NSDraggingDestination's `prepareForDragOperation:`: dragging info in, BOOL out.
        #[unsafe(method(prepareForDragOperation:))]
        fn prepare_for_drag_operation(
            &self,
            sender: &ProtocolObject<dyn NSDraggingInfo>,
        ) -> Bool {
            if self.ivars().forwarding_to_window.get() {
                return Bool::YES;
            }
            // SAFETY: hands the drag to WKWebView's own handler on the main thread.
            let ready: Bool = unsafe { msg_send![super(self), prepareForDragOperation: sender] };
            if !ready.as_bool() && has_dragged_files(sender) {
                Bool::YES
            } else {
                ready
            }
        }

        // SAFETY: matches NSDraggingDestination's `performDragOperation:`: dragging info in, BOOL out.
        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> Bool {
            if self.ivars().forwarding_to_window.replace(false) {
                self.ivars().conclude_with_window.set(true);
                return self.forward_perform_drag(sender);
            }
            self.ivars().conclude_with_window.set(false);
            let paths = dragged_file_paths(sender);
            if paths.is_empty() {
                // SAFETY: hands the non-file drag to WKWebView's own handler on the main thread.
                return unsafe { msg_send![super(self), performDragOperation: sender] };
            }
            self.ivars().pending_drop.record(paths);
            // SAFETY: gives the page first chance to consume the file drop before opening on desk.
            let handled: Bool = unsafe { msg_send![super(self), performDragOperation: sender] };
            if !handled.as_bool() {
                if let Some(paths) = self.ivars().pending_drop.take_all() {
                    self.ivars().events.dropped_files(paths);
                    return Bool::YES;
                }
            }
            handled
        }

        // SAFETY: matches NSDraggingDestination's `concludeDragOperation:`: dragging info in, nothing out.
        #[unsafe(method(concludeDragOperation:))]
        fn conclude_drag_operation(&self, sender: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            if self.ivars().conclude_with_window.replace(false) {
                if let Some(sender) = sender {
                    self.forward_conclude_drag(sender);
                }
                return;
            }
            // SAFETY: hands drag conclusion to WKWebView's own handler on the main thread.
            let _: () = unsafe { msg_send![super(self), concludeDragOperation: sender] };
        }
    }
);

impl TabWebView {
    /// Whether the drag cursor sits over an app overlay floating above this page (such as the
    /// artifact composer) that should receive external drops instead of the webview.
    fn over_drop_passthrough(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
        let Some(rect) = self.ivars().drop_passthrough.get() else {
            return false;
        };
        // SAFETY: main thread, and `self` is live during AppKit drag dispatch.
        let Some(parent) = (unsafe { self.superview() }) else {
            return false;
        };
        let local = parent.convertPoint_fromView(sender.draggingLocation(), None);
        let top_y = if parent.isFlipped() {
            local.y
        } else {
            parent.bounds().size.height - local.y
        };
        point_in_passthrough(local.x, top_y, rect)
    }

    fn forward_dragging_entered(
        &self,
        sender: &ProtocolObject<dyn NSDraggingInfo>,
    ) -> NSDragOperation {
        let Some(window) = self.window() else {
            return NSDragOperation::None;
        };
        // SAFETY: main thread, live NSWindow, selector checked before sending.
        unsafe {
            if window.respondsToSelector(sel!(draggingEntered:)) {
                msg_send![&*window, draggingEntered: sender]
            } else {
                NSDragOperation::None
            }
        }
    }

    fn forward_dragging_updated(
        &self,
        sender: &ProtocolObject<dyn NSDraggingInfo>,
    ) -> NSDragOperation {
        let Some(window) = self.window() else {
            return NSDragOperation::None;
        };
        // SAFETY: main thread, live NSWindow, selector checked before sending.
        unsafe {
            if window.respondsToSelector(sel!(draggingUpdated:)) {
                msg_send![&*window, draggingUpdated: sender]
            } else {
                NSDragOperation::None
            }
        }
    }

    fn forward_dragging_exited(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) {
        let Some(window) = self.window() else {
            return;
        };
        // SAFETY: main thread, live NSWindow, selector checked before sending.
        unsafe {
            if window.respondsToSelector(sel!(draggingExited:)) {
                let _: () = msg_send![&*window, draggingExited: sender];
            }
        }
    }

    fn forward_perform_drag(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> Bool {
        let Some(window) = self.window() else {
            return Bool::NO;
        };
        // SAFETY: main thread, live NSWindow, selector checked before sending.
        unsafe {
            if window.respondsToSelector(sel!(performDragOperation:)) {
                msg_send![&*window, performDragOperation: sender]
            } else {
                Bool::NO
            }
        }
    }

    fn forward_conclude_drag(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) {
        let Some(window) = self.window() else {
            return;
        };
        // SAFETY: main thread, live NSWindow, selector checked before sending.
        unsafe {
            if window.respondsToSelector(sel!(concludeDragOperation:)) {
                let _: () = msg_send![&*window, concludeDragOperation: sender];
            }
        }
    }
}

/// WebKit gives a mouse's back and forward buttons to nobody, so the page hears
/// them as DOM events, and one it leaves alone goes back or forward on release.
fn history_button(view: &TabWebView, event: &NSEvent, down: bool) -> bool {
    let button = match event.buttonNumber() {
        3 => 3,
        4 => 4,
        _ => return false,
    };
    let flags = event.modifierFlags();
    let point = view.convertPoint_fromView(event.locationInWindow(), None);
    let (x, y) = (point.x.round() as i64, point.y.round() as i64);
    let name = if down { "mousedown" } else { "mouseup" };
    let script = format!(
        r#"(() => {{
  const target = document.elementFromPoint({x}, {y}) || document.body || document.documentElement;
  const event = new MouseEvent("{name}", {{
    view: window, bubbles: true, cancelable: true, composed: true,
    button: {button}, buttons: {buttons}, detail: {clicks},
    clientX: {x}, clientY: {y}, screenX: window.screenX + {x}, screenY: window.screenY + {y},
    ctrlKey: {ctrl}, metaKey: {meta}, shiftKey: {shift}, altKey: {alt},
  }});
  target.dispatchEvent(event);
  if (!event.defaultPrevented && "{name}" === "mouseup") {{
    if ({button} === 3) history.back();
    if ({button} === 4) history.forward();
  }}
}})()"#,
        buttons = NSEvent::pressedMouseButtons(),
        clicks = event.clickCount(),
        ctrl = flags.contains(NSEventModifierFlags::Control),
        meta = flags.contains(NSEventModifierFlags::Command),
        shift = flags.contains(NSEventModifierFlags::Shift),
        alt = flags.contains(NSEventModifierFlags::Option),
    );
    // SAFETY: main thread, where AppKit delivers mouse events, and the view is alive.
    unsafe { view.evaluateJavaScript_completionHandler(&NSString::from_str(&script), None) };
    true
}

/* AppKit throws if a view is freed while anything is still watching it, so the
tab lets go of what it watches before it lets go of either of them. */
impl Drop for NativeTab {
    fn drop(&mut self) {
        for key_path in &self.watched {
            // SAFETY: `adopt` registered this observer for this key path, and the tab
            // still retains both the observer and the webview. Tabs live only on the
            // main thread.
            unsafe {
                self.webview.removeObserver_forKeyPath(
                    &self.address_observer,
                    &NSString::from_str(key_path),
                );
            }
        }
    }
}

/// What a page is cut to: its visible part alone, or that less the holes over it.
enum PageMask {
    Rect(Retained<CALayer>),
    Shape(Retained<CAShapeLayer>),
}

thread_local! {
    static TABS: RefCell<HashMap<String, NativeTab>> = RefCell::new(HashMap::new());
    static SHORTCUT_MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    static PERSON_MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    static HOLES: RefCell<HashMap<usize, Vec<NSRect>>> = RefCell::new(HashMap::new());
    static SHADES: RefCell<HashMap<usize, Retained<CALayer>>> = RefCell::new(HashMap::new());
    static MASKS: RefCell<HashMap<usize, PageMask>> = RefCell::new(HashMap::new());
    static PAGE_HIT_TEST: std::cell::Cell<Option<Imp>> = const { std::cell::Cell::new(None) };
    static PAGE_UNUSED_GESTURE: std::cell::Cell<Option<Imp>> = const { std::cell::Cell::new(None) };
    /// Whether the swipe under way belongs to the stage, once its first sideways move says so.
    static SWIPE_TO_STAGE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    static BACKGROUND_ACTIVITY: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>> = const { RefCell::new(None) };
}

/// Keeps macOS from throttling timers and network callbacks on background tabs while
/// an agent is driving any tab.
pub(crate) fn set_background_activity(active: bool) {
    let apply = move || {
        BACKGROUND_ACTIVITY.with(|slot| {
            let mut slot = slot.borrow_mut();
            let info = NSProcessInfo::processInfo();
            if active && slot.is_none() {
                let token = info.beginActivityWithOptions_reason(
                    NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
                    &NSString::from_str("Agent driving browser tabs"),
                );
                *slot = Some(token);
            } else if !active {
                if let Some(token) = slot.take() {
                    // SAFETY: `token` was returned by `beginActivityWithOptions_reason` above.
                    unsafe { info.endActivity(&token) };
                }
            }
        });
    };
    if MainThreadMarker::new().is_some() {
        apply();
    } else {
        dispatch2::DispatchQueue::main().exec_async(apply);
    }
}

/// The window view a tab goes into, and whether under its other children or on top.
pub struct Parent<'a> {
    pub view: &'a NSView,
    pub beneath: bool,
}

impl Parent<'_> {
    fn adopt(&self, child: &NSView) {
        if self.beneath {
            self.view
                .addSubview_positioned_relativeTo(child, NSWindowOrderingMode::Below, None);
        } else {
            self.view.addSubview(child);
        }
    }
}

/// Moves a live tab view into `parent` without animating layer changes. Skips reparenting
/// while the page is in HTML5 fullscreen, since WebKit crashes if a fullscreen view is detached.
pub fn reparent(webview: &WKWebView, parent: Parent<'_>) -> bool {
    let view: &NSView = webview;
    // SAFETY: main thread, and `webview` is alive.
    if let Some(current) = unsafe { view.superview() } {
        if std::ptr::eq(Retained::as_ptr(&current), parent.view as *const NSView) {
            return true;
        }
    }
    // SAFETY: guarded by `respondsToSelector(sel!(fullscreenState))` on the main thread.
    let in_fullscreen = webview.respondsToSelector(sel!(fullscreenState))
        && unsafe { webview.fullscreenState() } != WKFullscreenState::NotInFullscreen;
    if in_fullscreen {
        return false;
    }
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    view.removeFromSuperview();
    parent.adopt(view);
    CATransaction::commit();
    true
}

pub enum Start<'a> {
    Load(&'a str),
    LoadIn(&'a str, crate::ProfileStore),
    /// Loads it in a store of its own that keeps nothing, apart from every signed-in tab.
    Private(&'a str),
    /// The window another page opened, which WebKit loads itself and keeps linked to that page.
    Opened(Opener),
}

/// Makes the tab's page as a child of `parent`, hidden and laid out at `size`
/// off screen, and starts loading `start`. Page dialogs get a sheet, the page's
/// address, title, loads and downloads go to `events`, and the view is
/// remembered so shortcuts can tell which tab has focus.
pub fn open(
    parent: Parent<'_>,
    agent_id: String,
    tab_id: String,
    start: Start<'_>,
    user_agent: &str,
    size: (f64, f64),
    events: Arc<dyn TabEvents>,
) -> Retained<WKWebView> {
    let mtm = parent.view.mtm();
    let (configuration, url) = match start {
        Start::Load(url) => (
            tab_configuration(mtm, crate::ProfileStore::Default),
            Some(url),
        ),
        Start::LoadIn(url, profile) => (tab_configuration(mtm, profile), Some(url)),
        Start::Private(url) => {
            let configuration = tab_configuration(mtm, crate::ProfileStore::Default);
            // SAFETY: main thread, as `mtm` proves; the configuration is fresh and only ours.
            unsafe {
                configuration.setWebsiteDataStore(
                    &objc2_web_kit::WKWebsiteDataStore::nonPersistentDataStore(mtm),
                );
            }
            (configuration, Some(url))
        }
        Start::Opened(Opener(configuration)) => (configuration, None),
    };
    let frame = NSRect::new(
        NSPoint::new(crate::PARKED_ORIGIN, crate::PARKED_ORIGIN),
        NSSize::new(size.0, size.1),
    );
    let pending_drop = PendingFileDrop::default();
    let webview: Retained<WKWebView> = without_activating(|| {
        // SAFETY: a fresh TabWebView, initialised as WKWebView documents, on the main thread.
        let view: Retained<TabWebView> = unsafe {
            msg_send![
                super(TabWebView::alloc(mtm).set_ivars(TabWebViewIvars {
                    events: events.clone(),
                    pending_drop: pending_drop.clone(),
                    drop_passthrough: Cell::new(None),
                    forwarding_to_window: Cell::new(false),
                    conclude_with_window: Cell::new(false),
                })),
                initWithFrame: frame,
                configuration: &*configuration
            ]
        };
        Retained::into_super(view)
    });
    webview.setHidden(true);
    leave_insets_to_the_app(&webview);
    webview.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
    // SAFETY: main thread, and `webview` is retained.
    unsafe {
        webview.setCustomUserAgent(Some(&NSString::from_str(user_agent)));
        if cfg!(debug_assertions) && webview.respondsToSelector(sel!(setInspectable:)) {
            webview.setInspectable(true);
        }
    }
    let delegate = TabUiDelegate::new(mtm, tab_id.clone(), events.clone());
    let download = TabDownloadDelegate::new(mtm, events.clone());
    let navigation =
        TabNavigationDelegate::new(mtm, tab_id.clone(), events.clone(), download, pending_drop);
    let address_observer = AddressObserver::new(mtm, events.clone());
    let mut watched = vec![URL_KEY_PATH, TITLE_KEY_PATH];
    if webview.respondsToSelector(sel!(_webProcessIsResponsive)) {
        watched.push(RESPONSIVE_KEY_PATH);
    }
    if webview.respondsToSelector(sel!(_isPlayingAudio)) {
        watched.push(AUDIO_KEY_PATH);
    }
    // SAFETY: main thread. WebKit holds delegates and observers weakly, so the tab keeps
    // them alive in TABS, and `Drop` removes the observers before letting go.
    unsafe {
        webview.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        webview.setNavigationDelegate(Some(ProtocolObject::from_ref(&*navigation)));
        webview.setAllowsMagnification(true);
        for key_path in &watched {
            webview.addObserver_forKeyPath_options_context(
                &address_observer,
                &NSString::from_str(key_path),
                NSKeyValueObservingOptions::empty(),
                std::ptr::null_mut(),
            );
        }
    }
    parent.adopt(&webview);
    let _ = hand_unused_swipes_to_the_stage(&webview);
    TABS.with(|tabs| {
        tabs.borrow_mut().insert(
            tab_id,
            NativeTab {
                owner_agent_id: agent_id,
                events,
                webview: webview.clone(),
                _delegate: delegate,
                _navigation: navigation,
                address_observer,
                watched,
            },
        );
    });
    if let Some(url) = url {
        load(&webview, url);
    }
    webview
}

/// What a tab's page is made with: the recorder in every document, and the preferences
/// tabs browse with.
fn tab_configuration(
    mtm: MainThreadMarker,
    profile: crate::ProfileStore,
) -> Retained<WKWebViewConfiguration> {
    // SAFETY: main thread, as `mtm` proves; the configuration is fresh and only ours.
    let configuration = unsafe { WKWebViewConfiguration::new(mtm) };
    let store = store::prepare(mtm, profile);
    if profile != crate::ProfileStore::Default {
        // SAFETY: main thread, fresh configuration owned here.
        unsafe {
            configuration.setWebsiteDataStore(&store);
        }
    }
    let yes = NSNumber::numberWithBool(true);
    // SAFETY: main thread, and every value set is one WebKit reads with that type.
    unsafe {
        let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
            WKUserScript::alloc(mtm),
            &NSString::from_str(crate::RECORDER_SCRIPT),
            WKUserScriptInjectionTime::AtDocumentStart,
            true,
        );
        configuration.userContentController().addUserScript(&script);
        scripts::listen(&configuration, mtm);
        let preferences = configuration.preferences();
        preferences.setElementFullscreenEnabled(true);
        if preferences.respondsToSelector(sel!(setInactiveSchedulingPolicy:)) {
            preferences.setInactiveSchedulingPolicy(WKInactiveSchedulingPolicy::None);
        }
        preferences.setValue_forKey(Some(&yes), &NSString::from_str("tabFocusesLinks"));
        preferences.setValue_forKey(
            Some(&yes),
            &NSString::from_str("allowsPictureInPictureMediaPlayback"),
        );
        if cfg!(debug_assertions) {
            preferences.setValue_forKey(Some(&yes), &NSString::from_str("developerExtrasEnabled"));
        }
    }
    configuration
}

pub fn load(webview: &WKWebView, url: &str) {
    let Some(address) = NSURL::URLWithString(&NSString::from_str(url)) else {
        return;
    };
    out_of_fullscreen(webview, move |webview| {
        // SAFETY: main thread, where `Tab` runs every call, and `webview` is alive.
        unsafe {
            let _ = webview.loadRequest(&NSURLRequest::requestWithURL(&address));
        }
    });
}

pub(crate) fn current_url(webview: &WKWebView) -> Option<String> {
    let url = delegates::address_of(webview);
    (!url.is_empty()).then_some(url)
}

pub(crate) fn load_after(
    webview: &WKWebView,
    url: &str,
    on_started: impl FnOnce(Option<usize>) + 'static,
) {
    let Some(address) = NSURL::URLWithString(&NSString::from_str(url)) else {
        on_started(None);
        return;
    };
    out_of_fullscreen(webview, move |webview| {
        // SAFETY: main thread, where `Tab` runs every call, and `webview` is alive.
        unsafe {
            webview.stopLoading();
            let navigation = webview.loadRequest(&NSURLRequest::requestWithURL(&address));
            let nav_id = delegates::navigation_id(navigation.as_deref());
            on_started((nav_id != 0).then_some(nav_id));
        }
    });
}

/// WebKit crashes when a page going fullscreen is navigated away or taken out of
/// its window, so `then` runs only once any fullscreen video or element is closed.
pub fn out_of_fullscreen(webview: &WKWebView, then: impl FnOnce(&WKWebView) + 'static) {
    // SAFETY: main thread, where `Tab` runs every call; the selector check covers
    // macOS before 13.3, which has no fullscreen state to ask for.
    let in_fullscreen = webview.respondsToSelector(sel!(fullscreenState))
        && unsafe { webview.fullscreenState() } != WKFullscreenState::NotInFullscreen;
    if !in_fullscreen {
        then(webview);
        return;
    }
    let held = webview.retain();
    let then = Cell::new(Some(then));
    let block = RcBlock::new(move || {
        if let Some(then) = then.take() {
            then(&held);
        }
    });
    // SAFETY: main thread, and WebKit copies the block and calls it there.
    unsafe { webview.closeAllMediaPresentationsWithCompletionHandler(Some(&block)) };
}

/// Under an opaque title bar WebKit shortens the page by however far the view
/// reaches above the window's content area, and a parked tab reaches 100,000
/// points above it, so its page laid out with a negative height. Tabs are
/// placed exactly where they show, so WebKit is told to leave the page whole.
pub fn leave_insets_to_the_app(webview: &WKWebView) {
    let selector = sel!(_setAutomaticallyAdjustsContentInsets:);
    if webview.respondsToSelector(selector) {
        // SAFETY: `respondsToSelector` just confirmed this private method exists; it takes
        // one BOOL and returns nothing.
        let _: () = unsafe { msg_send![webview, _setAutomaticallyAdjustsContentInsets: Bool::NO] };
    }
}

/// WebKit stops a page's animation frames while another app covers the
/// window. A tab that is loading or being driven must keep them running.
pub fn keep_running_when_covered(webview: &WKWebView, keep_running: bool) {
    let webview = webview.retain();
    let selector = sel!(_setWindowOcclusionDetectionEnabled:);
    if webview.respondsToSelector(selector) {
        let enabled = Bool::new(!keep_running);
        // SAFETY: `respondsToSelector` just confirmed this private method exists; it takes
        // one BOOL and returns nothing.
        let _: () = unsafe { msg_send![&*webview, _setWindowOcclusionDetectionEnabled: enabled] };
        let occluded = webview.window().is_some_and(|window| {
            !window
                .occlusionState()
                .contains(NSWindowOcclusionState::Visible)
        });
        // WebKit only re-evaluates visibility on an already-shown view in an occluded
        // window when `isHidden` changes.
        if keep_running && !webview.isHidden() && occluded {
            webview.setHidden(true);
            webview.setHidden(false);
        }
    }
}

/// With history swipes on, WebKit snapshots the page on every navigation for the
/// swipe to show. A hidden parked tab never swipes, and those snapshots have
/// aborted the app inside QuartzCore when the GPU could not take another.
pub fn swipe_through_history(webview: &WKWebView, allowed: bool) {
    // SAFETY: main thread (where `Tab` runs every call).
    unsafe {
        if webview.allowsBackForwardNavigationGestures() != allowed {
            webview.setAllowsBackForwardNavigationGestures(allowed);
        }
    }
}

/// PID of the `com.apple.WebKit.WebContent` XPC process backing `webview`, or 0 if none.
pub fn web_process_pid(webview: &WKWebView) -> i32 {
    let selector = sel!(_webProcessIdentifier);
    if !webview.respondsToSelector(selector) {
        return 0;
    }
    // SAFETY: `respondsToSelector` confirmed `_webProcessIdentifier` exists on `WKWebView`;
    // it takes no arguments and returns `pid_t` (`i32`).
    unsafe { msg_send![webview, _webProcessIdentifier] }
}

fn web_process_is_responsive(webview: &WKWebView) -> bool {
    let selector = sel!(_webProcessIsResponsive);
    if !webview.respondsToSelector(selector) {
        return true;
    }
    // SAFETY: `respondsToSelector` confirmed `_webProcessIsResponsive` exists on `WKWebView`;
    // it takes no arguments and returns `BOOL`.
    unsafe { msg_send![webview, _webProcessIsResponsive] }
}

/// Tears down a `WKWebView` and, when `terminate_process` is true, forcefully terminates its
/// dedicated `WebContent` XPC process before `_close` detaches the page proxy. WebKit otherwise
/// leaves hung processes alive indefinitely when JS blocks the main thread or an in-flight
/// `evaluateJavaScript` holds `m_shutdownPreventingScopeCounter`.
pub(crate) fn terminate_and_close_webview(webview: &WKWebView, terminate_process: bool) {
    let is_closed: bool = webview.respondsToSelector(sel!(_isClosed))
        // SAFETY: selector verified on main thread.
        && unsafe { msg_send![webview, _isClosed] };
    if is_closed {
        return;
    }
    if terminate_process && web_process_pid(webview) > 0 {
        let kill_sel = sel!(_killWebContentProcessAndResetState);
        if webview.respondsToSelector(kill_sel) {
            // SAFETY: selector verified on main thread; called before `_close` while the
            // page proxy still references its WebContent process.
            let _: () = unsafe { msg_send![webview, _killWebContentProcessAndResetState] };
        }
    }
    let close_sel = sel!(_close);
    if webview.respondsToSelector(close_sel) {
        // SAFETY: selector verified on main thread.
        let _: () = unsafe { msg_send![webview, _close] };
    }
}

pub fn forget(tab_id: &str) {
    dialogs::forget(tab_id);
    let removed = TABS.with(|tabs| tabs.borrow_mut().remove(tab_id));
    if let Some(tab) = removed {
        let key = view_key(&tab.webview);
        scripts::forget(key);
        HOLES.with(|holes| holes.borrow_mut().remove(&key));
        SHADES.with(|shades| shades.borrow_mut().remove(&key));
        MASKS.with(|masks| masks.borrow_mut().remove(&key));
        drop(tab);
    }
}

/// Closes a tab's `WKWebView`: stops loading, detaches delegates, observers, and message
/// handlers, and terminates its `WebContent` process when no other live tab shares it.
pub fn close_tab(webview: &WKWebView, tab_id: &str) {
    let id = tab_id.to_owned();
    if !web_process_is_responsive(webview) {
        close_tab_now(webview, &id);
        return;
    }
    out_of_fullscreen(webview, move |webview| {
        close_tab_now(webview, &id);
    });
}

fn close_tab_now(webview: &WKWebView, tab_id: &str) {
    // SAFETY: main thread; detach delegates before stopping loads, dropping `NativeTab`, or
    // killing WebContent so teardown never fires `didFail*("cancelled")` callbacks.
    unsafe {
        webview.setUIDelegate(None);
        webview.setNavigationDelegate(None);
        webview.stopLoading();
    }
    dialogs::forget(tab_id);
    let key = view_key(webview);
    let pid = web_process_pid(webview);
    // SAFETY: main thread, and `webview` is alive.
    let controller = unsafe { webview.configuration().userContentController() };
    let controller_ptr = Retained::as_ptr(&controller) as usize;
    let (removed, shared_process, shared_controller) = TABS.with(|tabs| {
        let mut tabs = tabs.borrow_mut();
        let removed = tabs.remove(tab_id);
        let shared_process = pid > 0
            && tabs
                .values()
                .any(|other| web_process_pid(&other.webview) == pid);
        let shared_controller = tabs.values().any(|other| {
            // SAFETY: main thread, and every tab in `TABS` retains its webview.
            let other_ctrl = unsafe { other.webview.configuration().userContentController() };
            Retained::as_ptr(&other_ctrl) as usize == controller_ptr
        });
        (removed, shared_process, shared_controller)
    });
    scripts::forget(key);
    HOLES.with(|holes| holes.borrow_mut().remove(&key));
    SHADES.with(|shades| shades.borrow_mut().remove(&key));
    MASKS.with(|masks| masks.borrow_mut().remove(&key));
    // Unregister KVO observers before `_killWebContentProcessAndResetState` / `_close` mutate
    // observed properties like `_webProcessIsResponsive`.
    drop(removed);
    if !shared_controller {
        if let Some(mtm) = MainThreadMarker::new() {
            scripts::unlisten(&controller, mtm);
        }
    }
    terminate_and_close_webview(webview, !shared_process);
    webview.removeFromSuperview();
}

struct AddressObserverIvars {
    events: Arc<dyn TabEvents>,
}

define_class!(
    /// What tells the app that a page changed its address without loading a new
    /// document — a web app routing between its own screens, or a jump to an
    /// anchor. The navigation hooks never hear about either one. It also hears
    /// WebKit decide that the page's process stopped answering, or answers again.
    // SAFETY: a plain NSObject subclass that adds no dealloc and is only used on the
    // main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AddressObserverIvars]
    struct AddressObserver;

    // SAFETY: every NSObject subclass already conforms to NSObjectProtocol.
    unsafe impl NSObjectProtocol for AddressObserver {}

    impl AddressObserver {
        // SAFETY: the signature matches KVO's `observeValueForKeyPath:ofObject:change:context:`,
        // which fires on the main thread for the webview's address.
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        unsafe fn address_changed(
            &self,
            key_path: Option<&NSString>,
            object: Option<&AnyObject>,
            _change: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            _context: *mut c_void,
        ) {
            let Some(webview) = object.and_then(|object| object.downcast_ref::<WKWebView>()) else {
                return;
            };
            if key_path.is_some_and(|path| path.to_string() == RESPONSIVE_KEY_PATH) {
                // SAFETY: `adopt` only watches this key path on a webview that answers
                // `_webProcessIsResponsive`, which takes nothing and returns a BOOL.
                let responsive: bool = unsafe { msg_send![webview, _webProcessIsResponsive] };
                self.ivars().events.health((!responsive).then_some(TabStall::Unresponsive));
                return;
            }
            if key_path.is_some_and(|path| path.to_string() == AUDIO_KEY_PATH) {
                // SAFETY: `adopt` only watches this key path on a webview that answers
                // `_isPlayingAudio`, which takes nothing and returns a BOOL.
                let playing: bool = unsafe { msg_send![webview, _isPlayingAudio] };
                self.ivars().events.audible(playing);
                return;
            }
            if key_path.is_some_and(|path| path.to_string() == TITLE_KEY_PATH) {
                // SAFETY: `webview` is the observed view, alive for this call on the main thread.
                let title = unsafe { webview.title() }.map(|title| title.to_string());
                self.ivars().events.titled(title.unwrap_or_default());
                return;
            }
            /* A page that is fetching a document reports that address itself
               when the load commits, and may yet be sent somewhere else or fail
               outright. Leaving those to the navigation hook keeps the bar from
               ever showing a page that never arrived. */
            // SAFETY: `webview` is the observed view, alive for this call on the main thread.
            if unsafe { webview.isLoading() } {
                return;
            }
            // SAFETY: same live webview, same thread.
            let Some(address) = (unsafe { webview.URL() }) else {
                return;
            };
            let Some(address) = address.absoluteString() else {
                return;
            };
            // SAFETY: same live webview, same thread.
            self.ivars().events.moved(address.to_string(), unsafe { webview.canGoBack() }, unsafe {
                webview.canGoForward()
            });
        }
    }
);

impl AddressObserver {
    fn new(mtm: MainThreadMarker, events: Arc<dyn TabEvents>) -> Retained<Self> {
        let observer = mtm
            .alloc::<AddressObserver>()
            .set_ivars(AddressObserverIvars { events });
        // SAFETY: `observer` is freshly allocated with its ivars set, and NSObject's `init`
        // takes nothing and returns that same object.
        unsafe { msg_send![super(observer), init] }
    }
}

pub fn history(webview: &WKWebView, delta: i32) {
    out_of_fullscreen(webview, move |webview| {
        // SAFETY: main thread (where `Tab` runs every call), and `webview` is alive.
        unsafe {
            if delta < 0 {
                webview.goBack();
            } else {
                webview.goForward();
            }
        }
    });
}

/// Updates the tab's agent string without reloading the current document. Returns `true` if
/// the value changed.
pub(crate) fn set_user_agent(webview: &WKWebView, agent: &str) -> bool {
    // SAFETY: main thread (where `Tab` runs every call), and `webview` is alive.
    unsafe {
        if webview
            .customUserAgent()
            .is_some_and(|current| current.to_string() == agent)
        {
            return false;
        }
        webview.setCustomUserAgent(Some(&NSString::from_str(agent)));
        true
    }
}

/// Send `agent` as the tab's agent string, reloading so the site sees the change.
pub fn introduce_as(webview: &WKWebView, agent: &str) {
    let webview = webview.retain();
    if !set_user_agent(&webview, agent) {
        return;
    }
    // SAFETY: main thread (where `Tab` runs every call), and `webview` is retained.
    out_of_fullscreen(&webview, |webview| unsafe {
        let _ = webview.reload();
    });
}

pub fn history_state(webview: &WKWebView) -> (bool, bool) {
    // SAFETY: main thread, where `Tab` runs every call, and `webview` is alive.
    unsafe { (webview.canGoBack(), webview.canGoForward()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_chords_forward_and_editing_chords_stay_with_the_page() {
        let plain = NSEventModifierFlags::Command;
        assert!(forwards_chord("t", plain));
        assert!(forwards_chord("[", plain));
        assert!(forwards_chord("1", plain));
        assert!(!forwards_chord("c", plain));
        assert!(!forwards_chord("Z", plain | NSEventModifierFlags::Shift));
        assert!(!forwards_chord("t", plain | NSEventModifierFlags::Option));
        assert!(!forwards_chord("", plain));
        assert!(!forwards_chord("\u{F729}", plain));
        assert!(!forwards_chord("q", plain));
        assert!(!forwards_chord("h", plain));
        assert!(!forwards_chord("m", plain));
    }

    #[test]
    fn key_codes_become_dom_codes_the_keymap_matches_on() {
        assert_eq!(dom_code(17, "t"), "KeyT");
        assert_eq!(dom_code(18, "1"), "Digit1");
        assert_eq!(dom_code(33, "["), "BracketLeft");
        assert_eq!(dom_code(33, "{"), "BracketLeft");
        assert_eq!(dom_code(18, "!"), "Digit1");
        assert_eq!(dom_code(36, "\r"), "Enter");
        assert_eq!(dom_code(99, "\u{F704}"), "");
    }

    /// One red pixel, the smallest picture AppKit will decode.
    const PIXEL: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0xc9, 0xfe, 0x92, 0xef, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn a_page_image_is_encoded_away_from_the_main_thread() {
        let encoded = std::thread::spawn(|| jpeg_bytes(PIXEL))
            .join()
            .expect("the encoder thread finished")
            .expect("the picture is encoded");
        assert_eq!(&encoded[..2], &[0xff, 0xd8], "that is not a JPEG");
        assert_eq!(
            std::thread::spawn(|| jpeg_bytes(b"not a picture"))
                .join()
                .expect("the encoder thread finished"),
            None
        );
    }

    #[test]
    fn drop_passthrough_matches_only_points_inside_a_non_empty_rect() {
        let rect = (100.0, 500.0, 720.0, 110.0);
        assert!(point_in_passthrough(100.0, 500.0, rect));
        assert!(point_in_passthrough(460.0, 555.0, rect));
        assert!(point_in_passthrough(820.0, 610.0, rect));
        assert!(!point_in_passthrough(99.5, 555.0, rect));
        assert!(!point_in_passthrough(820.5, 555.0, rect));
        assert!(!point_in_passthrough(460.0, 499.5, rect));
        assert!(!point_in_passthrough(460.0, 610.5, rect));
        assert!(!point_in_passthrough(
            100.0,
            500.0,
            (100.0, 500.0, 0.0, 110.0)
        ));
        assert!(!point_in_passthrough(
            100.0,
            500.0,
            (100.0, 500.0, 720.0, 0.0)
        ));
    }
}
