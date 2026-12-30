use std::cell::{Cell, RefCell};
use std::ffi::{c_void, CStr};
use std::ptr::NonNull;
use std::rc::{self, Rc};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

use block2::RcBlock;
use futures::channel::mpsc;
use futures::StreamExt;
use gpui::{App, Bounds, FocusHandle, Pixels, Subscription, WeakFocusHandle, Window};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{define_class, sel, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSView, NSWindow, NSWindowOrderingMode,
};
use objc2_foundation::{
    ns_string, NSDictionary, NSKeyValueChangeKey, NSKeyValueObservingOptions, NSObject,
    NSObjectNSKeyValueObserverRegistration, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::{Frame, NativeSurface, Shared, Surface};

/// A view of your own, such as a PDF view, added under the window's overlays
/// and cut to the part of the element that shows.
pub struct OwnedView {
    clip: Retained<NSView>,
    view: Retained<NSView>,
}

impl OwnedView {
    /// Adds `view` to the window, out of sight until an element places it.
    pub fn new(view: Retained<NSView>, window: &Window) -> Option<Self> {
        let parent = window_view(window)?;
        Self::in_view(view, &parent)
    }

    /// Adds `view` to `parent`, out of sight until an element places it.
    pub fn in_view(view: Retained<NSView>, parent: &NSView) -> Option<Self> {
        let clip = NSView::initWithFrame(MainThreadMarker::from(parent).alloc(), NSRect::ZERO);
        clip.setWantsLayer(true);
        clip.layer()?.setMasksToBounds(true);
        clip.setHidden(true);
        clip.addSubview(&view);
        parent.addSubview_positioned_relativeTo(&clip, NSWindowOrderingMode::Below, None);
        Some(Self { clip, view })
    }

    pub fn view(&self) -> &NSView {
        &self.view
    }

    pub(crate) fn is_visible(&self) -> bool {
        !self.clip.isHidden()
    }
}

impl Surface for OwnedView {
    fn place(&self, frame: Option<Frame>) {
        // SAFETY: main thread, and `clip` is a live view.
        let parent = unsafe { self.clip.superview() };
        let (Some(frame), Some(parent)) = (frame, parent) else {
            self.clip.setHidden(true);
            return;
        };
        self.clip.setFrame(rect_in(&parent, frame.visible));
        let left = f64::from(frame.bounds.left() - frame.visible.left());
        let top = f64::from(frame.bounds.top() - frame.visible.top());
        let (width, height) = size_of(frame.bounds);
        let visible_height = size_of(frame.visible).1;
        let y = if self.clip.isFlipped() {
            top
        } else {
            visible_height - top - height
        };
        self.view.setFrame(NSRect::new(
            NSPoint::new(left, y),
            NSSize::new(width, height),
        ));
        self.clip.setHidden(false);
    }

    fn responder(&self) -> Option<Retained<NSView>> {
        Some(self.view.clone())
    }
}

impl Drop for OwnedView {
    fn drop(&mut self) {
        self.clip.removeFromSuperview();
    }
}

fn size_of(bounds: Bounds<Pixels>) -> (f64, f64) {
    (f64::from(bounds.size.width), f64::from(bounds.size.height))
}

/// `bounds`, measured from the window's top left, in `parent`'s own coordinates.
fn rect_in(parent: &NSView, bounds: Bounds<Pixels>) -> NSRect {
    let (width, height) = size_of(bounds);
    let top = f64::from(bounds.top());
    let y = if parent.isFlipped() {
        top
    } else {
        parent.frame().size.height - top - height
    };
    NSRect::new(
        NSPoint::new(f64::from(bounds.left()), y),
        NSSize::new(width, height),
    )
}

thread_local! {
    static STAND_IN: RefCell<Option<Retained<NSView>>> = const { RefCell::new(None) };
}

/// Gives windows drawn offscreen, which have no view of their own, `view` to hold their native
/// views, so a tool that pictures such a window can lay those views over it. A window on screen
/// never uses it.
pub fn stand_in_for_offscreen(view: Retained<NSView>) {
    STAND_IN.with(|stand_in| *stand_in.borrow_mut() = Some(view));
}

/// The view GPUI draws the window into, which native views are added to.
pub fn window_view(window: &Window) -> Option<Retained<NSView>> {
    let own = HasWindowHandle::window_handle(window)
        .ok()
        .and_then(|handle| match handle.as_raw() {
            // SAFETY: GPUI hands out its own live NSView, and this runs on the main thread.
            RawWindowHandle::AppKit(appkit) => unsafe {
                Retained::retain(appkit.ns_view.as_ptr().cast::<NSView>())
            },
            _ => None,
        });
    own.or_else(|| STAND_IN.with(|stand_in| stand_in.borrow().clone()))
}

const DIAGNOSTIC_LOG_INTERVAL: Duration = Duration::from_secs(5);

/// Installs the macOS keyboard reclaim monitor and `GPUIView` key guards eagerly at
/// window startup so clicks and keys work even before any `NativeView` has painted.
pub fn install_keyboard_guards() {
    if MainThreadMarker::new().is_none() {
        return;
    }
    reclaim_keyboard_on_click();
    keep_keys_with_native_views();
}

/// Returns `NSWindow.firstResponder` to `window`'s `GPUIView` unless this call runs
/// while forwarding a click on a visible native subview to GPUI.
pub fn reclaim_keyboard_for_window(window: &Window) {
    if MainThreadMarker::new().is_none() || FORWARDING_NATIVE_PRESS.get() {
        return;
    }
    let Some(gpui_view) = window_view(window) else {
        return;
    };
    let Some(ns_window) = gpui_view.window() else {
        return;
    };
    let _ = reclaim_first_responder(&ns_window, &gpui_view);
}

/// Whether a visible native subview inside `window`'s `GPUIView` currently holds
/// the window's keyboard.
pub fn native_view_holds_keyboard(window: &Window) -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    window_view(window).is_some_and(|gpui_view| native_holds_keyboard(&gpui_view))
}

