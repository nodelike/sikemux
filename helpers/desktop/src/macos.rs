use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use image::GenericImageView;
use objc2::msg_send;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSData, NSRect, NSString};
use serde_json::{json, Value};

use crate::macos_observer::{
    fetch_element_attrs, AxObserverRegistry, AxPrefetchPool, PrefetchedAxAttrs, RetainedAxRef,
    SnapshotCacheKey, AX_PREFETCH_MIN_SIBLINGS,
};
use crate::macos_virtual_display::{
    virtual_display_available, FrameApplyOutcome, VirtualDisplayManager,
};
use crate::macos_vision::{
    dynamic_image_to_cgimage, recognize_text_from_cgimage, CachedEncodedScreenshot,
    CaptureCoordinator, EncodedCacheKey, DEFAULT_CAPTURE_MAX_DIM,
};
use crate::preflight::{
    evaluate_focus_preflight, evaluate_pointer_preflight, FocusOwnerResult, FocusPreflightInput,
    HitTestResult, LiveWindowState, OcclusionResult, PointerPreflightInput, PreflightCheck,
    PreflightProbe, PreflightReport, PreflightStatus, DEFAULT_BOUNDS_TOLERANCE_PX,
};
use crate::protocol::{
    truncate_text, ActRequest, AppInfo, AxNode, Capabilities, ClipboardWriteRequest, Delivery,
    HelperError, HelperResult, IsolatedRequest, LaunchRequest, OcrOutput, OcrRequest, Permissions,
    Rect, ScreenshotOutput, ScreenshotRequest, StateRequest, TreeSnapshot, WaitRequest, WindowInfo,
    DEFAULT_DEADLINE_MS, DEFAULT_MAX_DEPTH, DEFAULT_MAX_NODES, MAX_LABEL_CHARS, MAX_TEXT_BYTES,
};
use crate::state::{
    process_screenshot, AbortSignal, AbortToken, HeldInput, HeldInputs, HumanActivitySnapshot,
};

const ON_SCREEN_ONLY: u32 = 1 << 0;
const OPTION_INCLUDING_WINDOW: u32 = 1 << 3;
const EXCLUDE_DESKTOP: u32 = 1 << 4;
const AX_POINT: u32 = 1;
const AX_SIZE: u32 = 2;
const AX_CF_RANGE: u32 = 4;
const AX_MESSAGING_TIMEOUT_SECS: f32 = 0.15;
const AX_WAKE_POLL_SLICE: Duration = Duration::from_millis(50);
const AX_WAKE_MAX_WAIT: Duration = Duration::from_millis(500);
const ACTIVATE_WAIT_TIMEOUT: Duration = Duration::from_millis(1500);
const ACTIVATE_AX_POLL_TIMEOUT: Duration = Duration::from_millis(150);
const TEXT_VERIFY_TIMEOUT: Duration = Duration::from_millis(140);
const CLIPBOARD_RESTORE_DELAY: Duration = Duration::from_millis(250);
const MAX_CACHED_GENS_PER_WINDOW: usize = 3;
const MAX_CACHED_WINDOWS: usize = 16;
const MAX_PROBED_PROCS: usize = 256;
const MAX_PASTE_IMAGE_BYTES: u64 = 50 * 1024 * 1024;
const HUMAN_MOUSE_YIELD_PX: f64 = 40.0;
const MACOS_ACCESSIBILITY_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
const MACOS_SCREEN_RECORDING_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
const MACOS_INPUT_MONITORING_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent";
const SKIP_AX_PROMPT_ENV: &str = "SIKEMUX_DESKTOP_SKIP_AX_PROMPT";

const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
const K_CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
const K_CG_EVENT_LEFT_MOUSE_DRAGGED: u32 = 6;
const K_CG_EVENT_FLAGS_CHANGED: u32 = 12;
const K_CG_EVENT_SOURCE_STATE_PRIVATE: i32 = -1;
const K_CG_MOUSE_EVENT_CLICK_STATE: u32 = 1;
const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;
const K_CG_EVENT_TARGET_WINDOW_ID: u32 = 51;
const K_CG_EVENT_WINDOW_UNDER_MOUSE_POINTER: u32 = 91;
const K_CG_EVENT_WINDOW_UNDER_MOUSE_POINTER_THAT_CAN_HANDLE: u32 = 92;
const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_SCROLL_UNIT_PIXEL: u32 = 0;
const SYNTHETIC_TAG: i64 = 0x5349_4B45; // "SIKE"

const K_CG_FLAG_SHIFT: u64 = 0x0002_0000;
const K_CG_FLAG_CONTROL: u64 = 0x0004_0000;
const K_CG_FLAG_ALTERNATE: u64 = 0x0008_0000;
const K_CG_FLAG_COMMAND: u64 = 0x0010_0000;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CFRange {
    location: isize,
    length: isize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct ProcessSerialNumber {
    high_long_of_psn: u32,
    low_long_of_psn: u32,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGPreflightListenEventAccess() -> bool;
    fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGGetActiveDisplayList(max_displays: u32, active: *mut u32, count: *mut u32) -> i32;
    fn CGEventSourceCreate(state_id: i32) -> *mut c_void;
    fn CGEventCreate(source: *mut c_void) -> *mut c_void;
    fn CGEventSetType(event: *mut c_void, event_type: u32);
    fn CGEventGetLocation(event: *mut c_void) -> CGPoint;
    fn CGWarpMouseCursorPosition(new_cursor_position: CGPoint) -> i32;
    fn CGAssociateMouseAndMouseCursorPosition(connected: u8) -> i32;
    fn CGEventCreateMouseEvent(
        source: *mut c_void,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> *mut c_void;
    fn CGEventCreateKeyboardEvent(
        source: *mut c_void,
        virtual_key: u16,
        key_down: bool,
    ) -> *mut c_void;
    fn CGEventCreateScrollWheelEvent2(
        source: *mut c_void,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> *mut c_void;
    fn CGEventKeyboardSetUnicodeString(
        event: *mut c_void,
        string_length: usize,
        unicode_string: *const u16,
    );
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
    fn CGEventPost(tap: u32, event: *mut c_void);
    fn CGEventPostToPid(pid: i32, event: *mut c_void);
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    #[cfg(not(test))]
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementCopyElementAtPosition(
        application: CFTypeRef,
        x: f32,
        y: f32,
        element: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementGetPid(element: CFTypeRef, pid: *mut i32) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(
        element: CFTypeRef,
        attributes: CFArrayRef,
        options: u32,
        values: *mut CFArrayRef,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: CFTypeRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> i32;
    fn AXUIElementPerformAction(element: CFTypeRef, action: CFStringRef) -> i32;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> i32;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> u8;
    fn AXValueCreate(kind: u32, value_ptr: *const c_void) -> CFTypeRef;
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    fn NSApplicationLoad() -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFRetain(cf: *const c_void) -> *const c_void;
    fn CFRelease(cf: *const c_void);
    fn CFDataCreate(allocator: *const c_void, bytes: *const u8, length: isize) -> *const c_void;
    fn CFDataCreateMutable(allocator: *const c_void, capacity: isize) -> *mut c_void;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFDataGetLength(data: *const c_void) -> isize;
}

#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    fn CGImageSourceCreateWithData(data: *const c_void, options: CFDictionaryRef) -> *const c_void;
    fn CGImageSourceCreateImageAtIndex(
        isrc: *const c_void,
        index: usize,
        options: CFDictionaryRef,
    ) -> *const CGImage;
    fn CGImageDestinationCreateWithData(
        data: *mut c_void,
        uti: CFStringRef,
        count: usize,
        options: CFDictionaryRef,
    ) -> *const c_void;
    fn CGImageDestinationAddImage(
        idst: *const c_void,
        image: *const CGImage,
        properties: CFDictionaryRef,
    );
    fn CGImageDestinationFinalize(idst: *const c_void) -> bool;
}

extern "C" {
    fn proc_pidinfo(
        pid: libc::c_int,
        flavor: libc::c_int,
        arg: u64,
        buffer: *mut c_void,
        buffersize: libc::c_int,
    ) -> libc::c_int;
}

#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecCodeCopyGuestWithAttributes(
        host: *const c_void,
        attributes: CFDictionaryRef,
        flags: u32,
        guest: *mut *const c_void,
    ) -> i32;
    fn SecCodeCopyStaticCode(
        code: *const c_void,
        flags: u32,
        static_code: *mut *const c_void,
    ) -> i32;
    fn SecCodeCopyDesignatedRequirement(
        code: *const c_void,
        flags: u32,
        requirement: *mut *const c_void,
    ) -> i32;
    fn SecRequirementCopyString(
        requirement: *const c_void,
        flags: u32,
        text: *mut CFStringRef,
    ) -> i32;
}

type CGEventSetWindowLocationFn = unsafe extern "C" fn(*mut c_void, CGPoint);
type SlEventPostToPidFn = unsafe extern "C" fn(i32, *mut c_void);
type SlpsPostEventRecordToFn = unsafe extern "C" fn(*const ProcessSerialNumber, *const u8) -> i32;
type GetProcessForPidFn = unsafe extern "C" fn(i32, *mut ProcessSerialNumber) -> i32;
type GetFrontProcessFn = unsafe extern "C" fn(*mut ProcessSerialNumber) -> i16;
type GetProcessPidFn = unsafe extern "C" fn(*const ProcessSerialNumber, *mut i32) -> i32;

struct SkyLight {
    set_window_location: Option<CGEventSetWindowLocationFn>,
    post_to_pid: Option<SlEventPostToPidFn>,
    post_event_record_to: Option<SlpsPostEventRecordToFn>,
    get_process_for_pid: Option<GetProcessForPidFn>,
    get_front_process: Option<GetFrontProcessFn>,
    get_process_pid: Option<GetProcessPidFn>,
}

fn skylight() -> &'static SkyLight {
    static SKYLIGHT: OnceLock<SkyLight> = OnceLock::new();
    SKYLIGHT.get_or_init(|| {
        let sl_path = c"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight";
        let as_path =
            c"/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices";
        // SAFETY: dlopen of system frameworks by absolute path with RTLD_LAZY.
        let sl = unsafe { libc::dlopen(sl_path.as_ptr(), libc::RTLD_LAZY) };
        // SAFETY: dlopen of ApplicationServices by absolute path.
        let app_svc = unsafe { libc::dlopen(as_path.as_ptr(), libc::RTLD_LAZY) };

        let lookup = |handle: *mut c_void, sym: *const c_char| -> *mut c_void {
            if handle.is_null() {
                std::ptr::null_mut()
            } else {
                // SAFETY: handle is non-null from dlopen and sym is a NUL-terminated static CStr.
                unsafe { libc::dlsym(handle, sym) }
            }
        };

        let loc = lookup(sl, c"CGEventSetWindowLocation".as_ptr());
        let post_pid = lookup(sl, c"SLEventPostToPid".as_ptr());
        let slps = lookup(sl, c"SLPSPostEventRecordTo".as_ptr());
        let psn = lookup(app_svc, c"GetProcessForPID".as_ptr());
        let front_psn = lookup(app_svc, c"GetFrontProcess".as_ptr());
        let psn_pid = lookup(app_svc, c"GetProcessPID".as_ptr());

        SkyLight {
            set_window_location: (!loc.is_null()).then(|| {
                // SAFETY: symbol resolved from SkyLight matches CGEventSetWindowLocation signature.
                unsafe { std::mem::transmute::<*mut c_void, CGEventSetWindowLocationFn>(loc) }
            }),
            post_to_pid: (!post_pid.is_null()).then(|| {
                // SAFETY: symbol resolved from SkyLight matches SLEventPostToPid signature.
                unsafe { std::mem::transmute::<*mut c_void, SlEventPostToPidFn>(post_pid) }
            }),
            post_event_record_to: (!slps.is_null()).then(|| {
                // SAFETY: symbol resolved from SkyLight matches SLPSPostEventRecordTo signature.
                unsafe { std::mem::transmute::<*mut c_void, SlpsPostEventRecordToFn>(slps) }
            }),
            get_process_for_pid: (!psn.is_null()).then(|| {
                // SAFETY: symbol resolved from ApplicationServices matches GetProcessForPID.
                unsafe { std::mem::transmute::<*mut c_void, GetProcessForPidFn>(psn) }
            }),
            get_front_process: (!front_psn.is_null()).then(|| {
                // SAFETY: symbol resolved from ApplicationServices matches GetFrontProcess.
                unsafe { std::mem::transmute::<*mut c_void, GetFrontProcessFn>(front_psn) }
            }),
            get_process_pid: (!psn_pid.is_null()).then(|| {
                // SAFETY: symbol resolved from ApplicationServices matches GetProcessPID.
                unsafe { std::mem::transmute::<*mut c_void, GetProcessPidFn>(psn_pid) }
            }),
        }
    })
}

struct RetainedAxElement(CFTypeRef);

// SAFETY: macOS AXUIElementRef handles are thread-safe opaque CoreFoundation objects.
unsafe impl Send for RetainedAxElement {}
// SAFETY: macOS AXUIElementRef handles are thread-safe opaque CoreFoundation objects.
unsafe impl Sync for RetainedAxElement {}

impl RetainedAxElement {
    fn retain_from(cf: &CFType) -> Option<Self> {
        let raw = cf.as_CFTypeRef();
        if raw.is_null() {
            return None;
        }
        // SAFETY: raw is a valid non-null CFTypeRef; CFRetain increments its retain count.
        let retained = unsafe { CFRetain(raw) };
        if retained.is_null() {
            None
        } else {
            Some(Self(retained))
        }
    }

    fn as_cftype(&self) -> CFType {
        // SAFETY: self.0 is a live retained CFTypeRef; wrap_under_get_rule retains for the returned CFType.
        unsafe { CFType::wrap_under_get_rule(self.0) }
    }
}

impl Drop for RetainedAxElement {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: self.0 was retained in retain_from and is released exactly once on drop.
            unsafe { CFRelease(self.0) };
        }
    }
}

type WindowGenCache = VecDeque<(u64, HashMap<u32, RetainedAxElement>)>;

#[derive(Default)]
struct AxElementCache {
    by_window: HashMap<u64, WindowGenCache>,
    window_order: VecDeque<u64>,
}

impl AxElementCache {
    fn insert(&mut self, window_id: u64, gen: u64, handles: HashMap<u32, RetainedAxElement>) {
        if handles.is_empty() {
            return;
        }
        if let Some(pos) = self.window_order.iter().position(|&id| id == window_id) {
            self.window_order.remove(pos);
        }
        self.window_order.push_back(window_id);
        while self.window_order.len() > MAX_CACHED_WINDOWS {
            if let Some(evicted) = self.window_order.pop_front() {
                self.by_window.remove(&evicted);
            }
        }
        let gens = self.by_window.entry(window_id).or_default();
        gens.push_back((gen, handles));
        while gens.len() > MAX_CACHED_GENS_PER_WINDOW {
            gens.pop_front();
        }
    }

    fn get(&self, window_id: u64, gen: u64, node_id: u32) -> Option<CFType> {
        let gens = self.by_window.get(&window_id)?;
        let (_, map) = gens.iter().rev().find(|(g, _)| *g == gen)?;
        map.get(&node_id).map(RetainedAxElement::as_cftype)
    }

    fn clear(&mut self) {
        self.by_window.clear();
        self.window_order.clear();
    }
}

#[derive(Clone, Debug)]
pub struct SavedFocus {
    prev_pid: Option<u32>,
    prev_cursor: Option<CGPoint>,
    elevated_foreground: bool,
    human_start: HumanActivitySnapshot,
    last_agent_cursor: Option<CGPoint>,
}

#[derive(Clone)]
struct ClipboardItemSnapshot {
    entries: Vec<(String, Vec<u8>)>,
}

#[derive(Clone)]
struct ClipboardSnapshot {
    items: Vec<ClipboardItemSnapshot>,
}

struct PendingClipboardRestore {
    snapshot: ClipboardSnapshot,
    expected_change_count: isize,
    gen: u64,
}

pub struct Backend {
    abort: AbortSignal,
    shutdown_started: AtomicBool,
    next_state_gen: AtomicU64,
    element_cache: Mutex<AxElementCache>,
    probed_ax_procs: Mutex<HashSet<(u32, u64, u64)>>,
    saved_focus: Mutex<Option<SavedFocus>>,
    lease_epoch: AtomicU64,
    clipboard_restore: Arc<Mutex<Option<PendingClipboardRestore>>>,
    clipboard_gen: AtomicU64,
    prefetch_pool: AxPrefetchPool,
    observer_registry: AxObserverRegistry,
    virtual_displays: VirtualDisplayManager,
    capture: CaptureCoordinator,
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Backend {
    pub fn new(abort: AbortSignal) -> Self {
        // SAFETY: ensures AppKit is linked and initialized for NSWorkspace/NSScreen/NSRunningApplication.
        let _ = unsafe { NSApplicationLoad() };
        // SAFETY: sets global default AX messaging timeout so hung child elements cannot stall 6s.
        unsafe {
            let sys = AXUIElementCreateSystemWide();
            if !sys.is_null() {
                AXUIElementSetMessagingTimeout(sys, AX_MESSAGING_TIMEOUT_SECS);
                CFRelease(sys);
            }
        }
        Self {
            abort,
            shutdown_started: AtomicBool::new(false),
            next_state_gen: AtomicU64::new(0),
            element_cache: Mutex::new(AxElementCache::default()),
            probed_ax_procs: Mutex::new(HashSet::new()),
            saved_focus: Mutex::new(None),
            lease_epoch: AtomicU64::new(0),
            clipboard_restore: Arc::new(Mutex::new(None)),
            clipboard_gen: AtomicU64::new(0),
            prefetch_pool: AxPrefetchPool::new(),
            observer_registry: AxObserverRegistry::default(),
            virtual_displays: VirtualDisplayManager::default(),
            capture: CaptureCoordinator::default(),
        }
    }

    pub fn shutdown(&self) {
        if self.shutdown_started.swap(true, Ordering::AcqRel) {
            return;
        }
        // Bump escape generation quietly without spawning the escape hook thread.
        self.abort.bump_escape_gen_quiet();
        self.virtual_displays.shutdown(
            |wid| self.lookup_window_by_id(wid),
            set_window_frame_for_virtual_display,
        );
        self.observer_registry.shutdown();
        self.prefetch_pool.shutdown();
        if let Ok(mut cache) = self.element_cache.lock() {
            cache.clear();
        }
    }

    /// Non-blocking best-effort virtual-display restore safe to run from a panic hook.
    pub fn panic_restore_virtual_displays(&self) {
        self.abort.bump_escape_gen_quiet();
        self.virtual_displays.try_restore_all_windows_nonblocking(
            |wid| self.lookup_window_by_id(wid),
            set_window_frame_for_virtual_display,
        );
    }

    pub fn restore_all_virtual_display_windows(&self) {
        let _ = self.virtual_displays.restore_all_windows(
            &|wid| self.lookup_window_by_id(wid),
            &set_window_frame_for_virtual_display,
        );
    }

    pub fn restore_virtual_display_lease_windows_for_epoch(&self, epoch: u64) {
        self.virtual_displays.restore_lease_windows(
            &|wid| self.lookup_window_by_id(wid),
            &set_window_frame_for_virtual_display,
            &|| self.lease_epoch.load(Ordering::SeqCst) == epoch,
        );
    }

    pub fn current_lease_epoch(&self) -> u64 {
        self.lease_epoch.load(Ordering::SeqCst)
    }

    pub fn on_all_leases_drained(&self, epoch: u64) {
        if self.lease_epoch.load(Ordering::SeqCst) != epoch {
            return;
        }
        self.restore_virtual_display_lease_windows_for_epoch(epoch);
        self.observer_registry.clear_all();
    }

    pub fn set_excluded_windows(&self, window_ids: Vec<u64>) {
        self.capture.set_excluded_windows(window_ids);
    }

    pub fn on_lease_start(&self) {
        self.lease_epoch.fetch_add(1, Ordering::SeqCst);
        let prev_pid = frontmost_application_pid();
        let prev_cursor = current_mouse_location();
        let human_start = self
            .abort
            .begin_human_watch(prev_cursor.map(|p| (p.x, p.y)));
        if let Ok(mut guard) = self.saved_focus.lock() {
            *guard = Some(SavedFocus {
                prev_pid,
                prev_cursor,
                elevated_foreground: false,
                human_start,
                last_agent_cursor: None,
            });
        }
    }

    /// Takes the pending focus-restore state synchronously on the main loop during `lease_end`
    /// before replying `released: true`, tagged with `lease_epoch` so a subsequent `lease_start`
    /// cancels any in-flight background restore.
    pub fn take_lease_restore(&self) -> Option<(u64, SavedFocus)> {
        let epoch = self.lease_epoch.load(Ordering::SeqCst);
        let saved = self
            .saved_focus
            .lock()
            .ok()
            .and_then(|mut guard| guard.take())?;
        if !saved.elevated_foreground {
            return None;
        }
        Some((epoch, saved))
    }

    pub fn finish_lease_restore(&self, epoch: u64, saved: SavedFocus) {
        if self.lease_epoch.load(Ordering::SeqCst) != epoch {
            return;
        }
        if self.abort.human_intervened(saved.human_start) {
            return;
        }
        if let (Some(cur), Some(anchor)) = (
            current_mouse_location(),
            saved.last_agent_cursor.or(saved.prev_cursor),
        ) {
            if (cur.x - anchor.x).hypot(cur.y - anchor.y) > HUMAN_MOUSE_YIELD_PX {
                return;
            }
        }
        if self.lease_epoch.load(Ordering::SeqCst) != epoch {
            return;
        }
        if let Some(prev_pid) = saved.prev_pid {
            if frontmost_application_pid() != Some(prev_pid) {
                let _ = activate_pid_restore(prev_pid);
            }
        }
        if self.lease_epoch.load(Ordering::SeqCst) != epoch {
            return;
        }
        if let Some(prev_cursor) = saved.prev_cursor {
            // SAFETY: restoring cursor position after agent foreground elevation without SkyLight defocus.
            unsafe {
                let _ = CGWarpMouseCursorPosition(prev_cursor);
                let _ = CGAssociateMouseAndMouseCursorPosition(1);
            }
        }
    }

    fn note_foreground_elevation(&self) {
        if let Ok(mut guard) = self.saved_focus.lock() {
            if let Some(saved) = guard.as_mut() {
                saved.elevated_foreground = true;
            }
        }
    }

    fn note_agent_cursor(&self, x: f64, y: f64) {
        self.abort.set_human_mouse_anchor((x, y));
        if let Ok(mut guard) = self.saved_focus.lock() {
            if let Some(saved) = guard.as_mut() {
                saved.last_agent_cursor = Some(CGPoint { x, y });
            }
        }
    }

    pub fn capabilities(&self) -> HelperResult<Capabilities> {
        // SAFETY: read-only TCC preflight checks; never prompt the user.
        let accessibility = unsafe { AXIsProcessTrusted() };
        // SAFETY: read-only TCC preflight check.
        let screen_recording = unsafe { CGPreflightScreenCaptureAccess() };
        // SAFETY: read-only TCC preflight check.
        let input_monitoring = unsafe { CGPreflightListenEventAccess() };
        let session_locked = is_session_locked();
        // SAFETY: IsSecureEventInputEnabled takes no arguments.
        let secure_input = unsafe { IsSecureEventInputEnabled() != 0 };

        let mut missing_steps = Vec::new();
        if !accessibility || !screen_recording || !input_monitoring {
            let sig = parent_signature_kind();
            if !accessibility {
                missing_steps.push(missing_accessibility_step_for(sig));
            }
            if !screen_recording {
                missing_steps.push(missing_screen_recording_step_for(sig));
            }
            if !input_monitoring {
                missing_steps.push(missing_input_monitoring_step_for(sig));
            }
        }

        let vd_avail = virtual_display_available();
        Ok(Capabilities {
            os: "macos".into(),
            arch: std::env::consts::ARCH.into(),
            backend: "ax+vision+screencapturekit+cgevent".into(),
            display_server: Some("quartz".into()),
            permissions: Permissions {
                accessibility,
                screen_recording,
                input_monitoring,
                missing_steps,
            },
            session_locked,
            secure_input,
            background_ax: accessibility,
            background_input: accessibility,
            isolated_desktop: vd_avail,
            kill_switch: if input_monitoring {
                "cg_event_tap_listen_only".into()
            } else {
                "cancel_rpc_only".into()
            },
            isolated_backends: if vd_avail {
                vec!["cg_virtual_display".into()]
            } else {
                Vec::new()
            },
        })
    }

    pub fn list_apps(&self) -> HelperResult<Vec<AppInfo>> {
        let live_front = frontmost_application_pid();
        let mut out = Vec::new();
        autoreleasepool(|_| {
            let Some(ws_cls) = AnyClass::get(c"NSWorkspace") else {
                return;
            };
            // SAFETY: NSWorkspace.sharedWorkspace.runningApplications returns a valid NSArray.
            unsafe {
                let ws: Retained<AnyObject> = msg_send![ws_cls, sharedWorkspace];
                let apps: Retained<AnyObject> = msg_send![&*ws, runningApplications];
                let count: usize = msg_send![&*apps, count];
                for i in 0..count {
                    let app: Retained<AnyObject> = msg_send![&*apps, objectAtIndex: i];
                    // activationPolicy: 0 = Regular, 1 = Accessory, 2 = Prohibited
                    let policy: isize = msg_send![&*app, activationPolicy];
                    if policy > 1 {
                        continue;
                    }
                    let pid: i32 = msg_send![&*app, processIdentifier];
                    if pid <= 0 {
                        continue;
                    }
                    let name: Option<Retained<NSString>> = msg_send![&*app, localizedName];
                    let bundle: Option<Retained<NSString>> = msg_send![&*app, bundleIdentifier];
                    let exe_url: Option<Retained<AnyObject>> = msg_send![&*app, executableURL];
                    let executable = exe_url.and_then(|url| {
                        let path: Option<Retained<NSString>> = msg_send![&*url, path];
                        path.map(|s| s.to_string())
                    });
                    let ns_is_active: bool = msg_send![&*app, isActive];
                    let hidden: bool = msg_send![&*app, isHidden];
                    out.push(AppInfo {
                        pid: pid as u32,
                        name: name
                            .map(|s| strip_bidi_controls(&s.to_string()))
                            .unwrap_or_default(),
                        bundle_id: bundle.map(|s| s.to_string()),
                        executable,
                        frontmost: ns_is_active,
                        hidden,
                    });
                }
            }
        });
        apply_live_frontmost_to_apps(&mut out, live_front);
        Ok(out)
    }

    pub fn lookup_window_by_id(&self, window_id: u64) -> Option<WindowInfo> {
        let wid_u32 = u32::try_from(window_id).ok()?;
        // SAFETY: O(1) CoreGraphics lookup for a single window ID.
        let list = unsafe { CGWindowListCopyWindowInfo(OPTION_INCLUDING_WINDOW, wid_u32) };
        if list.is_null() {
            return None;
        }
        // SAFETY: list is a non-null retained CFArray returned by CGWindowListCopyWindowInfo.
        let list: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(list) };
        let item = list.get(0)?;
        // SAFETY: element 0 of CGWindowListCopyWindowInfo is a CFDictionary.
        let info: CFDictionary<CFString, CFType> =
            unsafe { CFDictionary::wrap_under_get_rule(item.as_CFTypeRef() as CFDictionaryRef) };
        let own_pid = std::process::id();
        let on_current_space = is_window_on_current_space(wid_u32);
        let (primary_scale, screens) = snapshot_screen_scales();
        let parsed = parse_cg_window_info(
            &info,
            own_pid,
            on_current_space,
            app_info_for_pid,
            primary_scale,
            &screens,
            true,
        )?;
        Some(parsed)
    }

    pub fn list_windows(
        &self,
        filter_pid: Option<u32>,
        filter_app: Option<&str>,
    ) -> HelperResult<Vec<WindowInfo>> {
        let apps = self.list_apps()?;
        let by_pid: HashMap<u32, &AppInfo> = apps.iter().map(|a| (a.pid, a)).collect();

        let on_screen_ids = on_screen_window_ids();
        let (primary_scale, screens) = snapshot_screen_scales();
        // SAFETY: CGWindowListCopyWindowInfo returns a retained CFArray or null.
        let list = unsafe { CGWindowListCopyWindowInfo(EXCLUDE_DESKTOP, 0) };
        if list.is_null() {
            return Ok(Vec::new());
        }
        // SAFETY: list is non-null retained CFArray from CGWindowListCopyWindowInfo.
        let list: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(list) };
        let own_pid = std::process::id();
        let needle = filter_app.map(|q| strip_bidi_controls(q).to_lowercase());

        let mut on_space_windows = Vec::new();
        let mut off_space_windows = Vec::new();
        for item in list.iter() {
            // SAFETY: each element in CGWindowListCopyWindowInfo array is a CFDictionary.
            let info: CFDictionary<CFString, CFType> = unsafe {
                CFDictionary::wrap_under_get_rule(item.as_CFTypeRef() as CFDictionaryRef)
            };
            let window_id = info
                .find(CFString::from_static_string("kCGWindowNumber"))
                .and_then(|v| v.downcast::<CFNumber>())
                .and_then(|n| n.to_f64())
                .map(|v| v as u64);
            let Some(window_id) = window_id else {
                continue;
            };
            let on_current_space = on_screen_ids.contains(&window_id);
            let Some(win) = parse_cg_window_info(
                &info,
                own_pid,
                on_current_space,
                |pid| by_pid.get(&pid).copied().cloned(),
                primary_scale,
                &screens,
                false,
            ) else {
                continue;
            };

            if let Some(fp) = filter_pid {
                if win.pid != fp {
                    continue;
                }
            }
            if let Some(ref q) = needle {
                if !matches_app_filter(&win.app, win.bundle_id.as_deref(), q) {
                    continue;
                }
            }

            if win.on_current_space {
                on_space_windows.push(win);
            } else {
                off_space_windows.push(win);
            }
        }
        on_space_windows.extend(off_space_windows);
        Ok(on_space_windows)
    }

    pub fn read_state(&self, req: &StateRequest) -> HelperResult<TreeSnapshot> {
        if is_session_locked() {
            return Err(HelperError::session_locked());
        }
        // SAFETY: read-only TCC preflight check.
        if !unsafe { AXIsProcessTrusted() } {
            return Err(missing_accessibility_error());
        }
        let window = self.resolve_window(req.window_id, req.pid)?;
        let started = Instant::now();
        let max_nodes = req.max_nodes.unwrap_or(DEFAULT_MAX_NODES).clamp(16, 4000);
        let max_depth = req.max_depth.unwrap_or(DEFAULT_MAX_DEPTH).clamp(2, 64);

        let cache_key = SnapshotCacheKey {
            pid: window.pid,
            window_id: window.window_id,
            include_menus: req.include_menus,
            max_nodes,
            max_depth,
        };
        let obs_state = self
            .observer_registry
            .ensure_observing(window.pid, window.window_id);
        if let Some(ref state) = obs_state {
            if let Some(cached) = self.observer_registry.get_fresh_snapshot(
                &cache_key,
                state,
                window.bounds,
                &window.title,
                window.on_current_space,
            ) {
                return Ok(cached);
            }
        }
        let seq_before = obs_state.as_ref().map(|s| s.mutation_seq());

        // SAFETY: AXUIElementCreateApplication returns a retained AXUIElementRef.
        let app_el = unsafe { AXUIElementCreateApplication(window.pid as i32) };
        if app_el.is_null() {
            return Err(HelperError::not_found(format!(
                "could not open AX application handle for pid {}",
                window.pid
            )));
        }
        // SAFETY: app_el is retained and owned by CFType wrapper.
        let app_el = unsafe { CFType::wrap_under_create_rule(app_el) };
        // SAFETY: sets per-IPC messaging timeout on app_el.
        unsafe { AXUIElementSetMessagingTimeout(app_el.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS) };

        let deadline = Instant::now()
            + Duration::from_millis(
                req.deadline_ms
                    .unwrap_or(DEFAULT_DEADLINE_MS)
                    .clamp(100, 5000),
            );

        let batch_attrs = build_batch_attr_array();
        let root_el = find_ax_window_with_recovery(&app_el, &window)
            .ok_or_else(|| window_ax_missing_error(&window))?;

        let mut walker = self.walk_window_tree(
            &app_el,
            &root_el,
            &window,
            max_nodes,
            max_depth,
            deadline,
            req.include_menus,
            &batch_attrs,
        );

        // Dynamic Electron/Chromium/Gecko AX wake-up: if the tree looks nearly empty and
        // this (pid, proc_start_time) has not been probed yet, enable manual/enhanced AX
        // and poll in 50ms slices up to 500ms without ever toggling it back off.
        if walker.interactive_count < 6 && self.mark_proc_unprobed(window.pid) {
            let mut enhanced_enabled = false;
            let manual_ok = set_app_ax_bool(&app_el, "AXManualAccessibility");
            if !manual_ok {
                enhanced_enabled = set_app_ax_bool(&app_el, "AXEnhancedUserInterface");
            }
            let wake_deadline = (Instant::now() + AX_WAKE_MAX_WAIT).min(deadline);
            let mut slice_idx = 0u32;
            while Instant::now() < wake_deadline && walker.interactive_count < 6 {
                std::thread::sleep(AX_WAKE_POLL_SLICE);
                slice_idx += 1;
                if slice_idx == 1 && !enhanced_enabled {
                    enhanced_enabled = set_app_ax_bool(&app_el, "AXEnhancedUserInterface");
                }
                if let Some(fresh_root) = find_ax_window(&app_el, &window) {
                    let candidate = self.walk_window_tree(
                        &app_el,
                        &fresh_root,
                        &window,
                        max_nodes,
                        max_depth,
                        deadline,
                        req.include_menus,
                        &batch_attrs,
                    );
                    if candidate.interactive_count > walker.interactive_count
                        || candidate.nodes.len() > walker.nodes.len()
                    {
                        walker = candidate;
                    }
                }
            }
        }

        let helper_gen = self.next_state_gen.fetch_add(1, Ordering::Relaxed) + 1;
        if let Ok(mut cache) = self.element_cache.lock() {
            cache.insert(window.window_id, helper_gen, walker.handles);
        }

        let snapshot = TreeSnapshot {
            window,
            nodes: walker.nodes,
            truncated: walker.truncated,
            truncation_reason: walker.truncation_reason,
            elapsed_ms: started.elapsed().as_millis() as u64,
            helper_gen: Some(helper_gen),
        };
        if let (Some(ref state), Some(seq)) = (&obs_state, seq_before) {
            self.observer_registry
                .store_snapshot(cache_key, state, seq, &snapshot);
        }
        Ok(snapshot)
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_window_tree<'a>(
        &'a self,
        app_el: &CFType,
        root_el: &CFType,
        window: &WindowInfo,
        max_nodes: usize,
        max_depth: usize,
        deadline: Instant,
        include_menus: bool,
        batch_attrs: &'a CFArray<CFString>,
    ) -> AxWalker<'a> {
        let mut walker = AxWalker {
            nodes: Vec::with_capacity(max_nodes.min(512)),
            handles: HashMap::with_capacity(max_nodes.min(256)),
            next_id: 1,
            interactive_count: 0,
            max_nodes,
            max_depth,
            deadline,
            viewport: window.bounds,
            text_bytes: 0,
            truncated: false,
            truncation_reason: None,
            batch_attrs,
            prefetch_pool: &self.prefetch_pool,
        };
        walker.walk(root_el, None, 0, 0, Vec::new(), None);

        if include_menus && !walker.truncated {
            if let Some(menu_bar) = ax_copy_attr(app_el, "AXMenuBar") {
                walker.walk(&menu_bar, None, 0, 0, vec![usize::MAX], None);
            }
        }
        walker
    }

    fn mark_proc_unprobed(&self, pid: u32) -> bool {
        let (sec, usec) = proc_start_time(pid).unwrap_or((0, 0));
        let key = (pid, sec, usec);
        let Ok(mut set) = self.probed_ax_procs.lock() else {
            return false;
        };
        if set.contains(&key) {
            return false;
        }
        if set.len() >= MAX_PROBED_PROCS {
            set.clear();
        }
        set.insert(key);
        true
    }

    fn resolve_target_element(
        &self,
        window: &WindowInfo,
        req: &ActRequest,
    ) -> HelperResult<CFType> {
        if let (Some(gen), Some(node_id)) = (req.helper_gen, req.node_id) {
            if let Ok(cache) = self.element_cache.lock() {
                if let Some(el) = cache.get(window.window_id, gen, node_id) {
                    // SAFETY: setting per-element timeout on cached AXUIElementRef.
                    unsafe {
                        AXUIElementSetMessagingTimeout(
                            el.as_CFTypeRef(),
                            AX_MESSAGING_TIMEOUT_SECS,
                        );
                    }
                    return Ok(el);
                }
            }
        }
        let path = req
            .node_path
            .as_deref()
            .ok_or_else(|| HelperError::invalid("action requires a resolved element"))?;
        resolve_element_by_path(window, path)
    }

    pub fn clipboard_read(&self) -> HelperResult<Value> {
        let (text, has_image) = read_general_pasteboard();
        let has_text = text.as_ref().is_some_and(|s| !s.is_empty());
        Ok(json!({
            "text": text.unwrap_or_default(),
            "hasText": has_text,
            "hasImage": has_image,
        }))
    }

    pub fn clipboard_write(&self, req: &ClipboardWriteRequest) -> HelperResult<Value> {
        write_pasteboard_text(&req.text, req.transient)?;
        Ok(json!({
            "ok": true,
            "bytes": req.text.len(),
            "transient": req.transient,
        }))
    }

    pub fn launch_app(&self, req: &LaunchRequest) -> HelperResult<Value> {
        let target = req.app.trim();
        if target.is_empty()
            || target.starts_with('-')
            || target.chars().any(char::is_control)
            || target.contains('/')
            || target.contains('\\')
            || target.contains("..")
            || target.contains(':')
        {
            return Err(HelperError::invalid(
                "launch requires a valid app name or bundle ID (no paths, flags, or colons)",
            ));
        }
        if is_blocked_launch_identity(target, None) {
            return Err(HelperError::new(
                "blocked_surface",
                format!(
                    "Refusing to launch protected app '{target}'; password managers, OS auth prompts, and Sikemux are hard-blocked."
                ),
            ));
        }
        let bundle_mode = is_bundle_id(target);
        if let Some((resolved_bid, resolved_name, resolved_stem)) =
            resolve_macos_app_identity(target, bundle_mode)
        {
            if resolved_bid
                .as_deref()
                .is_some_and(|b| is_blocked_launch_identity("", Some(b)))
                || resolved_name
                    .as_deref()
                    .is_some_and(|n| is_blocked_launch_identity(n, resolved_bid.as_deref()))
                || resolved_stem
                    .as_deref()
                    .is_some_and(|s| is_blocked_launch_identity(s, resolved_bid.as_deref()))
            {
                return Err(HelperError::new(
                    "blocked_surface",
                    format!(
                        "Refusing to launch protected app '{target}' (resolved bundle '{}'); password managers, OS auth prompts, and Sikemux are hard-blocked.",
                        resolved_bid.as_deref().unwrap_or(target)
                    ),
                ));
            }
        }
        #[allow(clippy::disallowed_methods)]
        let mut cmd = std::process::Command::new("/usr/bin/open");
        if req.background {
            cmd.arg("-g");
        }
        if bundle_mode {
            cmd.arg("-b").arg(target);
        } else {
            cmd.arg("-a").arg(target);
        }
        let output = cmd.output().map_err(|e| {
            HelperError::new("launch_failed", format!("could not run /usr/bin/open: {e}"))
        })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(HelperError::new(
                "launch_failed",
                if stderr.is_empty() {
                    format!("could not launch '{target}'")
                } else {
                    format!("could not launch '{target}': {stderr}")
                },
            ));
        }
        Ok(json!({ "ok": true, "launched": target }))
    }

    fn activate_and_wait(&self, window: &WindowInfo) -> HelperResult<WindowInfo> {
        let start_escape_gen = self.abort.escape_gen();
        if let Some(blocker) = active_os_auth_surface() {
            return Err(HelperError::new(
                "blocked_surface",
                format!(
                    "Refusing to activate '{}' while OS authentication/security surface '{}' is active.",
                    window.app, blocker
                ),
            ));
        }
        if is_target_identity_blocked(window.pid, &window.app, window.bundle_id.as_deref()) {
            return Err(HelperError::new(
                "blocked_surface",
                format!(
                    "Refusing to activate protected or blocked target '{}'.",
                    window.app
                ),
            ));
        }
        self.note_foreground_elevation();
        let mut raised = activate_pid_and_raise(window)?;
        let started = Instant::now();
        let deadline = started + ACTIVATE_WAIT_TIMEOUT;
        let mut retried_window_menu = false;
        let mut retried_ax_frontmost = false;
        while Instant::now() < deadline {
            if self.abort.escape_gen() != start_escape_gen {
                return Err(HelperError::human_takeover());
            }
            let frontmost_ok = frontmost_application_pid() == Some(window.pid);
            let live = self.lookup_window_by_id(window.window_id);
            if frontmost_ok {
                if let Some(ref w) = live {
                    if w.on_current_space {
                        if !raised {
                            let _ = raise_ax_window(w);
                        }
                        return Ok(w.clone());
                    }
                    if !retried_window_menu
                        && !w.minimized
                        && started.elapsed() >= Duration::from_millis(350)
                    {
                        if let Some(blocker) = active_os_auth_surface() {
                            return Err(HelperError::new(
                                "blocked_surface",
                                format!(
                                    "Refusing to activate '{}' while OS authentication/security surface '{}' is active.",
                                    window.app, blocker
                                ),
                            ));
                        }
                        retried_window_menu = true;
                        let _ = bring_window_to_current_space_non_disruptive(w);
                    }
                }
            } else if !retried_ax_frontmost && started.elapsed() >= Duration::from_millis(350) {
                if let Some(blocker) = active_os_auth_surface() {
                    return Err(HelperError::new(
                        "blocked_surface",
                        format!(
                            "Refusing to activate '{}' while OS authentication/security surface '{}' is active.",
                            window.app, blocker
                        ),
                    ));
                }
                retried_ax_frontmost = true;
                let _ = set_pid_ax_frontmost(window.pid);
                if let Some(ref w) = live {
                    if raise_ax_window(w) {
                        raised = true;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if self.abort.escape_gen() != start_escape_gen {
            return Err(HelperError::human_takeover());
        }
        let live = self.lookup_window_by_id(window.window_id);
        let frontmost_ok = frontmost_application_pid() == Some(window.pid);
        if let Some(w) = live {
            if frontmost_ok && w.on_current_space {
                if !raised {
                    raised = raise_ax_window(&w);
                    let _ = raised;
                }
                return Ok(w);
            }
            if !w.on_current_space {
                return Err(HelperError::new(
                    "window_off_space",
                    format!(
                        "activated '{}' but window {} remained off the current Space after {}ms",
                        window.app,
                        window.window_id,
                        ACTIVATE_WAIT_TIMEOUT.as_millis()
                    ),
                ));
            }
        }
        Err(HelperError::new(
            "activate_failed",
            format!(
                "window {} ({}) did not become frontmost on the current Space within {}ms",
                window.window_id,
                window.app,
                ACTIVATE_WAIT_TIMEOUT.as_millis()
            ),
        ))
    }

    fn park_window_with_offspace_recovery(
        &self,
        session_id: Option<&str>,
        window: &WindowInfo,
        lease_scoped: bool,
        agent_id: Option<&str>,
        started_tok: AbortToken,
    ) -> HelperResult<Value> {
        let escape_gen_start = self.abort.escape_gen();
        self.abort.check(agent_id, started_tok)?;
        if active_os_auth_surface().is_some()
            || is_target_identity_blocked(window.pid, &window.app, window.bundle_id.as_deref())
        {
            return Err(HelperError::new(
                "blocked_surface",
                format!(
                    "Refusing to park '{}' due to protected or active OS security surface.",
                    window.app
                ),
            ));
        }
        let lookup = |wid: u64| self.lookup_window_by_id(wid);
        let prev_pid = frontmost_application_pid().filter(|&p| p != window.pid);
        let prev_cursor = current_mouse_location();
        let human_start = self.abort.human_activity_snapshot();
        park_with_offspace_recovery_flow(
            window,
            || {
                self.virtual_displays.park_window(
                    session_id,
                    window,
                    &lookup,
                    &set_window_frame_for_virtual_display,
                    lease_scoped,
                )
            },
            || {
                self.abort.check(agent_id, started_tok)?;
                if self.abort.escape_gen() != escape_gen_start {
                    return Err(HelperError::human_takeover());
                }
                if active_os_auth_surface().is_some()
                    || is_target_identity_blocked(
                        window.pid,
                        &window.app,
                        window.bundle_id.as_deref(),
                    )
                {
                    return Err(HelperError::new(
                        "blocked_surface",
                        format!(
                            "Refusing off-Space park recovery for '{}' due to protected/security surface.",
                            window.app
                        ),
                    ));
                }
                self.activate_and_wait(window)
            },
            |live_window| {
                self.abort.check(agent_id, started_tok)?;
                if self.abort.escape_gen() != escape_gen_start {
                    return Err(HelperError::human_takeover());
                }
                if active_os_auth_surface().is_some()
                    || is_target_identity_blocked(
                        live_window.pid,
                        &live_window.app,
                        live_window.bundle_id.as_deref(),
                    )
                {
                    return Err(HelperError::new(
                        "blocked_surface",
                        format!(
                            "Refusing off-Space park retry for '{}' due to protected/security surface.",
                            live_window.app
                        ),
                    ));
                }
                self.virtual_displays.park_window(
                    session_id,
                    live_window,
                    &lookup,
                    &set_window_frame_for_virtual_display,
                    lease_scoped,
                )
            },
            || {
                let Some(prev) = prev_pid else {
                    return;
                };
                if self.abort.human_key_or_click_since(human_start)
                    || self.abort.escape_gen() != escape_gen_start
                    || active_os_auth_surface().is_some()
                {
                    return;
                }
                if let (Some(cur), Some(anchor)) = (current_mouse_location(), prev_cursor) {
                    if (cur.x - anchor.x).hypot(cur.y - anchor.y) > HUMAN_MOUSE_YIELD_PX {
                        return;
                    }
                }
                if frontmost_application_pid() != Some(prev) {
                    let _ = activate_pid_restore(prev);
                }
            },
        )
    }

    fn schedule_clipboard_restore(
        &self,
        snapshot: ClipboardSnapshot,
        expected_change_count: isize,
    ) {
        let gen = self.clipboard_gen.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut guard) = self.clipboard_restore.lock() {
            let preserved_snapshot = guard
                .as_ref()
                .map(|pending| pending.snapshot.clone())
                .unwrap_or(snapshot);
            *guard = Some(PendingClipboardRestore {
                snapshot: preserved_snapshot,
                expected_change_count,
                gen,
            });
        }
        let restore_state = Arc::clone(&self.clipboard_restore);
        std::thread::spawn(move || {
            std::thread::sleep(CLIPBOARD_RESTORE_DELAY);
            let pending = {
                let Ok(mut guard) = restore_state.lock() else {
                    return;
                };
                if guard.as_ref().is_some_and(|p| p.gen == gen) {
                    guard.take()
                } else {
                    None
                }
            };
            if let Some(pending) = pending {
                restore_pasteboard_if_unchanged(pending.expected_change_count, &pending.snapshot);
            }
        });
    }

    pub fn screenshot(&self, req: &ScreenshotRequest) -> HelperResult<ScreenshotOutput> {
        if is_session_locked() {
            return Err(HelperError::session_locked());
        }
        // SAFETY: read-only TCC preflight check.
        if !unsafe { CGPreflightScreenCaptureAccess() } {
            return Err(HelperError::permission(
                "Screen Recording permission is not granted. Enable Sikemux in System Settings -> Privacy & Security -> Screen Recording.",
            ));
        }
        let agent_id = req.agent_id.as_deref();
        let token = self.abort.snapshot(agent_id, req.escape_gen);
        self.abort.check(agent_id, token)?;

        let window = self.resolve_window(req.window_id, req.pid)?;
        check_capture_target_allowed(&window)?;
        let cap_dim = req
            .max_dimension
            .unwrap_or(DEFAULT_CAPTURE_MAX_DIM)
            .clamp(256, 4096);
        let frame = self.capture.capture_window(
            &window,
            Some(cap_dim),
            &req.excluded_window_ids,
            &self.abort,
            agent_id,
            token,
        )?;

        let fmt_key = req
            .format
            .as_deref()
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| "jpeg".to_owned());
        let crop_key = req.crop.map(|c| {
            [
                c.x.round() as i32,
                c.y.round() as i32,
                c.w.round() as i32,
                c.h.round() as i32,
            ]
        });
        let cache_key = EncodedCacheKey {
            window_id: window.window_id,
            raw_sha256: frame.raw_sha256.clone(),
            format: fmt_key,
            max_dimension: cap_dim,
            crop_key,
            som: req.som,
        };
        // Pre-encode BGRA/RGBA pixel hash dedup: skip redundant PNG/JPEG encode when raw pixels
        // match the previous capture for this window and no SoM overlay is requested.
        if !req.som {
            if let Some(hit) = self.capture.get_encoded_cache(&cache_key) {
                return Ok(ScreenshotOutput {
                    window_id: window.window_id,
                    width: hit.width,
                    height: hit.height,
                    scale: hit.effective_scale,
                    bounds: window.bounds,
                    mime_type: hit.mime_type,
                    sha256: hit.sha256,
                    data: hit.data_b64,
                    crop: req.crop,
                    som_marks: Vec::new(),
                });
            }
        }

        let encoded = process_screenshot(
            (*frame.image).clone(),
            window.bounds,
            frame.scale,
            req.crop,
            Some(cap_dim),
            req.format.as_deref(),
            req.som,
            &req.som_nodes,
        )?;
        if !req.som {
            self.capture.put_encoded_cache(
                cache_key,
                CachedEncodedScreenshot {
                    width: encoded.width,
                    height: encoded.height,
                    effective_scale: encoded.effective_scale,
                    mime_type: encoded.mime_type.clone(),
                    sha256: encoded.sha256.clone(),
                    data_b64: encoded.data_b64.clone(),
                    cached_at: Instant::now(),
                },
            );
        }
        Ok(ScreenshotOutput {
            window_id: window.window_id,
            width: encoded.width,
            height: encoded.height,
            scale: encoded.effective_scale,
            bounds: window.bounds,
            mime_type: encoded.mime_type,
            sha256: encoded.sha256,
            data: encoded.data_b64,
            crop: req.crop,
            som_marks: encoded.som_marks,
        })
    }

    pub fn ocr(&self, req: &OcrRequest) -> HelperResult<OcrOutput> {
        if is_session_locked() {
            return Err(HelperError::session_locked());
        }
        // SAFETY: IsSecureEventInputEnabled takes no arguments.
        if unsafe { IsSecureEventInputEnabled() != 0 } {
            return Err(HelperError::secure_input());
        }
        // SAFETY: read-only TCC preflight check.
        if !unsafe { CGPreflightScreenCaptureAccess() } {
            return Err(HelperError::permission(
                "Screen Recording permission is not granted. Enable Sikemux in System Settings -> Privacy & Security -> Screen Recording.",
            ));
        }
        let started = Instant::now();
        let agent_id = req.agent_id.as_deref();
        let token = self.abort.snapshot(agent_id, req.escape_gen);
        self.abort.check(agent_id, token)?;

        let window = self.resolve_window(req.window_id, req.pid)?;
        check_capture_target_allowed(&window)?;
        let frame = self.capture.capture_window(
            &window,
            Some(DEFAULT_CAPTURE_MAX_DIM),
            &req.excluded_window_ids,
            &self.abort,
            agent_id,
            token,
        )?;

        let safe_scale = if frame.scale.is_finite() && frame.scale > 0.0 {
            frame.scale
        } else {
            1.0
        };
        let mut img_for_ocr = if let Some(c) = req.crop {
            if !c.is_valid() {
                return Err(HelperError::invalid(
                    "crop width and height must be positive",
                ));
            }
            let (orig_w, orig_h) = frame.image.dimensions();
            let px = ((c.x * safe_scale).round().max(0.0) as u32).min(orig_w.saturating_sub(1));
            let py = ((c.y * safe_scale).round().max(0.0) as u32).min(orig_h.saturating_sub(1));
            let pw = ((c.w * safe_scale).round().max(1.0) as u32).min(orig_w.saturating_sub(px));
            let ph = ((c.h * safe_scale).round().max(1.0) as u32).min(orig_h.saturating_sub(py));
            if pw == 0 || ph == 0 {
                return Err(HelperError::invalid(
                    "crop rectangle lies outside the captured window",
                ));
            }
            frame.image.crop_imm(px, py, pw, ph)
        } else {
            (*frame.image).clone()
        };

        // Mask any AXSecureTextField bounding rects in the target window before OCR so password
        // fields can never be read via Vision OCR.
        let secure_rects = collect_secure_text_field_rects(&window);
        if !secure_rects.is_empty() {
            let region_origin = match req.crop {
                Some(c) if c.is_valid() => (window.bounds.x + c.x, window.bounds.y + c.y),
                _ => (window.bounds.x, window.bounds.y),
            };
            let mut rgba = img_for_ocr.to_rgba8();
            redact_rects_on_image(&mut rgba, region_origin, safe_scale, &secure_rects);
            img_for_ocr = image::DynamicImage::ImageRgba8(rgba);
        }

        let (ocr_w, ocr_h) = img_for_ocr.dimensions();
        let cg = dynamic_image_to_cgimage(&img_for_ocr)?;
        let min_conf = req.min_confidence.unwrap_or(0.3).clamp(0.0, 1.0);
        let observations = recognize_text_from_cgimage(
            cg.as_ptr(),
            window.bounds,
            req.crop,
            min_conf,
            req.accurate,
        )?;
        let text = observations
            .iter()
            .map(|o| o.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        Ok(OcrOutput {
            window_id: window.window_id,
            width: ocr_w,
            height: ocr_h,
            bounds: window.bounds,
            observations,
            text,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }

    pub fn act(&self, req: &ActRequest) -> HelperResult<Value> {
        if is_session_locked() {
            return Err(HelperError::session_locked());
        }
        // SAFETY: read-only TCC preflight check.
        if !unsafe { AXIsProcessTrusted() } {
            return Err(missing_accessibility_error());
        }

        let agent_id = req.agent_id.as_deref();
        let started_tok = self.abort.snapshot(agent_id, req.escape_gen);
        self.abort.check(agent_id, started_tok)?;

        let mut window = self.resolve_window(req.window_id, req.pid)?;
        // Invalidate any live cached AX snapshot for this window as soon as an action runs.
        self.observer_registry.mark_window_dirty(window.window_id);
        // Opt-in virtual display parking: keeps window actively composited off the main monitor
        // when `isolatedDesktop: true` is requested, and translates coordinates/bounds onto the
        // relocated frame before preflight and dispatch.
        let mut translated_req: Option<ActRequest> = None;
        if req.isolated_desktop && req.kind != "activate" && virtual_display_available() {
            let old_bounds = window.bounds;
            let _ = self.park_window_with_offspace_recovery(
                None,
                &window,
                true,
                agent_id,
                started_tok,
            )?;
            if let Some(fresh) = self.lookup_window_by_id(window.window_id) {
                if fresh.bounds != old_bounds {
                    translated_req = Some(translate_act_request_for_frame(
                        req,
                        old_bounds,
                        fresh.bounds,
                    ));
                }
                window = fresh;
            }
        }
        let req = translated_req.as_ref().unwrap_or(req);
        let window_parked = self.virtual_displays.is_window_parked(window.window_id);

        let requested_delivery = req.delivery;
        let held_delivery = Arc::new(std::sync::atomic::AtomicU8::new(match requested_delivery {
            Delivery::Foreground => 1,
            Delivery::Background | Delivery::Auto => 0,
        }));
        let held_delivery_ref = Arc::clone(&held_delivery);
        let target_pid = window.pid as i32;
        let target_wid = window.window_id;
        let target_bounds = window.bounds;
        let held = HeldInputs::new(move |input| {
            let eff = if held_delivery_ref.load(Ordering::Relaxed) == 1 {
                Delivery::Foreground
            } else {
                Delivery::Background
            };
            release_held_input(input, eff, target_pid, target_wid, target_bounds);
        });
        let set_effective_delivery = |d: Delivery| {
            held_delivery.store(
                if d == Delivery::Foreground { 1 } else { 0 },
                Ordering::Relaxed,
            );
        };

        self.abort.check(agent_id, started_tok)?;

        match req.kind.as_str() {
            "activate" => {
                if requested_delivery == Delivery::Background {
                    return Err(HelperError::background_unavailable(
                        "activate raises the window to the foreground; pass delivery: \"auto\" or \"foreground\".",
                    ));
                }
                let live = self.activate_and_wait(&window)?;
                Ok(json!({
                    "ok": true,
                    "delivery": "foreground",
                    "windowId": live.window_id,
                    "onCurrentSpace": live.on_current_space,
                    "frontmost": true,
                }))
            }
            "invoke" => {
                let el = self.resolve_target_element(&window, req)?;
                verify_element_identity(&el, req)?;
                if perform_ax_action(&el, "AXPress")
                    || perform_ax_action(&el, "AXConfirm")
                    || perform_ax_action(&el, "AXOpen")
                {
                    return Ok(
                        json!({ "ok": true, "delivery": "background", "route": "ax_action" }),
                    );
                }
                Err(HelperError::background_unavailable(
                    "Element did not accept AXPress/AXConfirm/AXOpen; use click instead.",
                ))
            }
            "set_value" => {
                // SAFETY: IsSecureEventInputEnabled takes no arguments.
                if !req.vault_fill && unsafe { IsSecureEventInputEnabled() != 0 } {
                    return Err(HelperError::secure_input());
                }
                let val = req
                    .text
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("set_value requires text"))?;
                let el = self.resolve_target_element(&window, req)?;
                let verified = verify_element_identity(&el, req)?;
                if !req.vault_fill && verified.is_secure {
                    return Err(HelperError::secure_input());
                }
                let is_sensitive = verified.is_secure || req.vault_fill;
                let before = (!is_sensitive).then(|| ax_read_string_value(&el)).flatten();
                let cf_val = CFString::new(val);
                // SAFETY: setting AXValue string on a valid retained AXUIElementRef.
                let err = unsafe {
                    AXUIElementSetAttributeValue(
                        el.as_CFTypeRef(),
                        CFString::from_static_string("AXValue").as_concrete_TypeRef(),
                        cf_val.as_CFTypeRef(),
                    )
                };
                if err == 0 {
                    let after = (!is_sensitive).then(|| ax_read_string_value(&el)).flatten();
                    let placeholder = (!is_sensitive
                        && val.is_empty()
                        && after.as_deref().is_some_and(|s| !s.is_empty()))
                    .then(|| ax_read_placeholder_value(&el))
                    .flatten();
                    if ax_value_write_applied(
                        val,
                        before.as_deref(),
                        after.as_deref(),
                        placeholder.as_deref(),
                        is_sensitive,
                    ) {
                        Ok(json!({ "ok": true, "delivery": "background", "route": "ax_value" }))
                    } else {
                        Err(HelperError::new(
                            "ax_value_not_applied",
                            format!(
                                "AXValue write returned success on '{}' but read-back value did not apply; try fill/type instead.",
                                window.app
                            ),
                        ))
                    }
                } else {
                    Err(HelperError::background_unavailable(format!(
                        "AXValue write failed (AXError {err}); try fill/type instead."
                    )))
                }
            }
            "select_text" => {
                let el = self.resolve_target_element(&window, req)?;
                verify_element_identity(&el, req)?;
                let range = CFRange {
                    location: req.selection_start.unwrap_or(0) as isize,
                    length: req.selection_length.unwrap_or(0) as isize,
                };
                // SAFETY: AXValueCreate with kAXValueCFRangeType reads a valid CFRange struct.
                let ax_range =
                    unsafe { AXValueCreate(AX_CF_RANGE, (&range as *const CFRange).cast()) };
                if ax_range.is_null() {
                    return Err(HelperError::new(
                        "ax_failed",
                        "could not create AX range value",
                    ));
                }
                // SAFETY: wrapping retained AXValueRef.
                let ax_range = unsafe { CFType::wrap_under_create_rule(ax_range) };
                // SAFETY: setting AXSelectedTextRange on valid retained AXUIElementRef.
                let err = unsafe {
                    AXUIElementSetAttributeValue(
                        el.as_CFTypeRef(),
                        CFString::from_static_string("AXSelectedTextRange").as_concrete_TypeRef(),
                        ax_range.as_CFTypeRef(),
                    )
                };
                if err == 0 {
                    Ok(
                        json!({ "ok": true, "delivery": "background", "route": "ax_selected_range" }),
                    )
                } else {
                    Err(HelperError::background_unavailable(format!(
                        "AXSelectedTextRange failed (AXError {err})."
                    )))
                }
            }
            "invoke_menu" => {
                if req.menu_path.is_empty() {
                    return Err(HelperError::invalid("invoke_menu requires menuPath"));
                }
                let effective = match requested_delivery {
                    Delivery::Foreground => Delivery::Foreground,
                    Delivery::Auto | Delivery::Background => Delivery::Background,
                };
                set_effective_delivery(effective);
                let probe = MacPreflightProbe { backend: self };
                if effective == Delivery::Foreground {
                    window = self.activate_and_wait(&window)?;
                }
                let mut report = evaluate_focus_preflight(
                    &probe,
                    &FocusPreflightInput {
                        window: &window,
                        action_kind: "invoke_menu",
                        delivery: effective,
                    },
                );
                if !report.ok
                    && requested_delivery == Delivery::Auto
                    && is_healable_preflight(&report)
                {
                    window = self.activate_and_wait(&window)?;
                    report = evaluate_focus_preflight(
                        &probe,
                        &FocusPreflightInput {
                            window: &window,
                            action_kind: "invoke_menu",
                            delivery: Delivery::Foreground,
                        },
                    );
                }
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }
                invoke_menu_path(window.pid, &req.menu_path)?;
                Ok(json!({
                    "ok": true,
                    "delivery": effective,
                    "route": "ax_menu",
                }))
            }
            "window_frame" => {
                let frame = req
                    .frame
                    .ok_or_else(|| HelperError::invalid("window_frame requires frame"))?;
                set_window_frame(&window, frame)?;
                Ok(json!({ "ok": true, "delivery": "background", "route": "ax_frame" }))
            }
            "click" | "double_click" | "right_click" => {
                let mut verified_center: Option<(f64, f64)> = None;
                let mut live_element_bounds: Option<Rect> = None;
                if req.node_id.is_some() || req.node_path.is_some() {
                    let el = self.resolve_target_element(&window, req)?;
                    let verified = verify_element_identity(&el, req)?;
                    if req.kind == "click"
                        && requested_delivery != Delivery::Foreground
                        && perform_ax_action(&el, "AXPress")
                    {
                        return Ok(json!({
                            "ok": true,
                            "delivery": "background",
                            "route": "ax_press"
                        }));
                    }
                    if let Some(b) = verified.bounds {
                        live_element_bounds = Some(b);
                        verified_center = Some(b.center());
                    }
                }
                let (x, y) = match (req.x, req.y) {
                    (Some(x), Some(y)) => (x, y),
                    _ => match verified_center {
                        Some(pt) => pt,
                        None => self.resolve_action_point(&window, req)?,
                    },
                };
                let (mut cx, mut cy) = clamp_to_displays(x, y);
                let clicks = if req.kind == "double_click" { 2 } else { 1 };
                let right = req.kind == "right_click";
                let probe = MacPreflightProbe { backend: self };
                let mut effective = resolve_auto_delivery(
                    requested_delivery,
                    frontmost_application_pid() == Some(window.pid),
                    window_parked,
                    is_electron_like(&window),
                );
                if effective == Delivery::Foreground {
                    window = self.activate_and_wait(&window)?;
                }
                set_effective_delivery(effective);
                let mut report = evaluate_pointer_preflight(
                    &probe,
                    &PointerPreflightInput {
                        window: &window,
                        points: vec![(cx, cy)],
                        expected_window_bounds: req.expected_window_bounds,
                        expected_element_bounds: req.node_bounds,
                        live_element_bounds,
                        bounds_tolerance_px: req
                            .bounds_tolerance_px
                            .unwrap_or(DEFAULT_BOUNDS_TOLERANCE_PX),
                        delivery: effective,
                    },
                );
                if !report.ok
                    && requested_delivery == Delivery::Auto
                    && is_healable_preflight(&report)
                {
                    effective = Delivery::Foreground;
                    set_effective_delivery(effective);
                    window = self.activate_and_wait(&window)?;
                    if req.node_id.is_some() || req.node_path.is_some() {
                        if let Ok(el) = self.resolve_target_element(&window, req) {
                            if let Ok(v) = verify_element_identity(&el, req) {
                                if let Some(b) = v.bounds {
                                    live_element_bounds = Some(b);
                                    let (nx, ny) = clamp_to_displays(b.center().0, b.center().1);
                                    cx = nx;
                                    cy = ny;
                                }
                            }
                        }
                    }
                    report = evaluate_pointer_preflight(
                        &probe,
                        &PointerPreflightInput {
                            window: &window,
                            points: vec![(cx, cy)],
                            expected_window_bounds: Some(window.bounds),
                            expected_element_bounds: live_element_bounds,
                            live_element_bounds,
                            bounds_tolerance_px: req
                                .bounds_tolerance_px
                                .unwrap_or(DEFAULT_BOUNDS_TOLERANCE_PX),
                            delivery: effective,
                        },
                    );
                }
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }
                let dispatch_delivery = match effective {
                    Delivery::Auto => {
                        if frontmost_application_pid() == Some(window.pid) {
                            Delivery::Foreground
                        } else {
                            Delivery::Background
                        }
                    }
                    other => other,
                };
                set_effective_delivery(dispatch_delivery);
                self.abort.check(agent_id, started_tok)?;
                if dispatch_delivery == Delivery::Foreground {
                    self.note_agent_cursor(cx, cy);
                }
                send_mouse_click(
                    &window,
                    dispatch_delivery,
                    cx,
                    cy,
                    right,
                    clicks,
                    &held,
                    &self.abort,
                    agent_id,
                    started_tok,
                )?;
                Ok(json!({
                    "ok": true,
                    "delivery": dispatch_delivery,
                    "route": if dispatch_delivery == Delivery::Background { "cgevent_pid" } else { "cgevent_hid" },
                    "point": { "x": cx, "y": cy },
                }))
            }
            "move" => {
                let mut verified_center: Option<(f64, f64)> = None;
                let mut live_element_bounds: Option<Rect> = None;
                if req.node_id.is_some() || req.node_path.is_some() {
                    let el = self.resolve_target_element(&window, req)?;
                    let verified = verify_element_identity(&el, req)?;
                    if let Some(b) = verified.bounds {
                        live_element_bounds = Some(b);
                        verified_center = Some(b.center());
                    }
                }
                let (x, y) = match (req.x, req.y) {
                    (Some(x), Some(y)) => (x, y),
                    _ => match verified_center {
                        Some(pt) => pt,
                        None => self.resolve_action_point(&window, req)?,
                    },
                };
                let (cx, cy) = clamp_to_displays(x, y);
                let probe = MacPreflightProbe { backend: self };
                let mut effective = resolve_auto_delivery(
                    requested_delivery,
                    frontmost_application_pid() == Some(window.pid),
                    window_parked,
                    is_electron_like(&window),
                );
                if effective == Delivery::Foreground {
                    window = self.activate_and_wait(&window)?;
                }
                set_effective_delivery(effective);
                let mut report = evaluate_pointer_preflight(
                    &probe,
                    &PointerPreflightInput {
                        window: &window,
                        points: vec![(cx, cy)],
                        expected_window_bounds: req.expected_window_bounds,
                        expected_element_bounds: req.node_bounds,
                        live_element_bounds,
                        bounds_tolerance_px: req
                            .bounds_tolerance_px
                            .unwrap_or(DEFAULT_BOUNDS_TOLERANCE_PX),
                        delivery: effective,
                    },
                );
                if !report.ok
                    && requested_delivery == Delivery::Auto
                    && is_healable_preflight(&report)
                {
                    effective = Delivery::Foreground;
                    set_effective_delivery(effective);
                    window = self.activate_and_wait(&window)?;
                    report = evaluate_pointer_preflight(
                        &probe,
                        &PointerPreflightInput {
                            window: &window,
                            points: vec![(cx, cy)],
                            expected_window_bounds: Some(window.bounds),
                            expected_element_bounds: live_element_bounds,
                            live_element_bounds,
                            bounds_tolerance_px: req
                                .bounds_tolerance_px
                                .unwrap_or(DEFAULT_BOUNDS_TOLERANCE_PX),
                            delivery: effective,
                        },
                    );
                }
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }
                let dispatch_delivery = match effective {
                    Delivery::Auto => {
                        if frontmost_application_pid() == Some(window.pid) {
                            Delivery::Foreground
                        } else {
                            Delivery::Background
                        }
                    }
                    other => other,
                };
                set_effective_delivery(dispatch_delivery);
                self.abort.check(agent_id, started_tok)?;
                if dispatch_delivery == Delivery::Foreground {
                    self.note_agent_cursor(cx, cy);
                }
                send_mouse_move(&window, dispatch_delivery, cx, cy);
                Ok(json!({
                    "ok": true,
                    "delivery": dispatch_delivery,
                    "route": if dispatch_delivery == Delivery::Background { "cgevent_pid" } else { "cgevent_hid" },
                    "point": { "x": cx, "y": cy },
                }))
            }
            "scroll" => {
                let (x, y) = self
                    .resolve_action_point(&window, req)
                    .unwrap_or_else(|_| window.bounds.center());
                let dx = req.delta_x.unwrap_or(0.0).round() as i32;
                let dy = req.delta_y.unwrap_or(-240.0).round() as i32;
                let probe = MacPreflightProbe { backend: self };
                let mut effective = resolve_auto_delivery(
                    requested_delivery,
                    frontmost_application_pid() == Some(window.pid),
                    window_parked,
                    is_electron_like(&window),
                );
                if effective == Delivery::Foreground {
                    window = self.activate_and_wait(&window)?;
                }
                set_effective_delivery(effective);
                let mut report = evaluate_pointer_preflight(
                    &probe,
                    &PointerPreflightInput {
                        window: &window,
                        points: vec![(x, y)],
                        expected_window_bounds: req.expected_window_bounds,
                        expected_element_bounds: req.node_bounds,
                        live_element_bounds: None,
                        bounds_tolerance_px: req
                            .bounds_tolerance_px
                            .unwrap_or(DEFAULT_BOUNDS_TOLERANCE_PX),
                        delivery: effective,
                    },
                );
                if !report.ok
                    && requested_delivery == Delivery::Auto
                    && is_healable_preflight(&report)
                {
                    effective = Delivery::Foreground;
                    set_effective_delivery(effective);
                    window = self.activate_and_wait(&window)?;
                    report = evaluate_pointer_preflight(
                        &probe,
                        &PointerPreflightInput {
                            window: &window,
                            points: vec![(x, y)],
                            expected_window_bounds: Some(window.bounds),
                            expected_element_bounds: req.node_bounds,
                            live_element_bounds: None,
                            bounds_tolerance_px: req
                                .bounds_tolerance_px
                                .unwrap_or(DEFAULT_BOUNDS_TOLERANCE_PX),
                            delivery: effective,
                        },
                    );
                }
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }
                let dispatch_delivery = match effective {
                    Delivery::Auto => {
                        if frontmost_application_pid() == Some(window.pid) {
                            Delivery::Foreground
                        } else {
                            Delivery::Background
                        }
                    }
                    other => other,
                };
                set_effective_delivery(dispatch_delivery);
                self.abort.check(agent_id, started_tok)?;
                if dispatch_delivery == Delivery::Foreground {
                    self.note_agent_cursor(x, y);
                }
                send_scroll(&window, dispatch_delivery, x, y, dx, dy)?;
                Ok(json!({
                    "ok": true,
                    "delivery": dispatch_delivery,
                    "deltaX": dx,
                    "deltaY": dy,
                }))
            }
            "drag" => {
                if requested_delivery == Delivery::Background && is_electron_like(&window) {
                    return Err(HelperError::background_unavailable(
                        "Inactive Electron/Chromium windows drop background drags on macOS; retry with delivery: \"auto\" or \"foreground\".",
                    ));
                }
                let (x0, y0) = self.resolve_action_point(&window, req)?;
                let (Some(x1), Some(y1)) = (req.to_x, req.to_y) else {
                    return Err(HelperError::invalid("drag requires toX and toY"));
                };
                let (sx, sy) = clamp_to_displays(x0, y0);
                let (ex, ey) = clamp_to_displays(x1, y1);
                let probe = MacPreflightProbe { backend: self };
                let mut effective = resolve_auto_delivery(
                    requested_delivery,
                    frontmost_application_pid() == Some(window.pid),
                    window_parked,
                    is_electron_like(&window),
                );
                if effective == Delivery::Foreground {
                    window = self.activate_and_wait(&window)?;
                }
                set_effective_delivery(effective);
                let mut report = evaluate_pointer_preflight(
                    &probe,
                    &PointerPreflightInput {
                        window: &window,
                        points: vec![(sx, sy), (ex, ey)],
                        expected_window_bounds: req.expected_window_bounds,
                        expected_element_bounds: req.node_bounds,
                        live_element_bounds: None,
                        bounds_tolerance_px: req
                            .bounds_tolerance_px
                            .unwrap_or(DEFAULT_BOUNDS_TOLERANCE_PX),
                        delivery: effective,
                    },
                );
                if !report.ok
                    && requested_delivery == Delivery::Auto
                    && is_healable_preflight(&report)
                {
                    effective = Delivery::Foreground;
                    set_effective_delivery(effective);
                    window = self.activate_and_wait(&window)?;
                    report = evaluate_pointer_preflight(
                        &probe,
                        &PointerPreflightInput {
                            window: &window,
                            points: vec![(sx, sy), (ex, ey)],
                            expected_window_bounds: Some(window.bounds),
                            expected_element_bounds: req.node_bounds,
                            live_element_bounds: None,
                            bounds_tolerance_px: req
                                .bounds_tolerance_px
                                .unwrap_or(DEFAULT_BOUNDS_TOLERANCE_PX),
                            delivery: effective,
                        },
                    );
                }
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }
                let dispatch_delivery = match effective {
                    Delivery::Auto => {
                        if frontmost_application_pid() == Some(window.pid) {
                            Delivery::Foreground
                        } else {
                            Delivery::Background
                        }
                    }
                    other => other,
                };
                set_effective_delivery(dispatch_delivery);
                if dispatch_delivery == Delivery::Foreground {
                    self.note_agent_cursor(ex, ey);
                }
                send_drag(
                    &window,
                    dispatch_delivery,
                    sx,
                    sy,
                    ex,
                    ey,
                    &held,
                    &self.abort,
                    agent_id,
                    started_tok,
                )?;
                Ok(json!({
                    "ok": true,
                    "delivery": dispatch_delivery,
                }))
            }
            "paste_text" => {
                if req.vault_fill {
                    return Err(HelperError::invalid(
                        "vault_fill is not permitted with paste_text (must never touch clipboard)",
                    ));
                }
                // SAFETY: IsSecureEventInputEnabled takes no arguments.
                if unsafe { IsSecureEventInputEnabled() != 0 } {
                    return Err(HelperError::secure_input());
                }
                let text = req
                    .text
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("paste_text requires text"))?;
                let mut target_el: Option<CFType> = None;
                if req.node_id.is_some() || req.node_path.is_some() {
                    let el = self.resolve_target_element(&window, req)?;
                    let verified = verify_element_identity(&el, req)?;
                    if verified.is_secure {
                        return Err(HelperError::secure_input());
                    }
                    let _ = set_ax_focused(&el);
                    target_el = Some(el);
                }
                let mut verify_el = if let Some(el) = target_el.clone() {
                    Some(el)
                } else {
                    wait_for_focused_text_input(window.pid, &self.abort, agent_id, started_tok)?
                        .filter(|el| !ax_is_secure_element(el))
                };
                let mut verify_before = verify_el.as_ref().and_then(ax_read_string_value);
                let mut verify_input_kind = verify_el
                    .as_ref()
                    .map_or(TextInputKind::None, ax_text_input_kind);

                let (mut effective, mut route) = self.deliver_paste_from_clipboard(
                    &window,
                    target_el.as_ref(),
                    requested_delivery,
                    window_parked,
                    "paste_text",
                    req.replace,
                    &held,
                    agent_id,
                    started_tok,
                    &set_effective_delivery,
                    || write_pasteboard_text(text, true),
                    "ax_menu_paste",
                    "transient_paste",
                )?;
                if verify_input_kind == TextInputKind::None {
                    if let Some(focused) = ax_focused_element_for_pid(window.pid)
                        .filter(|el| !ax_is_secure_element(el))
                    {
                        let focused_kind = ax_text_input_kind(&focused);
                        if focused_kind != TextInputKind::None {
                            verify_el = Some(focused);
                            verify_before = None;
                            verify_input_kind = focused_kind;
                        }
                    }
                }
                if let Some(ref el) = verify_el {
                    let mut outcome = poll_verify_text_write(
                        el,
                        text,
                        req.replace,
                        verify_before.as_deref(),
                        verify_input_kind,
                        false,
                        &self.abort,
                        agent_id,
                        started_tok,
                    )?;
                    if outcome == TextWriteVerification::NotApplied
                        && requested_delivery == Delivery::Auto
                        && effective == Delivery::Background
                    {
                        let (fg_eff, fg_route) = self.deliver_paste_from_clipboard(
                            &window,
                            target_el.as_ref(),
                            Delivery::Foreground,
                            window_parked,
                            "paste_text",
                            req.replace,
                            &held,
                            agent_id,
                            started_tok,
                            &set_effective_delivery,
                            || write_pasteboard_text(text, true),
                            "ax_menu_paste",
                            "transient_paste",
                        )?;
                        effective = fg_eff;
                        route = fg_route;
                        outcome = poll_verify_text_write(
                            el,
                            text,
                            req.replace,
                            verify_before.as_deref(),
                            verify_input_kind,
                            false,
                            &self.abort,
                            agent_id,
                            started_tok,
                        )?;
                    }
                    if outcome == TextWriteVerification::NotApplied
                        && effective == Delivery::Foreground
                        && !text.is_empty()
                    {
                        self.abort.check(agent_id, started_tok)?;
                        // SAFETY: IsSecureEventInputEnabled takes no arguments.
                        if unsafe { IsSecureEventInputEnabled() != 0 } {
                            return Err(HelperError::secure_input());
                        }
                        if let Some(blocker) = active_os_auth_surface() {
                            return Err(HelperError::new(
                                "blocked_surface",
                                format!(
                                    "Refusing to paste into '{}' while OS authentication/security surface '{}' is active.",
                                    window.app, blocker
                                ),
                            ));
                        }
                        let probe = MacPreflightProbe { backend: self };
                        let retry_report = evaluate_focus_preflight(
                            &probe,
                            &FocusPreflightInput {
                                window: &window,
                                action_kind: "paste_text",
                                delivery: Delivery::Foreground,
                            },
                        );
                        if !retry_report.ok {
                            return Err(HelperError::preflight(&retry_report));
                        }
                        let snapshot = snapshot_pasteboard();
                        let change_count = write_pasteboard_text(text, true)?;
                        let _restore_guard =
                            ClipboardRestoreGuard::new(self, snapshot, change_count);
                        if req.replace {
                            if !try_ax_menu_item(window.pid, &["Edit", "Select All"]) {
                                send_key_combo(
                                    &window,
                                    Delivery::Foreground,
                                    "a",
                                    &["meta".into()],
                                    &held,
                                )?;
                            }
                            std::thread::sleep(Duration::from_millis(15));
                            self.abort.check(agent_id, started_tok)?;
                            // SAFETY: IsSecureEventInputEnabled takes no arguments.
                            if unsafe { IsSecureEventInputEnabled() != 0 } {
                                return Err(HelperError::secure_input());
                            }
                        }
                        if try_ax_menu_item(window.pid, &["Edit", "Paste"]) {
                            route = "ax_menu_paste";
                        } else {
                            send_key_combo(
                                &window,
                                Delivery::Foreground,
                                "v",
                                &["meta".into()],
                                &held,
                            )?;
                            route = "transient_paste";
                        }
                        outcome = poll_verify_text_write(
                            el,
                            text,
                            req.replace,
                            verify_before.as_deref(),
                            verify_input_kind,
                            false,
                            &self.abort,
                            agent_id,
                            started_tok,
                        )?;
                    }
                    if outcome == TextWriteVerification::NotApplied {
                        return Err(text_input_not_applied_error(
                            &window.app,
                            "paste_text",
                            requested_delivery,
                        ));
                    }
                }
                Ok(json!({
                    "ok": true,
                    "delivery": effective,
                    "route": route,
                    "bytes": text.len(),
                }))
            }
            "paste_image" => {
                // SAFETY: IsSecureEventInputEnabled takes no arguments.
                if unsafe { IsSecureEventInputEnabled() != 0 } {
                    return Err(HelperError::secure_input());
                }
                let raw_path = req
                    .path
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("paste_image requires path"))?;
                let (canonical_path, png_bytes) = load_and_transcode_image_to_png(raw_path)?;
                let mut target_el: Option<CFType> = None;
                if req.node_id.is_some() || req.node_path.is_some() {
                    let el = self.resolve_target_element(&window, req)?;
                    let verified = verify_element_identity(&el, req)?;
                    if verified.is_secure {
                        return Err(HelperError::secure_input());
                    }
                    let _ = set_ax_focused(&el);
                    target_el = Some(el);
                }
                let (effective, route) = self.deliver_paste_from_clipboard(
                    &window,
                    target_el.as_ref(),
                    requested_delivery,
                    window_parked,
                    "paste_image",
                    false,
                    &held,
                    agent_id,
                    started_tok,
                    &set_effective_delivery,
                    || write_pasteboard_image(&canonical_path, &png_bytes),
                    "ax_menu_paste_image",
                    "transient_paste_image",
                )?;
                Ok(json!({
                    "ok": true,
                    "delivery": effective,
                    "route": route,
                    "path": canonical_path.to_string_lossy(),
                    "bytes": png_bytes.len(),
                }))
            }
            "type" | "fill" => {
                // SAFETY: IsSecureEventInputEnabled takes no arguments.
                if !req.vault_fill && unsafe { IsSecureEventInputEnabled() != 0 } {
                    return Err(HelperError::secure_input());
                }
                let text = req
                    .text
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("type/fill requires text"))?;
                let replace_existing = req.replace || req.kind == "fill";
                let mut target_el: Option<CFType> = None;
                let mut is_sensitive = req.vault_fill;

                if req.node_id.is_some() || req.node_path.is_some() {
                    let el = self.resolve_target_element(&window, req)?;
                    let verified = verify_element_identity(&el, req)?;
                    if !req.vault_fill && verified.is_secure {
                        return Err(HelperError::secure_input());
                    }
                    if verified.is_secure {
                        is_sensitive = true;
                    }
                    if replace_existing {
                        let before = (!is_sensitive).then(|| ax_read_string_value(&el)).flatten();
                        let cf_val = CFString::new(text);
                        // SAFETY: attempting direct AXValue write before synthetic typing.
                        let err = unsafe {
                            AXUIElementSetAttributeValue(
                                el.as_CFTypeRef(),
                                CFString::from_static_string("AXValue").as_concrete_TypeRef(),
                                cf_val.as_CFTypeRef(),
                            )
                        };
                        let after = (err == 0 && !is_sensitive)
                            .then(|| ax_read_string_value(&el))
                            .flatten();
                        let placeholder = (err == 0
                            && !is_sensitive
                            && text.is_empty()
                            && after.as_deref().is_some_and(|s| !s.is_empty()))
                        .then(|| ax_read_placeholder_value(&el))
                        .flatten();
                        match classify_ax_value_fill_result(
                            err,
                            text,
                            before.as_deref(),
                            after.as_deref(),
                            placeholder.as_deref(),
                            is_sensitive,
                            requested_delivery,
                        ) {
                            AxValueFillOutcome::Applied => {
                                return Ok(json!({
                                    "ok": true,
                                    "delivery": "background",
                                    "route": "ax_value"
                                }));
                            }
                            AxValueFillOutcome::BackgroundNotApplied => {
                                return Err(HelperError::new(
                                    "ax_value_not_applied",
                                    format!(
                                        "AXValue write returned success on '{}' but read-back value did not apply (common on Mac Catalyst/Electron fields); retry with delivery: \"auto\" or \"foreground\".",
                                        window.app
                                    ),
                                ));
                            }
                            AxValueFillOutcome::FallbackToInteractive => {}
                        }
                    }
                    let _ = set_ax_focused(&el);
                    target_el = Some(el);
                }

                let verify_el = if is_sensitive {
                    None
                } else if let Some(el) = target_el.clone() {
                    Some(el)
                } else {
                    wait_for_focused_text_input(window.pid, &self.abort, agent_id, started_tok)?
                        .filter(|el| !ax_is_secure_element(el))
                };
                let verify_before = verify_el.as_ref().and_then(ax_read_string_value);
                let verify_input_kind = verify_el
                    .as_ref()
                    .map_or(TextInputKind::None, ax_text_input_kind);

                if should_use_transient_paste(text, req.vault_fill) {
                    let (mut effective, mut route) = self.deliver_paste_from_clipboard(
                        &window,
                        target_el.as_ref(),
                        requested_delivery,
                        window_parked,
                        &req.kind,
                        replace_existing,
                        &held,
                        agent_id,
                        started_tok,
                        &set_effective_delivery,
                        || write_pasteboard_text(text, true),
                        "ax_menu_paste",
                        "transient_paste",
                    )?;
                    if let Some(ref el) = verify_el {
                        let mut outcome = poll_verify_text_write(
                            el,
                            text,
                            replace_existing,
                            verify_before.as_deref(),
                            verify_input_kind,
                            is_sensitive,
                            &self.abort,
                            agent_id,
                            started_tok,
                        )?;
                        if outcome == TextWriteVerification::NotApplied
                            && requested_delivery == Delivery::Auto
                            && effective == Delivery::Background
                        {
                            let (fg_eff, fg_route) = self.deliver_paste_from_clipboard(
                                &window,
                                target_el.as_ref(),
                                Delivery::Foreground,
                                window_parked,
                                &req.kind,
                                replace_existing,
                                &held,
                                agent_id,
                                started_tok,
                                &set_effective_delivery,
                                || write_pasteboard_text(text, true),
                                "ax_menu_paste",
                                "transient_paste",
                            )?;
                            effective = fg_eff;
                            route = fg_route;
                            outcome = poll_verify_text_write(
                                el,
                                text,
                                replace_existing,
                                verify_before.as_deref(),
                                verify_input_kind,
                                is_sensitive,
                                &self.abort,
                                agent_id,
                                started_tok,
                            )?;
                        }
                        if outcome == TextWriteVerification::NotApplied {
                            return Err(text_input_not_applied_error(
                                &window.app,
                                &req.kind,
                                requested_delivery,
                            ));
                        }
                    }
                    return Ok(json!({
                        "ok": true,
                        "delivery": effective,
                        "route": route,
                    }));
                }

                let probe = MacPreflightProbe { backend: self };
                let mut effective = resolve_keyboard_auto_delivery(
                    requested_delivery,
                    frontmost_application_pid() == Some(window.pid),
                    window_parked,
                    is_electron_like(&window),
                );
                set_effective_delivery(effective);
                if effective == Delivery::Foreground {
                    window = self.activate_and_wait(&window)?;
                } else if effective == Delivery::Background {
                    post_slps_focus_without_raise(window.pid as i32, window.window_id);
                }
                let mut report = evaluate_focus_preflight(
                    &probe,
                    &FocusPreflightInput {
                        window: &window,
                        action_kind: &req.kind,
                        delivery: effective,
                    },
                );
                if !report.ok
                    && requested_delivery == Delivery::Auto
                    && is_healable_preflight(&report)
                {
                    effective = Delivery::Foreground;
                    set_effective_delivery(effective);
                    window = self.activate_and_wait(&window)?;
                    report = evaluate_focus_preflight(
                        &probe,
                        &FocusPreflightInput {
                            window: &window,
                            action_kind: &req.kind,
                            delivery: effective,
                        },
                    );
                }
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }
                let mut dispatch_delivery = match effective {
                    Delivery::Auto => Delivery::Foreground,
                    other => other,
                };
                set_effective_delivery(dispatch_delivery);
                self.ensure_target_element_focused(
                    &window,
                    target_el.as_ref(),
                    dispatch_delivery,
                    &held,
                    agent_id,
                    started_tok,
                )?;

                if replace_existing {
                    send_key_combo(&window, dispatch_delivery, "a", &["meta".into()], &held)?;
                    std::thread::sleep(Duration::from_millis(15));
                    send_key_combo(&window, dispatch_delivery, "backspace", &[], &held)?;
                    std::thread::sleep(Duration::from_millis(15));
                }

                send_unicode_text(
                    &window,
                    dispatch_delivery,
                    text,
                    req.vault_fill,
                    &self.abort,
                    agent_id,
                    started_tok,
                )?;
                let mut route = if dispatch_delivery == Delivery::Background {
                    "cgevent_pid_unicode"
                } else {
                    "cgevent_hid_unicode"
                };

                if let Some(ref el) = verify_el {
                    let mut outcome = poll_verify_text_write(
                        el,
                        text,
                        replace_existing,
                        verify_before.as_deref(),
                        verify_input_kind,
                        is_sensitive,
                        &self.abort,
                        agent_id,
                        started_tok,
                    )?;
                    if outcome == TextWriteVerification::NotApplied
                        && requested_delivery == Delivery::Auto
                        && dispatch_delivery == Delivery::Background
                    {
                        dispatch_delivery = Delivery::Foreground;
                        set_effective_delivery(dispatch_delivery);
                        window = self.activate_and_wait(&window)?;
                        let esc_report = evaluate_focus_preflight(
                            &probe,
                            &FocusPreflightInput {
                                window: &window,
                                action_kind: &req.kind,
                                delivery: Delivery::Foreground,
                            },
                        );
                        if !esc_report.ok {
                            return Err(HelperError::preflight(&esc_report));
                        }
                        self.ensure_target_element_focused(
                            &window,
                            target_el.as_ref(),
                            dispatch_delivery,
                            &held,
                            agent_id,
                            started_tok,
                        )?;
                        self.abort.check(agent_id, started_tok)?;
                        // SAFETY: IsSecureEventInputEnabled takes no arguments.
                        if !req.vault_fill && unsafe { IsSecureEventInputEnabled() != 0 } {
                            return Err(HelperError::secure_input());
                        }
                        if let Some(blocker) = active_os_auth_surface() {
                            return Err(HelperError::new(
                                "blocked_surface",
                                format!(
                                    "Refusing to type into '{}' while OS authentication/security surface '{}' is active.",
                                    window.app, blocker
                                ),
                            ));
                        }
                        if replace_existing {
                            send_key_combo(
                                &window,
                                dispatch_delivery,
                                "a",
                                &["meta".into()],
                                &held,
                            )?;
                            std::thread::sleep(Duration::from_millis(15));
                            self.abort.check(agent_id, started_tok)?;
                            send_key_combo(&window, dispatch_delivery, "backspace", &[], &held)?;
                            std::thread::sleep(Duration::from_millis(15));
                        }
                        send_unicode_text(
                            &window,
                            dispatch_delivery,
                            text,
                            req.vault_fill,
                            &self.abort,
                            agent_id,
                            started_tok,
                        )?;
                        route = "cgevent_hid_unicode";
                        outcome = poll_verify_text_write(
                            el,
                            text,
                            replace_existing,
                            verify_before.as_deref(),
                            verify_input_kind,
                            is_sensitive,
                            &self.abort,
                            agent_id,
                            started_tok,
                        )?;
                    }
                    if outcome == TextWriteVerification::NotApplied
                        && !is_sensitive
                        && dispatch_delivery == Delivery::Foreground
                        && !text.is_empty()
                    {
                        let (fg_eff, fg_route) = self.deliver_paste_from_clipboard(
                            &window,
                            target_el.as_ref(),
                            Delivery::Foreground,
                            window_parked,
                            &req.kind,
                            replace_existing,
                            &held,
                            agent_id,
                            started_tok,
                            &set_effective_delivery,
                            || write_pasteboard_text(text, true),
                            "ax_menu_paste",
                            "transient_paste",
                        )?;
                        dispatch_delivery = fg_eff;
                        route = fg_route;
                        outcome = poll_verify_text_write(
                            el,
                            text,
                            replace_existing,
                            verify_before.as_deref(),
                            verify_input_kind,
                            is_sensitive,
                            &self.abort,
                            agent_id,
                            started_tok,
                        )?;
                    }
                    if outcome == TextWriteVerification::NotApplied {
                        return Err(text_input_not_applied_error(
                            &window.app,
                            &req.kind,
                            requested_delivery,
                        ));
                    }
                }
                Ok(json!({
                    "ok": true,
                    "delivery": dispatch_delivery,
                    "route": route,
                }))
            }
            "key" => {
                // SAFETY: IsSecureEventInputEnabled takes no arguments.
                if unsafe { IsSecureEventInputEnabled() != 0 } {
                    return Err(HelperError::secure_input());
                }
                let key = req
                    .key
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("key action requires key"))?;
                let probe = MacPreflightProbe { backend: self };
                let mut effective = resolve_keyboard_auto_delivery(
                    requested_delivery,
                    frontmost_application_pid() == Some(window.pid),
                    window_parked,
                    is_electron_like(&window),
                );
                set_effective_delivery(effective);
                if effective == Delivery::Foreground {
                    window = self.activate_and_wait(&window)?;
                } else if effective == Delivery::Background {
                    post_slps_focus_without_raise(window.pid as i32, window.window_id);
                }
                let mut report = evaluate_focus_preflight(
                    &probe,
                    &FocusPreflightInput {
                        window: &window,
                        action_kind: "key",
                        delivery: effective,
                    },
                );
                if !report.ok
                    && requested_delivery == Delivery::Auto
                    && is_healable_preflight(&report)
                {
                    effective = Delivery::Foreground;
                    set_effective_delivery(effective);
                    window = self.activate_and_wait(&window)?;
                    report = evaluate_focus_preflight(
                        &probe,
                        &FocusPreflightInput {
                            window: &window,
                            action_kind: "key",
                            delivery: effective,
                        },
                    );
                }
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }
                let dispatch_delivery = match effective {
                    Delivery::Auto => Delivery::Foreground,
                    other => other,
                };
                set_effective_delivery(dispatch_delivery);
                self.abort.check(agent_id, started_tok)?;
                send_key_combo(&window, dispatch_delivery, key, &req.modifiers, &held)?;
                Ok(json!({
                    "ok": true,
                    "delivery": dispatch_delivery,
                    "key": key,
                }))
            }
            other => Err(HelperError::invalid(format!(
                "unsupported desktop action '{other}'"
            ))),
        }
    }

    pub fn wait_for_settle(&self, req: &WaitRequest) -> HelperResult<Value> {
        // SAFETY: read-only TCC preflight check.
        if !unsafe { AXIsProcessTrusted() } {
            return Err(missing_accessibility_error());
        }
        let agent_id = req.agent_id.as_deref();
        let started_tok = self.abort.snapshot(agent_id, req.escape_gen);
        self.abort.check(agent_id, started_tok)?;

        let window = self.resolve_window(req.window_id, req.pid)?;
        let quiet = Duration::from_millis(req.quiet_ms.unwrap_or(80).clamp(40, 5000));
        let timeout = Duration::from_millis(req.timeout_ms.unwrap_or(5000).clamp(100, 30_000));
        let started = Instant::now();

        let Some(state) = self
            .observer_registry
            .ensure_observing(window.pid, window.window_id)
        else {
            let target = quiet.min(timeout);
            while started.elapsed() < target {
                self.abort.check(agent_id, started_tok)?;
                std::thread::sleep(
                    Duration::from_millis(25).min(target.saturating_sub(started.elapsed())),
                );
            }
            return Ok(json!({
                "settled": true,
                "waitedMs": started.elapsed().as_millis() as u64,
                "route": "timer_fallback"
            }));
        };

        let initial_seq = state.mutation_seq();
        let mut seen = initial_seq;
        let mut last_change = Instant::now();
        let mut settled = false;

        while started.elapsed() < timeout {
            self.abort.check(agent_id, started_tok)?;
            let rem_quiet = quiet.saturating_sub(last_change.elapsed());
            let rem_total = timeout.saturating_sub(started.elapsed());
            if rem_quiet.is_zero() {
                settled = true;
                break;
            }
            let slice = rem_quiet.min(rem_total).min(Duration::from_millis(40));
            let now_seq = state.wait_for_change(seen, slice);
            if now_seq != seen {
                seen = now_seq;
                last_change = Instant::now();
            } else if last_change.elapsed() >= quiet {
                settled = true;
                break;
            }
        }

        Ok(json!({
            "settled": settled,
            "events": seen.saturating_sub(initial_seq),
            "waitedMs": started.elapsed().as_millis() as u64,
            "route": "ax_observer"
        }))
    }

    pub fn isolated(&self, req: &IsolatedRequest, lease_active: bool) -> HelperResult<Value> {
        if is_session_locked() {
            return Err(HelperError::session_locked());
        }
        if req.operation == "park" {
            let agent_id = req.agent_id.as_deref();
            let started_tok = self.abort.snapshot(agent_id, req.escape_gen);
            self.abort.check(agent_id, started_tok)?;
            let wid = req
                .window_id
                .ok_or_else(|| HelperError::invalid("isolated park requires windowId"))?;
            let win = self
                .lookup_window_by_id(wid)
                .filter(|w| req.pid.is_none_or(|p| w.pid == p))
                .ok_or_else(|| {
                    HelperError::not_found(format!("window {wid} not found for virtual display"))
                })?;
            let lease_scoped = lease_active && !req.persist;
            return self.park_window_with_offspace_recovery(
                req.session_id.as_deref(),
                &win,
                lease_scoped,
                agent_id,
                started_tok,
            );
        }
        // Only apply the caller's PID filter to single-window park/restore requests;
        // session close and restore-all must be able to restore windows across every PID.
        let filter_pid = if req.operation == "restore" && req.window_id.is_some() {
            req.pid
        } else {
            None
        };
        self.virtual_displays.handle_request(
            req,
            |wid| {
                self.lookup_window_by_id(wid)
                    .filter(|w| filter_pid.is_none_or(|p| w.pid == p))
            },
            set_window_frame_for_virtual_display,
        )
    }

    fn ensure_target_element_focused(
        &self,
        window: &WindowInfo,
        target_el: Option<&CFType>,
        delivery: Delivery,
        held: &HeldInputs,
        agent_id: Option<&str>,
        started_tok: AbortToken,
    ) -> HelperResult<()> {
        self.abort.check(agent_id, started_tok)?;
        if let Some(blocker) = active_os_auth_surface() {
            return Err(HelperError::new(
                "blocked_surface",
                format!(
                    "Refusing to focus element in '{}' while OS authentication/security surface '{}' is active.",
                    window.app, blocker
                ),
            ));
        }
        let Some(el) = target_el else {
            return Ok(());
        };
        let set_ok = set_ax_focused(el);
        let focused_now = ax_is_focused(el);
        if focused_now == Some(true) || (set_ok && focused_now.is_none()) {
            return Ok(());
        }
        if perform_ax_action(el, "AXPress") {
            let focus_deadline = Instant::now() + Duration::from_millis(100);
            loop {
                if ax_is_focused(el) == Some(true) {
                    return Ok(());
                }
                if Instant::now() >= focus_deadline {
                    break;
                }
                self.abort.check(agent_id, started_tok)?;
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        if let Some(bounds) = ax_element_bounds(el) {
            let (cx, cy) = clamp_to_displays(bounds.center().0, bounds.center().1);
            let probe = MacPreflightProbe { backend: self };
            let ptr_report = evaluate_pointer_preflight(
                &probe,
                &PointerPreflightInput {
                    window,
                    points: vec![(cx, cy)],
                    expected_window_bounds: Some(window.bounds),
                    expected_element_bounds: Some(bounds),
                    live_element_bounds: Some(bounds),
                    bounds_tolerance_px: DEFAULT_BOUNDS_TOLERANCE_PX,
                    delivery,
                },
            );
            if !check_focus_click_preflight(&ptr_report)? {
                return Ok(());
            }
            self.abort.check(agent_id, started_tok)?;
            if let Some(blocker) = active_os_auth_surface() {
                return Err(HelperError::new(
                    "blocked_surface",
                    format!(
                        "Refusing to click element in '{}' while OS authentication/security surface '{}' is active.",
                        window.app, blocker
                    ),
                ));
            }
            if delivery == Delivery::Foreground {
                self.note_agent_cursor(cx, cy);
            }
            send_mouse_click(
                window,
                delivery,
                cx,
                cy,
                false,
                1,
                held,
                &self.abort,
                agent_id,
                started_tok,
            )?;
            std::thread::sleep(Duration::from_millis(30));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn deliver_paste_from_clipboard(
        &self,
        window: &WindowInfo,
        target_el: Option<&CFType>,
        requested_delivery: Delivery,
        window_parked: bool,
        action_kind: &str,
        replace: bool,
        held: &HeldInputs,
        agent_id: Option<&str>,
        started_tok: AbortToken,
        set_effective_delivery: &impl Fn(Delivery),
        write_clipboard: impl FnOnce() -> HelperResult<isize>,
        menu_route: &'static str,
        key_route: &'static str,
    ) -> HelperResult<(Delivery, &'static str)> {
        let mut window = window.clone();
        let probe = MacPreflightProbe { backend: self };
        let mut effective = resolve_keyboard_auto_delivery(
            requested_delivery,
            frontmost_application_pid() == Some(window.pid),
            window_parked,
            is_electron_like(&window),
        );
        set_effective_delivery(effective);

        let preflight_delivery = match effective {
            Delivery::Auto => Delivery::Background,
            other => other,
        };
        if effective == Delivery::Foreground {
            window = self.activate_and_wait(&window)?;
        } else {
            post_slps_focus_without_raise(window.pid as i32, window.window_id);
        }
        let mut report = evaluate_focus_preflight(
            &probe,
            &FocusPreflightInput {
                window: &window,
                action_kind,
                delivery: preflight_delivery,
            },
        );
        if !report.ok && requested_delivery == Delivery::Auto && is_healable_preflight(&report) {
            effective = Delivery::Foreground;
            set_effective_delivery(effective);
            window = self.activate_and_wait(&window)?;
            report = evaluate_focus_preflight(
                &probe,
                &FocusPreflightInput {
                    window: &window,
                    action_kind,
                    delivery: effective,
                },
            );
        }
        if !report.ok {
            return Err(HelperError::preflight(&report));
        }

        self.abort.check(agent_id, started_tok)?;
        let snapshot = snapshot_pasteboard();
        let change_count = write_clipboard()?;
        let _restore_guard = ClipboardRestoreGuard::new(self, snapshot, change_count);

        match effective {
            Delivery::Background => {
                self.ensure_target_element_focused(
                    &window,
                    target_el,
                    Delivery::Background,
                    held,
                    agent_id,
                    started_tok,
                )?;
                if replace {
                    if !try_ax_menu_item(window.pid, &["Edit", "Select All"]) {
                        send_key_combo(&window, Delivery::Background, "a", &["meta".into()], held)?;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                if try_ax_menu_item(window.pid, &["Edit", "Paste"]) {
                    return Ok((Delivery::Background, menu_route));
                }
                send_key_combo(&window, Delivery::Background, "v", &["meta".into()], held)?;
                Ok((Delivery::Background, key_route))
            }
            Delivery::Auto => {
                // Unparked native app under Auto: try silent AX Edit > Paste first only when the
                // target element is not explicitly unfocused; otherwise elevate to foreground and
                // focus it before sending Cmd+V so edits never land in the wrong field.
                if should_try_auto_ax_menu_paste(target_el.and_then(ax_is_focused)) {
                    let mut select_ok = true;
                    if replace {
                        select_ok = try_ax_menu_item(window.pid, &["Edit", "Select All"]);
                        if select_ok {
                            std::thread::sleep(Duration::from_millis(15));
                        }
                    }
                    if select_ok && try_ax_menu_item(window.pid, &["Edit", "Paste"]) {
                        set_effective_delivery(Delivery::Background);
                        return Ok((Delivery::Background, menu_route));
                    }
                }
                effective = Delivery::Foreground;
                set_effective_delivery(effective);
                window = self.activate_and_wait(&window)?;
                let fg_report = evaluate_focus_preflight(
                    &probe,
                    &FocusPreflightInput {
                        window: &window,
                        action_kind,
                        delivery: Delivery::Foreground,
                    },
                );
                if !fg_report.ok {
                    return Err(HelperError::preflight(&fg_report));
                }
                self.ensure_target_element_focused(
                    &window,
                    target_el,
                    Delivery::Foreground,
                    held,
                    agent_id,
                    started_tok,
                )?;
                if replace {
                    send_key_combo(&window, Delivery::Foreground, "a", &["meta".into()], held)?;
                    std::thread::sleep(Duration::from_millis(15));
                }
                send_key_combo(&window, Delivery::Foreground, "v", &["meta".into()], held)?;
                Ok((Delivery::Foreground, key_route))
            }
            Delivery::Foreground => {
                self.ensure_target_element_focused(
                    &window,
                    target_el,
                    Delivery::Foreground,
                    held,
                    agent_id,
                    started_tok,
                )?;
                if replace {
                    send_key_combo(&window, Delivery::Foreground, "a", &["meta".into()], held)?;
                    std::thread::sleep(Duration::from_millis(15));
                }
                send_key_combo(&window, Delivery::Foreground, "v", &["meta".into()], held)?;
                Ok((Delivery::Foreground, key_route))
            }
        }
    }

    fn resolve_window(&self, window_id: Option<u64>, pid: Option<u32>) -> HelperResult<WindowInfo> {
        if let Some(wid) = window_id {
            if let Some(win) = self.lookup_window_by_id(wid) {
                if pid.is_none_or(|p| p == win.pid) {
                    return Ok(win);
                }
            }
            return Err(HelperError::not_found(format!(
                "window {wid} is not available or has closed"
            )));
        }
        let windows = self.list_windows(pid, None)?;
        windows
            .into_iter()
            .next()
            .ok_or_else(|| HelperError::not_found("no matching on-screen window found"))
    }

    fn resolve_action_point(
        &self,
        window: &WindowInfo,
        req: &ActRequest,
    ) -> HelperResult<(f64, f64)> {
        if let (Some(x), Some(y)) = (req.x, req.y) {
            return Ok((x, y));
        }
        if let Some(bounds) = req.node_bounds {
            if bounds.is_valid() {
                return Ok(bounds.center());
            }
        }
        if req.node_id.is_some() || req.node_path.is_some() {
            if let Ok(el) = self.resolve_target_element(window, req) {
                if let Some(b) = ax_element_bounds(&el) {
                    return Ok(b.center());
                }
            }
        }
        Err(HelperError::invalid(
            "action requires coordinates (x, y) or a target element with bounds",
        ))
    }
}

fn is_session_locked() -> bool {
    // SAFETY: CGSessionCopyCurrentDictionary returns a retained CFDictionary or null.
    let dict = unsafe { CGSessionCopyCurrentDictionary() };
    if dict.is_null() {
        return true;
    }
    // SAFETY: wrapping retained dictionary from CGSessionCopyCurrentDictionary.
    let dict: CFDictionary<CFString, CFType> =
        unsafe { CFDictionary::wrap_under_create_rule(dict) };
    let locked = dict
        .find(CFString::from_static_string("CGSSessionScreenIsLocked"))
        .and_then(|v| v.downcast::<CFBoolean>())
        .is_some_and(bool::from);
    if locked {
        return true;
    }
    let on_console = dict
        .find(CFString::from_static_string("kCGSessionOnConsoleKey"))
        .and_then(|v| v.downcast::<CFBoolean>())
        .map(bool::from);
    on_console == Some(false)
}

struct MacPreflightProbe<'a> {
    backend: &'a Backend,
}

impl PreflightProbe for MacPreflightProbe<'_> {
    fn live_window(&self, window_id: u64, pid: u32) -> Option<LiveWindowState> {
        let win = self.backend.lookup_window_by_id(window_id)?;
        if win.pid != pid {
            return None;
        }
        let app_hidden = app_info_for_pid(pid).is_some_and(|a| a.hidden);
        let minimized = ax_window_minimized(&win).unwrap_or(win.minimized);
        Some(LiveWindowState {
            exists: true,
            visible: win.on_current_space && !app_hidden,
            minimized,
            on_current_space: win.on_current_space,
            app_hidden,
            bounds: win.bounds,
        })
    }

    fn hit_test(&self, _window_id: u64, pid: u32, x: f64, y: f64) -> HitTestResult {
        const K_AX_ERROR_NO_VALUE: i32 = -25212;
        // SAFETY: AXUIElementCreateSystemWide returns a retained AXUIElementRef.
        let sys_raw = unsafe { AXUIElementCreateSystemWide() };
        if !sys_raw.is_null() {
            // SAFETY: wrapping retained AXUIElementRef.
            let sys = unsafe { CFType::wrap_under_create_rule(sys_raw) };
            // SAFETY: sets per-IPC timeout on sys handle.
            unsafe {
                AXUIElementSetMessagingTimeout(sys.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS)
            };
            let mut hit_raw: CFTypeRef = std::ptr::null();
            // SAFETY: querying topmost AX element at Quartz screen coordinates (x, y).
            let status = unsafe {
                AXUIElementCopyElementAtPosition(
                    sys.as_CFTypeRef(),
                    x as f32,
                    y as f32,
                    &mut hit_raw,
                )
            };
            if status == 0 && !hit_raw.is_null() {
                // SAFETY: wrapping retained hit element.
                let hit = unsafe { CFType::wrap_under_create_rule(hit_raw) };
                let mut hit_pid: i32 = 0;
                // SAFETY: reading owner PID of hit AXUIElementRef.
                let pid_ok = unsafe { AXUIElementGetPid(hit.as_CFTypeRef(), &mut hit_pid) == 0 };
                let role = ax_copy_attr(&hit, "AXRole")
                    .and_then(|v| v.downcast::<CFString>())
                    .map(|s| normalize_macos_role(&s.to_string()));
                if pid_ok && hit_pid > 0 {
                    let hit_pid_u32 = hit_pid as u32;
                    if hit_pid_u32 == pid {
                        return HitTestResult::Matched {
                            pid: hit_pid_u32,
                            role,
                        };
                    }
                    let app = app_info_for_pid(hit_pid_u32).map(|a| a.name);
                    return HitTestResult::WrongOwner {
                        pid: hit_pid_u32,
                        app,
                        role,
                    };
                }
            }
        }

        // Fallback to application-scoped AX hit-test when system-wide query cannot resolve.
        // SAFETY: AXUIElementCreateApplication returns a retained handle.
        let app_raw = unsafe { AXUIElementCreateApplication(pid as i32) };
        if app_raw.is_null() {
            return HitTestResult::Unavailable;
        }
        // SAFETY: wrapping retained application element.
        let app_el = unsafe { CFType::wrap_under_create_rule(app_raw) };
        // SAFETY: setting per-IPC timeout.
        unsafe { AXUIElementSetMessagingTimeout(app_el.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS) };
        let mut hit_raw: CFTypeRef = std::ptr::null();
        // SAFETY: querying app-scoped AX element at Quartz screen coordinates (x, y).
        let status = unsafe {
            AXUIElementCopyElementAtPosition(
                app_el.as_CFTypeRef(),
                x as f32,
                y as f32,
                &mut hit_raw,
            )
        };
        if status == 0 && !hit_raw.is_null() {
            // SAFETY: wrapping retained hit element.
            let hit = unsafe { CFType::wrap_under_create_rule(hit_raw) };
            let role = ax_copy_attr(&hit, "AXRole")
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| normalize_macos_role(&s.to_string()));
            HitTestResult::Matched { pid, role }
        } else if status == K_AX_ERROR_NO_VALUE {
            HitTestResult::NoElement
        } else {
            HitTestResult::Unavailable
        }
    }

    fn occlusion_at(&self, window_id: u64, x: f64, y: f64) -> OcclusionResult {
        // SAFETY: CGWindowListCopyWindowInfo returns windows in front-to-back z-order.
        let list = unsafe { CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | EXCLUDE_DESKTOP, 0) };
        if list.is_null() {
            return OcclusionResult::Unavailable;
        }
        // SAFETY: list is a retained CFArray returned by CGWindowListCopyWindowInfo.
        let list: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(list) };
        let front_pid = frontmost_application_pid();
        let mut first_non_security_occluder: Option<(u64, String, i64)> = None;
        for item in list.iter() {
            let raw = item.as_CFTypeRef();
            if raw.is_null() {
                continue;
            }
            // SAFETY: each entry in CGWindowListCopyWindowInfo is a CFDictionary.
            let info: CFDictionary<CFString, CFType> =
                unsafe { CFDictionary::wrap_under_get_rule(raw as CFDictionaryRef) };
            let number = |key: &'static str| {
                info.find(CFString::from_static_string(key))
                    .and_then(|v| v.downcast::<CFNumber>())
                    .and_then(|n| n.to_f64())
            };
            if number("kCGWindowAlpha").unwrap_or(0.0) <= 0.0 {
                continue;
            }
            if info
                .find(CFString::from_static_string("kCGWindowIsOnscreen"))
                .and_then(|v| v.downcast::<CFBoolean>())
                .is_some_and(|b| !bool::from(b))
            {
                continue;
            }
            let layer = number("kCGWindowLayer").unwrap_or(0.0).round() as i64;
            let owner_pid = number("kCGWindowOwnerPID").map(|v| v as u32);
            let owner = info
                .find(CFString::from_static_string("kCGWindowOwnerName"))
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string())
                .unwrap_or_default();
            let win_name = info
                .find(CFString::from_static_string("kCGWindowName"))
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string())
                .unwrap_or_default();
            let Some(bounds_dict) = info
                .find(CFString::from_static_string("kCGWindowBounds"))
                .and_then(|v| v.downcast::<CFDictionary>())
            else {
                continue;
            };
            // SAFETY: kCGWindowBounds is a CFDictionary of CFString -> CFNumber.
            let bounds_dict: CFDictionary<CFString, CFType> =
                unsafe { CFDictionary::wrap_under_get_rule(bounds_dict.as_concrete_TypeRef()) };
            let side = |key: &'static str| {
                bounds_dict
                    .find(CFString::from_static_string(key))
                    .and_then(|v| v.downcast::<CFNumber>())
                    .and_then(|n| n.to_f64())
            };
            let (Some(wx), Some(wy), Some(ww), Some(wh)) =
                (side("X"), side("Y"), side("Width"), side("Height"))
            else {
                continue;
            };
            let bounds = Rect {
                x: wx,
                y: wy,
                w: ww,
                h: wh,
            };
            let owner_is_frontmost = owner_pid.is_some() && owner_pid == front_pid;
            let security_owner =
                is_security_occluder_window(&owner, layer, bounds, owner_is_frontmost);
            if !security_owner
                && (layer < 0 || is_clickthrough_system_overlay(&owner, &win_name, layer))
            {
                continue;
            }
            if x >= wx && x <= wx + ww && y >= wy && y <= wy + wh {
                let top_wid = number("kCGWindowNumber").map(|v| v as u64).unwrap_or(0);
                if top_wid == window_id {
                    if let Some((occ_wid, occ_owner, occ_layer)) = first_non_security_occluder {
                        return OcclusionResult::Occluded {
                            window_id: occ_wid,
                            owner: occ_owner,
                            layer: occ_layer,
                            security_surface: false,
                        };
                    }
                    return OcclusionResult::Clear;
                }
                if security_owner {
                    return OcclusionResult::Occluded {
                        window_id: top_wid,
                        owner,
                        layer,
                        security_surface: true,
                    };
                }
                if first_non_security_occluder.is_none() {
                    first_non_security_occluder = Some((top_wid, owner, layer));
                }
            }
        }
        if let Some((occ_wid, occ_owner, occ_layer)) = first_non_security_occluder {
            return OcclusionResult::Occluded {
                window_id: occ_wid,
                owner: occ_owner,
                layer: occ_layer,
                security_surface: false,
            };
        }
        OcclusionResult::TargetNotVisibleAtPoint
    }

    fn focus_owner(&self) -> FocusOwnerResult {
        if let Some(pid) = live_frontmost_pid() {
            let app = ns_running_app_info(pid)
                .map(|a| a.name)
                .filter(|s| !s.is_empty());
            return FocusOwnerResult::Owner {
                pid,
                app,
                window_id: None,
            };
        }
        if let Some(ns) = ns_workspace_frontmost_identity() {
            return FocusOwnerResult::Owner {
                pid: ns.pid,
                app: (!ns.name.is_empty()).then_some(ns.name),
                window_id: None,
            };
        }
        FocusOwnerResult::Unavailable
    }
}

struct ClipboardRestoreGuard<'a> {
    backend: &'a Backend,
    snapshot: Option<ClipboardSnapshot>,
    change_count: isize,
}

impl<'a> ClipboardRestoreGuard<'a> {
    fn new(backend: &'a Backend, snapshot: ClipboardSnapshot, change_count: isize) -> Self {
        Self {
            backend,
            snapshot: Some(snapshot),
            change_count,
        }
    }
}

impl Drop for ClipboardRestoreGuard<'_> {
    fn drop(&mut self) {
        if let Some(snapshot) = self.snapshot.take() {
            self.backend
                .schedule_clipboard_restore(snapshot, self.change_count);
        }
    }
}

fn resolve_auto_delivery(
    requested: Delivery,
    is_frontmost: bool,
    window_parked: bool,
    needs_foreground_unparked: bool,
) -> Delivery {
    match requested {
        Delivery::Foreground => Delivery::Foreground,
        Delivery::Background => Delivery::Background,
        Delivery::Auto => {
            // Check parked before frontmost so a parked window that is still frontmost never warps
            // the physical HID cursor onto the off-screen virtual display.
            if window_parked {
                Delivery::Background
            } else if is_frontmost || needs_foreground_unparked {
                Delivery::Foreground
            } else {
                Delivery::Auto
            }
        }
    }
}

/// Keyboard and paste actions on Mac Catalyst / Electron windows require foreground activation
/// even when parked on a virtual display, because inactive Catalyst/Electron windows drop
/// background PID key events and disable `Edit > Paste`.
fn resolve_keyboard_auto_delivery(
    requested: Delivery,
    is_frontmost: bool,
    window_parked: bool,
    is_electron_or_catalyst: bool,
) -> Delivery {
    match requested {
        Delivery::Foreground => Delivery::Foreground,
        Delivery::Background => Delivery::Background,
        Delivery::Auto => {
            if is_electron_or_catalyst {
                Delivery::Foreground
            } else if window_parked {
                Delivery::Background
            } else if is_frontmost {
                Delivery::Foreground
            } else {
                Delivery::Auto
            }
        }
    }
}

fn is_healable_preflight(report: &PreflightReport) -> bool {
    let security_blocked = report.checks.iter().any(|c| {
        c.check == PreflightCheck::NotOccluded
            && c.status == PreflightStatus::Fail
            && c.details.as_ref().is_some_and(|d| {
                d.get("securitySurface").and_then(Value::as_bool) == Some(true)
                    || d.get("occludedBy")
                        .and_then(Value::as_str)
                        .is_some_and(is_security_or_password_occluder)
            })
    });
    if security_blocked {
        return false;
    }
    match report.failed_check {
        Some(
            PreflightCheck::Visible
            | PreflightCheck::NotOccluded
            | PreflightCheck::BoundsTolerance
            | PreflightCheck::FocusOwner,
        ) => true,
        // NOT_OCCLUDED already ran before HIT_TEST and verified no security surface occludes the
        // target point. Still fail closed unless HitTest reported a known, non-security owner.
        Some(PreflightCheck::HitTest) => report.checks.iter().any(|c| {
            c.check == PreflightCheck::HitTest
                && c.status == PreflightStatus::Fail
                && c.details.as_ref().is_some_and(|d| {
                    d.get("hitPid").and_then(Value::as_u64).is_some()
                        && d.get("hitApp").and_then(Value::as_str).is_some_and(|app| {
                            !app.is_empty()
                                && !is_security_or_password_occluder(app)
                                && !is_coreservices_ui_agent(app)
                        })
                })
        }),
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FrontmostIdentity {
    pid: u32,
    name: String,
    bundle_id: Option<String>,
}

/// Queries WindowServer directly via Accessibility so headless CLI helpers without a running
/// main-thread `NSRunLoop` observe live focus changes instead of stale `NSWorkspace` caches.
fn live_frontmost_pid_via_ax() -> Option<u32> {
    // SAFETY: AXUIElementCreateSystemWide returns a retained AXUIElementRef or null.
    let sys_raw = unsafe { AXUIElementCreateSystemWide() };
    if sys_raw.is_null() {
        return None;
    }
    // SAFETY: wrapping retained system-wide AXUIElementRef.
    let sys = unsafe { CFType::wrap_under_create_rule(sys_raw) };
    // SAFETY: sets per-IPC timeout so a hung AX server cannot stall callers.
    unsafe { AXUIElementSetMessagingTimeout(sys.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS) };
    let focused_app = ax_copy_attr(&sys, "AXFocusedApplication")?;
    let mut pid: i32 = 0;
    // SAFETY: reading owner PID of retained AXUIElementRef.
    let status = unsafe { AXUIElementGetPid(focused_app.as_CFTypeRef(), &mut pid) };
    if status == 0 && pid > 0 {
        Some(pid as u32)
    } else {
        None
    }
}

fn live_frontmost_pid_via_his() -> Option<u32> {
    let sl = skylight();
    let (get_front, get_pid) = (sl.get_front_process?, sl.get_process_pid?);
    let mut psn = ProcessSerialNumber::default();
    // SAFETY: GetFrontProcess writes the frontmost PSN into a valid ProcessSerialNumber struct.
    if unsafe { get_front(&mut psn) } != 0 {
        return None;
    }
    let mut pid: i32 = 0;
    // SAFETY: GetProcessPID resolves the PID for the live ProcessSerialNumber.
    if unsafe { get_pid(&psn, &mut pid) } == 0 && pid > 0 {
        Some(pid as u32)
    } else {
        None
    }
}

fn live_frontmost_pid() -> Option<u32> {
    live_frontmost_pid_via_ax().or_else(live_frontmost_pid_via_his)
}

fn ns_workspace_frontmost_identity() -> Option<FrontmostIdentity> {
    let mut out = None;
    autoreleasepool(|_| {
        let Some(ws_cls) = AnyClass::get(c"NSWorkspace") else {
            return;
        };
        // SAFETY: NSWorkspace.sharedWorkspace.frontmostApplication returns an optional NSRunningApplication.
        unsafe {
            let ws: Retained<AnyObject> = msg_send![ws_cls, sharedWorkspace];
            let app: Option<Retained<AnyObject>> = msg_send![&*ws, frontmostApplication];
            if let Some(app) = app {
                let pid: i32 = msg_send![&*app, processIdentifier];
                if pid > 0 {
                    let name: Option<Retained<NSString>> = msg_send![&*app, localizedName];
                    let bundle: Option<Retained<NSString>> = msg_send![&*app, bundleIdentifier];
                    out = Some(FrontmostIdentity {
                        pid: pid as u32,
                        name: name
                            .map(|s| strip_bidi_controls(&s.to_string()))
                            .unwrap_or_default(),
                        bundle_id: bundle.map(|s| s.to_string()),
                    });
                }
            }
        }
    });
    out
}

fn select_frontmost_pid(live_ax_pid: Option<u32>, ns_ws_pid: Option<u32>) -> Option<u32> {
    live_ax_pid.or(ns_ws_pid)
}

fn resolve_app_frontmost(pid: u32, live_front: Option<u32>, ns_is_active: bool) -> bool {
    match live_front {
        Some(front_pid) => pid == front_pid,
        None => ns_is_active,
    }
}

fn apply_live_frontmost_to_apps(apps: &mut [AppInfo], live_front: Option<u32>) {
    for app in apps.iter_mut() {
        app.frontmost = resolve_app_frontmost(app.pid, live_front, app.frontmost);
    }
}

fn frontmost_application_pid() -> Option<u32> {
    select_frontmost_pid(
        live_frontmost_pid(),
        ns_workspace_frontmost_identity().map(|id| id.pid),
    )
}

fn current_mouse_location() -> Option<CGPoint> {
    // SAFETY: CGEventCreate(NULL) returns a retained dummy event holding the current cursor location.
    let ev = unsafe { CGEventCreate(std::ptr::null_mut()) };
    if ev.is_null() {
        return None;
    }
    // SAFETY: ev is a valid non-null CGEventRef.
    let pt = unsafe { CGEventGetLocation(ev) };
    // SAFETY: releasing retained CGEventRef.
    unsafe { CFRelease(ev) };
    Some(pt)
}

fn ns_running_app_info(pid: u32) -> Option<AppInfo> {
    let pid_i32 = i32::try_from(pid).ok().filter(|&p| p > 0)?;
    let mut out = None;
    autoreleasepool(|_| {
        let Some(cls) = AnyClass::get(c"NSRunningApplication") else {
            return;
        };
        // SAFETY: O(1) lookup of NSRunningApplication by validated positive process identifier.
        unsafe {
            let app: Option<Retained<AnyObject>> =
                msg_send![cls, runningApplicationWithProcessIdentifier: pid_i32];
            if let Some(app) = app {
                let name: Option<Retained<NSString>> = msg_send![&*app, localizedName];
                let bundle: Option<Retained<NSString>> = msg_send![&*app, bundleIdentifier];
                let exe_url: Option<Retained<AnyObject>> = msg_send![&*app, executableURL];
                let executable = exe_url.and_then(|url| {
                    let path: Option<Retained<NSString>> = msg_send![&*url, path];
                    path.map(|s| s.to_string())
                });
                let frontmost: bool = msg_send![&*app, isActive];
                let hidden: bool = msg_send![&*app, isHidden];
                out = Some(AppInfo {
                    pid,
                    name: name
                        .map(|s| strip_bidi_controls(&s.to_string()))
                        .unwrap_or_default(),
                    bundle_id: bundle.map(|s| s.to_string()),
                    executable,
                    frontmost,
                    hidden,
                });
            }
        }
    });
    out
}

fn frontmost_identity_for_pid(pid: u32) -> Option<FrontmostIdentity> {
    let info = ns_running_app_info(pid)?;
    Some(FrontmostIdentity {
        pid,
        name: info.name,
        bundle_id: info.bundle_id,
    })
}

fn app_info_for_pid(pid: u32) -> Option<AppInfo> {
    let mut info = ns_running_app_info(pid)?;
    info.frontmost = resolve_app_frontmost(pid, frontmost_application_pid(), info.frontmost);
    Some(info)
}

fn cf_window_list_contains_window_id(list: &CFArray<CFType>, window_id: u32) -> bool {
    let target = i64::from(window_id);
    for item in list.iter() {
        let Some(dict) = item.downcast::<CFDictionary>() else {
            continue;
        };
        // SAFETY: `downcast::<CFDictionary>()` verified the runtime CFTypeID is CFDictionary.
        let info: CFDictionary<CFString, CFType> =
            unsafe { CFDictionary::wrap_under_get_rule(dict.as_concrete_TypeRef()) };
        if let Some(id) = info
            .find(CFString::from_static_string("kCGWindowNumber"))
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|n| n.to_i64())
        {
            if id == target {
                return true;
            }
        }
    }
    false
}

fn is_window_on_current_space(window_id: u32) -> bool {
    if window_id == 0 {
        return false;
    }
    // Check membership against the global on-screen list rather than OPTION_INCLUDING_WINDOW,
    // which CoreGraphics returns unconditionally even when the window sits on another Space.
    // SAFETY: CGWindowListCopyWindowInfo returns a retained CFArray or null.
    let list = unsafe { CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | EXCLUDE_DESKTOP, 0) };
    if list.is_null() {
        return false;
    }
    // SAFETY: list is a non-null retained CFArray.
    let list: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(list) };
    cf_window_list_contains_window_id(&list, window_id)
}

struct ScreenScale {
    qx: f64,
    qy: f64,
    w: f64,
    h: f64,
    scale: f64,
}

fn snapshot_screen_scales() -> (f64, Vec<ScreenScale>) {
    let mut primary_scale = 2.0;
    let mut rects = Vec::new();
    autoreleasepool(|_| {
        if let Some(screen_cls) = AnyClass::get(c"NSScreen") {
            // SAFETY: querying NSScreen.screens once outside the window loop.
            unsafe {
                let screens: Retained<AnyObject> = msg_send![screen_cls, screens];
                let count: usize = msg_send![&*screens, count];
                if count == 0 {
                    return;
                }
                let primary: Retained<AnyObject> = msg_send![&*screens, objectAtIndex: 0usize];
                let primary_frame: NSRect = msg_send![&*primary, frame];
                let primary_h = primary_frame.size.height;
                let primary_factor: f64 = msg_send![&*primary, backingScaleFactor];
                if primary_factor.is_finite() && primary_factor > 0.0 {
                    primary_scale = primary_factor;
                }
                rects.reserve(count);
                for i in 0..count {
                    let screen: Retained<AnyObject> = msg_send![&*screens, objectAtIndex: i];
                    let frame: NSRect = msg_send![&*screen, frame];
                    let factor: f64 = msg_send![&*screen, backingScaleFactor];
                    let scale = if factor.is_finite() && factor > 0.0 {
                        factor
                    } else {
                        primary_scale
                    };
                    rects.push(ScreenScale {
                        qx: frame.origin.x,
                        qy: primary_h - (frame.origin.y + frame.size.height),
                        w: frame.size.width,
                        h: frame.size.height,
                        scale,
                    });
                }
            }
        }
    });
    (primary_scale, rects)
}

fn scale_for_rect(rect: Rect, primary_scale: f64, screens: &[ScreenScale]) -> f64 {
    let (cx, cy) = rect.center();
    for s in screens {
        if cx >= s.qx && cx <= s.qx + s.w && cy >= s.qy && cy <= s.qy + s.h {
            return s.scale;
        }
    }
    primary_scale
}

fn parse_cg_window_info<F>(
    info: &CFDictionary<CFString, CFType>,
    own_pid: u32,
    on_current_space: bool,
    lookup_app: F,
    primary_scale: f64,
    screens: &[ScreenScale],
    direct_lookup: bool,
) -> Option<WindowInfo>
where
    F: FnOnce(u32) -> Option<AppInfo>,
{
    let number = |key: &'static str| {
        info.find(CFString::from_static_string(key))
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|n| n.to_f64())
    };
    let text = |key: &'static str| {
        info.find(CFString::from_static_string(key))
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string())
            .unwrap_or_default()
    };
    let pid = number("kCGWindowOwnerPID")? as u32;
    if pid == own_pid || number("kCGWindowLayer").unwrap_or(1.0) != 0.0 {
        return None;
    }
    if !direct_lookup && number("kCGWindowAlpha").unwrap_or(0.0) <= 0.0 {
        return None;
    }
    let window_id = number("kCGWindowNumber").map(|v| v as u64)?;
    let bounds_dict = info
        .find(CFString::from_static_string("kCGWindowBounds"))
        .and_then(|v| v.downcast::<CFDictionary>())?;
    // SAFETY: kCGWindowBounds is a CFDictionary of CFString -> CFNumber.
    let bounds_dict: CFDictionary<CFString, CFType> =
        unsafe { CFDictionary::wrap_under_get_rule(bounds_dict.as_concrete_TypeRef()) };
    let side = |key: &'static str| {
        bounds_dict
            .find(CFString::from_static_string(key))
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|n| n.to_f64())
    };
    let (x, y, w, h) = (side("X")?, side("Y")?, side("Width")?, side("Height")?);
    let app_info = lookup_app(pid);
    let title = strip_bidi_controls(&text("kCGWindowName"));
    if !direct_lookup {
        if on_current_space {
            if w < 24.0 || h < 24.0 {
                return None;
            }
        } else if app_info.is_none() || title.is_empty() || w < 64.0 || h < 64.0 {
            return None;
        }
    }
    let app_name = {
        let owner = strip_bidi_controls(&text("kCGWindowOwnerName"));
        if owner.is_empty() {
            app_info
                .as_ref()
                .map(|a| a.name.clone())
                .unwrap_or_default()
        } else {
            owner
        }
    };
    let bundle_id = app_info.as_ref().and_then(|a| a.bundle_id.clone());
    let bounds = Rect { x, y, w, h };
    Some(WindowInfo {
        window_id,
        pid,
        app: app_name,
        bundle_id,
        title,
        bounds,
        scale: scale_for_rect(bounds, primary_scale, screens),
        frontmost: on_current_space && app_info.as_ref().is_some_and(|a| a.frontmost),
        on_current_space,
        minimized: false,
        elevated: false,
    })
}

fn proc_start_time(pid: u32) -> Option<(u64, u64)> {
    // SAFETY: proc_bsdinfo is a plain C POD struct where all-zero bytes are valid.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: proc_pidinfo writes a proc_bsdinfo struct of exact size `size`.
    let n = unsafe {
        proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    if n == size {
        Some((info.pbi_start_tvsec, info.pbi_start_tvusec))
    } else {
        None
    }
}

fn set_app_ax_bool(app_el: &CFType, attr: &'static str) -> bool {
    let yes = CFBoolean::true_value();
    // SAFETY: setting boolean AX attribute on a valid retained application AXUIElementRef.
    unsafe {
        AXUIElementSetAttributeValue(
            app_el.as_CFTypeRef(),
            CFString::from_static_string(attr).as_concrete_TypeRef(),
            yes.as_CFTypeRef(),
        ) == 0
    }
}

fn window_ax_missing_error(window: &WindowInfo) -> HelperError {
    if !window.on_current_space {
        HelperError::new(
            "window_off_space",
            format!(
                "window {} ({}) is on another Space and cannot be read until activated or brought to the current Space",
                window.window_id, window.app
            ),
        )
    } else {
        HelperError::new(
            "window_ax_unavailable",
            format!(
                "window {} ({}) did not expose an accessibility window handle",
                window.window_id, window.app
            ),
        )
    }
}

fn is_bundle_id(target: &str) -> bool {
    target.contains('.')
        && !target.starts_with('.')
        && !target.starts_with('-')
        && !target.ends_with('.')
        && !target.contains("..")
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_blocked_launch_identity(name: &str, bundle_id: Option<&str>) -> bool {
    const BLOCKED_BUNDLE_FRAGS: &[&str] = &[
        "1password",
        "agilebits",
        "bitwarden",
        "keychainaccess",
        "keepassxc",
        "keepass",
        "protonpass",
        "proton.pass",
        "dashlane",
        "lastpass",
        "enpass",
        "roboform",
        "nordpass",
        "com.apple.securityagent",
        "com.apple.authorizationhost",
        "com.apple.localauthentication",
        "com.apple.loginwindow",
        "com.apple.screensaver",
        "com.apple.passwords",
        "com.apple.systempreferences",
        "com.apple.coreservicesuiagent",
        "com.nodelike.sikemux",
    ];
    const BLOCKED_NAMES: &[&str] = &[
        "1password",
        "bitwarden",
        "keychain access",
        "keepassxc",
        "proton pass",
        "dashlane",
        "lastpass",
        "roboform",
        "nordpass",
        "enpass",
        "passwords",
        "system settings",
        "system preferences",
        "securityagent",
        "authorizationhost",
        "localauthentication",
        "coreservicesuiagent",
        "sikemux",
        "sikemux dev",
        "sikemux notch",
    ];
    let lower = name.trim().to_lowercase();
    let mut norm = lower.as_str();
    while let Some(stripped) = norm.strip_suffix(".app") {
        norm = stripped.trim();
    }
    if BLOCKED_BUNDLE_FRAGS
        .iter()
        .any(|frag| lower.contains(frag) || norm.contains(frag))
        || BLOCKED_NAMES
            .iter()
            .any(|blocked| lower == *blocked || norm == *blocked)
    {
        return true;
    }
    if let Some(bid) = bundle_id {
        let bid_lower = bid.trim().to_lowercase();
        if !bid_lower.is_empty()
            && BLOCKED_BUNDLE_FRAGS
                .iter()
                .any(|frag| bid_lower.contains(frag))
        {
            return true;
        }
    }
    false
}

fn resolve_macos_app_identity(
    target: &str,
    bundle_mode: bool,
) -> Option<(Option<String>, Option<String>, Option<String>)> {
    let mut result = None;
    autoreleasepool(|_| {
        let (Some(ws_cls), Some(bundle_cls)) =
            (AnyClass::get(c"NSWorkspace"), AnyClass::get(c"NSBundle"))
        else {
            return;
        };
        // SAFETY: read-only LaunchServices/NSBundle lookup on sharedWorkspace.
        unsafe {
            let ws: Retained<AnyObject> = msg_send![ws_cls, sharedWorkspace];
            let ns_target = NSString::from_str(target);
            let bundle_obj: Option<Retained<AnyObject>> = if bundle_mode {
                let url: Option<Retained<AnyObject>> =
                    msg_send![&*ws, URLForApplicationWithBundleIdentifier: &*ns_target];
                url.and_then(|u| msg_send![bundle_cls, bundleWithURL: &*u])
            } else {
                let full_path: Option<Retained<NSString>> =
                    msg_send![&*ws, fullPathForApplication: &*ns_target];
                full_path.and_then(|p| msg_send![bundle_cls, bundleWithPath: &*p])
            };
            let Some(bundle) = bundle_obj else {
                return;
            };
            let bid: Option<Retained<NSString>> = msg_send![&*bundle, bundleIdentifier];
            let ns_string_cls = AnyClass::get(c"NSString");
            let info_string = |key: &str| -> Option<String> {
                let cls = ns_string_cls?;
                let ns_key = NSString::from_str(key);
                let obj: Option<Retained<AnyObject>> =
                    msg_send![&*bundle, objectForInfoDictionaryKey: &*ns_key];
                let obj = obj?;
                let is_str: bool = msg_send![&*obj, isKindOfClass: cls];
                if !is_str {
                    return None;
                }
                obj.downcast::<NSString>().ok().map(|s| s.to_string())
            };
            let display = info_string("CFBundleDisplayName");
            let name = info_string("CFBundleName");
            let path: Option<Retained<NSString>> = msg_send![&*bundle, bundlePath];
            let stem = path.as_ref().and_then(|p| {
                Path::new(&p.to_string())
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_owned)
            });
            result = Some((bid.map(|s| s.to_string()), display.or(name), stem));
        }
    });
    result
}

const MIN_AUTH_DIALOG_DIM_PX: f64 = 50.0;

fn is_strict_os_auth_owner(name: &str) -> bool {
    let lower = name.to_lowercase();
    [
        "securityagent",
        "localauthentication",
        "authorizationhost",
        "loginwindow",
        "screensaver",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn is_coreservices_ui_agent(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("coreservicesuiagent") || lower.contains("coreservices.uiagent")
}

/// Only treat `CoreServicesUIAgent` as a blocking OS auth/security dialog when it owns a visible,
/// on-screen, non-trivial (`>= 50x50`) window that is either above layer 0 (sheet/modal/alert) or
/// currently frontmost — ignoring hidden, status-bar, or helper windows.
fn is_blocking_os_auth_window(
    owner: &str,
    layer: i64,
    bounds: Rect,
    owner_is_frontmost: bool,
) -> bool {
    if is_strict_os_auth_owner(owner) {
        return layer > 0 || owner_is_frontmost;
    }
    if is_coreservices_ui_agent(owner) {
        return bounds.w >= MIN_AUTH_DIALOG_DIM_PX
            && bounds.h >= MIN_AUTH_DIALOG_DIM_PX
            && (layer > 0 || owner_is_frontmost);
    }
    false
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FrontmostAuthCheck {
    strict_blocker: Option<String>,
    stale_ns_ws_blocker: Option<String>,
    coreservices_label: Option<String>,
}

fn check_frontmost_auth_candidates(
    live_ax: Option<&FrontmostIdentity>,
    ns_ws: Option<&FrontmostIdentity>,
) -> FrontmostAuthCheck {
    let mut result = FrontmostAuthCheck::default();
    let label_for = |candidate: &FrontmostIdentity| {
        let name = candidate.name.as_str();
        let bid = candidate.bundle_id.as_deref().unwrap_or_default();
        if !name.is_empty() {
            name.to_owned()
        } else {
            bid.to_owned()
        }
    };
    if let Some(candidate) = live_ax {
        let name = candidate.name.as_str();
        let bid = candidate.bundle_id.as_deref().unwrap_or_default();
        if is_strict_os_auth_owner(name) || is_strict_os_auth_owner(bid) {
            result.strict_blocker = Some(label_for(candidate));
        } else if is_coreservices_ui_agent(name) || is_coreservices_ui_agent(bid) {
            result.coreservices_label = Some(label_for(candidate));
        }
    }
    if let Some(candidate) = ns_ws {
        let name = candidate.name.as_str();
        let bid = candidate.bundle_id.as_deref().unwrap_or_default();
        if is_strict_os_auth_owner(name) || is_strict_os_auth_owner(bid) {
            if live_ax.is_none() {
                if result.strict_blocker.is_none() {
                    result.strict_blocker = Some(label_for(candidate));
                }
            } else {
                result.stale_ns_ws_blocker = Some(label_for(candidate));
            }
        } else if live_ax.is_none()
            && (is_coreservices_ui_agent(name) || is_coreservices_ui_agent(bid))
            && result.coreservices_label.is_none()
        {
            result.coreservices_label = Some(label_for(candidate));
        }
    }
    result
}

fn active_os_auth_surface() -> Option<String> {
    let live_ax_pid = live_frontmost_pid();
    let live_ax_id = live_ax_pid.and_then(frontmost_identity_for_pid);
    let ns_ws_id = ns_workspace_frontmost_identity();
    let ns_ws_pid = ns_ws_id.as_ref().map(|id| id.pid);
    let active_front_pid = select_frontmost_pid(live_ax_pid, ns_ws_pid);

    let auth_check = check_frontmost_auth_candidates(live_ax_id.as_ref(), ns_ws_id.as_ref());
    if auth_check.strict_blocker.is_some() {
        return auth_check.strict_blocker;
    }
    // Also detect visible high-layer or frontmost OS auth / Touch ID / Gatekeeper dialogs.
    // SAFETY: CGWindowListCopyWindowInfo returns visible on-screen windows in front-to-back order.
    let list = unsafe { CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | EXCLUDE_DESKTOP, 0) };
    if list.is_null() {
        return auth_check
            .stale_ns_ws_blocker
            .or(auth_check.coreservices_label);
    }
    // SAFETY: wrapping retained CFArray from CGWindowListCopyWindowInfo.
    let list: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(list) };
    let mut top_layer0_seen = false;
    for item in list.iter() {
        let raw = item.as_CFTypeRef();
        if raw.is_null() {
            continue;
        }
        // SAFETY: each entry is a CFDictionary.
        let info: CFDictionary<CFString, CFType> =
            unsafe { CFDictionary::wrap_under_get_rule(raw as CFDictionaryRef) };
        let number = |key: &'static str| {
            info.find(CFString::from_static_string(key))
                .and_then(|v| v.downcast::<CFNumber>())
                .and_then(|n| n.to_f64())
        };
        if number("kCGWindowAlpha").unwrap_or(0.0) <= 0.0 {
            continue;
        }
        if info
            .find(CFString::from_static_string("kCGWindowIsOnscreen"))
            .and_then(|v| v.downcast::<CFBoolean>())
            .is_some_and(|b| !bool::from(b))
        {
            continue;
        }
        let layer = number("kCGWindowLayer").unwrap_or(0.0).round() as i64;
        let bounds = info
            .find(CFString::from_static_string("kCGWindowBounds"))
            .and_then(|v| v.downcast::<CFDictionary>())
            .and_then(|b| {
                // SAFETY: kCGWindowBounds is a CFDictionary of CFString -> CFNumber.
                let dict: CFDictionary<CFString, CFType> =
                    unsafe { CFDictionary::wrap_under_get_rule(b.as_concrete_TypeRef()) };
                let side = |key: &'static str| {
                    dict.find(CFString::from_static_string(key))
                        .and_then(|v| v.downcast::<CFNumber>())
                        .and_then(|n| n.to_f64())
                };
                Some(Rect {
                    x: side("X")?,
                    y: side("Y")?,
                    w: side("Width")?,
                    h: side("Height")?,
                })
            })
            .unwrap_or(Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            });
        let owner_pid = number("kCGWindowOwnerPID").map(|v| v as u32);
        if auth_check.stale_ns_ws_blocker.is_some()
            && owner_pid.is_some()
            && owner_pid == ns_ws_pid
            && bounds.w > 0.0
            && bounds.h > 0.0
        {
            return auth_check.stale_ns_ws_blocker;
        }
        let is_top_layer0 =
            if !top_layer0_seen && layer == 0 && bounds.w >= 24.0 && bounds.h >= 24.0 {
                top_layer0_seen = true;
                true
            } else {
                false
            };
        let owner = info
            .find(CFString::from_static_string("kCGWindowOwnerName"))
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string())
            .unwrap_or_default();
        if !is_strict_os_auth_owner(&owner) && !is_coreservices_ui_agent(&owner) {
            continue;
        }
        let owner_is_frontmost =
            is_top_layer0 || owner_pid.is_some_and(|p| active_front_pid == Some(p));
        if is_blocking_os_auth_window(&owner, layer, bounds, owner_is_frontmost) {
            return Some(owner);
        }
    }
    None
}

fn should_use_transient_paste(text: &str, vault_fill: bool) -> bool {
    if vault_fill {
        return false;
    }
    text.chars().count() > 40
        || text.contains('\n')
        || text.contains('\r')
        || text.chars().any(|c| c as u32 > 0xFFFF)
}

fn read_general_pasteboard() -> (Option<String>, bool) {
    let mut text = None;
    let mut has_image = false;
    autoreleasepool(|_| {
        let Some(pb_cls) = AnyClass::get(c"NSPasteboard") else {
            return;
        };
        // SAFETY: NSPasteboard.generalPasteboard returns the shared pasteboard instance.
        unsafe {
            let pb: Retained<AnyObject> = msg_send![pb_cls, generalPasteboard];
            let str_type = NSString::from_str("public.utf8-plain-text");
            let s: Option<Retained<NSString>> = msg_send![&*pb, stringForType: &*str_type];
            text = s.map(|v| v.to_string());

            let png_type = NSString::from_str("public.png");
            let tiff_type = NSString::from_str("public.tiff");
            let png_data: Option<Retained<NSData>> = msg_send![&*pb, dataForType: &*png_type];
            let tiff_data: Option<Retained<NSData>> = msg_send![&*pb, dataForType: &*tiff_type];
            has_image = png_data.is_some() || tiff_data.is_some();
        }
    });
    (text, has_image)
}

fn nsdata_to_vec(data: &NSData) -> Vec<u8> {
    // SAFETY: NSData length and bytes pointer are valid for the lifetime of `data`.
    unsafe {
        let len: usize = msg_send![data, length];
        if len == 0 {
            return Vec::new();
        }
        let ptr: *const c_void = msg_send![data, bytes];
        if ptr.is_null() {
            return Vec::new();
        }
        std::slice::from_raw_parts(ptr.cast::<u8>(), len).to_vec()
    }
}

fn snapshot_pasteboard() -> ClipboardSnapshot {
    const MAX_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;
    let mut items = Vec::new();
    let mut total_bytes = 0usize;
    autoreleasepool(|_| {
        let Some(pb_cls) = AnyClass::get(c"NSPasteboard") else {
            return;
        };
        // SAFETY: reading generalPasteboard.pasteboardItems and each item's types/data.
        unsafe {
            let pb: Retained<AnyObject> = msg_send![pb_cls, generalPasteboard];
            let pb_items: Option<Retained<AnyObject>> = msg_send![&*pb, pasteboardItems];
            let Some(pb_items) = pb_items else {
                return;
            };
            let count: usize = msg_send![&*pb_items, count];
            for i in 0..count {
                let item: Retained<AnyObject> = msg_send![&*pb_items, objectAtIndex: i];
                let types: Retained<AnyObject> = msg_send![&*item, types];
                let type_count: usize = msg_send![&*types, count];
                let mut entries = Vec::new();
                for j in 0..type_count {
                    let uti: Retained<NSString> = msg_send![&*types, objectAtIndex: j];
                    let uti_str = uti.to_string();
                    let data: Option<Retained<NSData>> = msg_send![&*item, dataForType: &*uti];
                    if let Some(data) = data {
                        let bytes = nsdata_to_vec(&data);
                        if total_bytes.saturating_add(bytes.len()) <= MAX_SNAPSHOT_BYTES {
                            total_bytes += bytes.len();
                            entries.push((uti_str, bytes));
                        }
                    }
                }
                if !entries.is_empty() {
                    items.push(ClipboardItemSnapshot { entries });
                }
            }
        }
    });
    ClipboardSnapshot { items }
}

fn restore_pasteboard_if_unchanged(expected_change_count: isize, snapshot: &ClipboardSnapshot) {
    autoreleasepool(|_| {
        let (Some(pb_cls), Some(item_cls), Some(arr_cls)) = (
            AnyClass::get(c"NSPasteboard"),
            AnyClass::get(c"NSPasteboardItem"),
            AnyClass::get(c"NSMutableArray"),
        ) else {
            return;
        };
        // SAFETY: checking changeCount and restoring snapshotted NSPasteboardItems if unchanged.
        unsafe {
            let pb: Retained<AnyObject> = msg_send![pb_cls, generalPasteboard];
            let cur_count: isize = msg_send![&*pb, changeCount];
            if cur_count != expected_change_count {
                return;
            }
            let _: isize = msg_send![&*pb, clearContents];
            if snapshot.items.is_empty() {
                return;
            }
            let objects: Retained<AnyObject> = msg_send![arr_cls, array];
            for item_snap in &snapshot.items {
                let item: Retained<AnyObject> = msg_send![item_cls, new];
                for (uti, bytes) in &item_snap.entries {
                    let uti_ns = NSString::from_str(uti);
                    let data = NSData::with_bytes(bytes);
                    let _: bool = msg_send![&*item, setData: &*data, forType: &*uti_ns];
                }
                let _: () = msg_send![&*objects, addObject: &*item];
            }
            let _: bool = msg_send![&*pb, writeObjects: &*objects];
        }
    });
}

fn write_pasteboard_text(text: &str, transient: bool) -> HelperResult<isize> {
    let mut change_count: Option<isize> = None;
    autoreleasepool(|_| {
        let Some(pb_cls) = AnyClass::get(c"NSPasteboard") else {
            return;
        };
        // SAFETY: writing UTF-8 text and optional NSPasteboard transient markers to generalPasteboard.
        unsafe {
            let pb: Retained<AnyObject> = msg_send![pb_cls, generalPasteboard];
            let _: isize = msg_send![&*pb, clearContents];
            let str_type = NSString::from_str("public.utf8-plain-text");
            let val = NSString::from_str(text);
            let ok: bool = msg_send![&*pb, setString: &*val, forType: &*str_type];
            if transient {
                let empty = NSData::with_bytes(&[]);
                let transient_type = NSString::from_str("org.nspasteboard.TransientType");
                let auto_type = NSString::from_str("org.nspasteboard.AutoGeneratedType");
                let _: bool = msg_send![&*pb, setData: &*empty, forType: &*transient_type];
                let _: bool = msg_send![&*pb, setData: &*empty, forType: &*auto_type];
            }
            if ok {
                let cc: isize = msg_send![&*pb, changeCount];
                change_count = Some(cc);
            }
        }
    });
    change_count
        .ok_or_else(|| HelperError::new("clipboard_failed", "could not write to NSPasteboard"))
}

fn write_pasteboard_image(canonical_path: &Path, png_bytes: &[u8]) -> HelperResult<isize> {
    let mut change_count: Option<isize> = None;
    let path_str = canonical_path.to_string_lossy().to_string();
    autoreleasepool(|_| {
        let (Some(pb_cls), Some(url_cls)) =
            (AnyClass::get(c"NSPasteboard"), AnyClass::get(c"NSURL"))
        else {
            return;
        };
        // SAFETY: writing public.png, public.file-url, and transient markers to generalPasteboard.
        unsafe {
            let pb: Retained<AnyObject> = msg_send![pb_cls, generalPasteboard];
            let _: isize = msg_send![&*pb, clearContents];

            let png_type = NSString::from_str("public.png");
            let png_data = NSData::with_bytes(png_bytes);
            let png_ok: bool = msg_send![&*pb, setData: &*png_data, forType: &*png_type];

            let ns_path = NSString::from_str(&path_str);
            let url: Retained<AnyObject> = msg_send![url_cls, fileURLWithPath: &*ns_path];
            let abs_url: Option<Retained<NSString>> = msg_send![&*url, absoluteString];
            if let Some(abs_url) = abs_url {
                let url_type = NSString::from_str("public.file-url");
                let url_data = NSData::with_bytes(abs_url.to_string().as_bytes());
                let _: bool = msg_send![&*pb, setData: &*url_data, forType: &*url_type];
            }

            let empty = NSData::with_bytes(&[]);
            let transient_type = NSString::from_str("org.nspasteboard.TransientType");
            let auto_type = NSString::from_str("org.nspasteboard.AutoGeneratedType");
            let _: bool = msg_send![&*pb, setData: &*empty, forType: &*transient_type];
            let _: bool = msg_send![&*pb, setData: &*empty, forType: &*auto_type];

            if png_ok {
                let cc: isize = msg_send![&*pb, changeCount];
                change_count = Some(cc);
            }
        }
    });
    change_count.ok_or_else(|| {
        HelperError::new("clipboard_failed", "could not write image to NSPasteboard")
    })
}

fn allowed_pasted_cache_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        let caches = PathBuf::from(home).join("Library/Caches");
        dirs.push(caches.join("com.nodelike.sikemux/pasted"));
        dirs.push(caches.join("com.nodelike.sikemux.dev/pasted"));
    }
    dirs
}

/// Canonicalizes candidate macOS `pasted/` cache directories while rejecting any symlink at
/// `pasted`, `com.nodelike.sikemux[.dev]`, or `Caches`.
fn canonicalize_pasted_dirs(pasted_dirs: &[PathBuf]) -> Vec<PathBuf> {
    const TAIL_DEPTH: usize = 3; // Caches / com.nodelike.sikemux[.dev] / pasted
    let mut out = Vec::new();
    for dir in pasted_dirs {
        let mut tail_ok = true;
        for depth in 0..TAIL_DEPTH {
            let Some(anc) = dir.ancestors().nth(depth) else {
                tail_ok = false;
                break;
            };
            let Ok(meta) = std::fs::symlink_metadata(anc) else {
                tail_ok = false;
                break;
            };
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                tail_ok = false;
                break;
            }
        }
        if !tail_ok {
            continue;
        }
        let Some(base) = dir.ancestors().nth(TAIL_DEPTH) else {
            continue;
        };
        let Ok(tail) = dir.strip_prefix(base) else {
            continue;
        };
        #[allow(clippy::disallowed_methods)]
        let (Ok(canon_base), Ok(canon_dir)) =
            (std::fs::canonicalize(base), std::fs::canonicalize(dir))
        else {
            continue;
        };
        if canon_dir == canon_base.join(tail) && canon_dir.is_dir() && !out.contains(&canon_dir) {
            out.push(canon_dir);
        }
    }
    out
}

fn is_sensitive_segment_name(seg: &str) -> bool {
    matches!(
        seg,
        "keychains"
            | ".ssh"
            | ".gnupg"
            | ".aws"
            | ".kube"
            | ".docker"
            | ".netrc"
            | ".npmrc"
            | ".pypirc"
            | "com.nodelike.sikemux"
            | "com.nodelike.sikemux.dev"
            | ".sikemux"
    )
}

fn is_allowed_pasted_cache_file(canonical: &Path, canon_pasted_dirs: &[PathBuf]) -> bool {
    for dir in canon_pasted_dirs {
        let Ok(rel) = canonical.strip_prefix(dir) else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let rel_has_sensitive = rel.components().any(|component| {
            if let std::path::Component::Normal(os_seg) = component {
                is_sensitive_segment_name(&os_seg.to_string_lossy().to_lowercase())
            } else {
                false
            }
        });
        if !rel_has_sensitive {
            return true;
        }
    }
    false
}

fn escapes_pasted_cache_dir(
    expanded: &Path,
    canonical: &Path,
    raw_pasted_dirs: &[PathBuf],
    canon_pasted_dirs: &[PathBuf],
) -> bool {
    if is_allowed_pasted_cache_file(canonical, canon_pasted_dirs) {
        return false;
    }
    let started_in_pasted = expanded.ancestors().skip(1).any(|ancestor| {
        #[allow(clippy::disallowed_methods)]
        let ancestor_canon = std::fs::canonicalize(ancestor).ok();
        raw_pasted_dirs
            .iter()
            .any(|dir| ancestor == dir.as_path() || ancestor.starts_with(dir))
            || ancestor_canon.as_ref().is_some_and(|ac| {
                canon_pasted_dirs
                    .iter()
                    .any(|dir| ac == dir || ac.starts_with(dir))
            })
    });
    started_in_pasted
}

fn is_sensitive_file_path_with_pasted_dirs(canonical: &Path, pasted_dirs: &[PathBuf]) -> bool {
    let canon_pasted_dirs = canonicalize_pasted_dirs(pasted_dirs);
    let in_allowed_pasted = is_allowed_pasted_cache_file(canonical, &canon_pasted_dirs);
    let lower = canonical
        .to_string_lossy()
        .replace('\\', "/")
        .to_lowercase();
    for prefix in [
        "/etc",
        "/private/etc",
        "/system",
        "/var/db",
        "/private/var/db",
    ] {
        if lower == prefix
            || lower
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
        {
            return true;
        }
    }
    for sub in [
        ".config/gcloud",
        ".config/sikemux",
        "library/keychains",
        "library/cookies",
        "library/mail",
        "library/messages",
    ] {
        if lower.ends_with(&format!("/{sub}"))
            || lower.contains(&format!("/{sub}/"))
            || lower == sub
        {
            return true;
        }
    }
    for component in canonical.components() {
        if let std::path::Component::Normal(os_seg) = component {
            let seg = os_seg.to_string_lossy().to_lowercase();
            if matches!(
                seg.as_str(),
                "com.nodelike.sikemux" | "com.nodelike.sikemux.dev"
            ) {
                if !in_allowed_pasted {
                    return true;
                }
                continue;
            }
            if is_sensitive_segment_name(&seg) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
fn is_sensitive_file_path(canonical: &Path) -> bool {
    is_sensitive_file_path_with_pasted_dirs(canonical, &allowed_pasted_cache_dirs())
}

fn load_and_transcode_image_to_png(raw_path: &str) -> HelperResult<(PathBuf, Vec<u8>)> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(HelperError::invalid(
            "paste_image requires a valid file path",
        ));
    }
    let expanded = if let Some(rest) = trimmed.strip_prefix('~') {
        if rest.is_empty() || rest.starts_with('/') {
            let home = std::env::var_os("HOME").ok_or_else(|| {
                HelperError::invalid("cannot expand '~': HOME environment variable is not set")
            })?;
            let mut p = PathBuf::from(home);
            let tail = rest.trim_start_matches('/');
            if !tail.is_empty() {
                p.push(tail);
            }
            p
        } else {
            return Err(HelperError::new(
                "policy_blocked",
                "unsupported user home expansion in paste_image path",
            ));
        }
    } else {
        PathBuf::from(trimmed)
    };
    #[allow(clippy::disallowed_methods)]
    let canonical = std::fs::canonicalize(&expanded).map_err(|e| {
        HelperError::not_found(format!("image file '{trimmed}' could not be found: {e}"))
    })?;
    let pasted_dirs = allowed_pasted_cache_dirs();
    let canon_pasted_dirs = canonicalize_pasted_dirs(&pasted_dirs);
    if escapes_pasted_cache_dir(&expanded, &canonical, &pasted_dirs, &canon_pasted_dirs)
        || is_sensitive_file_path_with_pasted_dirs(&canonical, &pasted_dirs)
    {
        return Err(HelperError::new(
            "policy_blocked",
            "refusing to read image from a protected system or credential directory",
        ));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&canonical)
        .map_err(|e| {
            HelperError::invalid(format!("could not open '{}': {e}", canonical.display()))
        })?;
    let meta = file.metadata().map_err(|e| {
        HelperError::invalid(format!("could not inspect '{}': {e}", canonical.display()))
    })?;
    if !meta.is_file() {
        return Err(HelperError::invalid(format!(
            "'{}' is not a regular file",
            canonical.display()
        )));
    }
    if meta.len() == 0 {
        return Err(HelperError::invalid("image file is empty"));
    }
    if meta.len() > MAX_PASTE_IMAGE_BYTES {
        return Err(HelperError::invalid(format!(
            "image file exceeds maximum size ({} MiB)",
            MAX_PASTE_IMAGE_BYTES / (1024 * 1024)
        )));
    }
    let mut bytes = Vec::with_capacity(meta.len().min(MAX_PASTE_IMAGE_BYTES) as usize);
    file.take(MAX_PASTE_IMAGE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| {
            HelperError::invalid(format!("could not read '{}': {e}", canonical.display()))
        })?;
    if bytes.is_empty() {
        return Err(HelperError::invalid("image file is empty"));
    }
    if (bytes.len() as u64) > MAX_PASTE_IMAGE_BYTES {
        return Err(HelperError::invalid(format!(
            "image file exceeds maximum size ({} MiB)",
            MAX_PASTE_IMAGE_BYTES / (1024 * 1024)
        )));
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Ok((canonical, bytes));
    }
    let png = transcode_to_png_imageio(&bytes).ok_or_else(|| {
        HelperError::invalid(format!(
            "'{}' is not a supported image format (PNG/JPEG/HEIC/WebP/TIFF/GIF)",
            canonical.display()
        ))
    })?;
    Ok((canonical, png))
}

fn transcode_to_png_imageio(raw_bytes: &[u8]) -> Option<Vec<u8>> {
    // SAFETY: ImageIO/CoreFoundation transcode from any supported macOS image format to public.png.
    unsafe {
        let cf_in = CFDataCreate(
            std::ptr::null(),
            raw_bytes.as_ptr(),
            raw_bytes.len() as isize,
        );
        if cf_in.is_null() {
            return None;
        }
        let src = CGImageSourceCreateWithData(cf_in, std::ptr::null());
        CFRelease(cf_in);
        if src.is_null() {
            return None;
        }
        let cg_img = CGImageSourceCreateImageAtIndex(src, 0, std::ptr::null());
        CFRelease(src);
        if cg_img.is_null() {
            return None;
        }
        let cf_out = CFDataCreateMutable(std::ptr::null(), 0);
        if cf_out.is_null() {
            CFRelease(cg_img.cast());
            return None;
        }
        let png_uti = CFString::from_static_string("public.png");
        let dst = CGImageDestinationCreateWithData(
            cf_out,
            png_uti.as_concrete_TypeRef(),
            1,
            std::ptr::null(),
        );
        if dst.is_null() {
            CFRelease(cf_out.cast());
            CFRelease(cg_img.cast());
            return None;
        }
        CGImageDestinationAddImage(dst, cg_img, std::ptr::null());
        let finalized = CGImageDestinationFinalize(dst);
        CFRelease(dst);
        CFRelease(cg_img.cast());
        if !finalized {
            CFRelease(cf_out.cast());
            return None;
        }
        let len = CFDataGetLength(cf_out.cast());
        let ptr = CFDataGetBytePtr(cf_out.cast());
        let out = if len > 0 && !ptr.is_null() {
            Some(std::slice::from_raw_parts(ptr, len as usize).to_vec())
        } else {
            None
        };
        CFRelease(cf_out.cast());
        out
    }
}

fn ax_window_minimized(window: &WindowInfo) -> Option<bool> {
    // SAFETY: AXUIElementCreateApplication returns a retained handle.
    let app_raw = unsafe { AXUIElementCreateApplication(window.pid as i32) };
    if app_raw.is_null() {
        return None;
    }
    // SAFETY: wrapping retained app element.
    let app_el = unsafe { CFType::wrap_under_create_rule(app_raw) };
    // SAFETY: setting per-IPC timeout.
    unsafe { AXUIElementSetMessagingTimeout(app_el.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS) };
    let win_el = find_ax_window(&app_el, window)?;
    ax_copy_attr(&win_el, "AXMinimized")
        .and_then(|v| v.downcast::<CFBoolean>())
        .map(bool::from)
}

/// OS auth/security dialogs and password managers that must never be auto-healed over when they
/// occlude a target point. Excludes Sikemux itself so a normal layer-0 Sikemux window covering
/// another app can be healed by raising or parking the non-Sikemux target (Sikemux remains
/// hard-blocked as an action/capture/park target via `is_protected_target_owner` and `safety.rs`).
fn is_security_or_password_occluder(owner: &str) -> bool {
    let lower = owner.to_lowercase();
    [
        "securityagent",
        "authorizationhost",
        "usernotificationcenter",
        "localauthentication",
        "loginwindow",
        "screensaver",
        "system settings",
        "system preferences",
        "keychain",
        "1password",
        "bitwarden",
        "keepass",
        "dashlane",
        "lastpass",
        "roboform",
        "nordpass",
        "proton pass",
        "protonpass",
        "enpass",
        "passwords",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn is_security_occluder_window(
    owner: &str,
    layer: i64,
    bounds: Rect,
    owner_is_frontmost: bool,
) -> bool {
    if is_coreservices_ui_agent(owner) {
        return is_blocking_os_auth_window(owner, layer, bounds, owner_is_frontmost);
    }
    is_security_or_password_occluder(owner)
}

fn is_protected_target_owner(owner: &str) -> bool {
    is_security_or_password_occluder(owner)
        || is_coreservices_ui_agent(owner)
        || owner.to_lowercase().contains("sikemux")
}

fn is_clickthrough_system_overlay(owner: &str, win_name: &str, layer: i64) -> bool {
    if layer == 0 || (1..=19).contains(&layer) {
        return false;
    }
    if owner.eq_ignore_ascii_case("Window Server")
        && (win_name.contains("StatusIndicator") || win_name.contains("Cursor"))
    {
        return true;
    }
    if layer >= 100 {
        return false;
    }
    matches!(
        owner,
        "Dock"
            | "Control Center"
            | "Control Centre"
            | "Notification Center"
            | "Notification Centre"
            | "SystemUIServer"
            | "Sikemux Notch"
    )
}

static ACCESSIBILITY_PROMPTED: AtomicBool = AtomicBool::new(false);

fn register_for_accessibility_once() {
    if std::env::var_os(SKIP_AX_PROMPT_ENV).is_some_and(|v| v == "1") {
        return;
    }
    let already_prompted = ACCESSIBILITY_PROMPTED.swap(true, Ordering::SeqCst);
    #[cfg(not(test))]
    if !already_prompted {
        let key = CFString::new("AXTrustedCheckOptionPrompt");
        let options = CFDictionary::from_CFType_pairs(&[(
            key.as_CFType(),
            CFBoolean::true_value().as_CFType(),
        )]);
        // SAFETY: `options` is a live CFDictionary for the duration of the call.
        unsafe { AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef()) };
    }
    #[cfg(test)]
    let _ = already_prompted;
}

fn on_screen_window_ids() -> HashSet<u64> {
    let mut ids = HashSet::new();
    // SAFETY: CGWindowListCopyWindowInfo returns a retained CFArray or null.
    let list = unsafe { CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | EXCLUDE_DESKTOP, 0) };
    if list.is_null() {
        return ids;
    }
    // SAFETY: list is non-null retained CFArray from CGWindowListCopyWindowInfo.
    let list: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(list) };
    for item in list.iter() {
        // SAFETY: each element in CGWindowListCopyWindowInfo array is a CFDictionary.
        let info: CFDictionary<CFString, CFType> =
            unsafe { CFDictionary::wrap_under_get_rule(item.as_CFTypeRef() as CFDictionaryRef) };
        if let Some(id) = info
            .find(CFString::from_static_string("kCGWindowNumber"))
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|n| n.to_i64())
        {
            if id > 0 {
                ids.insert(id as u64);
            }
        }
    }
    ids
}

fn strip_bidi_controls(text: &str) -> String {
    text.chars()
        .filter(|&c| {
            !matches!(
                c,
                '\u{200e}'
                    | '\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{feff}'
            )
        })
        .collect()
}

fn matches_app_filter(app_name: &str, bundle_id: Option<&str>, needle_lower: &str) -> bool {
    let clean_app = strip_bidi_controls(app_name).to_lowercase();
    let name_matches = clean_app.contains(needle_lower);
    let bundle_matches = bundle_id.is_some_and(|b| b.to_lowercase().contains(needle_lower));
    name_matches || bundle_matches
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SignatureKind {
    TeamSigned,
    AdHocCdHash,
    Unknown,
}

fn classify_designated_requirement(req: &str) -> SignatureKind {
    if req.contains("cdhash H\"") {
        SignatureKind::AdHocCdHash
    } else if req.contains("certificate leaf[subject.OU]") {
        SignatureKind::TeamSigned
    } else {
        SignatureKind::Unknown
    }
}

fn designated_requirement_for_pid(pid: i32) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    let key = CFString::from_static_string("pid");
    let val = CFNumber::from(pid);
    let attrs = CFDictionary::from_CFType_pairs(&[(key.as_CFType(), val.as_CFType())]);

    let mut code: *const c_void = std::ptr::null();
    // SAFETY: attrs is a live CFDictionary; SecCodeCopyGuestWithAttributes writes a retained SecCodeRef.
    if unsafe {
        SecCodeCopyGuestWithAttributes(std::ptr::null(), attrs.as_concrete_TypeRef(), 0, &mut code)
    } != 0
        || code.is_null()
    {
        return None;
    }
    // SAFETY: code is retained by SecCodeCopyGuestWithAttributes.
    let code = unsafe { CFType::wrap_under_create_rule(code) };

    let mut static_code: *const c_void = std::ptr::null();
    // SAFETY: code is a live SecCodeRef; SecCodeCopyStaticCode writes a retained SecStaticCodeRef.
    if unsafe { SecCodeCopyStaticCode(code.as_CFTypeRef(), 0, &mut static_code) } != 0
        || static_code.is_null()
    {
        return None;
    }
    // SAFETY: static_code is retained by SecCodeCopyStaticCode.
    let static_code = unsafe { CFType::wrap_under_create_rule(static_code) };

    let mut req: *const c_void = std::ptr::null();
    // SAFETY: static_code is a live SecStaticCodeRef; SecCodeCopyDesignatedRequirement writes a retained SecRequirementRef.
    if unsafe { SecCodeCopyDesignatedRequirement(static_code.as_CFTypeRef(), 0, &mut req) } != 0
        || req.is_null()
    {
        return None;
    }
    // SAFETY: req is retained by SecCodeCopyDesignatedRequirement.
    let req = unsafe { CFType::wrap_under_create_rule(req) };

    let mut text: CFStringRef = std::ptr::null();
    // SAFETY: req is a live SecRequirementRef; SecRequirementCopyString writes a retained CFStringRef.
    if unsafe { SecRequirementCopyString(req.as_CFTypeRef(), 0, &mut text) } != 0 || text.is_null()
    {
        return None;
    }
    // SAFETY: text is a retained CFStringRef from SecRequirementCopyString.
    let text = unsafe { CFString::wrap_under_create_rule(text) };
    Some(text.to_string())
}

fn parent_signature_kind() -> SignatureKind {
    // SAFETY: libc::getppid() has no preconditions.
    let ppid = unsafe { libc::getppid() };
    designated_requirement_for_pid(ppid)
        .as_deref()
        .map(classify_designated_requirement)
        .unwrap_or(SignatureKind::Unknown)
}

fn missing_tcc_stale_hint(sig: SignatureKind, label: &str, tcc_service: &str) -> String {
    match sig {
        SignatureKind::AdHocCdHash => format!(
            "This build is ad-hoc signed (cdhash-pinned), so macOS invalidates its {label} grant on every rebuild: remove it with `-` and re-add `/Applications/Sikemux.app` with `+` (or run `tccutil reset {tcc_service} com.nodelike.sikemux` and grant it again), then retry."
        ),
        SignatureKind::TeamSigned | SignatureKind::Unknown => format!(
            "If `Sikemux` is already listed or appears enabled after an update, macOS may still hold a stale code-signature entry (cdhash mismatch): remove it with `-` and re-add `/Applications/Sikemux.app` with `+` (or run `tccutil reset {tcc_service} com.nodelike.sikemux` and grant it again), then retry."
        ),
    }
}

fn missing_accessibility_step_for(sig: SignatureKind) -> String {
    format!(
        "Grant Accessibility to `Sikemux` in System Settings -> Privacy & Security -> Accessibility ({MACOS_ACCESSIBILITY_SETTINGS_URL}). {}",
        missing_tcc_stale_hint(sig, "Accessibility", "Accessibility")
    )
}

fn missing_screen_recording_step_for(sig: SignatureKind) -> String {
    format!(
        "Grant Screen & System Audio Recording to `Sikemux` in System Settings -> Privacy & Security -> Screen Recording ({MACOS_SCREEN_RECORDING_SETTINGS_URL}). {}",
        missing_tcc_stale_hint(sig, "Screen Recording", "ScreenCapture")
    )
}

fn missing_input_monitoring_step_for(sig: SignatureKind) -> String {
    format!(
        "Optional: grant Input Monitoring to `Sikemux` in System Settings -> Privacy & Security -> Input Monitoring ({MACOS_INPUT_MONITORING_SETTINGS_URL}) to enable the physical Escape kill-switch. {}",
        missing_tcc_stale_hint(sig, "Input Monitoring", "ListenEvent")
    )
}

fn missing_accessibility_step() -> String {
    missing_accessibility_step_for(parent_signature_kind())
}

fn missing_accessibility_error() -> HelperError {
    register_for_accessibility_once();
    HelperError::permission(format!(
        "Accessibility permission is not granted on macOS. {} For web pages prefer `browser_navigate`; if you must drive an external app or browser, call `ask` so the person can enable Accessibility and retry.",
        missing_accessibility_step()
    ))
}

fn is_cached_catalyst_bundle(bundle_id: &str) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(&hit) = guard.get(bundle_id) {
            return hit;
        }
    }
    let mut detected = false;
    autoreleasepool(|_| {
        let (Some(ws_cls), Some(bundle_cls)) =
            (AnyClass::get(c"NSWorkspace"), AnyClass::get(c"NSBundle"))
        else {
            return;
        };
        // SAFETY: read-only NSWorkspace/NSBundle lookup for UIKit/Catalyst Info.plist markers.
        unsafe {
            let ws: Retained<AnyObject> = msg_send![ws_cls, sharedWorkspace];
            let ns_bid = NSString::from_str(bundle_id);
            let url: Option<Retained<AnyObject>> =
                msg_send![&*ws, URLForApplicationWithBundleIdentifier: &*ns_bid];
            let Some(url) = url else {
                return;
            };
            let bundle: Option<Retained<AnyObject>> = msg_send![bundle_cls, bundleWithURL: &*url];
            let Some(bundle) = bundle else {
                return;
            };
            let k_scene = NSString::from_str("UIApplicationSceneManifest");
            let k_family = NSString::from_str("UIDeviceFamily");
            let scene: Option<Retained<AnyObject>> =
                msg_send![&*bundle, objectForInfoDictionaryKey: &*k_scene];
            let family: Option<Retained<AnyObject>> =
                msg_send![&*bundle, objectForInfoDictionaryKey: &*k_family];
            if scene.is_some() || family.is_some() {
                detected = true;
                return;
            }
            let path: Option<Retained<NSString>> = msg_send![&*bundle, bundlePath];
            if let Some(path) = path {
                if Path::new(&path.to_string()).join("WrappedBundle").exists() {
                    detected = true;
                }
            }
        }
    });
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 256 {
            guard.clear();
        }
        guard.insert(bundle_id.to_owned(), detected);
    }
    detected
}

fn is_cached_non_cocoa_toolkit_pid(pid: u32) -> bool {
    const PROC_PIDREGIONPATHINFO: libc::c_int = 8;
    const REGION_INFO_SIZE: usize = 1272;
    const OFF_PRI_ADDRESS: usize = 80;
    const OFF_PRI_SIZE: usize = 88;
    const OFF_VIP_PATH: usize = 248;
    const MAX_REGIONS_SCAN: usize = 256;

    type ToolkitCache = HashMap<(u32, u64, u64), bool>;
    static CACHE: OnceLock<Mutex<ToolkitCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let (sec, usec) = proc_start_time(pid).unwrap_or((0, 0));
    let key = (pid, sec, usec);
    if let Ok(guard) = cache.lock() {
        if let Some(&hit) = guard.get(&key) {
            return hit;
        }
    }

    let mut detected = false;
    let mut addr: u64 = 0;
    let mut buf = [0u8; REGION_INFO_SIZE];
    for _ in 0..MAX_REGIONS_SCAN {
        buf.fill(0);
        // SAFETY: PROC_PIDREGIONPATHINFO populates a 1272-byte proc_regionwithpathinfo struct.
        let n = unsafe {
            proc_pidinfo(
                pid as libc::c_int,
                PROC_PIDREGIONPATHINFO,
                addr,
                buf.as_mut_ptr().cast(),
                REGION_INFO_SIZE as libc::c_int,
            )
        };
        if n <= 0 || (n as usize) < OFF_VIP_PATH + 1 {
            break;
        }
        let region_addr = buf
            .get(OFF_PRI_ADDRESS..OFF_PRI_ADDRESS + 8)
            .and_then(|s| s.try_into().ok())
            .map(u64::from_ne_bytes)
            .unwrap_or(0);
        let region_size = buf
            .get(OFF_PRI_SIZE..OFF_PRI_SIZE + 8)
            .and_then(|s| s.try_into().ok())
            .map(u64::from_ne_bytes)
            .unwrap_or(0);
        if let Some(path_bytes) = buf.get(OFF_VIP_PATH..) {
            let nul = path_bytes
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(path_bytes.len());
            if nul > 0 {
                if let Some(raw_slice) = path_bytes.get(..nul) {
                    if let Ok(path_str) = std::str::from_utf8(raw_slice) {
                        let lower = path_str.to_ascii_lowercase();
                        if lower.contains("electron framework")
                            || lower.contains("chromium embedded framework")
                            || lower.contains("uikitmachelper")
                            || lower.contains("tk.framework")
                            || lower.contains("libtk")
                            || lower.contains("libvcl")
                            || lower.contains("libgtk-3")
                        {
                            detected = true;
                            break;
                        }
                    }
                }
            }
        }
        let Some(next) = region_addr.checked_add(region_size) else {
            break;
        };
        if next <= addr {
            break;
        }
        addr = next;
    }

    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 256 {
            guard.clear();
        }
        guard.insert(key, detected);
    }
    detected
}

fn is_electron_like(window: &WindowInfo) -> bool {
    let bid_raw = window.bundle_id.as_deref().unwrap_or_default();
    let bid = bid_raw.to_lowercase();
    let app = window.app.to_lowercase();
    if [
        "electron",
        "chromium",
        "chrome",
        "arc",
        "brave",
        "edge",
        "vscode",
        "cursor",
        "slack",
        "discord",
        "figma",
        "notion",
        "linear",
        "obsidian",
        "spotify",
        "teams",
        "postman",
        "whatsapp",
        "catalyst",
        "maccatalyst",
        "com.apple.mobilesms",
        "com.apple.home",
        "com.apple.weather",
        "com.apple.maps",
        "com.apple.stocks",
        "com.apple.voicememos",
        "com.apple.news",
        "com.apple.podcasts",
        "com.apple.clock",
        "com.apple.freeform",
        "com.apple.journal",
        "com.apple.books",
        "com.apple.tips",
    ]
    .iter()
    .any(|needle| bid.contains(needle) || app.contains(needle))
    {
        return true;
    }
    (!bid_raw.is_empty() && is_cached_catalyst_bundle(bid_raw))
        || is_cached_non_cocoa_toolkit_pid(window.pid)
}

fn clamp_to_displays(x: f64, y: f64) -> (f64, f64) {
    let mut ids = [0u32; 16];
    let mut count = 0u32;
    // SAFETY: passing valid stack buffer of length 16 to CGGetActiveDisplayList.
    let err = unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut count) };
    let n = if err == 0 && count > 0 {
        (count as usize).min(16)
    } else {
        if let Some(first) = ids.first_mut() {
            // SAFETY: CGMainDisplayID has no preconditions.
            *first = unsafe { CGMainDisplayID() };
        }
        1
    };

    let mut best = (x, y);
    let mut best_dist = f64::INFINITY;
    for display_id in ids.iter().take(n) {
        // SAFETY: CGDisplayBounds returns the display rect for a valid display ID.
        let b = unsafe { CGDisplayBounds(*display_id) };
        let cx = x.clamp(b.origin.x, b.origin.x + (b.size.width - 1.0).max(0.0));
        let cy = y.clamp(b.origin.y, b.origin.y + (b.size.height - 1.0).max(0.0));
        let dx = x - cx;
        let dy = y - cy;
        let dist = dx * dx + dy * dy;
        if dist < best_dist {
            best_dist = dist;
            best = (cx, cy);
        }
    }
    best
}

const BATCH_ATTR_NAMES: &[&str] = &[
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXValue",
    "AXHelp",
    "AXEnabled",
    "AXFocused",
    "AXPosition",
    "AXSize",
    "AXChildren",
];

fn build_batch_attr_array() -> CFArray<CFString> {
    let strings: Vec<CFString> = BATCH_ATTR_NAMES
        .iter()
        .map(|s| CFString::from_static_string(s))
        .collect();
    CFArray::from_CFTypes(&strings)
}

const MAX_RAW_AX_DEPTH: usize = 96;

struct AxWalker<'a> {
    nodes: Vec<AxNode>,
    handles: HashMap<u32, RetainedAxElement>,
    next_id: u32,
    interactive_count: usize,
    max_nodes: usize,
    max_depth: usize,
    deadline: Instant,
    viewport: Rect,
    text_bytes: usize,
    truncated: bool,
    truncation_reason: Option<String>,
    batch_attrs: &'a CFArray<CFString>,
    prefetch_pool: &'a AxPrefetchPool,
}

fn is_collapsible_wrapper(
    role: &str,
    name: Option<&str>,
    value: Option<&str>,
    description: Option<&str>,
    focused: bool,
) -> bool {
    !focused
        && name.is_none()
        && value.is_none()
        && description.is_none()
        && matches!(
            role,
            "group" | "scrollarea" | "splitgroup" | "layoutarea" | "genericelement"
        )
}

fn is_off_viewport(bounds: Rect, viewport: Rect) -> bool {
    if !viewport.is_valid() {
        return false;
    }
    const MARGIN: f64 = 32.0;
    bounds.x + bounds.w < viewport.x - MARGIN
        || bounds.x > viewport.x + viewport.w + MARGIN
        || bounds.y + bounds.h < viewport.y - MARGIN
        || bounds.y > viewport.y + viewport.h + MARGIN
}

impl AxWalker<'_> {
    fn walk_children(
        &mut self,
        children: &[RetainedAxRef],
        parent: Option<u32>,
        next_depth: usize,
        next_raw_depth: usize,
        base_path: &[usize],
    ) {
        if children.is_empty() || self.truncated {
            return;
        }
        let remaining_budget = self.max_nodes.saturating_sub(self.nodes.len());
        let prefetched = if children.len() >= AX_PREFETCH_MIN_SIBLINGS
            && next_depth <= self.max_depth
            && next_raw_depth <= MAX_RAW_AX_DEPTH
            && remaining_budget > 1
            && Instant::now() < self.deadline
        {
            let prefetch_cap = remaining_budget.saturating_mul(4).clamp(16, 256);
            let slice = children
                .get(..children.len().min(prefetch_cap))
                .unwrap_or(children);
            Some(self.prefetch_pool.prefetch_siblings(slice, self.deadline))
        } else {
            None
        };

        let mut prefetched_iter = prefetched.map(Vec::into_iter);
        for (child_idx, child_retained) in children.iter().enumerate() {
            if self.truncated {
                break;
            }
            let pre = prefetched_iter.as_mut().and_then(Iterator::next).flatten();
            let child = child_retained.as_cftype();
            let mut child_path = base_path.to_vec();
            child_path.push(child_idx);
            self.walk(&child, parent, next_depth, next_raw_depth, child_path, pre);
        }
    }

    fn walk(
        &mut self,
        element: &CFType,
        parent: Option<u32>,
        depth: usize,
        raw_depth: usize,
        path: Vec<usize>,
        prefetched: Option<PrefetchedAxAttrs>,
    ) {
        if self.nodes.len() >= self.max_nodes {
            self.truncated = true;
            self.truncation_reason
                .get_or_insert_with(|| format!("reached maxNodes ({})", self.max_nodes));
            return;
        }
        if depth > self.max_depth || raw_depth > MAX_RAW_AX_DEPTH {
            self.truncated = true;
            self.truncation_reason
                .get_or_insert_with(|| format!("reached maxDepth ({})", self.max_depth));
            return;
        }
        if Instant::now() >= self.deadline {
            self.truncated = true;
            self.truncation_reason
                .get_or_insert_with(|| "reached AX traversal deadline".into());
            return;
        }
        if self.text_bytes >= MAX_TEXT_BYTES {
            self.truncated = true;
            self.truncation_reason
                .get_or_insert_with(|| format!("reached text cap ({MAX_TEXT_BYTES} bytes)"));
            return;
        }

        let Some(attrs) =
            prefetched.or_else(|| fetch_element_attrs(element.as_CFTypeRef(), self.batch_attrs))
        else {
            let id = self.next_id;
            self.next_id += 1;
            self.nodes.push(AxNode {
                id,
                parent,
                depth: depth as u16,
                role: "unknown".into(),
                subrole: None,
                name: Some("[unreadable branch]".into()),
                value: None,
                description: None,
                enabled: false,
                focused: false,
                bounds: None,
                actions: Vec::new(),
                path,
                unreadable: true,
            });
            return;
        };

        let role = normalize_macos_role(&attrs.raw_role);
        let subrole = attrs.subrole;
        let has_children = !attrs.children.is_empty();
        let bounds = match (attrs.pos, attrs.size) {
            (Some((x, y)), Some((w, h))) if w > 0.5 && h > 0.5 => Some(Rect { x, y, w, h }),
            _ => None,
        };

        // Prune zero-size or off-viewport leaf noise.
        if depth > 0 && !has_children && !attrs.focused {
            if let Some((w, h)) = attrs.size {
                if w <= 0.5 || h <= 0.5 {
                    return;
                }
            }
            if let Some(b) = bounds {
                if is_off_viewport(b, self.viewport) {
                    return;
                }
            }
        }

        let name = attrs
            .title
            .or_else(|| attrs.desc.clone())
            .or(attrs.help)
            .map(|s| truncate_text(s.trim(), MAX_LABEL_CHARS));
        let value = attrs
            .raw_val
            .map(|s| truncate_text(s.trim(), MAX_LABEL_CHARS));
        let description = attrs.desc.map(|s| truncate_text(s.trim(), MAX_LABEL_CHARS));

        // Collapse empty layout wrappers, promoting children up without increasing depth
        // while keeping their exact real AX child paths intact.
        if depth > 0
            && is_collapsible_wrapper(
                &role,
                name.as_deref(),
                value.as_deref(),
                description.as_deref(),
                attrs.focused,
            )
        {
            self.walk_children(&attrs.children, parent, depth, raw_depth + 1, &path);
            return;
        }

        if is_likely_interactive(&role) {
            self.interactive_count += 1;
        }

        self.text_bytes += role.len()
            + name.as_ref().map_or(0, String::len)
            + value.as_ref().map_or(0, String::len)
            + description.as_ref().map_or(0, String::len);

        let id = self.next_id;
        self.next_id += 1;

        if let Some(retained) = RetainedAxElement::retain_from(element) {
            self.handles.insert(id, retained);
        }

        self.nodes.push(AxNode {
            id,
            parent,
            depth: depth as u16,
            role,
            subrole,
            name,
            value,
            description,
            enabled: attrs.enabled,
            focused: attrs.focused,
            bounds,
            actions: Vec::new(),
            path: path.clone(),
            unreadable: false,
        });

        self.walk_children(&attrs.children, Some(id), depth + 1, raw_depth + 1, &path);
    }
}

fn normalize_macos_role(raw: &str) -> String {
    match raw {
        "AXButton" => "button",
        "AXTextField" => "textfield",
        "AXTextArea" => "textarea",
        "AXStaticText" => "text",
        "AXCheckBox" => "checkbox",
        "AXRadioButton" => "radio",
        "AXLink" => "link",
        "AXMenuItem" => "menuitem",
        "AXMenuBarItem" => "menubaritem",
        "AXMenuBar" => "menubar",
        "AXMenu" => "menu",
        "AXWindow" => "window",
        "AXGroup" => "group",
        "AXScrollArea" => "scrollarea",
        "AXTabGroup" => "tablist",
        "AXPopUpButton" | "AXComboBox" => "combobox",
        "AXSlider" => "slider",
        "AXToolbar" => "toolbar",
        "AXList" => "list",
        "AXTable" | "AXOutline" => "table",
        "AXRow" => "row",
        "AXCell" => "cell",
        "AXImage" => "image",
        "AXWebArea" => "webarea",
        other => other.strip_prefix("AX").unwrap_or(other),
    }
    .to_lowercase()
}

fn is_likely_interactive(role: &str) -> bool {
    matches!(
        role,
        "button"
            | "textfield"
            | "textarea"
            | "checkbox"
            | "radio"
            | "link"
            | "menuitem"
            | "menubaritem"
            | "combobox"
            | "slider"
            | "row"
            | "tab"
    )
}

fn ax_copy_attr(element: &CFType, attr: &'static str) -> Option<CFType> {
    let mut out: CFTypeRef = std::ptr::null();
    // SAFETY: AXUIElementCopyAttributeValue writes a retained CFTypeRef on status == 0.
    let status = unsafe {
        AXUIElementCopyAttributeValue(
            element.as_CFTypeRef(),
            CFString::from_static_string(attr).as_concrete_TypeRef(),
            &mut out,
        )
    };
    if status == 0 && !out.is_null() {
        // SAFETY: out is retained by AXUIElementCopyAttributeValue.
        Some(unsafe { CFType::wrap_under_create_rule(out) })
    } else {
        None
    }
}

fn read_ax_point(val: CFTypeRef) -> Option<CGPoint> {
    if val.is_null() {
        return None;
    }
    // SAFETY: verifying CFTypeID matches AXValueGetTypeID before calling AXValueGetValue.
    if unsafe { CFGetTypeID(val) != AXValueGetTypeID() } {
        return None;
    }
    let mut pt = CGPoint { x: 0.0, y: 0.0 };
    // SAFETY: val is verified to be an AXValueRef; AXValueGetValue checks AX_POINT before writing.
    let ok = unsafe { AXValueGetValue(val, AX_POINT, (&mut pt as *mut CGPoint).cast()) != 0 };
    ok.then_some(pt)
}

fn read_ax_size(val: CFTypeRef) -> Option<CGSize> {
    if val.is_null() {
        return None;
    }
    // SAFETY: verifying CFTypeID matches AXValueGetTypeID before calling AXValueGetValue.
    if unsafe { CFGetTypeID(val) != AXValueGetTypeID() } {
        return None;
    }
    let mut sz = CGSize {
        width: 0.0,
        height: 0.0,
    };
    // SAFETY: val is verified to be an AXValueRef; AXValueGetValue checks AX_SIZE before writing.
    let ok = unsafe { AXValueGetValue(val, AX_SIZE, (&mut sz as *mut CGSize).cast()) != 0 };
    ok.then_some(sz)
}

fn check_capture_target_allowed(window: &WindowInfo) -> HelperResult<()> {
    if window.pid == std::process::id() {
        return Err(HelperError::new(
            "blocked_surface",
            "Refusing to capture Sikemux's own helper process.",
        ));
    }
    if is_protected_target_owner(&window.app)
        || is_blocked_launch_identity(&window.app, window.bundle_id.as_deref())
    {
        return Err(HelperError::new(
            "blocked_surface",
            format!(
                "Refusing to capture protected application '{}'.",
                window.app
            ),
        ));
    }
    Ok(())
}

fn collect_secure_text_field_rects(window: &WindowInfo) -> Vec<Rect> {
    // SAFETY: read-only TCC preflight check.
    if !unsafe { AXIsProcessTrusted() } {
        return Vec::new();
    }
    // SAFETY: creates retained AXUIElementRef for target PID.
    let app_raw = unsafe { AXUIElementCreateApplication(window.pid as i32) };
    if app_raw.is_null() {
        return Vec::new();
    }
    // SAFETY: wraps newly created AXUIElementRef.
    let app_el = unsafe { CFType::wrap_under_create_rule(app_raw) };
    // SAFETY: enforces per-element timeout on app_el.
    unsafe {
        AXUIElementSetMessagingTimeout(app_el.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS);
    }
    let Some(win_el) = find_ax_window(&app_el, window) else {
        return Vec::new();
    };

    const MAX_SCAN_NODES: usize = 256;
    const ATTRS: &[&str] = &["AXRole", "AXSubrole", "AXPosition", "AXSize", "AXChildren"];
    let deadline = Instant::now() + Duration::from_millis(150);
    let mut queue: VecDeque<CFType> = VecDeque::new();
    queue.push_back(win_el);
    let mut visited = 0usize;
    let mut rects = Vec::new();

    while let Some(el) = queue.pop_front() {
        if visited >= MAX_SCAN_NODES || Instant::now() >= deadline {
            break;
        }
        visited += 1;
        let Some(vals) = ax_copy_multiple(&el, ATTRS) else {
            continue;
        };
        let role = vals
            .get(0)
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string())
            .unwrap_or_default();
        let subrole = vals
            .get(1)
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string());
        if role == "AXSecureTextField" || subrole.as_deref() == Some("AXSecureTextField") {
            let pos = vals.get(2).and_then(|v| read_ax_point(v.as_CFTypeRef()));
            let size = vals.get(3).and_then(|v| read_ax_size(v.as_CFTypeRef()));
            if let (Some(p), Some(s)) = (pos, size) {
                let r = Rect {
                    x: p.x,
                    y: p.y,
                    w: s.width,
                    h: s.height,
                };
                if r.is_valid() {
                    rects.push(r);
                }
            }
        }
        if let Some(children_arr) = vals.get(4).and_then(|v| v.downcast::<CFArray>()) {
            for i in 0..children_arr.len() {
                if visited + queue.len() >= MAX_SCAN_NODES {
                    break;
                }
                if let Some(ptr_ref) = children_arr.get(i) {
                    let ptr: *const c_void = *ptr_ref;
                    if !ptr.is_null() {
                        // SAFETY: child element from live AXChildren CFArray.
                        let child = unsafe { CFType::wrap_under_get_rule(ptr) };
                        queue.push_back(child);
                    }
                }
            }
        }
    }
    rects
}

fn redact_rects_on_image(
    rgba: &mut image::RgbaImage,
    region_origin: (f64, f64),
    scale: f64,
    rects: &[Rect],
) {
    let (img_w, img_h) = rgba.dimensions();
    if img_w == 0 || img_h == 0 || !scale.is_finite() || scale <= 0.0 {
        return;
    }
    for r in rects {
        if !r.is_valid() {
            continue;
        }
        let x0 = ((r.x - region_origin.0) * scale).floor();
        let y0 = ((r.y - region_origin.1) * scale).floor();
        let x1 = ((r.x + r.w - region_origin.0) * scale).ceil();
        let y1 = ((r.y + r.h - region_origin.1) * scale).ceil();
        if x1 <= 0.0 || y1 <= 0.0 || x0 >= f64::from(img_w) || y0 >= f64::from(img_h) {
            continue;
        }
        let px0 = (x0.max(0.0) as u32).min(img_w);
        let py0 = (y0.max(0.0) as u32).min(img_h);
        let px1 = (x1.max(0.0) as u32).min(img_w);
        let py1 = (y1.max(0.0) as u32).min(img_h);
        for py in py0..py1 {
            for px in px0..px1 {
                rgba.put_pixel(px, py, image::Rgba([0, 0, 0, 255]));
            }
        }
    }
}

fn translate_point_between_frames(
    x: f64,
    y: f64,
    old_bounds: Rect,
    new_bounds: Rect,
) -> (f64, f64) {
    if old_bounds.w > 0.0 && old_bounds.h > 0.0 && new_bounds.w > 0.0 && new_bounds.h > 0.0 {
        let sx = new_bounds.w / old_bounds.w;
        let sy = new_bounds.h / old_bounds.h;
        (
            new_bounds.x + (x - old_bounds.x) * sx,
            new_bounds.y + (y - old_bounds.y) * sy,
        )
    } else {
        (
            x + (new_bounds.x - old_bounds.x),
            y + (new_bounds.y - old_bounds.y),
        )
    }
}

fn translate_rect_between_frames(r: Rect, old_bounds: Rect, new_bounds: Rect) -> Rect {
    let (nx, ny) = translate_point_between_frames(r.x, r.y, old_bounds, new_bounds);
    let (sx, sy) =
        if old_bounds.w > 0.0 && old_bounds.h > 0.0 && new_bounds.w > 0.0 && new_bounds.h > 0.0 {
            (new_bounds.w / old_bounds.w, new_bounds.h / old_bounds.h)
        } else {
            (1.0, 1.0)
        };
    Rect {
        x: nx,
        y: ny,
        w: r.w * sx,
        h: r.h * sy,
    }
}

fn translate_act_request_for_frame(
    req: &ActRequest,
    old_bounds: Rect,
    new_bounds: Rect,
) -> ActRequest {
    let mut out = req.clone();
    if old_bounds == new_bounds {
        return out;
    }
    if let (Some(x), Some(y)) = (req.x, req.y) {
        let (nx, ny) = translate_point_between_frames(x, y, old_bounds, new_bounds);
        out.x = Some(nx);
        out.y = Some(ny);
    }
    if let (Some(tx), Some(ty)) = (req.to_x, req.to_y) {
        let (ntx, nty) = translate_point_between_frames(tx, ty, old_bounds, new_bounds);
        out.to_x = Some(ntx);
        out.to_y = Some(nty);
    }
    if let Some(nb) = req.node_bounds {
        out.node_bounds = Some(translate_rect_between_frames(nb, old_bounds, new_bounds));
    }
    if let Some(eb) = req.expected_window_bounds {
        out.expected_window_bounds =
            Some(translate_rect_between_frames(eb, old_bounds, new_bounds));
    }
    out
}

fn ax_copy_multiple(element: &CFType, names: &[&'static str]) -> Option<CFArray<CFType>> {
    // SAFETY: per-element timeout so hung AX targets never block for 6s.
    unsafe {
        AXUIElementSetMessagingTimeout(element.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS);
    }
    let attrs: Vec<CFString> = names
        .iter()
        .map(|s| CFString::from_static_string(s))
        .collect();
    let arr = CFArray::from_CFTypes(&attrs);
    let mut raw: CFArrayRef = std::ptr::null();
    // SAFETY: batched AX attribute query on valid AXUIElementRef.
    let status = unsafe {
        AXUIElementCopyMultipleAttributeValues(
            element.as_CFTypeRef(),
            arr.as_concrete_TypeRef(),
            0,
            &mut raw,
        )
    };
    if status == 0 && !raw.is_null() {
        // SAFETY: raw is a retained CFArray returned by AXUIElementCopyMultipleAttributeValues.
        Some(unsafe { CFArray::wrap_under_create_rule(raw) })
    } else {
        None
    }
}

fn ax_element_bounds(el: &CFType) -> Option<Rect> {
    let vals = ax_copy_multiple(el, &["AXPosition", "AXSize"])?;
    let pos = vals.get(0).and_then(|v| read_ax_point(v.as_CFTypeRef()))?;
    let sz = vals.get(1).and_then(|v| read_ax_size(v.as_CFTypeRef()))?;
    if sz.width > 0.0 && sz.height > 0.0 {
        Some(Rect {
            x: pos.x,
            y: pos.y,
            w: sz.width,
            h: sz.height,
        })
    } else {
        None
    }
}

struct VerifiedElement {
    is_secure: bool,
    bounds: Option<Rect>,
}

fn names_compatible(expected: &str, live: &str) -> bool {
    let a = expected.trim().to_lowercase();
    let b = live.trim().to_lowercase();
    if a == b || a.is_empty() {
        return true;
    }
    if b.is_empty() {
        return false;
    }
    // Tolerate badge/unread count or timestamp drift (e.g. "Inbox" <-> "Inbox (3)" or "Alice 2m" <-> "Alice 3m").
    let strip_volatile = |s: &str| -> String {
        s.split_whitespace()
            .filter(|tok| {
                let t = tok
                    .trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | '·' | '•'));
                let is_num = !t.is_empty() && t.chars().all(|c| c.is_ascii_digit());
                let is_rel_time = t.strip_suffix(['s', 'm', 'h', 'd']).is_some_and(|prefix| {
                    !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_digit())
                });
                let is_clock = t.contains(':') && t.chars().all(|c| c.is_ascii_digit() || c == ':');
                !(is_num || is_rel_time || is_clock)
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let na = strip_volatile(&a);
    let nb = strip_volatile(&b);
    if !na.is_empty() && na == nb {
        return true;
    }
    if a.len() >= 3 && b.len() >= 3 && (b.starts_with(&a) || a.starts_with(&b)) {
        return true;
    }
    false
}

fn verify_element_identity(el: &CFType, req: &ActRequest) -> HelperResult<VerifiedElement> {
    let Some(vals) = ax_copy_multiple(
        el,
        &[
            "AXRole",
            "AXSubrole",
            "AXTitle",
            "AXDescription",
            "AXHelp",
            "AXPosition",
            "AXSize",
        ],
    ) else {
        return Err(HelperError::stale_element(
            "element no longer responds to accessibility queries; re-read desktop state",
        ));
    };
    let str_at = |idx: isize| -> Option<String> {
        vals.get(idx)
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty())
    };
    let live_raw_role = str_at(0).unwrap_or_else(|| "AXUnknown".into());
    let live_subrole = str_at(1);
    let is_secure = live_raw_role == "AXSecureTextField"
        || live_subrole.as_deref() == Some("AXSecureTextField");

    if let Some(expected_role) = req.expected_role.as_deref() {
        let live_role = normalize_macos_role(&live_raw_role);
        if !live_role.eq_ignore_ascii_case(expected_role) {
            return Err(HelperError::stale_element(format!(
                "element changed role from '{expected_role}' to '{live_role}'; re-read desktop state"
            )));
        }
    }
    if let Some(expected_name) = req.expected_name.as_deref().filter(|s| !s.is_empty()) {
        let live_name = str_at(2)
            .or_else(|| str_at(3))
            .or_else(|| str_at(4))
            .map(|s| truncate_text(s.trim(), MAX_LABEL_CHARS))
            .unwrap_or_default();
        if !names_compatible(expected_name, &live_name) {
            return Err(HelperError::stale_element(format!(
                "element changed name from '{expected_name}' to '{live_name}'; re-read desktop state"
            )));
        }
    }
    let bounds = vals
        .get(5)
        .and_then(|v| read_ax_point(v.as_CFTypeRef()))
        .and_then(|p| {
            let s = vals.get(6).and_then(|v| read_ax_size(v.as_CFTypeRef()))?;
            (s.width > 0.0 && s.height > 0.0).then_some(Rect {
                x: p.x,
                y: p.y,
                w: s.width,
                h: s.height,
            })
        });
    Ok(VerifiedElement { is_secure, bounds })
}

fn find_ax_window(app_el: &CFType, target: &WindowInfo) -> Option<CFType> {
    let windows_cf = ax_copy_attr(app_el, "AXWindows")?;
    let windows = windows_cf.downcast::<CFArray>()?;
    let mut best: Option<CFType> = None;
    for raw in windows.iter() {
        if (*raw).is_null() {
            continue;
        }
        // SAFETY: raw is a non-null non-owned CFTypeRef inside AXWindows array.
        let win = unsafe { CFType::wrap_under_get_rule(*raw) };
        if let Some(vals) = ax_copy_multiple(&win, &["AXTitle", "AXPosition", "AXSize"]) {
            let title = vals
                .get(0)
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string())
                .unwrap_or_default();
            if !target.title.is_empty() && title == target.title {
                return Some(win);
            }
            let pos = vals.get(1).and_then(|v| read_ax_point(v.as_CFTypeRef()));
            let sz = vals.get(2).and_then(|v| read_ax_size(v.as_CFTypeRef()));
            if let (Some(p), Some(s)) = (pos, sz) {
                if (p.x - target.bounds.x).abs() <= 4.0
                    && (p.y - target.bounds.y).abs() <= 4.0
                    && (s.width - target.bounds.w).abs() <= 4.0
                    && (s.height - target.bounds.h).abs() <= 4.0
                {
                    return Some(win);
                }
            }
        }
        if best.is_none() {
            best = Some(win);
        }
    }
    best
}

fn unhide_pid_without_activate(pid: u32) -> bool {
    let mut unhid = false;
    autoreleasepool(|_| {
        if let Some(cls) = AnyClass::get(c"NSRunningApplication") {
            // SAFETY: looking up running app by PID and unhiding without foreground activation.
            unsafe {
                let app: Option<Retained<AnyObject>> =
                    msg_send![cls, runningApplicationWithProcessIdentifier: pid as i32];
                if let Some(app) = app {
                    let hidden: bool = msg_send![&*app, isHidden];
                    if hidden {
                        let res: bool = msg_send![&*app, unhide];
                        unhid = res;
                    }
                }
            }
        }
    });
    unhid
}

struct WindowMenuEntry {
    title: String,
    is_separator: bool,
    has_shortcut: bool,
    has_submenu: bool,
    enabled: bool,
}

/// Selects a window-list entry strictly *after* the last separator in macOS's `Window` menu
/// (never matching command items like `Close`, `Minimize`, or `Zoom` above the separator, nor
/// shortcut-bound or submenu items).
fn select_window_menu_item_index(entries: &[WindowMenuEntry], title: &str) -> Option<usize> {
    let needle = title.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    let last_sep = entries.iter().rposition(|e| e.is_separator)?;
    entries
        .iter()
        .enumerate()
        .skip(last_sep + 1)
        .find(|(_, e)| {
            !e.is_separator
                && e.enabled
                && !e.has_shortcut
                && !e.has_submenu
                && e.title.trim().to_lowercase() == needle
        })
        .map(|(idx, _)| idx)
}

fn try_ax_window_menu_list_item(pid: u32, title: &str) -> bool {
    if title.trim().is_empty() {
        return false;
    }
    // SAFETY: AXUIElementCreateApplication returns a retained handle.
    let app_raw = unsafe { AXUIElementCreateApplication(pid as i32) };
    if app_raw.is_null() {
        return false;
    }
    // SAFETY: wrapping retained handle.
    let app_el = unsafe { CFType::wrap_under_create_rule(app_raw) };
    // SAFETY: setting per-call AX messaging timeout.
    unsafe { AXUIElementSetMessagingTimeout(app_el.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS) };
    let Some(menu_bar) = ax_copy_attr(&app_el, "AXMenuBar") else {
        return false;
    };
    let Some(bar_items) =
        ax_copy_attr(&menu_bar, "AXChildren").and_then(|v| v.downcast::<CFArray>())
    else {
        return false;
    };
    let mut window_bar_item: Option<CFType> = None;
    for raw in bar_items.iter() {
        if (*raw).is_null() {
            continue;
        }
        // SAFETY: non-null non-owned CFTypeRef inside AXChildren.
        let child = unsafe { CFType::wrap_under_get_rule(*raw) };
        let item_title = ax_copy_attr(&child, "AXTitle")
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string().trim().to_lowercase())
            .unwrap_or_default();
        if item_title == "window" {
            window_bar_item = Some(child);
            break;
        }
    }
    let Some(window_bar_item) = window_bar_item else {
        return false;
    };
    let Some(window_menu) = ax_copy_attr(&window_bar_item, "AXChildren")
        .and_then(|v| v.downcast::<CFArray>())
        .and_then(|arr| {
            arr.get(0).and_then(|r| {
                if (*r).is_null() {
                    None
                } else {
                    // SAFETY: r is a non-null non-owned CFTypeRef inside AXChildren.
                    Some(unsafe { CFType::wrap_under_get_rule(*r) })
                }
            })
        })
    else {
        return false;
    };
    let Some(menu_items) =
        ax_copy_attr(&window_menu, "AXChildren").and_then(|v| v.downcast::<CFArray>())
    else {
        return false;
    };

    let mut elements: Vec<CFType> = Vec::new();
    let mut entries: Vec<WindowMenuEntry> = Vec::new();
    for raw in menu_items.iter() {
        if (*raw).is_null() {
            continue;
        }
        // SAFETY: non-null non-owned CFTypeRef inside AXChildren.
        let item = unsafe { CFType::wrap_under_get_rule(*raw) };
        let title_str = ax_copy_attr(&item, "AXTitle")
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string())
            .unwrap_or_default();
        let subrole = ax_copy_attr(&item, "AXSubrole")
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string())
            .unwrap_or_default();
        let is_separator = subrole == "AXMenuItemSeparator" || title_str.trim().is_empty();
        let has_shortcut = ax_copy_attr(&item, "AXMenuItemCmdChar")
            .and_then(|v| v.downcast::<CFString>())
            .is_some_and(|s| !s.to_string().is_empty());
        let has_submenu = ax_copy_attr(&item, "AXChildren")
            .and_then(|v| v.downcast::<CFArray>())
            .is_some_and(|arr| !arr.is_empty());
        let enabled = ax_copy_attr(&item, "AXEnabled")
            .and_then(|v| v.downcast::<CFBoolean>())
            .map(bool::from)
            .unwrap_or(true);
        elements.push(item);
        entries.push(WindowMenuEntry {
            title: title_str,
            is_separator,
            has_shortcut,
            has_submenu,
            enabled,
        });
    }
    let Some(idx) = select_window_menu_item_index(&entries, title) else {
        return false;
    };
    elements
        .get(idx)
        .is_some_and(|el| perform_ax_action(el, "AXPress"))
}

/// Attempts to bring an off-Space or hidden window onto the current Space without hijacking
/// frontmost focus, e.g. via the app's AX menu (`Window > Bring All to Front` or window-list entry
/// strictly after the last `Window` menu separator).
fn bring_window_to_current_space_non_disruptive(window: &WindowInfo) -> bool {
    if is_target_identity_blocked(window.pid, &window.app, window.bundle_id.as_deref())
        || active_os_auth_surface().is_some()
    {
        return false;
    }
    let mut triggered = unhide_pid_without_activate(window.pid);
    if try_ax_menu_item(window.pid, &["Window", "Bring All to Front"])
        || (!window.title.is_empty() && try_ax_window_menu_list_item(window.pid, &window.title))
    {
        triggered = true;
    }
    triggered
}

fn find_ax_window_with_recovery(app_el: &CFType, target: &WindowInfo) -> Option<CFType> {
    if let Some(win) = find_ax_window(app_el, target) {
        return Some(win);
    }
    let app_hidden = app_info_for_pid(target.pid).is_some_and(|a| a.hidden);
    if (target.on_current_space || target.minimized) && !app_hidden {
        return None;
    }
    if !bring_window_to_current_space_non_disruptive(target) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        if let Some(win) = find_ax_window(app_el, target) {
            return Some(win);
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    find_ax_window(app_el, target)
}

fn resolve_element_by_path(window: &WindowInfo, path: &[usize]) -> HelperResult<CFType> {
    // SAFETY: AXUIElementCreateApplication returns a retained handle.
    let app_raw = unsafe { AXUIElementCreateApplication(window.pid as i32) };
    if app_raw.is_null() {
        return Err(HelperError::not_found(
            "could not access application AX handle",
        ));
    }
    // SAFETY: wrapping retained handle.
    let app_el = unsafe { CFType::wrap_under_create_rule(app_raw) };
    // SAFETY: setting per-call AX messaging timeout.
    unsafe { AXUIElementSetMessagingTimeout(app_el.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS) };

    let (mut current, steps) = if path.first() == Some(&usize::MAX) {
        let menu = ax_copy_attr(&app_el, "AXMenuBar")
            .ok_or_else(|| HelperError::not_found("application has no AXMenuBar"))?;
        (menu, path.get(1..).unwrap_or(&[]))
    } else {
        let win = find_ax_window_with_recovery(&app_el, window)
            .ok_or_else(|| window_ax_missing_error(window))?;
        (win, path)
    };

    for &idx in steps {
        // SAFETY: per-element timeout on each traversal hop.
        unsafe {
            AXUIElementSetMessagingTimeout(current.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS);
        }
        let children_cf = ax_copy_attr(&current, "AXChildren")
            .ok_or_else(|| HelperError::not_found("element path is stale (no children)"))?;
        let children = children_cf
            .downcast::<CFArray>()
            .ok_or_else(|| HelperError::not_found("element path is stale (invalid children)"))?;
        let Some(child_ref) = children.get(idx as isize) else {
            return Err(HelperError::stale_element(
                "element token is stale; re-read desktop state",
            ));
        };
        if (*child_ref).is_null() {
            return Err(HelperError::stale_element(
                "element token resolved to a null AX node; re-read desktop state",
            ));
        }
        // SAFETY: child_ref is a non-null non-owned CFTypeRef inside the array.
        current = unsafe { CFType::wrap_under_get_rule(*child_ref) };
    }
    // SAFETY: set timeout on resolved target element.
    unsafe {
        AXUIElementSetMessagingTimeout(current.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS);
    }
    Ok(current)
}

fn perform_ax_action(el: &CFType, action: &'static str) -> bool {
    // SAFETY: invoking standard AX action name on valid AXUIElementRef.
    unsafe {
        AXUIElementPerformAction(
            el.as_CFTypeRef(),
            CFString::from_static_string(action).as_concrete_TypeRef(),
        ) == 0
    }
}

fn set_ax_focused(el: &CFType) -> bool {
    let yes = CFBoolean::true_value();
    // SAFETY: setting AXFocused boolean attribute on valid AXUIElementRef.
    unsafe {
        AXUIElementSetAttributeValue(
            el.as_CFTypeRef(),
            CFString::from_static_string("AXFocused").as_concrete_TypeRef(),
            yes.as_CFTypeRef(),
        ) == 0
    }
}

fn ax_is_focused(el: &CFType) -> Option<bool> {
    ax_copy_attr(el, "AXFocused")
        .and_then(|v| v.downcast::<CFBoolean>())
        .map(bool::from)
}

fn ax_read_string_value(el: &CFType) -> Option<String> {
    ax_copy_attr(el, "AXValue")
        .and_then(|v| v.downcast::<CFString>())
        .map(|s| s.to_string())
}

fn ax_read_placeholder_value(el: &CFType) -> Option<String> {
    ax_copy_attr(el, "AXPlaceholderValue")
        .and_then(|v| v.downcast::<CFString>())
        .map(|s| s.to_string())
}

fn ax_is_secure_element(el: &CFType) -> bool {
    let role = ax_copy_attr(el, "AXRole")
        .and_then(|v| v.downcast::<CFString>())
        .map(|s| s.to_string());
    let subrole = ax_copy_attr(el, "AXSubrole")
        .and_then(|v| v.downcast::<CFString>())
        .map(|s| s.to_string());
    role.as_deref() == Some("AXSecureTextField") || subrole.as_deref() == Some("AXSecureTextField")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextInputKind {
    None,
    /// Single-line / structured fields that reliably expose AXValue when populated.
    Field,
    /// Multi-line / contenteditable areas whose AXValue may remain None even after text lands.
    TextArea,
}

fn ax_text_input_kind(el: &CFType) -> TextInputKind {
    let role = ax_copy_attr(el, "AXRole")
        .and_then(|v| v.downcast::<CFString>())
        .map(|s| s.to_string());
    let subrole = ax_copy_attr(el, "AXSubrole")
        .and_then(|v| v.downcast::<CFString>())
        .map(|s| s.to_string());
    if matches!(
        role.as_deref(),
        Some("AXTextField" | "AXComboBox" | "AXSearchField")
    ) || matches!(subrole.as_deref(), Some("AXSearchField" | "AXTextField"))
    {
        TextInputKind::Field
    } else if role.as_deref() == Some("AXTextArea") {
        TextInputKind::TextArea
    } else {
        TextInputKind::None
    }
}

fn ax_focused_element_for_pid(pid: u32) -> Option<CFType> {
    let pid_i32 = i32::try_from(pid).ok().filter(|&p| p > 0)?;
    // SAFETY: AXUIElementCreateApplication returns a retained handle or null.
    let app_raw = unsafe { AXUIElementCreateApplication(pid_i32) };
    if app_raw.is_null() {
        return None;
    }
    // SAFETY: wrapping retained application element.
    let app_el = unsafe { CFType::wrap_under_create_rule(app_raw) };
    // SAFETY: setting per-call AX messaging timeout.
    unsafe { AXUIElementSetMessagingTimeout(app_el.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS) };
    ax_copy_attr(&app_el, "AXFocusedUIElement")
}

/// Polls briefly for an asynchronous focus transition (e.g. Mac Catalyst `UISearchBar` activating
/// after `AXPress`) so back-to-back `click(field)` + `pasteText(...)` does not fire before the
/// field becomes first responder. Returns immediately when a text or secure field is focused.
fn wait_for_focused_text_input(
    pid: u32,
    abort: &AbortSignal,
    agent_id: Option<&str>,
    started_tok: AbortToken,
) -> HelperResult<Option<CFType>> {
    let deadline = Instant::now() + Duration::from_millis(100);
    loop {
        abort.check(agent_id, started_tok)?;
        let focused = ax_focused_element_for_pid(pid);
        if focused.as_ref().is_some_and(|el| {
            ax_is_secure_element(el) || ax_text_input_kind(el) != TextInputKind::None
        }) || Instant::now() >= deadline
        {
            return Ok(focused);
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextWriteVerification {
    Applied,
    NotApplied,
    Unverifiable,
}

fn verify_interactive_text_write(
    expected: &str,
    replace_existing: bool,
    before: Option<&str>,
    after: Option<&str>,
    placeholder: Option<&str>,
    input_kind: TextInputKind,
    is_sensitive: bool,
) -> TextWriteVerification {
    if is_sensitive {
        return TextWriteVerification::Applied;
    }
    if expected.is_empty() {
        if !replace_existing {
            return TextWriteVerification::Applied;
        }
        return if ax_value_write_applied("", before, after, placeholder, false) {
            TextWriteVerification::Applied
        } else {
            TextWriteVerification::NotApplied
        };
    }
    let after_matches_placeholder = after.is_some_and(|rb| {
        placeholder.is_some_and(|ph| {
            !ph.is_empty()
                && (rb == ph || {
                    let clean_ph = strip_bidi_controls(ph);
                    !clean_ph.is_empty() && strip_bidi_controls(rb) == clean_ph
                })
        })
    });
    let effective_after = if after_matches_placeholder {
        None
    } else {
        after
    };
    if ax_value_write_applied(expected, before, effective_after, placeholder, false) {
        if !replace_existing && before == effective_after {
            return TextWriteVerification::NotApplied;
        }
        return TextWriteVerification::Applied;
    }
    // Formatted, masked, or max-length-truncated fields (e.g. phone/currency masks) legitimately
    // transform the typed string into a different non-empty, non-placeholder value; treat any
    // such observable change as Applied so we never false-fail or double-type.
    if effective_after.is_some_and(|rb| !rb.is_empty()) && effective_after != before {
        return TextWriteVerification::Applied;
    }
    // Contenteditable / rich AXTextArea nodes often omit AXValue (None -> None) even when input
    // landed; keep strict None -> None => NotApplied only for structured single-line fields.
    if before.is_none() && effective_after.is_none() && input_kind == TextInputKind::TextArea {
        return TextWriteVerification::Unverifiable;
    }
    if before.is_some() || effective_after.is_some() || input_kind == TextInputKind::Field {
        return TextWriteVerification::NotApplied;
    }
    TextWriteVerification::Unverifiable
}

#[allow(clippy::too_many_arguments)]
fn poll_verify_text_write(
    el: &CFType,
    expected: &str,
    replace_existing: bool,
    before: Option<&str>,
    input_kind: TextInputKind,
    is_sensitive: bool,
    abort: &AbortSignal,
    agent_id: Option<&str>,
    started_tok: AbortToken,
) -> HelperResult<TextWriteVerification> {
    if is_sensitive {
        return Ok(TextWriteVerification::Applied);
    }
    let placeholder = ax_read_placeholder_value(el);
    let deadline = Instant::now() + TEXT_VERIFY_TIMEOUT;
    loop {
        abort.check(agent_id, started_tok)?;
        let after = ax_read_string_value(el);
        let outcome = verify_interactive_text_write(
            expected,
            replace_existing,
            before,
            after.as_deref(),
            placeholder.as_deref(),
            input_kind,
            false,
        );
        if outcome != TextWriteVerification::NotApplied || Instant::now() >= deadline {
            return Ok(outcome);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn text_input_not_applied_error(
    app: &str,
    action_kind: &str,
    requested_delivery: Delivery,
) -> HelperError {
    if requested_delivery == Delivery::Background {
        HelperError::background_unavailable(format!(
            "Background {action_kind} to '{app}' did not apply any text (inactive Mac Catalyst/Electron windows drop background input); retry with delivery: \"auto\" or \"foreground\"."
        ))
    } else {
        HelperError::new(
            "input_not_applied",
            format!(
                "{action_kind} to '{app}' completed without changing the target field value; ensure the field is editable and focused."
            ),
        )
    }
}

fn check_focus_click_preflight(report: &PreflightReport) -> HelperResult<bool> {
    if report.ok {
        Ok(true)
    } else if !is_healable_preflight(report) {
        Err(HelperError::preflight(report))
    } else {
        Ok(false)
    }
}

fn should_try_auto_ax_menu_paste(target_focused: Option<bool>) -> bool {
    target_focused != Some(false)
}

fn normalize_ax_value_for_compare(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn ax_value_write_applied(
    intended: &str,
    before: Option<&str>,
    after: Option<&str>,
    placeholder: Option<&str>,
    is_sensitive: bool,
) -> bool {
    if is_sensitive {
        return true;
    }
    if intended.is_empty() {
        return match after {
            None | Some("") => true,
            Some(rb) => placeholder.is_some_and(|ph| {
                if ph.is_empty() {
                    return false;
                }
                rb == ph || {
                    let clean_ph = strip_bidi_controls(ph);
                    !clean_ph.is_empty() && strip_bidi_controls(rb) == clean_ph
                }
            }),
        };
    }
    let Some(rb) = after else {
        return false;
    };
    if rb.is_empty() {
        return false;
    }
    if rb == intended {
        return true;
    }
    let clean_intended = strip_bidi_controls(intended);
    let clean_rb = strip_bidi_controls(rb);
    let norm_intended = normalize_ax_value_for_compare(&clean_intended);
    if norm_intended.is_empty() {
        return before != Some(rb);
    }
    let norm_rb = normalize_ax_value_for_compare(&clean_rb);
    if norm_rb.is_empty() {
        return false;
    }
    if norm_rb == norm_intended {
        return true;
    }
    let flat_intended = clean_intended.replace(['\r', '\n'], "");
    let flat_rb = clean_rb.replace(['\r', '\n'], "");
    if !flat_intended.trim().is_empty() && flat_intended.trim() == flat_rb.trim() {
        return true;
    }
    norm_rb.contains(&norm_intended) && before != Some(rb)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AxValueFillOutcome {
    Applied,
    FallbackToInteractive,
    BackgroundNotApplied,
}

fn classify_ax_value_fill_result(
    set_err: i32,
    intended: &str,
    before: Option<&str>,
    after: Option<&str>,
    placeholder: Option<&str>,
    is_sensitive: bool,
    requested_delivery: Delivery,
) -> AxValueFillOutcome {
    if set_err != 0 {
        return AxValueFillOutcome::FallbackToInteractive;
    }
    if ax_value_write_applied(intended, before, after, placeholder, is_sensitive) {
        AxValueFillOutcome::Applied
    } else if requested_delivery == Delivery::Background {
        AxValueFillOutcome::BackgroundNotApplied
    } else {
        AxValueFillOutcome::FallbackToInteractive
    }
}

fn set_window_frame(window: &WindowInfo, frame: Rect) -> HelperResult<()> {
    let el = resolve_element_by_path(window, &[])?;
    let pt = CGPoint {
        x: frame.x,
        y: frame.y,
    };
    let sz = CGSize {
        width: frame.w,
        height: frame.h,
    };
    // SAFETY: creating AXValue for CGPoint.
    let ax_pt = unsafe { AXValueCreate(AX_POINT, (&pt as *const CGPoint).cast()) };
    // SAFETY: creating AXValue for CGSize.
    let ax_sz = unsafe { AXValueCreate(AX_SIZE, (&sz as *const CGSize).cast()) };
    if ax_pt.is_null() || ax_sz.is_null() {
        if !ax_pt.is_null() {
            // SAFETY: releasing non-null CFTypeRef.
            unsafe { CFRelease(ax_pt) };
        }
        if !ax_sz.is_null() {
            // SAFETY: releasing non-null CFTypeRef.
            unsafe { CFRelease(ax_sz) };
        }
        return Err(HelperError::new("ax_failed", "could not build AX geometry"));
    }
    // SAFETY: wrapping retained AXValues.
    let ax_pt = unsafe { CFType::wrap_under_create_rule(ax_pt) };
    // SAFETY: wrapping retained AXValues.
    let ax_sz = unsafe { CFType::wrap_under_create_rule(ax_sz) };
    // SAFETY: setting AXPosition and AXSize on window element.
    let e1 = unsafe {
        AXUIElementSetAttributeValue(
            el.as_CFTypeRef(),
            CFString::from_static_string("AXPosition").as_concrete_TypeRef(),
            ax_pt.as_CFTypeRef(),
        )
    };
    // SAFETY: setting AXSize on window element.
    let e2 = unsafe {
        AXUIElementSetAttributeValue(
            el.as_CFTypeRef(),
            CFString::from_static_string("AXSize").as_concrete_TypeRef(),
            ax_sz.as_CFTypeRef(),
        )
    };
    if e1 == 0 && e2 == 0 {
        Ok(())
    } else {
        Err(HelperError::new(
            "ax_failed",
            format!("setting window frame failed (pos={e1}, size={e2})"),
        ))
    }
}

fn set_window_frame_for_virtual_display(
    window: &WindowInfo,
    frame: Rect,
    resize: bool,
) -> HelperResult<FrameApplyOutcome> {
    let el = resolve_element_by_path(window, &[])?;
    let pt = CGPoint {
        x: frame.x,
        y: frame.y,
    };
    // SAFETY: creating AXValue for CGPoint.
    let ax_pt = unsafe { AXValueCreate(AX_POINT, (&pt as *const CGPoint).cast()) };
    if ax_pt.is_null() {
        return Err(HelperError::new("ax_failed", "could not build AX position"));
    }
    // SAFETY: wrapping retained AXValue.
    let ax_pt = unsafe { CFType::wrap_under_create_rule(ax_pt) };
    // SAFETY: setting AXPosition on window element.
    let pos_err = unsafe {
        AXUIElementSetAttributeValue(
            el.as_CFTypeRef(),
            CFString::from_static_string("AXPosition").as_concrete_TypeRef(),
            ax_pt.as_CFTypeRef(),
        )
    };
    if pos_err != 0 {
        return Err(HelperError::new(
            "ax_failed",
            format!("setting window position failed (pos={pos_err})"),
        ));
    }
    if !resize {
        return Ok(FrameApplyOutcome::PositionOnly { note: None });
    }
    let sz = CGSize {
        width: frame.w,
        height: frame.h,
    };
    // SAFETY: creating AXValue for CGSize.
    let ax_sz = unsafe { AXValueCreate(AX_SIZE, (&sz as *const CGSize).cast()) };
    if ax_sz.is_null() {
        return Ok(FrameApplyOutcome::PositionOnly {
            note: Some("AXPosition succeeded but could not build AXSize".into()),
        });
    }
    // SAFETY: wrapping retained AXValue.
    let ax_sz = unsafe { CFType::wrap_under_create_rule(ax_sz) };
    // SAFETY: setting AXSize on window element (best-effort for Mac Catalyst constraints).
    let size_err = unsafe {
        AXUIElementSetAttributeValue(
            el.as_CFTypeRef(),
            CFString::from_static_string("AXSize").as_concrete_TypeRef(),
            ax_sz.as_CFTypeRef(),
        )
    };
    if size_err == 0 {
        Ok(FrameApplyOutcome::Applied)
    } else {
        Ok(FrameApplyOutcome::PositionOnly {
            note: Some(format!(
                "AXPosition succeeded (pos=0) but AXSize returned {size_err}; keeping current window size"
            )),
        })
    }
}

fn invoke_menu_path(pid: u32, path: &[String]) -> HelperResult<()> {
    // SAFETY: AXUIElementCreateApplication returns a retained handle.
    let app_raw = unsafe { AXUIElementCreateApplication(pid as i32) };
    if app_raw.is_null() {
        return Err(HelperError::not_found("could not open app AX handle"));
    }
    // SAFETY: wrapping retained handle.
    let app_el = unsafe { CFType::wrap_under_create_rule(app_raw) };
    // SAFETY: setting per-call AX messaging timeout so hung apps never stall.
    unsafe { AXUIElementSetMessagingTimeout(app_el.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS) };
    let mut current = ax_copy_attr(&app_el, "AXMenuBar")
        .ok_or_else(|| HelperError::not_found("application has no AXMenuBar"))?;

    for (depth, label) in path.iter().enumerate() {
        let needle = label.trim().to_lowercase();
        let children_cf = ax_copy_attr(&current, "AXChildren")
            .ok_or_else(|| HelperError::not_found(format!("menu item '{label}' not found")))?;
        let children = children_cf
            .downcast::<CFArray>()
            .ok_or_else(|| HelperError::not_found(format!("menu item '{label}' not found")))?;

        let mut matched: Option<CFType> = None;
        for raw in children.iter() {
            if (*raw).is_null() {
                continue;
            }
            // SAFETY: non-null non-owned CFTypeRef inside AXChildren.
            let child = unsafe { CFType::wrap_under_get_rule(*raw) };
            let title = ax_copy_attr(&child, "AXTitle")
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string().to_lowercase())
                .unwrap_or_default();
            if title == needle {
                matched = Some(child);
                break;
            }
        }
        let item = matched
            .ok_or_else(|| HelperError::not_found(format!("menu item '{label}' not found")))?;
        if depth + 1 == path.len() {
            if perform_ax_action(&item, "AXPress") {
                return Ok(());
            }
            return Err(HelperError::new(
                "ax_failed",
                format!("menu item '{label}' refused AXPress"),
            ));
        }
        // Descend into AXMenu child of the menu bar item / submenu item.
        let sub_children = ax_copy_attr(&item, "AXChildren")
            .and_then(|v| v.downcast::<CFArray>())
            .and_then(|arr| {
                arr.get(0).and_then(|r| {
                    if (*r).is_null() {
                        None
                    } else {
                        // SAFETY: r is a non-null non-owned CFTypeRef inside AXChildren.
                        Some(unsafe { CFType::wrap_under_get_rule(*r) })
                    }
                })
            });
        current = sub_children.unwrap_or(item);
    }
    Ok(())
}

/// Silently invokes an enabled AX menu bar item without activating the application.
fn try_ax_menu_item(pid: u32, path: &[&str]) -> bool {
    if path.is_empty() {
        return false;
    }
    // SAFETY: AXUIElementCreateApplication returns a retained handle.
    let app_raw = unsafe { AXUIElementCreateApplication(pid as i32) };
    if app_raw.is_null() {
        return false;
    }
    // SAFETY: wrapping retained handle.
    let app_el = unsafe { CFType::wrap_under_create_rule(app_raw) };
    // SAFETY: setting per-call AX messaging timeout.
    unsafe { AXUIElementSetMessagingTimeout(app_el.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS) };
    let Some(mut current) = ax_copy_attr(&app_el, "AXMenuBar") else {
        return false;
    };

    for (depth, label) in path.iter().enumerate() {
        let needle = label.trim().to_lowercase();
        let Some(children) =
            ax_copy_attr(&current, "AXChildren").and_then(|v| v.downcast::<CFArray>())
        else {
            return false;
        };
        let mut matched: Option<CFType> = None;
        for raw in children.iter() {
            if (*raw).is_null() {
                continue;
            }
            // SAFETY: non-null non-owned CFTypeRef inside AXChildren.
            let child = unsafe { CFType::wrap_under_get_rule(*raw) };
            let title = ax_copy_attr(&child, "AXTitle")
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string().to_lowercase())
                .unwrap_or_default();
            if title == needle {
                matched = Some(child);
                break;
            }
        }
        let Some(item) = matched else {
            return false;
        };
        if depth + 1 == path.len() {
            let enabled = ax_copy_attr(&item, "AXEnabled")
                .and_then(|v| v.downcast::<CFBoolean>())
                .map(bool::from);
            if enabled == Some(false) {
                return false;
            }
            return perform_ax_action(&item, "AXPress");
        }
        let sub_children = ax_copy_attr(&item, "AXChildren")
            .and_then(|v| v.downcast::<CFArray>())
            .and_then(|arr| {
                arr.get(0).and_then(|r| {
                    if (*r).is_null() {
                        None
                    } else {
                        // SAFETY: r is a non-null non-owned CFTypeRef inside AXChildren.
                        Some(unsafe { CFType::wrap_under_get_rule(*r) })
                    }
                })
            });
        current = sub_children.unwrap_or(item);
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActivateMode {
    Target,
    RestorePrevious,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ActivateSequenceOutcome {
    ns_activate_ok: bool,
    ax_frontmost_ok: bool,
    open_bundle_ok: bool,
    became_ready: bool,
}

fn is_target_identity_blocked(pid: u32, app_name: &str, bundle_id: Option<&str>) -> bool {
    if pid == std::process::id()
        || is_protected_target_owner(app_name)
        || is_blocked_launch_identity(app_name, bundle_id)
    {
        return true;
    }
    if let Some(live) = app_info_for_pid(pid) {
        if is_protected_target_owner(&live.name)
            || is_blocked_launch_identity(&live.name, live.bundle_id.as_deref())
        {
            return true;
        }
    }
    false
}

fn validated_open_bundle_id(
    app_name: &str,
    bundle_id: Option<&str>,
    resolved_identity: Option<(Option<&str>, Option<&str>, Option<&str>)>,
) -> Option<String> {
    let bid = bundle_id?.trim();
    if bid.is_empty() || !is_bundle_id(bid) {
        return None;
    }
    if is_protected_target_owner(app_name) || is_blocked_launch_identity(app_name, Some(bid)) {
        return None;
    }
    if let Some((res_bid, res_name, res_stem)) = resolved_identity {
        if let Some(rb) = res_bid {
            if is_blocked_launch_identity("", Some(rb)) {
                return None;
            }
        }
        if let Some(rn) = res_name {
            if is_protected_target_owner(rn) || is_blocked_launch_identity(rn, res_bid) {
                return None;
            }
        }
        if let Some(rs) = res_stem {
            if is_protected_target_owner(rs) || is_blocked_launch_identity(rs, res_bid) {
                return None;
            }
        }
    }
    Some(bid.to_owned())
}

fn run_activate_sequence<FNs, FAx, FReady, FOpen, FWait>(
    mode: ActivateMode,
    mut try_ns_activate: FNs,
    mut try_ax_frontmost: FAx,
    mut is_ready: FReady,
    mut try_open_bundle: FOpen,
    mut wait_for_ready: FWait,
) -> ActivateSequenceOutcome
where
    FNs: FnMut() -> bool,
    FAx: FnMut() -> bool,
    FReady: FnMut() -> bool,
    FOpen: FnMut() -> bool,
    FWait: FnMut(&mut dyn FnMut() -> bool) -> bool,
{
    // Try fast AXFrontmost first (~15ms on worker threads) before NSRunningApplication.activate,
    // which stalls >1s on headless worker threads without a main-thread NSRunLoop and is often
    // ignored under macOS 14+ cooperative activation.
    let mut out = ActivateSequenceOutcome {
        ax_frontmost_ok: try_ax_frontmost(),
        ..Default::default()
    };
    if wait_for_ready(&mut is_ready) {
        out.became_ready = true;
        return out;
    }
    out.ns_activate_ok = try_ns_activate();
    if is_ready() {
        out.became_ready = true;
        return out;
    }
    if mode == ActivateMode::Target {
        out.open_bundle_ok = try_open_bundle();
        if out.open_bundle_ok && is_ready() {
            out.became_ready = true;
        }
    }
    out
}

struct FocusRestoreGuard<F: FnMut()> {
    restore: F,
    armed: bool,
}

impl<F: FnMut()> FocusRestoreGuard<F> {
    fn new(restore: F) -> Self {
        Self {
            restore,
            armed: false,
        }
    }

    fn arm(&mut self) {
        self.armed = true;
    }
}

impl<F: FnMut()> Drop for FocusRestoreGuard<F> {
    fn drop(&mut self) {
        if self.armed {
            (self.restore)();
        }
    }
}

fn park_with_offspace_recovery_flow<FParkFirst, FActivate, FParkRetry, FRestore>(
    window: &WindowInfo,
    park_first: FParkFirst,
    activate_target: FActivate,
    park_retry: FParkRetry,
    restore_focus: FRestore,
) -> HelperResult<Value>
where
    FParkFirst: FnOnce() -> HelperResult<Value>,
    FActivate: FnOnce() -> HelperResult<WindowInfo>,
    FParkRetry: FnOnce(&WindowInfo) -> HelperResult<Value>,
    FRestore: FnMut(),
{
    let mut restore_guard = FocusRestoreGuard::new(restore_focus);
    match park_first() {
        Ok(val) => Ok(val),
        Err(err) if err.code == "window_off_space" && !window.minimized => {
            restore_guard.arm();
            let live_window = activate_target()?;
            park_retry(&live_window)
        }
        Err(err) => Err(err),
    }
}

fn ns_unhide_and_activate_pid(pid: u32) -> bool {
    let Some(pid_i32) = i32::try_from(pid).ok().filter(|&p| p > 0) else {
        return false;
    };
    let mut ok = false;
    autoreleasepool(|_| {
        if let Some(cls) = AnyClass::get(c"NSRunningApplication") {
            // SAFETY: looking up running app by validated positive PID, unhiding and activating it.
            unsafe {
                let app: Option<Retained<AnyObject>> =
                    msg_send![cls, runningApplicationWithProcessIdentifier: pid_i32];
                if let Some(app) = app {
                    let hidden: bool = msg_send![&*app, isHidden];
                    if hidden {
                        let _: bool = msg_send![&*app, unhide];
                    }
                    // NSApplicationActivateIgnoringOtherApps = 1 << 1
                    let res: bool = msg_send![&*app, activateWithOptions: 2usize];
                    ok = res;
                }
            }
        }
    });
    ok
}

fn set_pid_ax_frontmost(pid: u32) -> bool {
    let Some(pid_i32) = i32::try_from(pid).ok().filter(|&p| p > 0) else {
        return false;
    };
    // SAFETY: AXUIElementCreateApplication returns a retained handle or null.
    let app_raw = unsafe { AXUIElementCreateApplication(pid_i32) };
    if app_raw.is_null() {
        return false;
    }
    // SAFETY: wrapping retained application element.
    let app_el = unsafe { CFType::wrap_under_create_rule(app_raw) };
    // SAFETY: setting per-call AX messaging timeout.
    unsafe { AXUIElementSetMessagingTimeout(app_el.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS) };
    set_app_ax_bool(&app_el, "AXFrontmost")
}

fn try_open_bundle_for_pid(pid: u32, window: Option<&WindowInfo>) -> bool {
    if pid == std::process::id() || active_os_auth_surface().is_some() {
        return false;
    }
    let Some(live) = app_info_for_pid(pid) else {
        return false;
    };
    let Some(raw_bid) = live.bundle_id.as_deref() else {
        return false;
    };
    if let Some(win) = window {
        if is_protected_target_owner(&win.app)
            || is_blocked_launch_identity(&win.app, win.bundle_id.as_deref())
        {
            return false;
        }
        let Some(expected_bid) = win.bundle_id.as_deref() else {
            return false;
        };
        if !raw_bid.eq_ignore_ascii_case(expected_bid) {
            return false;
        }
    }
    let resolved = resolve_macos_app_identity(raw_bid, true);
    let resolved_refs = resolved
        .as_ref()
        .map(|(b, n, s)| (b.as_deref(), n.as_deref(), s.as_deref()));
    let Some(bid) = validated_open_bundle_id(&live.name, Some(raw_bid), resolved_refs) else {
        return false;
    };
    #[allow(clippy::disallowed_methods)]
    let status = std::process::Command::new("/usr/bin/open")
        .arg("-b")
        .arg(&bid)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    status.is_ok_and(|s| s.success())
}

fn is_restore_blocked_owner(name: &str, bundle_id: Option<&str>) -> bool {
    is_strict_os_auth_owner(name)
        || is_coreservices_ui_agent(name)
        || bundle_id.is_some_and(|b| is_strict_os_auth_owner(b) || is_coreservices_ui_agent(b))
}

fn activate_pid_with_mode(
    pid: u32,
    mode: ActivateMode,
    window: Option<&WindowInfo>,
) -> HelperResult<()> {
    if active_os_auth_surface().is_some() {
        return Err(HelperError::new(
            "blocked_surface",
            "Refusing to activate while an OS authentication/security surface is active.",
        ));
    }
    match mode {
        ActivateMode::Target => {
            let (app_name, bundle_id) = window
                .map(|w| (w.app.as_str(), w.bundle_id.as_deref()))
                .unwrap_or(("", None));
            if is_target_identity_blocked(pid, app_name, bundle_id) {
                return Err(HelperError::new(
                    "blocked_surface",
                    format!("Refusing to activate protected or blocked pid {pid}."),
                ));
            }
        }
        ActivateMode::RestorePrevious => {
            if pid == std::process::id() {
                return Ok(());
            }
            if let Some(live) = app_info_for_pid(pid) {
                if is_restore_blocked_owner(&live.name, live.bundle_id.as_deref()) {
                    return Err(HelperError::new(
                        "blocked_surface",
                        format!(
                            "Refusing to restore focus to OS auth surface '{}'.",
                            live.name
                        ),
                    ));
                }
            }
        }
    }

    let target_wid = window.and_then(|w| u32::try_from(w.window_id).ok());
    let _ = unhide_pid_without_activate(pid);
    let out = run_activate_sequence(
        mode,
        || ns_unhide_and_activate_pid(pid),
        || set_pid_ax_frontmost(pid),
        || {
            if frontmost_application_pid() != Some(pid) {
                return false;
            }
            match target_wid {
                Some(wid) => is_window_on_current_space(wid),
                None => true,
            }
        },
        || try_open_bundle_for_pid(pid, window),
        |check_ready| {
            let deadline = Instant::now() + ACTIVATE_AX_POLL_TIMEOUT;
            while Instant::now() < deadline {
                if check_ready() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            check_ready()
        },
    );

    if out.became_ready || out.ns_activate_ok || out.ax_frontmost_ok || out.open_bundle_ok {
        Ok(())
    } else {
        Err(HelperError::new(
            "activate_failed",
            format!("could not activate pid {pid}"),
        ))
    }
}

fn activate_pid_restore(pid: u32) -> HelperResult<()> {
    activate_pid_with_mode(pid, ActivateMode::RestorePrevious, None)
}

fn raise_ax_window(window: &WindowInfo) -> bool {
    let Some(pid_i32) = i32::try_from(window.pid).ok().filter(|&p| p > 0) else {
        return false;
    };
    // SAFETY: raising the specific target window via AXMain + AXRaise if accessible.
    let app_raw = unsafe { AXUIElementCreateApplication(pid_i32) };
    if app_raw.is_null() {
        return false;
    }
    // SAFETY: wrapping retained application element.
    let app_el = unsafe { CFType::wrap_under_create_rule(app_raw) };
    // SAFETY: setting per-call AX messaging timeout.
    unsafe { AXUIElementSetMessagingTimeout(app_el.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS) };
    let Some(win_el) = find_ax_window_with_recovery(&app_el, window) else {
        return false;
    };
    // SAFETY: setting per-call AX messaging timeout on the resolved window element.
    unsafe { AXUIElementSetMessagingTimeout(win_el.as_CFTypeRef(), AX_MESSAGING_TIMEOUT_SECS) };
    if ax_copy_attr(&win_el, "AXMinimized")
        .and_then(|v| v.downcast::<CFBoolean>())
        .is_some_and(bool::from)
    {
        let no = CFBoolean::false_value();
        // SAFETY: unminimizing specific target window via AXMinimized = false.
        unsafe {
            let _ = AXUIElementSetAttributeValue(
                win_el.as_CFTypeRef(),
                CFString::from_static_string("AXMinimized").as_concrete_TypeRef(),
                no.as_CFTypeRef(),
            );
        }
    }
    let yes = CFBoolean::true_value();
    // SAFETY: setting AXMain and performing AXRaise on specific window handle.
    unsafe {
        let _ = AXUIElementSetAttributeValue(
            win_el.as_CFTypeRef(),
            CFString::from_static_string("AXMain").as_concrete_TypeRef(),
            yes.as_CFTypeRef(),
        );
    }
    let _ = perform_ax_action(&win_el, "AXRaise");
    true
}

fn activate_pid_and_raise(window: &WindowInfo) -> HelperResult<bool> {
    if active_os_auth_surface().is_some()
        || is_target_identity_blocked(window.pid, &window.app, window.bundle_id.as_deref())
    {
        return Err(HelperError::new(
            "blocked_surface",
            format!(
                "Refusing to activate protected or blocked target '{}'.",
                window.app
            ),
        ));
    }
    if !window.on_current_space && !window.minimized {
        let _ = bring_window_to_current_space_non_disruptive(window);
    }
    activate_pid_with_mode(window.pid, ActivateMode::Target, Some(window))?;
    Ok(raise_ax_window(window))
}

fn post_slps_focus_without_raise(pid: i32, window_id: u64) {
    let sl = skylight();
    let (Some(get_psn), Some(post_record)) = (sl.get_process_for_pid, sl.post_event_record_to)
    else {
        return;
    };
    let mut psn = ProcessSerialNumber::default();
    // SAFETY: GetProcessForPID populates a valid ProcessSerialNumber struct.
    if unsafe { get_psn(pid, &mut psn) } != 0 {
        return;
    }
    let mut record = [0u8; 0xF8];
    if let Some(b) = record.get_mut(0x04) {
        *b = 0xF8;
    }
    if let Some(b) = record.get_mut(0x08) {
        *b = 0x01; // keyFocusRecord
    }
    if let Some(b) = record.get_mut(0x3A) {
        *b = 0x10;
    }
    let wid_bytes = (window_id as u32).to_le_bytes();
    if let Some(dst) = record.get_mut(0x3C..0x40) {
        dst.copy_from_slice(&wid_bytes);
    }
    // SAFETY: sending 0xF8-byte SkyLight key-focus record to target PSN (focus without raising).
    let _ = unsafe { post_record(&psn, record.as_ptr()) };
}

fn stamp_and_post(
    event: *mut c_void,
    window: &WindowInfo,
    delivery: Delivery,
    pt: Option<CGPoint>,
) {
    if event.is_null() {
        return;
    }
    // SAFETY: setting synthetic user-data tag so our own kill-switch ignores our events.
    unsafe { CGEventSetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA, SYNTHETIC_TAG) };
    if delivery == Delivery::Background {
        let wid_i64 = window.window_id as i64;
        // SAFETY: stamping SkyLight target/under-mouse window ID fields (51, 91, 92).
        unsafe {
            CGEventSetIntegerValueField(event, K_CG_EVENT_TARGET_WINDOW_ID, wid_i64);
            CGEventSetIntegerValueField(event, K_CG_EVENT_WINDOW_UNDER_MOUSE_POINTER, wid_i64);
            CGEventSetIntegerValueField(
                event,
                K_CG_EVENT_WINDOW_UNDER_MOUSE_POINTER_THAT_CAN_HANDLE,
                wid_i64,
            );
        }
        let sl = skylight();
        if let (Some(p), Some(set_loc)) = (pt, sl.set_window_location) {
            let local = CGPoint {
                x: (p.x - window.bounds.x).max(0.0),
                y: (p.y - window.bounds.y).max(0.0),
            };
            // SAFETY: setting window-local coordinates via SkyLight CGEventSetWindowLocation.
            unsafe { set_loc(event, local) };
        }
        if let Some(post_to_pid) = sl.post_to_pid {
            // SAFETY: Tier 2 zero-focus posting via SkyLight SLEventPostToPid.
            unsafe { post_to_pid(window.pid as i32, event) };
        } else {
            // SAFETY: fallback direct PID posting without moving the global HID cursor.
            unsafe { CGEventPostToPid(window.pid as i32, event) };
        }
    } else {
        // SAFETY: explicitly approved foreground HID event dispatch.
        unsafe { CGEventPost(K_CG_HID_EVENT_TAP, event) };
    }
    // SAFETY: releasing retained CGEventRef.
    unsafe { CFRelease(event) };
}

fn send_mouse_move(window: &WindowInfo, delivery: Delivery, x: f64, y: f64) {
    let pt = CGPoint { x, y };
    // SAFETY: creating standard CGEvent mouse moved.
    let mv =
        unsafe { CGEventCreateMouseEvent(std::ptr::null_mut(), K_CG_EVENT_MOUSE_MOVED, pt, 0) };
    stamp_and_post(mv, window, delivery, Some(pt));
}

#[allow(clippy::too_many_arguments)]
fn send_mouse_click(
    window: &WindowInfo,
    delivery: Delivery,
    x: f64,
    y: f64,
    right: bool,
    clicks: i64,
    held: &HeldInputs,
    abort: &AbortSignal,
    agent_id: Option<&str>,
    started_tok: AbortToken,
) -> HelperResult<()> {
    let pt = CGPoint { x, y };
    let (down_ty, up_ty, button) = if right {
        (K_CG_EVENT_RIGHT_MOUSE_DOWN, K_CG_EVENT_RIGHT_MOUSE_UP, 1u32)
    } else {
        (K_CG_EVENT_LEFT_MOUSE_DOWN, K_CG_EVENT_LEFT_MOUSE_UP, 0u32)
    };
    let held_item = HeldInput::MouseButton {
        button: button as u8,
        x: x.round() as i32,
        y: y.round() as i32,
    };

    for click_idx in 1..=clicks {
        abort.check(agent_id, started_tok)?;
        // SAFETY: creating standard CGEvent mouse down.
        let down = unsafe { CGEventCreateMouseEvent(std::ptr::null_mut(), down_ty, pt, button) };
        if !down.is_null() {
            // SAFETY: setting click state on valid CGEvent.
            unsafe { CGEventSetIntegerValueField(down, K_CG_MOUSE_EVENT_CLICK_STATE, click_idx) };
        }
        held.push(held_item);
        stamp_and_post(down, window, delivery, Some(pt));
        std::thread::sleep(Duration::from_millis(18));

        // SAFETY: creating standard CGEvent mouse up.
        let up = unsafe { CGEventCreateMouseEvent(std::ptr::null_mut(), up_ty, pt, button) };
        if !up.is_null() {
            // SAFETY: setting click state on valid CGEvent.
            unsafe { CGEventSetIntegerValueField(up, K_CG_MOUSE_EVENT_CLICK_STATE, click_idx) };
        }
        stamp_and_post(up, window, delivery, Some(pt));
        held.remove_last(held_item);
        if click_idx < clicks {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn send_drag(
    window: &WindowInfo,
    delivery: Delivery,
    sx: f64,
    sy: f64,
    ex: f64,
    ey: f64,
    held: &HeldInputs,
    abort: &AbortSignal,
    agent_id: Option<&str>,
    started_tok: AbortToken,
) -> HelperResult<()> {
    let start_pt = CGPoint { x: sx, y: sy };
    let end_pt = CGPoint { x: ex, y: ey };
    let held_item = HeldInput::MouseButton {
        button: 0,
        x: ex.round() as i32,
        y: ey.round() as i32,
    };

    // SAFETY: creating mouse move and down events.
    let down = unsafe {
        CGEventCreateMouseEvent(
            std::ptr::null_mut(),
            K_CG_EVENT_LEFT_MOUSE_DOWN,
            start_pt,
            0,
        )
    };
    held.push(held_item);
    stamp_and_post(down, window, delivery, Some(start_pt));

    let steps = 12usize;
    for step in 1..=steps {
        abort.check(agent_id, started_tok)?;
        let t = step as f64 / steps as f64;
        let pt = CGPoint {
            x: sx + (ex - sx) * t,
            y: sy + (ey - sy) * t,
        };
        // SAFETY: creating mouse dragged event.
        let drag = unsafe {
            CGEventCreateMouseEvent(std::ptr::null_mut(), K_CG_EVENT_LEFT_MOUSE_DRAGGED, pt, 0)
        };
        stamp_and_post(drag, window, delivery, Some(pt));
        std::thread::sleep(Duration::from_millis(12));
    }

    // SAFETY: creating mouse up event.
    let up = unsafe {
        CGEventCreateMouseEvent(std::ptr::null_mut(), K_CG_EVENT_LEFT_MOUSE_UP, end_pt, 0)
    };
    stamp_and_post(up, window, delivery, Some(end_pt));
    held.remove_last(held_item);
    Ok(())
}

fn send_scroll(
    window: &WindowInfo,
    delivery: Delivery,
    x: f64,
    y: f64,
    dx: i32,
    dy: i32,
) -> HelperResult<()> {
    let pt = CGPoint { x, y };
    if delivery == Delivery::Foreground {
        // SAFETY: moving pointer to target before scrolling in foreground mode.
        let mv =
            unsafe { CGEventCreateMouseEvent(std::ptr::null_mut(), K_CG_EVENT_MOUSE_MOVED, pt, 0) };
        stamp_and_post(mv, window, delivery, Some(pt));
    }
    // SAFETY: non-variadic CGEventCreateScrollWheelEvent2 (macOS 10.13+) is ARM64 ABI safe.
    let scroll = unsafe {
        CGEventCreateScrollWheelEvent2(std::ptr::null_mut(), K_CG_SCROLL_UNIT_PIXEL, 2, dy, dx, 0)
    };
    stamp_and_post(scroll, window, delivery, Some(pt));
    Ok(())
}

struct PrivateEventSource(*mut c_void);

impl PrivateEventSource {
    fn new() -> Self {
        // SAFETY: CGEventSourceCreate returns a retained CGEventSourceRef or null.
        Self(unsafe { CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_PRIVATE) })
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for PrivateEventSource {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: releasing retained CGEventSourceRef created by CGEventSourceCreate.
            unsafe { CFRelease(self.0.cast()) };
        }
    }
}

/// Resets global HID modifier flags after posting a modified key chord (e.g. Cmd+A / Cmd+V)
/// so macOS does not leave Command/Shift/Ctrl/Alt stuck down for subsequent key events.
fn clear_hid_modifier_flags(src: &PrivateEventSource) {
    // SAFETY: creating a clean synthetic flagsChanged event with zero modifiers.
    let ev = unsafe { CGEventCreate(src.as_ptr()) };
    if ev.is_null() {
        return;
    }
    // SAFETY: configuring and posting retained CGEventRef, then releasing it.
    unsafe {
        CGEventSetType(ev, K_CG_EVENT_FLAGS_CHANGED);
        CGEventSetFlags(ev, 0);
        CGEventSetIntegerValueField(ev, K_CG_EVENT_SOURCE_USER_DATA, SYNTHETIC_TAG);
        CGEventPost(K_CG_HID_EVENT_TAP, ev);
        CFRelease(ev);
    }
}

fn send_unicode_text(
    window: &WindowInfo,
    delivery: Delivery,
    text: &str,
    vault_fill: bool,
    abort: &AbortSignal,
    agent_id: Option<&str>,
    started_tok: AbortToken,
) -> HelperResult<()> {
    let src = PrivateEventSource::new();
    for ch in text.chars() {
        abort.check(agent_id, started_tok)?;
        // SAFETY: re-checking Secure Input mid-stream in case focus entered a password prompt.
        if !vault_fill && unsafe { IsSecureEventInputEnabled() != 0 } {
            return Err(HelperError::secure_input());
        }
        if ch == '\n' || ch == '\r' {
            // SAFETY: creating synthetic Return key down event with clean modifier flags.
            let down = unsafe { CGEventCreateKeyboardEvent(src.as_ptr(), 36, true) };
            if !down.is_null() {
                // SAFETY: clearing modifier flags on valid CGEvent.
                unsafe { CGEventSetFlags(down, 0) };
            }
            stamp_and_post(down, window, delivery, None);
            // SAFETY: creating synthetic Return key up event with clean modifier flags.
            let up = unsafe { CGEventCreateKeyboardEvent(src.as_ptr(), 36, false) };
            if !up.is_null() {
                // SAFETY: clearing modifier flags on valid CGEvent.
                unsafe { CGEventSetFlags(up, 0) };
            }
            stamp_and_post(up, window, delivery, None);
            continue;
        }
        let mut buf = [0u16; 2];
        let encoded = ch.encode_utf16(&mut buf);
        // SAFETY: creating synthetic keyboard down event and attaching UTF-16 code units.
        let down = unsafe { CGEventCreateKeyboardEvent(src.as_ptr(), 0, true) };
        if !down.is_null() {
            // SAFETY: clearing modifier flags and attaching valid UTF-16 slice.
            unsafe {
                CGEventSetFlags(down, 0);
                CGEventKeyboardSetUnicodeString(down, encoded.len(), encoded.as_ptr());
            }
        }
        stamp_and_post(down, window, delivery, None);

        // SAFETY: creating matching keyboard up event with clean modifier flags.
        let up = unsafe { CGEventCreateKeyboardEvent(src.as_ptr(), 0, false) };
        if !up.is_null() {
            // SAFETY: clearing modifier flags and attaching valid UTF-16 slice.
            unsafe {
                CGEventSetFlags(up, 0);
                CGEventKeyboardSetUnicodeString(up, encoded.len(), encoded.as_ptr());
            }
        }
        stamp_and_post(up, window, delivery, None);
        std::thread::sleep(Duration::from_millis(4));
    }
    Ok(())
}

fn send_key_combo(
    window: &WindowInfo,
    delivery: Delivery,
    key: &str,
    modifiers: &[String],
    held: &HeldInputs,
) -> HelperResult<()> {
    let keycode = macos_keycode(key)
        .ok_or_else(|| HelperError::invalid(format!("unknown macOS key '{key}'")))?;
    let mut flags = 0u64;
    for m in modifiers {
        match m.to_lowercase().as_str() {
            "cmd" | "command" | "meta" | "super" => flags |= K_CG_FLAG_COMMAND,
            "ctrl" | "control" => flags |= K_CG_FLAG_CONTROL,
            "alt" | "opt" | "option" => flags |= K_CG_FLAG_ALTERNATE,
            "shift" => flags |= K_CG_FLAG_SHIFT,
            _ => {}
        }
    }
    let src = PrivateEventSource::new();
    let held_key = HeldInput::Key {
        code: u32::from(keycode),
    };
    // SAFETY: creating key down event with explicit modifier flags.
    let down = unsafe { CGEventCreateKeyboardEvent(src.as_ptr(), keycode, true) };
    if !down.is_null() {
        // SAFETY: explicitly setting modifier flags (including 0) on valid CGEvent.
        unsafe { CGEventSetFlags(down, flags) };
    }
    held.push(held_key);
    stamp_and_post(down, window, delivery, None);
    std::thread::sleep(Duration::from_millis(16));

    // SAFETY: creating matching key up event with explicit modifier flags.
    let up = unsafe { CGEventCreateKeyboardEvent(src.as_ptr(), keycode, false) };
    if !up.is_null() {
        // SAFETY: explicitly setting modifier flags (including 0) on valid CGEvent.
        unsafe { CGEventSetFlags(up, flags) };
    }
    stamp_and_post(up, window, delivery, None);
    held.remove_last(held_key);
    if delivery == Delivery::Foreground && flags != 0 {
        clear_hid_modifier_flags(&src);
    }
    Ok(())
}

fn release_held_input(
    input: HeldInput,
    delivery: Delivery,
    pid: i32,
    window_id: u64,
    bounds: Rect,
) {
    let dummy_window = WindowInfo {
        window_id,
        pid: pid.max(0) as u32,
        app: String::new(),
        bundle_id: None,
        title: String::new(),
        bounds,
        scale: 1.0,
        frontmost: false,
        on_current_space: true,
        minimized: false,
        elevated: false,
    };
    match input {
        HeldInput::MouseButton { button, x, y } => {
            let up_ty = if button == 1 {
                K_CG_EVENT_RIGHT_MOUSE_UP
            } else {
                K_CG_EVENT_LEFT_MOUSE_UP
            };
            let pt = CGPoint {
                x: f64::from(x),
                y: f64::from(y),
            };
            // SAFETY: releasing a held mouse button during abort/drop cleanup.
            let up = unsafe {
                CGEventCreateMouseEvent(std::ptr::null_mut(), up_ty, pt, u32::from(button))
            };
            stamp_and_post(up, &dummy_window, delivery, Some(pt));
        }
        HeldInput::Key { code } => {
            let src = PrivateEventSource::new();
            // SAFETY: releasing a held key during abort/drop cleanup.
            let up = unsafe { CGEventCreateKeyboardEvent(src.as_ptr(), code as u16, false) };
            if !up.is_null() {
                // SAFETY: clearing modifier flags on released key event.
                unsafe { CGEventSetFlags(up, 0) };
            }
            stamp_and_post(up, &dummy_window, delivery, None);
        }
    }
}

fn macos_keycode(key: &str) -> Option<u16> {
    match key.to_lowercase().as_str() {
        "a" => Some(0),
        "s" => Some(1),
        "d" => Some(2),
        "f" => Some(3),
        "h" => Some(4),
        "g" => Some(5),
        "z" => Some(6),
        "x" => Some(7),
        "c" => Some(8),
        "v" => Some(9),
        "b" => Some(11),
        "q" => Some(12),
        "w" => Some(13),
        "e" => Some(14),
        "r" => Some(15),
        "y" => Some(16),
        "t" => Some(17),
        "1" => Some(18),
        "2" => Some(19),
        "3" => Some(20),
        "4" => Some(21),
        "6" => Some(22),
        "5" => Some(23),
        "=" | "equal" => Some(24),
        "9" => Some(25),
        "7" => Some(26),
        "-" | "minus" => Some(27),
        "8" => Some(28),
        "0" => Some(29),
        "]" => Some(30),
        "o" => Some(31),
        "u" => Some(32),
        "[" => Some(33),
        "i" => Some(34),
        "p" => Some(35),
        "enter" | "return" => Some(36),
        "l" => Some(37),
        "j" => Some(38),
        "'" => Some(39),
        "k" => Some(40),
        ";" => Some(41),
        "\\" => Some(42),
        "," => Some(43),
        "/" => Some(44),
        "n" => Some(45),
        "m" => Some(46),
        "." => Some(47),
        "tab" => Some(48),
        "space" | " " => Some(49),
        "`" => Some(50),
        "backspace" | "delete" => Some(51),
        "escape" | "esc" => Some(53),
        "forwarddelete" => Some(117),
        "home" => Some(115),
        "end" => Some(119),
        "pageup" => Some(116),
        "pagedown" => Some(121),
        "left" | "arrowleft" => Some(123),
        "right" | "arrowright" => Some(124),
        "down" | "arrowdown" => Some(125),
        "up" | "arrowup" => Some(126),
        "f1" => Some(122),
        "f2" => Some(120),
        "f3" => Some(99),
        "f4" => Some(118),
        "f5" => Some(96),
        "f6" => Some(97),
        "f7" => Some(98),
        "f8" => Some(100),
        "f9" => Some(101),
        "f10" => Some(109),
        "f11" => Some(103),
        "f12" => Some(111),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(app: &str, bundle_id: Option<&str>) -> WindowInfo {
        WindowInfo {
            window_id: 1,
            pid: 42,
            app: app.into(),
            bundle_id: bundle_id.map(str::to_owned),
            title: "Window".into(),
            bounds: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            scale: 2.0,
            frontmost: false,
            on_current_space: true,
            minimized: false,
            elevated: false,
        }
    }

    #[test]
    fn names_compatible_tolerates_badges_and_timestamps_without_accepting_wrong_targets() {
        assert!(names_compatible("Inbox", "Inbox"));
        assert!(names_compatible("Inbox", "Inbox (3)"));
        assert!(names_compatible("Alice 2m", "Alice 3m"));
        assert!(names_compatible(
            "Notifications 12:04",
            "Notifications 12:05"
        ));
        assert!(!names_compatible("Send", "Delete"));
        assert!(!names_compatible("Save", "Cancel"));
    }

    #[test]
    fn transient_paste_triggers_for_long_multiline_and_emoji_but_never_vault_fill() {
        assert!(!should_use_transient_paste("hello", false));
        assert!(should_use_transient_paste(&"a".repeat(41), false));
        assert!(should_use_transient_paste("line 1\nline 2", false));
        assert!(should_use_transient_paste("ship 🚀", false));
        assert!(!should_use_transient_paste(&"s".repeat(120), true));
        assert!(!should_use_transient_paste("secret\nline2", true));
    }

    #[test]
    fn collapsible_wrapper_only_collapses_unlabeled_unfocused_layout_containers() {
        assert!(is_collapsible_wrapper("group", None, None, None, false));
        assert!(is_collapsible_wrapper(
            "scrollarea",
            None,
            None,
            None,
            false
        ));
        assert!(is_collapsible_wrapper(
            "splitgroup",
            None,
            None,
            None,
            false
        ));
        assert!(is_collapsible_wrapper(
            "layoutarea",
            None,
            None,
            None,
            false
        ));
        assert!(is_collapsible_wrapper(
            "genericelement",
            None,
            None,
            None,
            false
        ));
        assert!(!is_collapsible_wrapper(
            "group",
            Some("Sidebar"),
            None,
            None,
            false
        ));
        assert!(!is_collapsible_wrapper("group", None, None, None, true));
        assert!(!is_collapsible_wrapper("button", None, None, None, false));
    }

    #[test]
    fn off_space_missing_ax_window_reports_window_off_space_error() {
        let mut w = window("Slack", Some("com.tinyspeck.slackmacgap"));
        w.on_current_space = false;
        let err = window_ax_missing_error(&w);
        assert_eq!(err.code, "window_off_space");

        w.on_current_space = true;
        let err_on = window_ax_missing_error(&w);
        assert_eq!(err_on.code, "window_ax_unavailable");
    }

    #[test]
    fn missing_accessibility_error_gives_actionable_onboarding() {
        let err = missing_accessibility_error();
        assert_eq!(err.code, "permission_denied");
        assert!(err
            .message
            .contains("System Settings -> Privacy & Security -> Accessibility"));
        assert!(err.message.contains("Privacy_Accessibility"));
        assert!(err.message.contains("browser_navigate"));
        assert!(err.message.contains("`Sikemux`"));
        assert!(!err.message.contains("Sikemux Core"));
        assert!(err.message.contains("/Applications/Sikemux.app"));
        assert!(err.message.contains("remove it with `-`"));
        assert!(err
            .message
            .contains("re-add `/Applications/Sikemux.app` with `+`"));
        assert!(err
            .message
            .contains("tccutil reset Accessibility com.nodelike.sikemux"));
        assert!(!err.message.contains("toggle it off"));
        assert!(!err.message.contains("kind:"));
        assert!(!err.message.contains('\u{2014}'));
    }

    #[test]
    fn designated_requirement_classifier_distinguishes_team_and_adhoc_cdhash() {
        let team_dr = r#"identifier "com.nodelike.sikemux" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] /* exists */ and certificate leaf[field.1.2.840.113635.100.6.1.13] /* exists */ and certificate leaf[subject.OU] = D577WD6Z5U"#;
        let adhoc_dr = r#"cdhash H"05828bab3c6b68faf43361bb3e8b6b2d4a653d53""#;
        assert_eq!(
            classify_designated_requirement(team_dr),
            SignatureKind::TeamSigned
        );
        assert_eq!(
            classify_designated_requirement(adhoc_dr),
            SignatureKind::AdHocCdHash
        );
        assert_eq!(classify_designated_requirement(""), SignatureKind::Unknown);

        let team_step = missing_accessibility_step_for(SignatureKind::TeamSigned);
        let adhoc_step = missing_accessibility_step_for(SignatureKind::AdHocCdHash);
        assert!(team_step.contains("cdhash mismatch"));
        assert!(adhoc_step.contains("ad-hoc signed"));
        for step in [&team_step, &adhoc_step] {
            assert!(step.contains("remove it with `-`"));
            assert!(step.contains("re-add `/Applications/Sikemux.app` with `+`"));
            assert!(step.contains("tccutil reset Accessibility com.nodelike.sikemux"));
            assert!(!step.contains('\u{2014}'));
        }

        let sr_team = missing_screen_recording_step_for(SignatureKind::TeamSigned);
        let sr_adhoc = missing_screen_recording_step_for(SignatureKind::AdHocCdHash);
        assert!(sr_team.contains("cdhash mismatch"));
        assert!(sr_adhoc.contains("ad-hoc signed"));
        for step in [&sr_team, &sr_adhoc] {
            assert!(step.contains("Privacy_ScreenCapture"));
            assert!(step.contains("remove it with `-`"));
            assert!(step.contains("re-add `/Applications/Sikemux.app` with `+`"));
            assert!(step.contains("tccutil reset ScreenCapture com.nodelike.sikemux"));
            assert!(!step.contains('\u{2014}'));
        }

        let im_team = missing_input_monitoring_step_for(SignatureKind::TeamSigned);
        let im_adhoc = missing_input_monitoring_step_for(SignatureKind::AdHocCdHash);
        assert!(im_team.contains("cdhash mismatch"));
        assert!(im_adhoc.contains("ad-hoc signed"));
        for step in [&im_team, &im_adhoc] {
            assert!(step.contains("Privacy_ListenEvent"));
            assert!(step.contains("remove it with `-`"));
            assert!(step.contains("re-add `/Applications/Sikemux.app` with `+`"));
            assert!(step.contains("tccutil reset ListenEvent com.nodelike.sikemux"));
            assert!(!step.contains('\u{2014}'));
        }
    }

    #[test]
    fn bidi_controls_are_stripped_from_app_names_and_filters() {
        assert_eq!(strip_bidi_controls("\u{200e}WhatsApp"), "WhatsApp");
        assert!(matches_app_filter(
            "\u{200e}WhatsApp",
            Some("net.whatsapp.WhatsApp"),
            "whatsapp"
        ));
        assert!(matches_app_filter("\u{200e}WhatsApp", None, "whatsapp"));
        assert!(!matches_app_filter("Calculator", None, "whatsapp"));
    }

    #[test]
    fn launch_security_owners_and_sensitive_paths_fail_closed() {
        assert!(is_bundle_id("com.tinyspeck.slackmacgap"));
        assert!(!is_bundle_id("com.apple..foo"));
        assert!(!is_bundle_id("System Settings.app"));
        assert!(!is_bundle_id("/Applications/1Password.app"));

        assert!(is_blocked_launch_identity("System Settings.app", None));
        assert!(is_blocked_launch_identity("Passwords", None));
        assert!(is_blocked_launch_identity(
            "Settings",
            Some("com.apple.systempreferences")
        ));
        assert!(is_blocked_launch_identity(
            "CustomAlias",
            Some("com.nodelike.sikemux")
        ));
        assert!(!is_blocked_launch_identity(
            "Slack",
            Some("com.tinyspeck.slackmacgap")
        ));

        assert!(is_security_or_password_occluder("AuthorizationHost"));
        assert!(is_security_or_password_occluder("System Settings"));
        assert!(is_security_or_password_occluder("RoboForm"));
        assert!(is_security_or_password_occluder("NordPass"));
        // Sikemux is protected as a target, NOT misclassified as an OS security occluder on layer 0.
        assert!(!is_security_or_password_occluder("Sikemux"));
        assert!(is_protected_target_owner("Sikemux"));
        assert!(is_protected_target_owner("CoreServicesUIAgent"));
        assert!(!is_security_or_password_occluder("Slack"));
        assert!(!is_protected_target_owner("Slack"));

        // Click-through overlays include Sikemux Notch on high overlay layer (27), never layer 0.
        assert!(is_clickthrough_system_overlay("Sikemux Notch", "", 27));
        assert!(!is_clickthrough_system_overlay("Sikemux Notch", "", 0));
        assert!(!is_clickthrough_system_overlay("Sikemux", "", 0));

        assert!(is_sensitive_file_path(Path::new("/private/var/db/dslocal")));
        assert!(is_sensitive_file_path(Path::new(
            "/Users/alice/.config/gcloud/credentials.db"
        )));
        assert!(is_sensitive_file_path(Path::new(
            "/Users/alice/Library/Application Support/com.nodelike.sikemux/vault.db"
        )));
        assert!(is_sensitive_file_path(Path::new(
            "/Users/alice/Library/Application Support/com.nodelike.sikemux.dev/vault.db"
        )));
        assert!(is_sensitive_file_path(Path::new(
            "/Users/alice/Library/Messages/chat.db"
        )));
        assert!(!is_sensitive_file_path(Path::new(
            "/Users/alice/Desktop/screenshot.png"
        )));
    }

    #[test]
    fn coreservices_ui_agent_filtering_and_sikemux_layer0_healing() {
        let tiny = Rect {
            x: 0.0,
            y: 0.0,
            w: 24.0,
            h: 24.0,
        };
        let modal = Rect {
            x: 400.0,
            y: 250.0,
            w: 420.0,
            h: 180.0,
        };

        // Background / tiny / layer-0 non-frontmost CoreServicesUIAgent helper windows never block.
        assert!(!is_blocking_os_auth_window(
            "CoreServicesUIAgent",
            0,
            modal,
            false
        ));
        assert!(!is_blocking_os_auth_window(
            "CoreServicesUIAgent",
            25,
            tiny,
            false
        ));
        assert!(!is_blocking_os_auth_window(
            "CoreServicesUIAgent",
            0,
            tiny,
            true
        ));
        // Real visible modal / alert / frontmost CoreServicesUIAgent dialogs DO block.
        assert!(is_blocking_os_auth_window(
            "CoreServicesUIAgent",
            25,
            modal,
            false
        ));
        assert!(is_blocking_os_auth_window(
            "CoreServicesUIAgent",
            0,
            modal,
            true
        ));
        // Strict OS auth surfaces (SecurityAgent / AuthorizationHost / LocalAuthentication) stay airtight.
        assert!(is_blocking_os_auth_window(
            "SecurityAgent",
            1000,
            tiny,
            false
        ));
        assert!(is_blocking_os_auth_window(
            "AuthorizationHost",
            0,
            tiny,
            true
        ));
        assert!(is_blocking_os_auth_window(
            "LocalAuthentication",
            25,
            tiny,
            false
        ));

        // Security occluder classification mirrors CoreServicesUIAgent window checks and keeps Sikemux layer-0 healable.
        assert!(!is_security_occluder_window(
            "CoreServicesUIAgent",
            0,
            modal,
            false
        ));
        assert!(is_security_occluder_window(
            "CoreServicesUIAgent",
            25,
            modal,
            false
        ));
        assert!(!is_security_occluder_window("Sikemux", 0, modal, false));
        assert!(is_security_occluder_window("1Password", 0, modal, false));
        assert!(is_security_occluder_window(
            "SecurityAgent",
            1000,
            tiny,
            false
        ));

        // Parked windows always prefer Background under Auto (even if frontmost, to avoid warping
        // physical cursor onto the virtual display); unparked Electron/Catalyst windows elevate to
        // Foreground so keystrokes/clicks are never silently dropped.
        assert_eq!(
            resolve_auto_delivery(Delivery::Auto, false, true, true),
            Delivery::Background
        );
        assert_eq!(
            resolve_auto_delivery(Delivery::Auto, true, true, true),
            Delivery::Background
        );
        assert_eq!(
            resolve_auto_delivery(Delivery::Auto, false, false, true),
            Delivery::Foreground
        );
        assert_eq!(
            resolve_auto_delivery(Delivery::Auto, false, false, false),
            Delivery::Auto
        );
        assert_eq!(
            resolve_auto_delivery(Delivery::Auto, true, false, false),
            Delivery::Foreground
        );
        assert_eq!(
            resolve_auto_delivery(Delivery::Foreground, false, true, false),
            Delivery::Foreground
        );

        // Sikemux Notch without bundle_id is blocked by launch identity check.
        assert!(is_blocked_launch_identity("Sikemux Notch", None));

        // Window menu item selector never matches command items above the last separator or
        // shortcut-bound items, even if window title is "Close" / "Minimize" / "Zoom".
        let menu = vec![
            WindowMenuEntry {
                title: "Close".into(),
                is_separator: false,
                has_shortcut: true,
                has_submenu: false,
                enabled: true,
            },
            WindowMenuEntry {
                title: "Minimize".into(),
                is_separator: false,
                has_shortcut: true,
                has_submenu: false,
                enabled: true,
            },
            WindowMenuEntry {
                title: "Zoom".into(),
                is_separator: false,
                has_shortcut: false,
                has_submenu: false,
                enabled: true,
            },
            WindowMenuEntry {
                title: String::new(),
                is_separator: true,
                has_shortcut: false,
                has_submenu: false,
                enabled: false,
            },
            WindowMenuEntry {
                title: "WhatsApp".into(),
                is_separator: false,
                has_shortcut: false,
                has_submenu: false,
                enabled: true,
            },
            WindowMenuEntry {
                title: "Close".into(),
                is_separator: false,
                has_shortcut: false,
                has_submenu: false,
                enabled: true,
            },
        ];
        assert_eq!(select_window_menu_item_index(&menu, "Minimize"), None);
        assert_eq!(select_window_menu_item_index(&menu, "Zoom"), None);
        assert_eq!(select_window_menu_item_index(&menu, "WhatsApp"), Some(4));
        assert_eq!(select_window_menu_item_index(&menu, "Close"), Some(5));
        // Menu with no separator never guesses.
        assert_eq!(select_window_menu_item_index(&menu[..3], "Zoom"), None);
    }

    #[test]
    fn helper_pasted_cache_allows_only_regular_files_inside_pasted_dir() -> Result<(), String> {
        struct CleanupDir(PathBuf);
        impl Drop for CleanupDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "sikemux-helper-pasted-test-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let _cleanup = CleanupDir(root.clone());

        let pasted_dir = root.join("Library/Caches/com.nodelike.sikemux/pasted");
        let other_cache_dir = root.join("Library/Caches/com.nodelike.sikemux/other");
        let app_support_dir = root.join("Library/Application Support/com.nodelike.sikemux");
        std::fs::create_dir_all(&pasted_dir).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&other_cache_dir).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&app_support_dir).map_err(|e| e.to_string())?;

        let img = pasted_dir.join("shot.png");
        let other = other_cache_dir.join("secret.png");
        let vault = app_support_dir.join("vault.db");
        std::fs::write(&img, b"png").map_err(|e| e.to_string())?;
        std::fs::write(&other, b"x").map_err(|e| e.to_string())?;
        std::fs::write(&vault, b"v").map_err(|e| e.to_string())?;

        let pasted_dirs = vec![pasted_dir.clone()];
        let canon_pasted_dirs = canonicalize_pasted_dirs(&pasted_dirs);

        #[allow(clippy::disallowed_methods)]
        let img_canon = std::fs::canonicalize(&img).map_err(|e| e.to_string())?;
        assert!(!is_sensitive_file_path_with_pasted_dirs(
            &img_canon,
            &pasted_dirs
        ));
        assert!(!escapes_pasted_cache_dir(
            &img,
            &img_canon,
            &pasted_dirs,
            &canon_pasted_dirs
        ));

        #[allow(clippy::disallowed_methods)]
        let other_canon = std::fs::canonicalize(&other).map_err(|e| e.to_string())?;
        assert!(is_sensitive_file_path_with_pasted_dirs(
            &other_canon,
            &pasted_dirs
        ));

        #[allow(clippy::disallowed_methods)]
        let vault_canon = std::fs::canonicalize(&vault).map_err(|e| e.to_string())?;
        assert!(is_sensitive_file_path_with_pasted_dirs(
            &vault_canon,
            &pasted_dirs
        ));

        // Symlink inside pasted/ escaping outside must be rejected.
        let escape_target = root.join("outside.png");
        std::fs::write(&escape_target, b"out").map_err(|e| e.to_string())?;
        let escape_link = pasted_dir.join("escape.png");
        std::os::unix::fs::symlink(&escape_target, &escape_link).map_err(|e| e.to_string())?;
        #[allow(clippy::disallowed_methods)]
        let escape_canon = std::fs::canonicalize(&escape_link).map_err(|e| e.to_string())?;
        assert!(escapes_pasted_cache_dir(
            &escape_link,
            &escape_canon,
            &pasted_dirs,
            &canon_pasted_dirs
        ));

        // Nested sensitive segment inside pasted/ must remain rejected.
        let nested_ssh = pasted_dir.join(".ssh");
        std::fs::create_dir_all(&nested_ssh).map_err(|e| e.to_string())?;
        let nested_key = nested_ssh.join("id_rsa");
        std::fs::write(&nested_key, b"k").map_err(|e| e.to_string())?;
        #[allow(clippy::disallowed_methods)]
        let nested_canon = std::fs::canonicalize(&nested_key).map_err(|e| e.to_string())?;
        assert!(is_sensitive_file_path_with_pasted_dirs(
            &nested_canon,
            &pasted_dirs
        ));

        // Symlinked `pasted/` directory pointing at Application Support/com.nodelike.sikemux
        // must be rejected by canonicalize_pasted_dirs.
        let sym_root = std::env::temp_dir().join(format!(
            "sikemux-helper-pasted-sym-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&sym_root).map_err(|e| e.to_string())?;
        let _sym_cleanup = CleanupDir(sym_root.clone());
        let sym_cache_app = sym_root.join("Library/Caches/com.nodelike.sikemux");
        let sym_app_support = sym_root.join("Library/Application Support/com.nodelike.sikemux");
        std::fs::create_dir_all(&sym_cache_app).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&sym_app_support).map_err(|e| e.to_string())?;
        let sym_vault = sym_app_support.join("vault.db");
        std::fs::write(&sym_vault, b"secret").map_err(|e| e.to_string())?;
        let sym_pasted = sym_cache_app.join("pasted");
        std::os::unix::fs::symlink(&sym_app_support, &sym_pasted).map_err(|e| e.to_string())?;
        assert!(canonicalize_pasted_dirs(std::slice::from_ref(&sym_pasted)).is_empty());
        #[allow(clippy::disallowed_methods)]
        let sym_vault_canon = std::fs::canonicalize(&sym_vault).map_err(|e| e.to_string())?;
        assert!(is_sensitive_file_path_with_pasted_dirs(
            &sym_vault_canon,
            std::slice::from_ref(&sym_pasted)
        ));
        Ok(())
    }

    #[test]
    fn auto_heal_heals_normal_occlusion_and_never_heals_security_surfaces() {
        struct StaticProbe {
            live: LiveWindowState,
            occ: OcclusionResult,
            hit: HitTestResult,
        }
        impl PreflightProbe for StaticProbe {
            fn live_window(&self, _window_id: u64, _pid: u32) -> Option<LiveWindowState> {
                Some(self.live.clone())
            }
            fn hit_test(&self, _window_id: u64, _pid: u32, _x: f64, _y: f64) -> HitTestResult {
                self.hit.clone()
            }
            fn occlusion_at(&self, _window_id: u64, _x: f64, _y: f64) -> OcclusionResult {
                self.occ.clone()
            }
            fn focus_owner(&self) -> FocusOwnerResult {
                FocusOwnerResult::Unavailable
            }
        }

        let bounds = Rect {
            x: 100.0,
            y: 100.0,
            w: 600.0,
            h: 400.0,
        };
        let win = WindowInfo {
            window_id: 42,
            pid: 500,
            app: "Notes".into(),
            bundle_id: Some("com.apple.Notes".into()),
            title: "Notes".into(),
            bounds,
            scale: 2.0,
            frontmost: false,
            on_current_space: true,
            minimized: false,
            elevated: false,
        };
        let live = LiveWindowState {
            exists: true,
            visible: true,
            minimized: false,
            on_current_space: true,
            app_hidden: false,
            bounds,
        };

        // (a) Occluded by a normal window under Delivery::Auto -> NotOccluded (non-security) -> heals.
        let normal_report = evaluate_pointer_preflight(
            &StaticProbe {
                live: live.clone(),
                occ: OcclusionResult::Occluded {
                    window_id: 99,
                    owner: "Finder".into(),
                    layer: 0,
                    security_surface: false,
                },
                hit: HitTestResult::WrongOwner {
                    pid: 99,
                    app: Some("Finder".into()),
                    role: Some("window".into()),
                },
            },
            &PointerPreflightInput {
                window: &win,
                delivery: Delivery::Auto,
                points: vec![(200.0, 200.0)],
                expected_window_bounds: Some(bounds),
                expected_element_bounds: None,
                live_element_bounds: None,
                bounds_tolerance_px: DEFAULT_BOUNDS_TOLERANCE_PX,
            },
        );
        assert_eq!(
            normal_report.failed_check,
            Some(PreflightCheck::NotOccluded)
        );
        assert!(is_healable_preflight(&normal_report));

        // (a2) Occluded by Sikemux on layer 0 -> non-security occluder -> heals by raising/parking Notes (never clicking Sikemux).
        let sikemux_layer0_report = evaluate_pointer_preflight(
            &StaticProbe {
                live: live.clone(),
                occ: OcclusionResult::Occluded {
                    window_id: 116099,
                    owner: "Sikemux".into(),
                    layer: 0,
                    security_surface: false,
                },
                hit: HitTestResult::WrongOwner {
                    pid: 116099,
                    app: Some("Sikemux".into()),
                    role: Some("window".into()),
                },
            },
            &PointerPreflightInput {
                window: &win,
                delivery: Delivery::Auto,
                points: vec![(200.0, 200.0)],
                expected_window_bounds: Some(bounds),
                expected_element_bounds: None,
                live_element_bounds: None,
                bounds_tolerance_px: DEFAULT_BOUNDS_TOLERANCE_PX,
            },
        );
        assert_eq!(
            sikemux_layer0_report.failed_check,
            Some(PreflightCheck::NotOccluded)
        );
        assert!(is_healable_preflight(&sikemux_layer0_report));

        // (b) Occluded by 1Password or SecurityAgent -> fails NotOccluded with securitySurface: true, never heals.
        for owner in ["1Password", "SecurityAgent"] {
            let sec_report = evaluate_pointer_preflight(
                &StaticProbe {
                    live: live.clone(),
                    occ: OcclusionResult::Occluded {
                        window_id: 777,
                        owner: owner.into(),
                        layer: 1000,
                        security_surface: true,
                    },
                    hit: HitTestResult::WrongOwner {
                        pid: 777,
                        app: Some(owner.into()),
                        role: Some("window".into()),
                    },
                },
                &PointerPreflightInput {
                    window: &win,
                    delivery: Delivery::Auto,
                    points: vec![(200.0, 200.0)],
                    expected_window_bounds: Some(bounds),
                    expected_element_bounds: None,
                    live_element_bounds: None,
                    bounds_tolerance_px: DEFAULT_BOUNDS_TOLERANCE_PX,
                },
            );
            assert_eq!(sec_report.failed_check, Some(PreflightCheck::NotOccluded));
            assert!(
                !is_healable_preflight(&sec_report),
                "must never heal security occluder {owner}"
            );
        }

        // (c) HitTest WrongOwner when occlusion is clear: heals for Finder, never heals for 1Password/unknown.
        let hit_finder = evaluate_pointer_preflight(
            &StaticProbe {
                live: live.clone(),
                occ: OcclusionResult::Clear,
                hit: HitTestResult::WrongOwner {
                    pid: 99,
                    app: Some("Finder".into()),
                    role: Some("window".into()),
                },
            },
            &PointerPreflightInput {
                window: &win,
                delivery: Delivery::Auto,
                points: vec![(200.0, 200.0)],
                expected_window_bounds: Some(bounds),
                expected_element_bounds: None,
                live_element_bounds: None,
                bounds_tolerance_px: DEFAULT_BOUNDS_TOLERANCE_PX,
            },
        );
        assert_eq!(hit_finder.failed_check, Some(PreflightCheck::HitTest));
        assert!(is_healable_preflight(&hit_finder));

        for blocked_hit in [
            Some("1Password".to_owned()),
            Some("SecurityAgent".to_owned()),
            Some("CoreServicesUIAgent".to_owned()),
            None,
        ] {
            let hit_blocked = evaluate_pointer_preflight(
                &StaticProbe {
                    live: live.clone(),
                    occ: OcclusionResult::Clear,
                    hit: HitTestResult::WrongOwner {
                        pid: 777,
                        app: blocked_hit.clone(),
                        role: Some("window".into()),
                    },
                },
                &PointerPreflightInput {
                    window: &win,
                    delivery: Delivery::Auto,
                    points: vec![(200.0, 200.0)],
                    expected_window_bounds: Some(bounds),
                    expected_element_bounds: None,
                    live_element_bounds: None,
                    bounds_tolerance_px: DEFAULT_BOUNDS_TOLERANCE_PX,
                },
            );
            assert_eq!(hit_blocked.failed_check, Some(PreflightCheck::HitTest));
            assert!(
                !is_healable_preflight(&hit_blocked),
                "must never heal HitTest WrongOwner for {blocked_hit:?}"
            );
        }

        // (d) Known Mac Catalyst bundle IDs are detected without heavy I/O.
        for bid in [
            "com.apple.MobileSMS",
            "com.apple.Home",
            "com.apple.weather",
            "com.apple.Maps",
        ] {
            let cat_win = WindowInfo {
                bundle_id: Some(bid.into()),
                app: "AppleApp".into(),
                ..win.clone()
            };
            assert!(
                is_electron_like(&cat_win),
                "expected Catalyst match for {bid}"
            );
        }
    }

    #[test]
    fn translate_act_request_for_parked_frame_shifts_and_scales_coordinates() {
        let old_bounds = Rect {
            x: 100.0,
            y: 50.0,
            w: 1000.0,
            h: 800.0,
        };
        let new_bounds = Rect {
            x: 2000.0,
            y: 0.0,
            w: 500.0,
            h: 400.0,
        };
        let req: ActRequest = serde_json::from_value(json!({
            "kind": "drag",
            "x": 300.0,
            "y": 250.0,
            "toX": 700.0,
            "toY": 450.0,
            "nodeBounds": { "x": 200.0, "y": 150.0, "w": 100.0, "h": 40.0 },
            "expectedWindowBounds": { "x": 100.0, "y": 50.0, "w": 1000.0, "h": 800.0 }
        }))
        .expect("parse ActRequest");

        let translated = translate_act_request_for_frame(&req, old_bounds, new_bounds);
        assert_eq!(translated.x, Some(2100.0));
        assert_eq!(translated.y, Some(100.0));
        assert_eq!(translated.to_x, Some(2300.0));
        assert_eq!(translated.to_y, Some(200.0));
        assert_eq!(
            translated.node_bounds,
            Some(Rect {
                x: 2050.0,
                y: 50.0,
                w: 50.0,
                h: 20.0
            })
        );
        assert_eq!(translated.expected_window_bounds, Some(new_bounds));
    }

    #[test]
    fn capture_target_guard_and_secure_field_redaction_work() {
        let blocked = WindowInfo {
            window_id: 11,
            pid: 99999,
            app: "1Password".into(),
            bundle_id: Some("com.1password.1password".into()),
            title: "Vault".into(),
            bounds: Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 300.0,
            },
            scale: 2.0,
            frontmost: false,
            on_current_space: true,
            minimized: false,
            elevated: false,
        };
        assert!(check_capture_target_allowed(&blocked).is_err());

        let sikemux_target = WindowInfo {
            app: "Sikemux".into(),
            bundle_id: Some("com.nodelike.sikemux".into()),
            ..blocked.clone()
        };
        assert!(check_capture_target_allowed(&sikemux_target).is_err());

        let allowed = WindowInfo {
            app: "Notes".into(),
            bundle_id: Some("com.apple.Notes".into()),
            ..blocked
        };
        assert!(check_capture_target_allowed(&allowed).is_ok());

        let mut img = image::RgbaImage::from_pixel(100, 100, image::Rgba([255, 255, 255, 255]));
        redact_rects_on_image(
            &mut img,
            (10.0, 20.0),
            2.0,
            &[Rect {
                x: 15.0,
                y: 25.0,
                w: 10.0,
                h: 5.0,
            }],
        );
        assert_eq!(img.get_pixel(12, 12).0, [0, 0, 0, 255]);
        assert_eq!(img.get_pixel(2, 2).0, [255, 255, 255, 255]);
    }

    #[test]
    fn is_window_on_current_space_checks_global_on_screen_list_membership() {
        let make_win_dict = |wid: i64| -> CFType {
            let key = CFString::from_static_string("kCGWindowNumber");
            let val = CFNumber::from(wid);
            CFDictionary::from_CFType_pairs(&[(key.as_CFType(), val.as_CFType())]).as_CFType()
        };
        let missing_key_dict = CFDictionary::from_CFType_pairs(&[(
            CFString::from_static_string("kCGWindowOwnerName").as_CFType(),
            CFString::from_static_string("WhatsApp").as_CFType(),
        )])
        .as_CFType();

        let on_screen = CFArray::from_CFTypes(&[
            make_win_dict(101),
            CFString::from_static_string("not-a-dict").as_CFType(),
            missing_key_dict,
            make_win_dict(202),
            make_win_dict(113850),
        ]);

        assert!(cf_window_list_contains_window_id(&on_screen, 101));
        assert!(cf_window_list_contains_window_id(&on_screen, 113850));
        // Off-Space window absent from the global ON_SCREEN_ONLY list must report false.
        assert!(!cf_window_list_contains_window_id(&on_screen, 999999));
        assert!(!cf_window_list_contains_window_id(&on_screen, 0));

        // Live CoreGraphics sanity checks: impossible window IDs are never on the current Space.
        assert!(!is_window_on_current_space(0));
        assert!(!is_window_on_current_space(u32::MAX));
    }

    #[test]
    fn activate_sequence_tries_fast_ax_frontmost_first_and_guards_open_bundle() {
        // 1. AXFrontmost runs FIRST (~15ms) before slow NSRunningApplication.activateWithOptions
        //    (>1s stall on headless worker threads) and skips NS activate + `open -b` once ready.
        let order = std::cell::RefCell::new(Vec::new());
        let ready = std::cell::Cell::new(false);
        let ns_called = std::cell::Cell::new(false);
        let open_called = std::cell::Cell::new(false);
        let out = run_activate_sequence(
            ActivateMode::Target,
            || {
                ns_called.set(true);
                order.borrow_mut().push("ns");
                true
            },
            || {
                order.borrow_mut().push("ax");
                ready.set(true);
                true
            },
            || ready.get(),
            || {
                open_called.set(true);
                order.borrow_mut().push("open");
                true
            },
            |check| check(),
        );
        assert_eq!(*order.borrow(), vec!["ax"]);
        assert!(
            !ns_called.get(),
            "NS activate must be skipped once fast AXFrontmost succeeds"
        );
        assert!(
            !open_called.get(),
            "open -b must not run once AXFrontmost succeeded"
        );
        assert!(out.became_ready);
        assert!(out.ax_frontmost_ok);

        // 2. When AXFrontmost does not make the target ready, escalate to NS activate and then
        //    validated `open -b` in Target mode.
        let order2 = std::cell::RefCell::new(Vec::new());
        let open_called = std::cell::Cell::new(false);
        let out = run_activate_sequence(
            ActivateMode::Target,
            || {
                order2.borrow_mut().push("ns");
                false
            },
            || {
                order2.borrow_mut().push("ax");
                false
            },
            || open_called.get(),
            || {
                open_called.set(true);
                order2.borrow_mut().push("open");
                true
            },
            |check| check(),
        );
        assert_eq!(*order2.borrow(), vec!["ax", "ns", "open"]);
        assert!(out.open_bundle_ok);
        assert!(out.became_ready);

        // 3. RestorePrevious mode tries AXFrontmost -> NS activate and NEVER invokes `open -b`.
        let order3 = std::cell::RefCell::new(Vec::new());
        let open_called = std::cell::Cell::new(false);
        let out = run_activate_sequence(
            ActivateMode::RestorePrevious,
            || {
                order3.borrow_mut().push("ns");
                false
            },
            || {
                order3.borrow_mut().push("ax");
                true
            },
            || false,
            || {
                open_called.set(true);
                order3.borrow_mut().push("open");
                true
            },
            |check| check(),
        );
        assert_eq!(*order3.borrow(), vec!["ax", "ns"]);
        assert!(
            !open_called.get(),
            "RestorePrevious must never spawn open -b fallback"
        );
        assert!(!out.open_bundle_ok);

        // 4. `validated_open_bundle_id` accepts only clean non-blocked bundle IDs, never paths,
        //    flags, protected owners, or aliased blocked LaunchServices bundles.
        assert_eq!(
            validated_open_bundle_id(
                "WhatsApp",
                Some("net.whatsapp.WhatsApp"),
                Some((
                    Some("net.whatsapp.WhatsApp"),
                    Some("WhatsApp"),
                    Some("WhatsApp")
                ))
            ),
            Some("net.whatsapp.WhatsApp".to_owned())
        );
        assert_eq!(
            validated_open_bundle_id("Notes", Some("/Applications/Notes.app"), None),
            None
        );
        assert_eq!(
            validated_open_bundle_id("Notes", Some("-a.evil.bundle"), None),
            None
        );
        assert_eq!(
            validated_open_bundle_id("1Password", Some("com.1password.1password"), None),
            None
        );
        assert_eq!(
            validated_open_bundle_id("Sikemux", Some("com.nodelike.sikemux"), None),
            None
        );
        assert_eq!(
            validated_open_bundle_id("SecurityAgent", Some("com.apple.SecurityAgent"), None),
            None
        );
        assert_eq!(
            validated_open_bundle_id(
                "InnocentAlias",
                Some("com.example.alias"),
                Some((
                    Some("com.1password.1password"),
                    Some("1Password"),
                    Some("1Password")
                ))
            ),
            None
        );
    }

    #[test]
    fn park_offspace_recovery_activates_parks_and_restores_focus() {
        let mut off_space = window("WhatsApp", Some("net.whatsapp.WhatsApp"));
        off_space.on_current_space = false;

        // 1. Off-Space `window_off_space` triggers activate -> retry park -> restore previous focus.
        let steps = std::cell::RefCell::new(Vec::new());
        let res = park_with_offspace_recovery_flow(
            &off_space,
            || {
                steps.borrow_mut().push("park_first");
                Err(window_ax_missing_error(&off_space))
            },
            || {
                steps.borrow_mut().push("activate");
                let mut live = off_space.clone();
                live.on_current_space = true;
                Ok(live)
            },
            |live| {
                assert!(live.on_current_space);
                steps.borrow_mut().push("park_retry");
                Ok(json!({ "ok": true, "windowId": live.window_id }))
            },
            || steps.borrow_mut().push("restore_focus"),
        )
        .expect("off-Space park recovery should succeed");
        assert_eq!(res["ok"], json!(true));
        assert_eq!(
            *steps.borrow(),
            vec!["park_first", "activate", "park_retry", "restore_focus"]
        );

        // 2. Focus is STILL restored if retry park fails after activation.
        let fail_steps = std::cell::RefCell::new(Vec::new());
        let err = park_with_offspace_recovery_flow(
            &off_space,
            || {
                fail_steps.borrow_mut().push("park_first");
                Err(window_ax_missing_error(&off_space))
            },
            || {
                fail_steps.borrow_mut().push("activate");
                Ok(off_space.clone())
            },
            |_| {
                fail_steps.borrow_mut().push("park_retry");
                Err(HelperError::new("ax_failed", "position rejected"))
            },
            || fail_steps.borrow_mut().push("restore_focus"),
        )
        .expect_err("retry error should propagate");
        assert_eq!(err.code, "ax_failed");
        assert_eq!(
            *fail_steps.borrow(),
            vec!["park_first", "activate", "park_retry", "restore_focus"]
        );

        // 3. Blocked or non-off-Space errors NEVER activate or disrupt focus.
        let blocked_steps = std::cell::RefCell::new(Vec::new());
        let err = park_with_offspace_recovery_flow(
            &off_space,
            || {
                blocked_steps.borrow_mut().push("park_first");
                Err(HelperError::new("blocked_surface", "blocked"))
            },
            || {
                blocked_steps.borrow_mut().push("activate");
                Ok(off_space.clone())
            },
            |_| {
                blocked_steps.borrow_mut().push("park_retry");
                Ok(json!({ "ok": true }))
            },
            || blocked_steps.borrow_mut().push("restore_focus"),
        )
        .expect_err("blocked error should propagate without activation");
        assert_eq!(err.code, "blocked_surface");
        assert_eq!(*blocked_steps.borrow(), vec!["park_first"]);

        // 4. Minimized off-Space windows do not trigger activation inside park recovery.
        let mut minimized = off_space.clone();
        minimized.minimized = true;
        let min_steps = std::cell::RefCell::new(Vec::new());
        let err = park_with_offspace_recovery_flow(
            &minimized,
            || {
                min_steps.borrow_mut().push("park_first");
                Err(window_ax_missing_error(&minimized))
            },
            || {
                min_steps.borrow_mut().push("activate");
                Ok(minimized.clone())
            },
            |_| Ok(json!({ "ok": true })),
            || min_steps.borrow_mut().push("restore_focus"),
        )
        .expect_err("minimized window should not trigger activation");
        assert_eq!(err.code, "window_off_space");
        assert_eq!(*min_steps.borrow(), vec!["park_first"]);

        // 5. RAII FocusRestoreGuard still restores focus on unwind/panic after activation.
        let unwind_steps = std::cell::RefCell::new(Vec::new());
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = park_with_offspace_recovery_flow(
                &off_space,
                || {
                    unwind_steps.borrow_mut().push("park_first");
                    Err(window_ax_missing_error(&off_space))
                },
                || {
                    unwind_steps.borrow_mut().push("activate");
                    Ok(off_space.clone())
                },
                |_| {
                    unwind_steps.borrow_mut().push("park_retry_panic");
                    panic!("simulated panic during retry");
                },
                || unwind_steps.borrow_mut().push("restore_focus"),
            );
        }));
        assert!(panicked.is_err());
        assert_eq!(
            *unwind_steps.borrow(),
            vec![
                "park_first",
                "activate",
                "park_retry_panic",
                "restore_focus"
            ]
        );
    }

    #[test]
    fn park_offspace_recovery_aborts_on_escape_without_reparking_and_hardens_guards() {
        let mut off_space = window("WhatsApp", Some("net.whatsapp.WhatsApp"));
        off_space.on_current_space = false;

        // 1. Escape firing right after activation aborts before `park_retry` parks the window.
        let abort = AbortSignal::default();
        let escape_gen_start = abort.escape_gen();
        let started_tok = abort.snapshot(Some("agent-1"), Some(escape_gen_start));
        let parked_on_retry = std::cell::Cell::new(false);
        let restored = std::cell::Cell::new(false);
        let err = park_with_offspace_recovery_flow(
            &off_space,
            || Err(window_ax_missing_error(&off_space)),
            || {
                abort.check(Some("agent-1"), started_tok)?;
                // Human hits Escape during Space switch / activation.
                abort.trigger_escape();
                let mut live = off_space.clone();
                live.on_current_space = true;
                Ok(live)
            },
            |_| {
                abort.check(Some("agent-1"), started_tok)?;
                if abort.escape_gen() != escape_gen_start {
                    return Err(HelperError::human_takeover());
                }
                parked_on_retry.set(true);
                Ok(json!({ "ok": true }))
            },
            || restored.set(true),
        )
        .expect_err("Escape during off-Space park recovery must abort");
        assert_eq!(err.code, "human_takeover");
        assert!(
            !parked_on_retry.get(),
            "window must NOT be re-parked after Escape"
        );
        assert!(
            restored.get(),
            "focus restore guard must still run after arming"
        );

        // 2. Backend::park_window_with_offspace_recovery fails closed on protected target
        //    BEFORE attempting park_first, and also aborts immediately when already Escaped.
        let backend = Backend::new(abort.clone());
        let stale_tok = AbortToken {
            escape_gen: escape_gen_start,
            agent_gen: 0,
        };
        let err = backend
            .park_window_with_offspace_recovery(None, &off_space, false, Some("agent-1"), stale_tok)
            .expect_err("pre-Escaped token must abort before parking");
        assert_eq!(err.code, "human_takeover");

        let fresh_tok = abort.snapshot(Some("agent-1"), None);
        let blocked_win = window("1Password", Some("com.1password.1password"));
        let err = backend
            .park_window_with_offspace_recovery(
                None,
                &blocked_win,
                false,
                Some("agent-1"),
                fresh_tok,
            )
            .expect_err("protected target must fail closed before park_first");
        assert_eq!(err.code, "blocked_surface");

        // 3. Stale sticky mouse_moved from earlier in a lease does NOT poison
        //    `human_key_or_click_since`, while fresh key/click DOES yield.
        let human_abort = AbortSignal::default();
        let _lease_start = human_abort.begin_human_watch(Some((100.0, 100.0)));
        human_abort.note_human_mouse_move(250.0, 250.0);
        let park_snap = human_abort.human_activity_snapshot();
        assert!(
            human_abort.human_intervened(park_snap),
            "lease-level human_intervened still observes mouse_moved"
        );
        assert!(
            !human_abort.human_key_or_click_since(park_snap),
            "stale mouse_moved must not poison park focus restore"
        );
        human_abort.note_human_key();
        assert!(human_abort.human_key_or_click_since(park_snap));

        // 4. RestorePrevious blocks both app name and bundle ID for OS auth & CoreServicesUIAgent.
        assert!(is_restore_blocked_owner("SecurityAgent", None));
        assert!(is_restore_blocked_owner("CoreServicesUIAgent", None));
        assert!(is_restore_blocked_owner(
            "System Dialog",
            Some("com.apple.SecurityAgent")
        ));
        assert!(is_restore_blocked_owner(
            "System Dialog",
            Some("com.apple.coreservices.uiagent")
        ));
        assert!(!is_restore_blocked_owner(
            "Sikemux",
            Some("com.nodelike.sikemux")
        ));

        // 5. PID validation & try_open_bundle_for_pid self-PID / None bundle_id guards.
        assert!(!ns_unhide_and_activate_pid(0));
        assert!(!ns_unhide_and_activate_pid(u32::MAX));
        assert!(!set_pid_ax_frontmost(0));
        assert!(!set_pid_ax_frontmost(u32::MAX));
        let mut invalid_pid_win = window("WhatsApp", Some("net.whatsapp.WhatsApp"));
        invalid_pid_win.pid = 0;
        assert!(!raise_ax_window(&invalid_pid_win));
        assert!(!try_open_bundle_for_pid(std::process::id(), None));
        let no_bundle_win = window("WhatsApp", None);
        assert!(!try_open_bundle_for_pid(
            std::process::id(),
            Some(&no_bundle_win)
        ));
    }

    #[test]
    fn live_frontmost_pid_overrides_stale_nsworkspace_and_auth_surface_fails_closed() {
        // 1. Live AX PID always wins over stale NSWorkspace frontmost PID, with NSWorkspace fallback.
        assert_eq!(select_frontmost_pid(Some(200), Some(100)), Some(200));
        assert_eq!(select_frontmost_pid(Some(200), None), Some(200));
        assert_eq!(select_frontmost_pid(None, Some(100)), Some(100));
        assert_eq!(select_frontmost_pid(None, None), None);

        // 2. list_apps frontmost resolution prefers live AX PID over stale NSRunningApplication.isActive
        //    so a stale `isActive: true` never marks two apps frontmost at the same time.
        let mut apps = vec![
            AppInfo {
                pid: 100,
                name: "Sikemux".into(),
                bundle_id: Some("com.nodelike.sikemux".into()),
                executable: None,
                frontmost: true, // stale NSRunningApplication.isActive from 10 minutes ago
                hidden: false,
            },
            AppInfo {
                pid: 200,
                name: "WhatsApp".into(),
                bundle_id: Some("net.whatsapp.WhatsApp".into()),
                executable: None,
                frontmost: false, // stale NSRunningApplication.isActive in headless CLI
                hidden: false,
            },
        ];
        apply_live_frontmost_to_apps(&mut apps, Some(200));
        assert!(
            !apps[0].frontmost,
            "stale NSWorkspace isActive must be cleared when live AX PID differs"
        );
        assert!(
            apps[1].frontmost,
            "live AX frontmost PID must mark WhatsApp frontmost"
        );

        // When live frontmost is unavailable (e.g. Accessibility disabled), fall back to NS isActive.
        assert!(resolve_app_frontmost(100, None, true));
        assert!(!resolve_app_frontmost(200, None, false));

        // 3. active_os_auth_surface frontmost check:
        //    - live AX strict auth owner is an unconditional strict blocker.
        //    - NSWorkspace strict auth owner is an unconditional strict blocker when live AX is
        //      unavailable, and a corroboration-gated `stale_ns_ws_blocker` when live AX already
        //      reports a non-auth app (so a stale NSWorkspace cache from startup never wedges the
        //      helper after an auth prompt closes).
        let normal = FrontmostIdentity {
            pid: 200,
            name: "WhatsApp".into(),
            bundle_id: Some("net.whatsapp.WhatsApp".into()),
        };
        let ax_security = FrontmostIdentity {
            pid: 901,
            name: "SecurityAgent".into(),
            bundle_id: Some("com.apple.SecurityAgent".into()),
        };
        let ns_local_auth = FrontmostIdentity {
            pid: 902,
            name: "Auth".into(),
            bundle_id: Some("com.apple.LocalAuthenticationUIAgent".into()),
        };
        let coreservices = FrontmostIdentity {
            pid: 903,
            name: "CoreServicesUIAgent".into(),
            bundle_id: Some("com.apple.coreservices.uiagent".into()),
        };

        let res_ax_blocker = check_frontmost_auth_candidates(Some(&ax_security), Some(&normal));
        assert_eq!(
            res_ax_blocker.strict_blocker.as_deref(),
            Some("SecurityAgent")
        );
        assert_eq!(res_ax_blocker.stale_ns_ws_blocker, None);

        // Live AX unavailable -> NSWorkspace auth owner still fails closed unconditionally.
        let res_ns_only_blocker = check_frontmost_auth_candidates(None, Some(&ns_local_auth));
        assert_eq!(res_ns_only_blocker.strict_blocker.as_deref(), Some("Auth"));
        assert_eq!(res_ns_only_blocker.stale_ns_ws_blocker, None);

        // Live AX is non-auth (WhatsApp) while NSWorkspace holds a stale auth owner -> does NOT
        // set unconditional strict_blocker, so helper is not permanently wedged when no visible
        // auth window remains; still preserved in stale_ns_ws_blocker for null/window corroboration.
        let res_stale_ns = check_frontmost_auth_candidates(Some(&normal), Some(&ns_local_auth));
        assert_eq!(res_stale_ns.strict_blocker, None);
        assert_eq!(res_stale_ns.stale_ns_ws_blocker.as_deref(), Some("Auth"));

        let res_ax_only_cs = check_frontmost_auth_candidates(Some(&coreservices), None);
        assert_eq!(res_ax_only_cs.strict_blocker, None);
        assert_eq!(
            res_ax_only_cs.coreservices_label.as_deref(),
            Some("CoreServicesUIAgent")
        );

        let res_stale_ns_cs = check_frontmost_auth_candidates(Some(&normal), Some(&coreservices));
        assert_eq!(res_stale_ns_cs.strict_blocker, None);
        assert_eq!(res_stale_ns_cs.stale_ns_ws_blocker, None);
        assert_eq!(res_stale_ns_cs.coreservices_label, None);

        let res_clean = check_frontmost_auth_candidates(Some(&normal), Some(&normal));
        assert_eq!(res_clean.strict_blocker, None);
        assert_eq!(res_clean.stale_ns_ws_blocker, None);
        assert_eq!(res_clean.coreservices_label, None);

        // 4. ensure_target_element_focused preflight propagation & entry abort guard +
        //    Delivery::Auto AX menu paste focus gate.
        use crate::preflight::{PreflightCheckResult, PreflightMode};
        let sec_occluded_report = PreflightReport::from_checks(
            PreflightMode::Pointer,
            vec![PreflightCheckResult {
                check: PreflightCheck::NotOccluded,
                status: PreflightStatus::Fail,
                reason: Some("occluded by SecurityAgent".into()),
                hint: None,
                details: Some(json!({
                    "occludedBy": "SecurityAgent",
                    "securitySurface": true
                })),
            }],
        );
        let sec_err = check_focus_click_preflight(&sec_occluded_report)
            .expect_err("securitySurface preflight failure must propagate");
        assert_eq!(sec_err.code, "preflight_failed");

        let root_missing_report = PreflightReport::from_checks(
            PreflightMode::Pointer,
            vec![PreflightCheckResult {
                check: PreflightCheck::RootExists,
                status: PreflightStatus::Fail,
                reason: Some("window closed".into()),
                hint: None,
                details: None,
            }],
        );
        assert_eq!(
            check_focus_click_preflight(&root_missing_report)
                .expect_err("RootExists failure must propagate")
                .code,
            "preflight_failed"
        );

        let healable_occluded_report = PreflightReport::from_checks(
            PreflightMode::Pointer,
            vec![PreflightCheckResult {
                check: PreflightCheck::NotOccluded,
                status: PreflightStatus::Fail,
                reason: Some("occluded by Finder".into()),
                hint: None,
                details: Some(json!({
                    "occludedBy": "Finder",
                    "securitySurface": false
                })),
            }],
        );
        assert!(!check_focus_click_preflight(&healable_occluded_report)
            .expect("healable occlusion skips best-effort click cleanly"));

        let abort = AbortSignal::default();
        let started_tok = abort.snapshot(Some("agent-1"), None);
        abort.trigger_escape();
        let backend = Backend::new(abort);
        let held = HeldInputs::new(|_| {});
        let win = WindowInfo {
            window_id: 42,
            pid: 200,
            app: "WhatsApp".into(),
            bundle_id: Some("net.whatsapp.WhatsApp".into()),
            title: "WhatsApp".into(),
            bounds: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            scale: 2.0,
            frontmost: true,
            on_current_space: true,
            minimized: false,
            elevated: false,
        };
        let abort_err = backend
            .ensure_target_element_focused(
                &win,
                None,
                Delivery::Foreground,
                &held,
                Some("agent-1"),
                started_tok,
            )
            .expect_err("pre-escaped abort token must abort at entry");
        assert_eq!(abort_err.code, "human_takeover");

        assert!(should_try_auto_ax_menu_paste(None));
        assert!(should_try_auto_ax_menu_paste(Some(true)));
        assert!(!should_try_auto_ax_menu_paste(Some(false)));

        // 5. Live headless smoke check on macOS: once AppKit is loaded (as Backend::new does),
        //    live_frontmost_pid() resolves a live positive PID on a worker thread with no running
        //    main-thread NSRunLoop (preferring AXFocusedApplication when the frontmost app answers
        //    AX, and falling back to GetFrontProcess when e.g. a CEF/Spotify window returns
        //    kAXErrorCannotComplete).
        // SAFETY: initializes AppKit WindowServer connection just as Backend::new does.
        let _ = unsafe { NSApplicationLoad() };
        // SAFETY: read-only TCC preflight check.
        if unsafe { AXIsProcessTrusted() } {
            let (ax_pid, his_pid, live_pid) = std::thread::spawn(|| {
                (
                    live_frontmost_pid_via_ax(),
                    live_frontmost_pid_via_his(),
                    live_frontmost_pid(),
                )
            })
            .join()
            .expect("worker thread must not panic");
            assert!(
                live_pid.is_some_and(|pid| pid > 0),
                "live_frontmost_pid() should resolve a live positive PID without NSRunLoop"
            );
            if let Some(ax) = ax_pid {
                assert_eq!(live_pid, Some(ax));
            } else {
                assert_eq!(live_pid, his_pid);
            }
        }
    }

    #[test]
    fn catalyst_ax_value_silent_noop_detection_falls_back_in_auto_and_errors_in_background() {
        // 1. Silent kAXErrorSuccess no-op (empty, None, or unchanged placeholder/value) on Catalyst
        //    UISearchTextField falls back in Auto/Foreground and errors in explicit Background.
        for (before, after) in [
            (None, None),
            (Some(""), Some("")),
            (Some("Search"), Some("Search")),
            (Some("Old chat"), Some("Old chat")),
            // Unchanged longer string containing the intended substring is still a silent no-op.
            (Some("Search Alice"), Some("Search Alice")),
        ] {
            assert_eq!(
                classify_ax_value_fill_result(
                    0,
                    "Alice",
                    before,
                    after,
                    None,
                    false,
                    Delivery::Auto
                ),
                AxValueFillOutcome::FallbackToInteractive,
                "Auto must fall back on silent no-op before={before:?} after={after:?}"
            );
            assert_eq!(
                classify_ax_value_fill_result(
                    0,
                    "Alice",
                    before,
                    after,
                    None,
                    false,
                    Delivery::Foreground
                ),
                AxValueFillOutcome::FallbackToInteractive,
                "Foreground must fall back on silent no-op before={before:?} after={after:?}"
            );
            assert_eq!(
                classify_ax_value_fill_result(
                    0,
                    "Alice",
                    before,
                    after,
                    None,
                    false,
                    Delivery::Background
                ),
                AxValueFillOutcome::BackgroundNotApplied,
                "Background must return honest error on silent no-op before={before:?} after={after:?}"
            );
        }

        // 2. Legitimate AXValue writes (exact match, trailing newline stripped, whitespace/bidi
        //    normalization, or changed value containing intended text) report Applied.
        for (intended, before, after) in [
            ("Alice", Some(""), Some("Alice")),
            ("Alice\n", Some(""), Some("Alice")),
            ("hello  \r\n  world", Some(""), Some("hello world")),
            ("hello\nworld", Some(""), Some("helloworld")),
            ("Alice", Some(""), Some("\u{200e}Alice")),
            ("example.com", Some(""), Some("https://example.com")),
            // Idempotent write where field already holds the exact target text.
            ("Alice", Some("Alice"), Some("Alice")),
        ] {
            assert_eq!(
                classify_ax_value_fill_result(
                    0,
                    intended,
                    before,
                    after,
                    None,
                    false,
                    Delivery::Background
                ),
                AxValueFillOutcome::Applied,
                "valid AXValue write must report Applied for intended={intended:?} after={after:?}"
            );
        }

        // 3. Clearing with empty text ("") detects Catalyst silent no-ops when old non-placeholder
        //    text remains, while accepting "", None, or AXPlaceholderValue as cleared.
        assert_eq!(
            classify_ax_value_fill_result(
                0,
                "",
                Some("Alice"),
                Some("Alice"),
                Some("Search"),
                false,
                Delivery::Auto
            ),
            AxValueFillOutcome::FallbackToInteractive
        );
        assert_eq!(
            classify_ax_value_fill_result(
                0,
                "",
                Some("Alice"),
                Some("Alice"),
                None,
                false,
                Delivery::Background
            ),
            AxValueFillOutcome::BackgroundNotApplied
        );
        assert_eq!(
            classify_ax_value_fill_result(
                0,
                "",
                Some("old"),
                Some(""),
                None,
                false,
                Delivery::Background
            ),
            AxValueFillOutcome::Applied
        );
        assert_eq!(
            classify_ax_value_fill_result(
                0,
                "",
                Some("old"),
                None,
                None,
                false,
                Delivery::Background
            ),
            AxValueFillOutcome::Applied
        );
        assert_eq!(
            classify_ax_value_fill_result(
                0,
                "",
                Some("old"),
                Some("Search"),
                Some("Search"),
                false,
                Delivery::Background
            ),
            AxValueFillOutcome::Applied
        );

        // 4. Sensitive fields (AXSecureTextField or req.vault_fill on custom password fields)
        //    skip read-back and never false-positive as silent no-ops.
        assert_eq!(
            classify_ax_value_fill_result(
                0,
                "s3cr3t",
                None,
                None,
                None,
                true,
                Delivery::Background
            ),
            AxValueFillOutcome::Applied
        );
        assert_eq!(
            classify_ax_value_fill_result(
                0,
                "s3cr3t",
                None,
                Some(""),
                None,
                true,
                Delivery::Background
            ),
            AxValueFillOutcome::Applied
        );
        assert_eq!(
            classify_ax_value_fill_result(
                0,
                "",
                Some("••••"),
                Some("••••"),
                None,
                true,
                Delivery::Background
            ),
            AxValueFillOutcome::Applied
        );

        // 5. Non-zero AXError falls back to interactive path regardless of delivery.
        assert_eq!(
            classify_ax_value_fill_result(
                -25205,
                "Alice",
                None,
                None,
                None,
                false,
                Delivery::Background
            ),
            AxValueFillOutcome::FallbackToInteractive
        );
    }

    #[test]
    fn parked_catalyst_keyboard_delivery_and_interactive_readback_verification() {
        // 1. Parked Electron/Catalyst windows escalate keyboard/paste Auto delivery to Foreground
        //    so inactive Catalyst does not drop PID events; native parked windows stay Background.
        assert_eq!(
            resolve_keyboard_auto_delivery(Delivery::Auto, false, true, true),
            Delivery::Foreground
        );
        assert_eq!(
            resolve_keyboard_auto_delivery(Delivery::Auto, false, true, false),
            Delivery::Background
        );
        assert_eq!(
            resolve_keyboard_auto_delivery(Delivery::Background, false, true, true),
            Delivery::Background
        );
        assert_eq!(
            resolve_keyboard_auto_delivery(Delivery::Foreground, false, true, false),
            Delivery::Foreground
        );

        // 2. Catalyst AXSearchField (TextInputKind::Field) with None -> None reports NotApplied
        //    instead of falsely succeeding, while None -> Some("Kishore") reports Applied.
        assert_eq!(
            verify_interactive_text_write(
                "Kishore",
                true,
                None,
                None,
                None,
                TextInputKind::Field,
                false
            ),
            TextWriteVerification::NotApplied
        );
        assert_eq!(
            verify_interactive_text_write(
                "Kishore",
                true,
                None,
                Some("Kishore"),
                None,
                TextInputKind::Field,
                false
            ),
            TextWriteVerification::Applied
        );
        assert_eq!(
            verify_interactive_text_write(
                "Kishore",
                false,
                Some("Kishore"),
                Some("Kishore"),
                None,
                TextInputKind::Field,
                false
            ),
            TextWriteVerification::NotApplied
        );
        assert_eq!(
            verify_interactive_text_write(
                "Kishore",
                true,
                None,
                Some("Search"),
                Some("Search"),
                TextInputKind::Field,
                false
            ),
            TextWriteVerification::NotApplied
        );

        // 3. Contenteditable AXTextArea (None -> None) reports Unverifiable, and formatted or
        //    truncated fields with a non-empty non-placeholder change report Applied (no double-write).
        assert_eq!(
            verify_interactive_text_write(
                "hello",
                false,
                None,
                None,
                None,
                TextInputKind::TextArea,
                false
            ),
            TextWriteVerification::Unverifiable
        );
        assert_eq!(
            verify_interactive_text_write(
                "5551234",
                false,
                None,
                Some("(555) 123-4"),
                None,
                TextInputKind::Field,
                false
            ),
            TextWriteVerification::Applied
        );
        assert_eq!(
            verify_interactive_text_write(
                "123456",
                true,
                Some("99"),
                Some("1234"),
                None,
                TextInputKind::Field,
                false
            ),
            TextWriteVerification::Applied
        );

        // 4. Non-text custom containers that never expose AXValue report Unverifiable rather than
        //    false-failing, and sensitive fields skip read-back and report Applied.
        assert_eq!(
            verify_interactive_text_write(
                "hello",
                true,
                None,
                None,
                None,
                TextInputKind::None,
                false
            ),
            TextWriteVerification::Unverifiable
        );
        assert_eq!(
            verify_interactive_text_write(
                "s3cr3t",
                true,
                None,
                None,
                None,
                TextInputKind::Field,
                true
            ),
            TextWriteVerification::Applied
        );

        // 5. Honest error code distinguishes explicit Background vs Auto/Foreground failures.
        assert_eq!(
            text_input_not_applied_error("WhatsApp", "fill", Delivery::Background).code,
            "background_unavailable"
        );
        assert_eq!(
            text_input_not_applied_error("WhatsApp", "fill", Delivery::Auto).code,
            "input_not_applied"
        );
    }
}