/// Gives GPUI the keyboard back when the person clicks something GPUI draws, or
/// types while no view they can see holds it. AppKit hands the keyboard to a
/// clicked native view and, once that view is hidden or removed, to the window
/// itself, and never back to GPUI, so every key after that would beep.
pub(crate) fn reclaim_keyboard_on_click() {
    if MainThreadMarker::new().is_none() || CLICK_MONITOR.with(|monitor| monitor.borrow().is_some())
    {
        return;
    }
    let block = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit hands the monitor a live event for the length of the call.
        reclaim_keyboard(unsafe { event.as_ref() });
        event.as_ptr()
    });
    let mask = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::KeyDown;
    // SAFETY: main thread (checked above). AppKit copies the block, and the monitor
    // it returns is kept in CLICK_MONITOR so it stays installed.
    let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) };
    CLICK_MONITOR.with(|slot| *slot.borrow_mut() = monitor);
}

fn log_rate_limited(
    last: &'static std::thread::LocalKey<Cell<Option<Instant>>>,
    emit: impl FnOnce(),
) {
    let now = Instant::now();
    let should_log = last.with(|slot| {
        if slot
            .get()
            .is_some_and(|prev| now.duration_since(prev) < DIAGNOSTIC_LOG_INTERVAL)
        {
            return false;
        }
        slot.set(Some(now));
        true
    });
    if should_log {
        emit();
    }
}

fn reclaim_first_responder(window: &NSWindow, gpui_view: &NSView) -> bool {
    let holds_keyboard = window
        .firstResponder()
        .is_some_and(|responder| std::ptr::eq(&*responder, gpui_view.as_ref()));
    if holds_keyboard {
        return true;
    }
    let reclaimed = window.makeFirstResponder(Some(gpui_view));
    if !reclaimed {
        log_rate_limited(&LAST_RECLAIM_FAIL_LOG, || {
            let stubborn = window
                .firstResponder()
                .map(|responder| responder.class().name().to_string_lossy().into_owned())
                .unwrap_or_else(|| "<none>".to_owned());
            eprintln!(
                "sikemux: failed to reclaim firstResponder to GPUIView (stubborn responder: {stubborn})"
            );
        });
    }
    reclaimed
}

fn reclaim_keyboard(event: &NSEvent) {
    let Some(window) = MainThreadMarker::new().and_then(|mtm| event.window(mtm)) else {
        return;
    };
    let Some(content) = window.contentView() else {
        return;
    };
    let gpui_view = if event.r#type() == NSEventType::KeyDown {
        if keyboard_is_seen(&window) {
            return;
        }
        gpui_view_in(content)
    } else {
        let hit = content.hitTest(event.locationInWindow());
        let over_native = hit.is_some();
        let drawn = hit.and_then(drawn_by_gpui);
        if drawn.is_none() && over_native {
            tell_gpui_of_press(content, event);
        }
        drawn
    };
    let Some(gpui_view) = gpui_view else {
        return;
    };
    let _ = reclaim_first_responder(&window, &gpui_view);
}

struct ForwardingNativePress(bool);

impl ForwardingNativePress {
    fn enter() -> Self {
        Self(FORWARDING_NATIVE_PRESS.replace(true))
    }
}

impl Drop for ForwardingNativePress {
    fn drop(&mut self) {
        FORWARDING_NATIVE_PRESS.set(self.0);
    }
}

/// Lets GPUI hear a press a native view takes, so an open popover or menu closes on it.
/// It runs before the native view gets the press, which then takes the keyboard as usual.
fn tell_gpui_of_press(content: Retained<NSView>, event: &NSEvent) {
    let Some(gpui_view) = gpui_view_in(content) else {
        return;
    };
    let _forwarding = ForwardingNativePress::enter();
    if event.r#type() == NSEventType::RightMouseDown {
        gpui_view.rightMouseDown(event);
    } else {
        gpui_view.mouseDown(event);
    }
}

fn rects_intersect(a: NSRect, b: NSRect) -> bool {
    if a.size.width <= 0.0 || a.size.height <= 0.0 || b.size.width <= 0.0 || b.size.height <= 0.0 {
        return false;
    }
    let left = a.origin.x.max(b.origin.x);
    let right = (a.origin.x + a.size.width).min(b.origin.x + b.size.width);
    let bottom = a.origin.y.max(b.origin.y);
    let top = (a.origin.y + a.size.height).min(b.origin.y + b.size.height);
    right > left && top > bottom
}

/// Whether `view` is unhidden inside `container` and both `view` and every ancestor up to
/// `container` overlap `container`'s bounds (rejecting offscreen or zero-sized parked views).
fn view_is_visible_in(view: &NSView, container: &NSView) -> bool {
    if view.isHiddenOrHasHiddenAncestor() || !view.isDescendantOf(container) {
        return false;
    }
    let container_bounds = container.bounds();
    if container_bounds.size.width <= 0.0 || container_bounds.size.height <= 0.0 {
        return false;
    }
    let mut current = Some(view.retain());
    while let Some(node) = current {
        let rect = node.convertRect_toView(node.bounds(), Some(container));
        if !rects_intersect(rect, container_bounds) {
            return false;
        }
        if std::ptr::eq(&*node, container) {
            break;
        }
        // SAFETY: main thread, and `node` is retained.
        current = unsafe { node.superview() };
    }
    true
}

/// Whether the window's keyboard is with a visible, on-screen view of this window.
fn keyboard_is_seen(window: &NSWindow) -> bool {
    let Some(content) = window.contentView() else {
        return false;
    };
    first_responder_view(window).is_some_and(|view| {
        view.window().as_deref() == Some(window) && view_is_visible_in(&view, &content)
    })
}

#[doc(hidden)]
pub fn has_click_monitor() -> bool {
    CLICK_MONITOR.with(|monitor| monitor.borrow().is_some())
}

#[doc(hidden)]
pub fn keyboard_is_seen_in_window(window: &NSWindow) -> bool {
    keyboard_is_seen(window)
}

#[doc(hidden)]
pub fn native_holds_keyboard_in_view(host: &NSView) -> bool {
    native_holds_keyboard(host)
}

#[doc(hidden)]
pub fn reclaim_keyboard_in_host(window: &NSWindow, host: &NSView) -> bool {
    reclaim_first_responder(window, host)
}

fn first_responder_view(window: &NSWindow) -> Option<Retained<NSView>> {
    window.firstResponder()?.downcast::<NSView>().ok()
}

fn gpui_view_in(content: Retained<NSView>) -> Option<Retained<NSView>> {
    let class = AnyClass::get(c"GPUIView")?;
    let inside = content.subviews();
    std::iter::once(content)
        .chain(inside.to_vec())
        .find(|view| view.isKindOfClass(class))
}

/// The GPUI view `view` belongs to, when it is that view or the overlay GPUI
/// draws inside it rather than a native view.
fn drawn_by_gpui(view: Retained<NSView>) -> Option<Retained<NSView>> {
    let is = |name: &CStr| AnyClass::get(name).is_some_and(|class| view.isKindOfClass(class));
    if is(c"GPUIView") {
        Some(view)
    } else if is(c"GPUIOverlayView") {
        // SAFETY: main thread, and `view` is a live view.
        unsafe { view.superview() }
    } else {
        None
    }
}

/// GPUI lays one cursor rect over its whole view, and WebKit sets no cursor of its own while a
/// cursor rect is in force, so a page's cursors never showed. GPUI's rects now leave out the native
/// views on show, worked out again whenever the pointer crosses between GPUI and one of them.
pub(crate) fn keep_cursor_rects_off_native_views() {
    if POINTER_MONITOR.with(|monitor| monitor.borrow().is_some()) {
        return;
    }
    let (Some(gpui_class), Some(view_class)) =
        (AnyClass::get(c"GPUIView"), AnyClass::get(c"NSView"))
    else {
        return;
    };
    let selector = objc2::sel!(addCursorRect:cursor:);
    let Some(inherited) = view_class.instance_method(selector) else {
        return;
    };
    let _ = ADD_CURSOR_RECT.set(inherited.implementation());
    let replacement: AddCursorRect = add_cursor_rect_around_native_views;
    // SAFETY: `replacement` has `addCursorRect:cursor:`'s signature and types, which are copied from
    // NSView's own method, and it calls NSView's implementation, stored above.
    unsafe {
        let types = objc2::ffi::method_getTypeEncoding(inherited);
        objc2::ffi::class_addMethod(
            (gpui_class as *const AnyClass).cast_mut(),
            selector,
            std::mem::transmute::<AddCursorRect, objc2::runtime::Imp>(replacement),
            types,
        );
    }
    let block = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit hands the monitor a live event for the length of the call.
        pointer_moved(unsafe { event.as_ref() });
        event.as_ptr()
    });
    // SAFETY: main thread, as every element's prepaint is. AppKit copies the block, and the
    // monitor it returns is kept in POINTER_MONITOR so it stays installed.
    let monitor = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::MouseMoved, &block)
    };
    POINTER_MONITOR.with(|slot| *slot.borrow_mut() = monitor);
}

type AddCursorRect =
    unsafe extern "C-unwind" fn(&NSView, objc2::runtime::Sel, NSRect, *mut AnyObject);

static ADD_CURSOR_RECT: OnceLock<Imp> = OnceLock::new();

type PerformKeyEquivalent = unsafe extern "C-unwind" fn(&NSView, Sel, *mut AnyObject) -> Bool;
type KeyEvent = unsafe extern "C-unwind" fn(&NSView, Sel, *mut AnyObject);
type DoCommand = unsafe extern "C-unwind" fn(&NSView, Sel, Sel);
type InputContext = unsafe extern "C-unwind" fn(&NSView, Sel) -> *mut AnyObject;

#[derive(Clone, Copy)]
struct OriginalImps {
    perform_key_equivalent: Option<Imp>,
    key_down: Option<Imp>,
    key_up: Option<Imp>,
    do_command: Option<Imp>,
    input_context: Option<Imp>,
}

static GUARDED_CLASSES: RwLock<Vec<(usize, OriginalImps)>> = RwLock::new(Vec::new());

thread_local! {
    static SUPPRESS_INPUT_CONTEXT: Cell<bool> = const { Cell::new(false) };
}

struct SuppressInputContext(bool);

impl SuppressInputContext {
    fn enter() -> Self {
        Self(SUPPRESS_INPUT_CONTEXT.replace(true))
    }
}

impl Drop for SuppressInputContext {
    fn drop(&mut self) {
        SUPPRESS_INPUT_CONTEXT.set(self.0);
    }
}

/// Keeps GPUI from intercepting keys meant for a focused native subview (such as a `WKWebView`).
/// macOS routes arrow and function keys through `performKeyEquivalent:` before `keyDown:` because
/// they carry `NSEventModifierFlags::Function`, and `GPUIView` does not check first responder:
/// running its `NSTextInputContext` there injects `U+001C..U+001F` into the active web view and
/// dispatches arrow keys to GPUI. Unhandled `keyDown:`/`keyUp:`/`doCommandBySelector:` calls also
/// bubble up the responder chain from native subviews to `GPUIView`.
pub(crate) fn keep_keys_with_native_views() {
    let Some(gpui_class) = AnyClass::get(c"GPUIView") else {
        return;
    };
    install_key_guards_on(gpui_class);
}

#[doc(hidden)]
pub fn install_key_guards_on_class(class: &AnyClass) {
    install_key_guards_on(class);
}

/// Installs `replacement` on `class` for `selector` without mutating any superclass method.
/// Returns the original `Imp` to forward to, or `None` if `class` does not respond to `selector`
/// or already points to `replacement`.
// SAFETY: caller ensures `replacement` matches the ObjC ABI and signature of `selector`.
unsafe fn install_guard_method(class: &AnyClass, selector: Sel, replacement: Imp) -> Option<Imp> {
    let method = class.instance_method(selector)?;
    let original = method.implementation();
    if std::ptr::fn_addr_eq(original, replacement) {
        return None;
    }
    let types = objc2::ffi::method_getTypeEncoding(method);
    let added = objc2::ffi::class_addMethod(
        std::ptr::from_ref(class).cast_mut(),
        selector,
        replacement,
        types,
    );
    if !added.as_bool() {
        method.set_implementation(replacement);
    }
    Some(original)
}

fn install_key_guards_on(class: &AnyClass) {
    let key = std::ptr::from_ref(class) as usize;
    let Ok(mut classes) = GUARDED_CLASSES.write() else {
        return;
    };
    if classes.iter().any(|(guarded, _)| *guarded == key) {
        return;
    }
    // SAFETY: each replacement matches the exact signature of its corresponding
    // `NSView`/`NSResponder` method, adds directly on `class` when inherited so no superclass
    // method is mutated, and forwards to the original `Imp` stored in `GUARDED_CLASSES`.
    let imps = unsafe {
        OriginalImps {
            perform_key_equivalent: install_guard_method(
                class,
                sel!(performKeyEquivalent:),
                std::mem::transmute::<PerformKeyEquivalent, Imp>(guard_perform_key_equivalent),
            ),
            key_down: install_guard_method(
                class,
                sel!(keyDown:),
                std::mem::transmute::<KeyEvent, Imp>(guard_key_down),
            ),
            key_up: install_guard_method(
                class,
                sel!(keyUp:),
                std::mem::transmute::<KeyEvent, Imp>(guard_key_up),
            ),
            do_command: install_guard_method(
                class,
                sel!(doCommandBySelector:),
                std::mem::transmute::<DoCommand, Imp>(guard_do_command_by_selector),
            ),
            input_context: install_guard_method(
                class,
                sel!(inputContext),
                std::mem::transmute::<InputContext, Imp>(guard_input_context),
            ),
        }
    };
    classes.push((key, imps));
}

fn original_imps_for(view: &NSView) -> Option<OriginalImps> {
    let classes = GUARDED_CLASSES.read().ok()?;
    let mut current = Some(view.class());
    while let Some(class) = current {
        let key = std::ptr::from_ref(class) as usize;
        if let Some((_, imps)) = classes.iter().find(|(guarded, _)| *guarded == key) {
            return Some(*imps);
        }
        current = class.superclass();
    }
    None
}

/// Whether a visible native subview inside `gpui_view` currently holds the window's keyboard.
fn native_holds_keyboard(gpui_view: &NSView) -> bool {
    let Some(responder) = first_responder(gpui_view) else {
        return false;
    };
    !std::ptr::eq(&*responder, gpui_view)
        && responder.isDescendantOf(gpui_view)
        && drawn_by_gpui(responder.clone()).is_none()
        && view_is_visible_in(&responder, gpui_view)
}

/// Mac hardware key code for F6 (`window.nextArea` / `window.previousArea`).
const F6_KEY: u16 = 97;

/// Mac hardware key codes for arrow, Home/End, and delete keys used in text editing.
fn is_text_navigation_or_delete_key(key_code: u16) -> bool {
    matches!(key_code, 51 | 115 | 117 | 119 | 123 | 124 | 125 | 126)
}

/// Standard macOS Edit shortcuts (`Cmd+C/V/X/A/Z` and `Cmd+Shift+Z`) that belong to the
/// focused native view via AppKit's Edit menu / `keyDown:`, not ancestor GPUI views.
fn is_native_edit_shortcut(flags: NSEventModifierFlags, chars: Option<&str>) -> bool {
    let command = flags.contains(NSEventModifierFlags::Command);
    let shift = flags.contains(NSEventModifierFlags::Shift);
    let option = flags.contains(NSEventModifierFlags::Option);
    let control = flags.contains(NSEventModifierFlags::Control);
    if !command || option || control {
        return false;
    }
    let Some(chars) = chars else {
        return false;
    };
    if shift {
        chars.eq_ignore_ascii_case("z")
    } else {
        matches!(
            chars.as_bytes(),
            [b'c' | b'C' | b'v' | b'V' | b'x' | b'X' | b'a' | b'A' | b'z' | b'Z']
        )
    }
}

/// Whether `performKeyEquivalent:` may reach GPUI while a native subview holds the keyboard.
/// Only app shortcut chords (`Command` or `Control`, excluding plain `Command` text-navigation,
/// delete, and standard Edit chords) plus `F6` / `Shift+F6` area-cycling keys pass.
fn forwards_key_equivalent_from_native(
    flags: NSEventModifierFlags,
    key_code: u16,
    chars_ignoring_modifiers: Option<&str>,
) -> bool {
    let command = flags.contains(NSEventModifierFlags::Command);
    let control = flags.contains(NSEventModifierFlags::Control);
    let option = flags.contains(NSEventModifierFlags::Option);
    if key_code == F6_KEY && !command && !control && !option {
        return true;
    }
    if !command && !control {
        return false;
    }
    if command && !option && !control && is_text_navigation_or_delete_key(key_code) {
        return false;
    }
    if is_native_edit_shortcut(flags, chars_ignoring_modifiers) {
        return false;
    }
    true
}

// SAFETY: Objective-C runtime calls this with `-[NSView performKeyEquivalent:]`'s arguments.
unsafe extern "C-unwind" fn guard_perform_key_equivalent(
    view: &NSView,
    selector: Sel,
    raw_event: *mut AnyObject,
) -> Bool {
    let native_focused = native_holds_keyboard(view);
    if native_focused {
        // SAFETY: AppKit passes a live `NSEvent` to `performKeyEquivalent:`.
        let forward = unsafe { raw_event.cast::<NSEvent>().as_ref() }.is_some_and(|event| {
            if !matches!(event.r#type(), NSEventType::KeyDown | NSEventType::KeyUp) {
                return false;
            }
            let flags = event.modifierFlags();
            let key_code = event.keyCode();
            let chars = flags
                .contains(NSEventModifierFlags::Command)
                .then(|| event.charactersIgnoringModifiers().map(|s| s.to_string()))
                .flatten();
            forwards_key_equivalent_from_native(flags, key_code, chars.as_deref())
        });
        if !forward {
            return Bool::NO;
        }
    }
    let Some(original) = original_imps_for(view).and_then(|imps| imps.perform_key_equivalent)
    else {
        return Bool::NO;
    };
    let _suppress = native_focused.then(SuppressInputContext::enter);
    // SAFETY: `original` is the replaced/inherited `performKeyEquivalent:` implementation.
    unsafe { std::mem::transmute::<Imp, PerformKeyEquivalent>(original)(view, selector, raw_event) }
}

// SAFETY: Objective-C runtime calls this with `-[NSView inputContext]`'s arguments.
unsafe extern "C-unwind" fn guard_input_context(view: &NSView, selector: Sel) -> *mut AnyObject {
    // Prevent GPUI's unhandled `performKeyEquivalent:` fallback (e.g. `F6` while a modal is open)
    // from invoking `-[NSTextInputContext handleEvent:]` while a native view still holds focus.
    if SUPPRESS_INPUT_CONTEXT.get() && native_holds_keyboard(view) {
        return std::ptr::null_mut();
    }
    let Some(original) = original_imps_for(view).and_then(|imps| imps.input_context) else {
        return std::ptr::null_mut();
    };
    // SAFETY: `original` is the replaced/inherited `inputContext` implementation.
    unsafe { std::mem::transmute::<Imp, InputContext>(original)(view, selector) }
}

// SAFETY: Objective-C runtime calls this with `-[NSResponder keyDown:]`'s arguments.
unsafe extern "C-unwind" fn guard_key_down(
    view: &NSView,
    selector: Sel,
    raw_event: *mut AnyObject,
) {
    if native_holds_keyboard(view) {
        if let Some(responder) = first_responder(view) {
            let visible = responder.visibleRect();
            if responder.isHiddenOrHasHiddenAncestor()
                || visible.size.width <= 0.0
                || visible.size.height <= 0.0
                || !view_is_visible_in(&responder, view)
            {
                log_rate_limited(&LAST_DROPPED_KEY_LOG, || {
                    let class = responder.class().name().to_string_lossy();
                    let frame = responder.frame();
                    eprintln!(
                        "sikemux: dropped KeyDown while hidden/offscreen responder {class} held focus (frame={frame:?})"
                    );
                });
            }
        }
        return;
    }
    let Some(original) = original_imps_for(view).and_then(|imps| imps.key_down) else {
        return;
    };
    // SAFETY: `original` is the replaced/inherited `keyDown:` implementation.
    unsafe { std::mem::transmute::<Imp, KeyEvent>(original)(view, selector, raw_event) };
}

// SAFETY: Objective-C runtime calls this with `-[NSResponder keyUp:]`'s arguments.
unsafe extern "C-unwind" fn guard_key_up(view: &NSView, selector: Sel, raw_event: *mut AnyObject) {
    if native_holds_keyboard(view) {
        return;
    }
    let Some(original) = original_imps_for(view).and_then(|imps| imps.key_up) else {
        return;
    };
    // SAFETY: `original` is the replaced/inherited `keyUp:` implementation.
    unsafe { std::mem::transmute::<Imp, KeyEvent>(original)(view, selector, raw_event) };
}

// SAFETY: Objective-C runtime calls this with `-[NSResponder doCommandBySelector:]`'s arguments.
unsafe extern "C-unwind" fn guard_do_command_by_selector(
    view: &NSView,
    selector: Sel,
    command: Sel,
) {
    if native_holds_keyboard(view) {
        return;
    }
    let Some(original) = original_imps_for(view).and_then(|imps| imps.do_command) else {
        return;
    };
    // SAFETY: `original` is the replaced/inherited `doCommandBySelector:` implementation.
    unsafe { std::mem::transmute::<Imp, DoCommand>(original)(view, selector, command) };
}

unsafe extern "C-unwind" fn add_cursor_rect_around_native_views(
    view: &NSView,
    selector: objc2::runtime::Sel,
    rect: NSRect,
    cursor: *mut AnyObject,
) {
    let Some(inherited) = ADD_CURSOR_RECT.get() else {
        return;
    };
    // SAFETY: `inherited` is NSView's `addCursorRect:cursor:`, which takes these arguments.
    let add = unsafe { std::mem::transmute::<objc2::runtime::Imp, AddCursorRect>(*inherited) };
    let overlay = AnyClass::get(c"GPUIOverlayView");
    let mut pieces = vec![rect];
    for native in view.subviews().iter() {
        if native.isHidden() || overlay.is_some_and(|class| native.isKindOfClass(class)) {
            continue;
        }
        let hole = native.frame();
        pieces = pieces
            .into_iter()
            .flat_map(|piece| outside(piece, hole))
            .collect();
    }
    for piece in pieces {
        // SAFETY: AppKit's own arguments, with the rect cut smaller.
        unsafe { add(view, selector, piece, cursor) };
    }
}

/// The parts of `rect` that `hole` does not cover.
fn outside(rect: NSRect, hole: NSRect) -> Vec<NSRect> {
    let (left, right) = (rect.origin.x, rect.origin.x + rect.size.width);
    let (low, high) = (rect.origin.y, rect.origin.y + rect.size.height);
    let cut_left = hole.origin.x.max(left);
    let cut_right = (hole.origin.x + hole.size.width).min(right);
    let cut_low = hole.origin.y.max(low);
    let cut_high = (hole.origin.y + hole.size.height).min(high);
    if cut_left >= cut_right || cut_low >= cut_high {
        return vec![rect];
    }
    let part = |x0: f64, y0: f64, x1: f64, y1: f64| {
        (x1 > x0 && y1 > y0)
            .then(|| NSRect::new(NSPoint::new(x0, y0), NSSize::new(x1 - x0, y1 - y0)))
    };
    [
        part(left, low, cut_left, high),
        part(cut_right, low, right, high),
        part(cut_left, low, cut_right, cut_low),
        part(cut_left, cut_high, cut_right, high),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn pointer_moved(event: &NSEvent) {
    let Some(window) = MainThreadMarker::new().and_then(|mtm| event.window(mtm)) else {
        return;
    };
    let Some(content) = window.contentView() else {
        return;
    };
    let over_native = content
        .hitTest(event.locationInWindow())
        .is_some_and(|view| drawn_by_gpui(view).is_none());
    if OVER_NATIVE.with(|over| over.replace(over_native)) == over_native {
        return;
    }
    if let Some(gpui_view) = gpui_view_in(content) {
        window.invalidateCursorRectsForView(&gpui_view);
    }
}

/// Keeps a surface's native keyboard focus and its element's focus handle together.
pub(crate) struct Keyboard {
    mark: u64,
    surface: NativeSurface,
    gpui_view: Retained<NSView>,
    _focus_changes: [Subscription; 2],
}

struct Follower {
    mark: u64,
    surface: rc::Weak<Shared>,
    focus: WeakFocusHandle,
}

thread_local! {
    static FOLLOWERS: RefCell<Vec<Follower>> = const { RefCell::new(Vec::new()) };
    static WATCHED: RefCell<Vec<(Weak<NSWindow>, Retained<FirstResponderObserver>)>> =
        const { RefCell::new(Vec::new()) };
    static MARKS: Cell<u64> = const { Cell::new(0) };
    static CLICK_MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    static POINTER_MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    static OVER_NATIVE: Cell<bool> = const { Cell::new(false) };
    static FORWARDING_NATIVE_PRESS: Cell<bool> = const { Cell::new(false) };
    static LAST_DROPPED_KEY_LOG: Cell<Option<Instant>> = const { Cell::new(None) };
    static LAST_RECLAIM_FAIL_LOG: Cell<Option<Instant>> = const { Cell::new(None) };
}

impl Keyboard {
    pub(crate) fn new(
        surface: &NativeSurface,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Self> {
        let gpui_view = window_view(window)?;
        watch_first_responder(&gpui_view, window, cx);
        let mark = MARKS.with(|marks| {
            marks.set(marks.get() + 1);
            marks.get()
        });
        FOLLOWERS.with(|followers| {
            followers.borrow_mut().push(Follower {
                mark,
                surface: Rc::downgrade(&surface.0),
                focus: focus.downgrade(),
            })
        });
        let focus_in = {
            let surface = surface.clone();
            window.on_focus_in(focus, cx, move |_, _| give_keyboard(&surface))
        };
        let focus_out = {
            let (surface, gpui_view) = (surface.clone(), gpui_view.clone());
            window.on_focus_out(focus, cx, move |_, _, _| {
                take_keyboard_back(&surface, &gpui_view)
            })
        };
        if focus.is_focused(window) {
            give_keyboard(surface);
        }
        Some(Self {
            mark,
            surface: surface.clone(),
            gpui_view,
            _focus_changes: [focus_in, focus_out],
        })
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        FOLLOWERS.with(|followers| {
            followers
                .borrow_mut()
                .retain(|follower| follower.mark != self.mark)
        });
        take_keyboard_back(&self.surface, &self.gpui_view);
    }
}

fn give_keyboard(surface: &NativeSurface) {
    let Some(view) = surface.surface().responder() else {
        return;
    };
    if holds_keyboard(&view) {
        return;
    }
    if let Some(window) = view.window() {
        window.makeFirstResponder(Some(&view));
    }
}

fn take_keyboard_back(surface: &NativeSurface, gpui_view: &NSView) {
    let Some(view) = surface.surface().responder() else {
        return;
    };
    if !holds_keyboard(&view) {
        return;
    }
    if let Some(window) = gpui_view.window() {
        window.makeFirstResponder(Some(gpui_view));
    }
}

/// Whether `view` or a view inside it takes the window's key presses.
fn holds_keyboard(view: &NSView) -> bool {
    first_responder(view).is_some_and(|responder| responder.isDescendantOf(view))
}

fn first_responder(view: &NSView) -> Option<Retained<NSView>> {
    view.window()?.firstResponder()?.downcast::<NSView>().ok()
}

/// Hears the window's keyboard move to a native view, which GPUI never sees, and
/// focuses the element that shows it.
fn watch_first_responder(gpui_view: &NSView, window: &mut Window, cx: &mut App) {
    let Some(ns_window) = gpui_view.window() else {
        return;
    };
    let watched = WATCHED.with(|watched| {
        let mut watched = watched.borrow_mut();
        watched.retain(|(window, _)| window.load().is_some());
        watched
            .iter()
            .any(|(window, _)| window.load().as_deref() == Some(&*ns_window))
    });
    if watched {
        return;
    }
    let (changed, mut changes) = mpsc::unbounded();
    let observer = FirstResponderObserver::new(MainThreadMarker::from(gpui_view), changed);
    // SAFETY: `observer` stays alive in `WATCHED` for as long as the window does, and
    // NSWindow's first responder is observable.
    unsafe {
        ns_window.addObserver_forKeyPath_options_context(
            &observer,
            ns_string!("firstResponder"),
            NSKeyValueObservingOptions::empty(),
            std::ptr::null_mut(),
        )
    };
    WATCHED.with(|watched| {
        watched
            .borrow_mut()
            .push((Weak::from_retained(&ns_window), observer))
    });
    window
        .spawn(cx, async move |cx| {
            while changes.next().await.is_some() {
                if cx.update(follow_native_focus).is_err() {
                    break;
                }
            }
        })
        .detach();
}

fn follow_native_focus(window: &mut Window, cx: &mut App) {
    let Some(gpui_view) = window_view(window) else {
        return;
    };
    let Some(responder) = first_responder(&gpui_view) else {
        return;
    };
    if !view_is_visible_in(&responder, &gpui_view) {
        return;
    }
    let focus = FOLLOWERS.with(|followers| {
        followers.borrow().iter().find_map(|follower| {
            let shown = follower.surface.upgrade()?.surface.responder()?;
            (responder.isDescendantOf(&shown) && view_is_visible_in(&shown, &gpui_view))
                .then(|| follower.focus.upgrade())
                .flatten()
        })
    });
    if let Some(focus) = focus.filter(|focus| !focus.is_focused(window)) {
        focus.focus(window, cx);
    }
}

define_class!(
    // SAFETY: a plain NSObject subclass that adds no dealloc and is only used on the
    // main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = mpsc::UnboundedSender<()>]
    struct FirstResponderObserver;

    // SAFETY: every NSObject subclass already conforms to NSObjectProtocol.
    unsafe impl NSObjectProtocol for FirstResponderObserver {}

    impl FirstResponderObserver {
        // SAFETY: the signature matches KVO's `observeValueForKeyPath:ofObject:change:context:`,
        // which fires on the main thread when the window's first responder changes.
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn first_responder_changed(
            &self,
            _key_path: Option<&NSString>,
            _object: Option<&AnyObject>,
            _change: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            _context: *mut c_void,
        ) {
            let _ = self.ivars().unbounded_send(());
        }
    }
);

impl FirstResponderObserver {
    fn new(mtm: MainThreadMarker, changed: mpsc::UnboundedSender<()>) -> Retained<Self> {
        let observer = mtm.alloc::<Self>().set_ivars(changed);
        // SAFETY: NSObject's `init` takes nothing and returns the object it was sent to.
        unsafe { objc2::msg_send![super(observer), init] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_keeps_arrow_function_and_text_edit_keys() {
        let arrow_flags = NSEventModifierFlags::Function | NSEventModifierFlags::NumericPad;
        for key_code in [123, 124, 125, 126] {
            assert!(!forwards_key_equivalent_from_native(
                NSEventModifierFlags::empty(),
                key_code,
                None,
            ));
            assert!(!forwards_key_equivalent_from_native(
                arrow_flags,
                key_code,
                None,
            ));
            assert!(!forwards_key_equivalent_from_native(
                arrow_flags | NSEventModifierFlags::Shift,
                key_code,
                None,
            ));
            assert!(!forwards_key_equivalent_from_native(
                arrow_flags | NSEventModifierFlags::Option,
                key_code,
                None,
            ));
            assert!(!forwards_key_equivalent_from_native(
                arrow_flags | NSEventModifierFlags::Option | NSEventModifierFlags::Shift,
                key_code,
                None,
            ));
            assert!(!forwards_key_equivalent_from_native(
                arrow_flags | NSEventModifierFlags::Command,
                key_code,
                None,
            ));
            assert!(!forwards_key_equivalent_from_native(
                arrow_flags | NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
                key_code,
                None,
            ));
        }

        // Backspace, Home, ForwardDelete, End (bare, Function, and plain Command).
        for key_code in [51, 115, 117, 119] {
            assert!(!forwards_key_equivalent_from_native(
                NSEventModifierFlags::Function,
                key_code,
                None,
            ));
            assert!(!forwards_key_equivalent_from_native(
                NSEventModifierFlags::Command,
                key_code,
                None,
            ));
            assert!(!forwards_key_equivalent_from_native(
                NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
                key_code,
                None,
            ));
        }

        // Standard macOS Edit chords stay with the native view (layout-independent).
        for (key_code, ch) in [(8, "c"), (34, "c"), (9, "v"), (7, "x"), (0, "a"), (6, "z")] {
            assert!(!forwards_key_equivalent_from_native(
                NSEventModifierFlags::Command,
                key_code,
                Some(ch),
            ));
        }
        assert!(!forwards_key_equivalent_from_native(
            NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
            6,
            Some("Z"),
        ));

        // Function keys other than F6 (e.g. F5, Option+F6) stay with the native view.
        assert!(!forwards_key_equivalent_from_native(
            NSEventModifierFlags::Function,
            96,
            None,
        ));
        assert!(!forwards_key_equivalent_from_native(
            NSEventModifierFlags::Function | NSEventModifierFlags::Shift,
            96,
            None,
        ));
        assert!(!forwards_key_equivalent_from_native(
            NSEventModifierFlags::Function | NSEventModifierFlags::Option,
            F6_KEY,
            None,
        ));
    }

    #[test]
    fn app_shortcut_chords_still_forward_from_native() {
        let arrow_flags = NSEventModifierFlags::Function | NSEventModifierFlags::NumericPad;
        // Cmd+Option+Arrow (pane focus) and Cmd+Ctrl+Arrow (pane resize).
        for key_code in [123, 124, 125, 126] {
            assert!(forwards_key_equivalent_from_native(
                arrow_flags | NSEventModifierFlags::Command | NSEventModifierFlags::Option,
                key_code,
                None,
            ));
            assert!(forwards_key_equivalent_from_native(
                arrow_flags | NSEventModifierFlags::Command | NSEventModifierFlags::Control,
                key_code,
                None,
            ));
        }

        // F6 and Shift+F6 (window.nextArea / window.previousArea).
        assert!(forwards_key_equivalent_from_native(
            NSEventModifierFlags::Function,
            F6_KEY,
            None,
        ));
        assert!(forwards_key_equivalent_from_native(
            NSEventModifierFlags::Function | NSEventModifierFlags::Shift,
            F6_KEY,
            None,
        ));

        // Cmd+K, Cmd+Shift+P, Cmd+Shift+X, Cmd+1, Ctrl+Tab, Ctrl+`.
        assert!(forwards_key_equivalent_from_native(
            NSEventModifierFlags::Command,
            40,
            Some("k"),
        ));
        assert!(forwards_key_equivalent_from_native(
            NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
            35,
            Some("P"),
        ));
        assert!(forwards_key_equivalent_from_native(
            NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
            7,
            Some("X"),
        ));
        assert!(forwards_key_equivalent_from_native(
            NSEventModifierFlags::Command,
            18,
            Some("1"),
        ));
        assert!(forwards_key_equivalent_from_native(
            NSEventModifierFlags::Control,
            48,
            Some("\t"),
        ));
        assert!(forwards_key_equivalent_from_native(
            NSEventModifierFlags::Control,
            50,
            Some("`"),
        ));
    }
}
