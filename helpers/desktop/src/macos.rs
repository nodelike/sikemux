use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, Instant};

use block2::RcBlock;
use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use image::{DynamicImage, RgbaImage};
use objc2::msg_send;
use objc2::rc::{autoreleasepool, Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSRect, NSString};
use serde_json::{json, Value};

use crate::preflight::{
    evaluate_focus_preflight, evaluate_pointer_preflight, FocusOwnerResult, FocusPreflightInput,
    HitTestResult, LiveWindowState, OcclusionResult, PointerPreflightInput, PreflightProbe,
    DEFAULT_BOUNDS_TOLERANCE_PX,
};
use crate::protocol::{
    truncate_text, ActRequest, AppInfo, AxNode, Capabilities, Delivery, HelperError, HelperResult,
    IsolatedRequest, Permissions, Rect, ScreenshotOutput, ScreenshotRequest, StateRequest,
    TreeSnapshot, WaitRequest, WindowInfo, DEFAULT_DEADLINE_MS, DEFAULT_MAX_DEPTH,
    DEFAULT_MAX_NODES, MAX_LABEL_CHARS, MAX_TEXT_BYTES,
};
use crate::state::{process_screenshot, AbortSignal, AbortToken, HeldInput, HeldInputs};

const ON_SCREEN_ONLY: u32 = 1 << 0;
const EXCLUDE_DESKTOP: u32 = 1 << 4;
const AX_POINT: u32 = 1;
const AX_SIZE: u32 = 2;
const AX_CF_RANGE: u32 = 4;
const AX_MESSAGING_TIMEOUT_SECS: f32 = 0.25;
const AX_BROWSER_SETTLE_DELAY: Duration = Duration::from_millis(100);
const CAPTURE_WAIT: Duration = Duration::from_secs(10);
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
const K_CG_MOUSE_EVENT_CLICK_STATE: u32 = 1;
const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;
const K_CG_EVENT_TARGET_WINDOW_ID: u32 = 51;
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
    fn CGImageGetWidth(image: *const CGImage) -> usize;
    fn CGImageGetHeight(image: *const CGImage) -> usize;
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGColorSpaceRelease(space: *mut c_void);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *mut c_void,
        bitmap_info: u32,
    ) -> *mut c_void;
    fn CGContextDrawImage(ctx: *mut c_void, rect: CGRect, image: *const CGImage);
    fn CGContextRelease(ctx: *mut c_void);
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
    fn AXUIElementCopyActionNames(element: CFTypeRef, names: *mut CFArrayRef) -> i32;
    fn AXUIElementSetAttributeValue(
        element: CFTypeRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> i32;
    fn AXUIElementPerformAction(element: CFTypeRef, action: CFStringRef) -> i32;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> i32;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> bool;
    fn AXValueCreate(kind: u32, value_ptr: *const c_void) -> CFTypeRef;
    fn AXObserverCreate(
        application: i32,
        callback: unsafe extern "C" fn(*mut c_void, CFTypeRef, CFStringRef, *mut c_void),
        out_observer: *mut *mut c_void,
    ) -> i32;
    fn AXObserverAddNotification(
        observer: *mut c_void,
        element: CFTypeRef,
        notification: CFStringRef,
        refcon: *mut c_void,
    ) -> i32;
    fn AXObserverGetRunLoopSource(observer: *mut c_void) -> *mut c_void;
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
    fn CFRelease(cf: *const c_void);
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopRemoveSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopRunInMode(
        mode: *const c_void,
        seconds: f64,
        return_after_source_handled: u8,
    ) -> i32;
    static kCFRunLoopDefaultMode: *const c_void;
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
type SlpsPostEventRecordToFn = unsafe extern "C" fn(*const ProcessSerialNumber, *const u8) -> i32;
type GetProcessForPidFn = unsafe extern "C" fn(i32, *mut ProcessSerialNumber) -> i32;

struct SkyLight {
    set_window_location: Option<CGEventSetWindowLocationFn>,
    post_event_record_to: Option<SlpsPostEventRecordToFn>,
    get_process_for_pid: Option<GetProcessForPidFn>,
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
        let slps = lookup(sl, c"SLPSPostEventRecordTo".as_ptr());
        let psn = lookup(app_svc, c"GetProcessForPID".as_ptr());

        SkyLight {
            set_window_location: (!loc.is_null()).then(|| {
                // SAFETY: symbol resolved from SkyLight matches CGEventSetWindowLocation signature.
                unsafe { std::mem::transmute::<*mut c_void, CGEventSetWindowLocationFn>(loc) }
            }),
            post_event_record_to: (!slps.is_null()).then(|| {
                // SAFETY: symbol resolved from SkyLight matches SLPSPostEventRecordTo signature.
                unsafe { std::mem::transmute::<*mut c_void, SlpsPostEventRecordToFn>(slps) }
            }),
            get_process_for_pid: (!psn.is_null()).then(|| {
                // SAFETY: symbol resolved from ApplicationServices matches GetProcessForPID.
                unsafe { std::mem::transmute::<*mut c_void, GetProcessForPidFn>(psn) }
            }),
        }
    })
}

pub struct Backend {
    abort: AbortSignal,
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
        Self { abort }
    }

    pub fn shutdown(&self) {
        self.abort.trigger_escape();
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

        Ok(Capabilities {
            os: "macos".into(),
            arch: std::env::consts::ARCH.into(),
            backend: "ax+screencapturekit+cgevent".into(),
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
            isolated_desktop: false,
            kill_switch: if input_monitoring {
                "cg_event_tap_listen_only".into()
            } else {
                "cancel_rpc_only".into()
            },
            isolated_backends: Vec::new(),
        })
    }

    pub fn list_apps(&self) -> HelperResult<Vec<AppInfo>> {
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
                    let frontmost: bool = msg_send![&*app, isActive];
                    let hidden: bool = msg_send![&*app, isHidden];
                    out.push(AppInfo {
                        pid: pid as u32,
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
        Ok(out)
    }

    pub fn list_windows(
        &self,
        filter_pid: Option<u32>,
        filter_app: Option<&str>,
    ) -> HelperResult<Vec<WindowInfo>> {
        let apps = self.list_apps()?;
        let by_pid: HashMap<u32, &AppInfo> = apps.iter().map(|a| (a.pid, a)).collect();

        let on_screen_ids = on_screen_window_ids();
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
            let Some(pid_f) = number("kCGWindowOwnerPID") else {
                continue;
            };
            let pid = pid_f as u32;
            if pid == own_pid || number("kCGWindowLayer").unwrap_or(1.0) != 0.0 {
                continue;
            }
            if number("kCGWindowAlpha").unwrap_or(0.0) <= 0.0 {
                continue;
            }
            let Some(window_id) = number("kCGWindowNumber").map(|v| v as u64) else {
                continue;
            };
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
            let (Some(x), Some(y), Some(w), Some(h)) =
                (side("X"), side("Y"), side("Width"), side("Height"))
            else {
                continue;
            };
            let on_current_space = on_screen_ids.contains(&window_id);
            let app_info = by_pid.get(&pid).copied();
            let title = strip_bidi_controls(&text("kCGWindowName"));
            if on_current_space {
                if w < 24.0 || h < 24.0 {
                    continue;
                }
            } else if app_info.is_none() || title.is_empty() || w < 64.0 || h < 64.0 {
                // Skip unnamed off-screen menu-bar and backing windows.
                continue;
            }

            let app_name = {
                let owner = strip_bidi_controls(&text("kCGWindowOwnerName"));
                if owner.is_empty() {
                    app_info.map(|a| a.name.clone()).unwrap_or_default()
                } else {
                    owner
                }
            };
            let bundle_id = app_info.and_then(|a| a.bundle_id.clone());

            if let Some(fp) = filter_pid {
                if pid != fp {
                    continue;
                }
            }
            if let Some(ref q) = needle {
                if !matches_app_filter(&app_name, bundle_id.as_deref(), q) {
                    continue;
                }
            }

            let win = WindowInfo {
                window_id,
                pid,
                app: app_name,
                bundle_id,
                title,
                bounds: Rect { x, y, w, h },
                scale: backing_scale_for_rect(Rect { x, y, w, h }),
                frontmost: on_current_space && app_info.is_some_and(|a| a.frontmost),
                on_current_space,
                minimized: false,
                elevated: false,
            };
            if on_current_space {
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
        enable_browser_ax(&app_el, &window, true);

        let deadline = Instant::now()
            + Duration::from_millis(
                req.deadline_ms
                    .unwrap_or(DEFAULT_DEADLINE_MS)
                    .clamp(100, 5000),
            );

        let root_el = find_ax_window(&app_el, &window).unwrap_or_else(|| app_el.clone());

        let mut walker = AxWalker {
            nodes: Vec::with_capacity(max_nodes.min(512)),
            next_id: 1,
            max_nodes,
            max_depth,
            deadline,
            text_bytes: 0,
            truncated: false,
            truncation_reason: None,
            batch_attrs: build_batch_attr_array(),
        };
        walker.walk(&root_el, None, 0, Vec::new());

        if req.include_menus && !walker.truncated {
            if let Some(menu_bar) = ax_copy_attr(&app_el, "AXMenuBar") {
                walker.walk(&menu_bar, None, 0, vec![usize::MAX]);
            }
        }

        Ok(TreeSnapshot {
            window,
            nodes: walker.nodes,
            truncated: walker.truncated,
            truncation_reason: walker.truncation_reason,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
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
        if !sck_loaded() {
            return Err(HelperError::unsupported(
                "ScreenCaptureKit requires macOS 14 or later.",
            ));
        }
        let window = self.resolve_window(req.window_id, req.pid)?;
        let (img, scale) = capture_window_sck(&window)?;
        let encoded = process_screenshot(
            img,
            window.bounds,
            scale,
            req.crop,
            req.max_dimension,
            req.format.as_deref(),
            req.som,
            &req.som_nodes,
        )?;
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

    pub fn act(&self, req: &ActRequest) -> HelperResult<Value> {
        if is_session_locked() {
            return Err(HelperError::session_locked());
        }
        // SAFETY: read-only TCC preflight check.
        if !unsafe { AXIsProcessTrusted() } {
            return Err(missing_accessibility_error());
        }

        let window = self.resolve_window(req.window_id, req.pid)?;
        let agent_id = req.agent_id.as_deref();
        let started_tok = self.abort.snapshot(agent_id, req.escape_gen);

        let delivery = req.delivery;
        let target_pid = window.pid as i32;
        let target_wid = window.window_id;
        let target_bounds = window.bounds;
        let held = HeldInputs::new(move |input| {
            release_held_input(input, delivery, target_pid, target_wid, target_bounds);
        });

        self.abort.check(agent_id, started_tok)?;

        match req.kind.as_str() {
            "activate" => {
                if delivery != Delivery::Foreground {
                    return Err(HelperError::background_unavailable(
                        "activate raises the window to the foreground; pass delivery: \"foreground\" explicitly.",
                    ));
                }
                activate_pid(window.pid)?;
                Ok(json!({ "ok": true, "delivery": "foreground", "windowId": window.window_id }))
            }
            "invoke" => {
                let path = req
                    .node_path
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("invoke requires a resolved element"))?;
                let el = resolve_element_by_path(&window, path)?;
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
                    "Element did not accept AXPress/AXConfirm/AXOpen; use click with coordinates or foreground delivery.",
                ))
            }
            "set_value" => {
                // SAFETY: IsSecureEventInputEnabled takes no arguments.
                if !req.vault_fill && unsafe { IsSecureEventInputEnabled() != 0 } {
                    return Err(HelperError::secure_input());
                }
                let path = req
                    .node_path
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("set_value requires a resolved element"))?;
                let val = req
                    .text
                    .as_deref()
                    .ok_or_else(|| HelperError::invalid("set_value requires text"))?;
                let el = resolve_element_by_path(&window, path)?;
                verify_element_identity(&el, req)?;
                if !req.vault_fill && is_ax_secure_field(&el) {
                    return Err(HelperError::secure_input());
                }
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
                    Ok(json!({ "ok": true, "delivery": "background", "route": "ax_value" }))
                } else {
                    Err(HelperError::background_unavailable(format!(
                        "AXValue write failed (AXError {err}); try fill/type instead."
                    )))
                }
            }
            "select_text" => {
                let path = req.node_path.as_deref().ok_or_else(|| {
                    HelperError::invalid("select_text requires a resolved element")
                })?;
                let el = resolve_element_by_path(&window, path)?;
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
                let probe = MacPreflightProbe { backend: self };
                if delivery == Delivery::Foreground {
                    activate_pid(window.pid)?;
                    wait_for_focus_owner(&probe, window.pid, Duration::from_millis(150));
                }
                let report = evaluate_focus_preflight(
                    &probe,
                    &FocusPreflightInput {
                        window: &window,
                        action_kind: "invoke_menu",
                    },
                );
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }
                invoke_menu_path(window.pid, &req.menu_path)?;
                Ok(json!({
                    "ok": true,
                    "delivery": delivery,
                    "route": "ax_menu",
                    "preflight": report.summary_json(),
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
                // Verify live element identity whenever a token/nodePath was supplied, even for
                // foreground or double/right clicks, before falling back to coordinates.
                let mut verified_center: Option<(f64, f64)> = None;
                let mut live_element_bounds: Option<Rect> = None;
                if let Some(path) = req.node_path.as_deref() {
                    let el = resolve_element_by_path(&window, path)?;
                    verify_element_identity(&el, req)?;
                    if req.kind == "click"
                        && delivery == Delivery::Background
                        && perform_ax_action(&el, "AXPress")
                    {
                        return Ok(json!({
                            "ok": true,
                            "delivery": "background",
                            "route": "ax_press"
                        }));
                    }
                    let pos = ax_copy_attr(&el, "AXPosition")
                        .and_then(|v| read_ax_point(v.as_CFTypeRef()));
                    let sz =
                        ax_copy_attr(&el, "AXSize").and_then(|v| read_ax_size(v.as_CFTypeRef()));
                    if let (Some(p), Some(s)) = (pos, sz) {
                        if s.width > 0.0 && s.height > 0.0 {
                            live_element_bounds = Some(Rect {
                                x: p.x,
                                y: p.y,
                                w: s.width,
                                h: s.height,
                            });
                            verified_center = Some((p.x + s.width * 0.5, p.y + s.height * 0.5));
                        }
                    }
                }
                let (x, y) = match (req.x, req.y) {
                    (Some(x), Some(y)) => (x, y),
                    _ => match verified_center {
                        Some(pt) => pt,
                        None => resolve_action_point(&window, req)?,
                    },
                };
                let (cx, cy) = clamp_to_displays(x, y);
                let clicks = if req.kind == "double_click" { 2 } else { 1 };
                let right = req.kind == "right_click";
                let probe = MacPreflightProbe { backend: self };
                if delivery == Delivery::Foreground {
                    activate_pid(window.pid)?;
                    wait_for_focus_owner(&probe, window.pid, Duration::from_millis(150));
                }
                let report = evaluate_pointer_preflight(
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
                    },
                );
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }
                self.abort.check(agent_id, started_tok)?;
                send_mouse_click(
                    &window,
                    delivery,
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
                    "delivery": delivery,
                    "route": if delivery == Delivery::Background { "cgevent_pid" } else { "cgevent_hid" },
                    "point": { "x": cx, "y": cy },
                    "preflight": report.summary_json(),
                }))
            }
            "move" => {
                let mut verified_center: Option<(f64, f64)> = None;
                let mut live_element_bounds: Option<Rect> = None;
                if let Some(path) = req.node_path.as_deref() {
                    let el = resolve_element_by_path(&window, path)?;
                    verify_element_identity(&el, req)?;
                    let pos = ax_copy_attr(&el, "AXPosition")
                        .and_then(|v| read_ax_point(v.as_CFTypeRef()));
                    let sz =
                        ax_copy_attr(&el, "AXSize").and_then(|v| read_ax_size(v.as_CFTypeRef()));
                    if let (Some(p), Some(s)) = (pos, sz) {
                        if s.width > 0.0 && s.height > 0.0 {
                            live_element_bounds = Some(Rect {
                                x: p.x,
                                y: p.y,
                                w: s.width,
                                h: s.height,
                            });
                            verified_center = Some((p.x + s.width * 0.5, p.y + s.height * 0.5));
                        }
                    }
                }
                let (x, y) = match (req.x, req.y) {
                    (Some(x), Some(y)) => (x, y),
                    _ => match verified_center {
                        Some(pt) => pt,
                        None => resolve_action_point(&window, req)?,
                    },
                };
                let (cx, cy) = clamp_to_displays(x, y);
                let probe = MacPreflightProbe { backend: self };
                if delivery == Delivery::Foreground {
                    activate_pid(window.pid)?;
                    wait_for_focus_owner(&probe, window.pid, Duration::from_millis(150));
                }
                let report = evaluate_pointer_preflight(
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
                    },
                );
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }
                self.abort.check(agent_id, started_tok)?;
                send_mouse_move(&window, delivery, cx, cy);
                Ok(json!({
                    "ok": true,
                    "delivery": delivery,
                    "route": if delivery == Delivery::Background { "cgevent_pid" } else { "cgevent_hid" },
                    "point": { "x": cx, "y": cy },
                    "preflight": report.summary_json(),
                }))
            }
            "scroll" => {
                let (x, y) =
                    resolve_action_point(&window, req).unwrap_or_else(|_| window.bounds.center());
                let dx = req.delta_x.unwrap_or(0.0).round() as i32;
                let dy = req.delta_y.unwrap_or(-240.0).round() as i32;
                let probe = MacPreflightProbe { backend: self };
                if delivery == Delivery::Foreground {
                    activate_pid(window.pid)?;
                    wait_for_focus_owner(&probe, window.pid, Duration::from_millis(150));
                }
                let report = evaluate_pointer_preflight(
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
                    },
                );
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }
                self.abort.check(agent_id, started_tok)?;
                send_scroll(&window, delivery, x, y, dx, dy)?;
                Ok(json!({
                    "ok": true,
                    "delivery": delivery,
                    "deltaX": dx,
                    "deltaY": dy,
                    "preflight": report.summary_json(),
                }))
            }
            "drag" => {
                if delivery == Delivery::Background && is_electron_like(&window) {
                    return Err(HelperError::background_unavailable(
                        "Inactive Electron/Chromium windows drop background drags on macOS; retry with delivery: \"foreground\" or use browser_drive for web apps.",
                    ));
                }
                let (x0, y0) = resolve_action_point(&window, req)?;
                let (Some(x1), Some(y1)) = (req.to_x, req.to_y) else {
                    return Err(HelperError::invalid("drag requires toX and toY"));
                };
                let (sx, sy) = clamp_to_displays(x0, y0);
                let (ex, ey) = clamp_to_displays(x1, y1);
                let probe = MacPreflightProbe { backend: self };
                if delivery == Delivery::Foreground {
                    activate_pid(window.pid)?;
                    wait_for_focus_owner(&probe, window.pid, Duration::from_millis(150));
                }
                let report = evaluate_pointer_preflight(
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
                    },
                );
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }
                send_drag(
                    &window,
                    delivery,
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
                    "delivery": delivery,
                    "preflight": report.summary_json(),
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

                if let Some(path) = req.node_path.as_deref() {
                    let el = resolve_element_by_path(&window, path)?;
                    verify_element_identity(&el, req)?;
                    if !req.vault_fill && is_ax_secure_field(&el) {
                        return Err(HelperError::secure_input());
                    }
                    if req.kind == "fill" || req.replace {
                        let cf_val = CFString::new(text);
                        // SAFETY: attempting direct AXValue write before synthetic typing.
                        let err = unsafe {
                            AXUIElementSetAttributeValue(
                                el.as_CFTypeRef(),
                                CFString::from_static_string("AXValue").as_concrete_TypeRef(),
                                cf_val.as_CFTypeRef(),
                            )
                        };
                        if err == 0 {
                            return Ok(json!({
                                "ok": true,
                                "delivery": "background",
                                "route": "ax_value"
                            }));
                        }
                    }
                    let _ = set_ax_focused(&el);
                }

                let probe = MacPreflightProbe { backend: self };
                if delivery == Delivery::Foreground {
                    activate_pid(window.pid)?;
                    wait_for_focus_owner(&probe, window.pid, Duration::from_millis(150));
                } else {
                    post_slps_focus_without_raise(window.pid as i32, window.window_id);
                }
                let report = evaluate_focus_preflight(
                    &probe,
                    &FocusPreflightInput {
                        window: &window,
                        action_kind: &req.kind,
                    },
                );
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }

                if req.replace {
                    send_key_combo(&window, delivery, "a", &["meta".into()], &held)?;
                    std::thread::sleep(Duration::from_millis(15));
                    send_key_combo(&window, delivery, "backspace", &[], &held)?;
                    std::thread::sleep(Duration::from_millis(15));
                }

                send_unicode_text(
                    &window,
                    delivery,
                    text,
                    req.vault_fill,
                    &self.abort,
                    agent_id,
                    started_tok,
                )?;
                Ok(json!({
                    "ok": true,
                    "delivery": delivery,
                    "route": if delivery == Delivery::Background { "cgevent_pid_unicode" } else { "cgevent_hid_unicode" },
                    "preflight": report.summary_json(),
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
                if delivery == Delivery::Foreground {
                    activate_pid(window.pid)?;
                    wait_for_focus_owner(&probe, window.pid, Duration::from_millis(150));
                } else {
                    post_slps_focus_without_raise(window.pid as i32, window.window_id);
                }
                let report = evaluate_focus_preflight(
                    &probe,
                    &FocusPreflightInput {
                        window: &window,
                        action_kind: "key",
                    },
                );
                if !report.ok {
                    return Err(HelperError::preflight(&report));
                }
                self.abort.check(agent_id, started_tok)?;
                send_key_combo(&window, delivery, key, &req.modifiers, &held)?;
                Ok(json!({
                    "ok": true,
                    "delivery": delivery,
                    "key": key,
                    "preflight": report.summary_json(),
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
        let quiet = Duration::from_millis(req.quiet_ms.unwrap_or(350).clamp(50, 5000));
        let timeout = Duration::from_millis(req.timeout_ms.unwrap_or(5000).clamp(100, 30_000));
        let started = Instant::now();

        let last_event = Arc::new(AtomicU64::new(0));
        let last_ptr = Arc::into_raw(Arc::clone(&last_event)) as *mut c_void;

        unsafe extern "C" fn on_ax_event(
            _observer: *mut c_void,
            _element: CFTypeRef,
            _notification: CFStringRef,
            refcon: *mut c_void,
        ) {
            if !refcon.is_null() {
                // SAFETY: refcon points to Arc<AtomicU64> kept alive until observer is removed.
                let counter = unsafe { &*(refcon as *const AtomicU64) };
                counter.fetch_add(1, Ordering::SeqCst);
            }
        }

        let mut observer: *mut c_void = std::ptr::null_mut();
        // SAFETY: AXObserverCreate creates an observer for window.pid.
        let status = unsafe { AXObserverCreate(window.pid as i32, on_ax_event, &mut observer) };
        if status != 0 || observer.is_null() {
            // SAFETY: reclaim Arc on early return.
            let _ = unsafe { Arc::from_raw(last_ptr as *const AtomicU64) };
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
        }

        // SAFETY: AXUIElementCreateApplication returns a retained handle.
        let app_raw = unsafe { AXUIElementCreateApplication(window.pid as i32) };
        if !app_raw.is_null() {
            // SAFETY: wrapping retained app element.
            let app_el = unsafe { CFType::wrap_under_create_rule(app_raw) };
            for notif in [
                "AXValueChanged",
                "AXTitleChanged",
                "AXUIElementDestroyed",
                "AXLayoutChanged",
                "AXFocusedUIElementChanged",
            ] {
                let name = CFString::from_static_string(notif);
                // SAFETY: adding standard AX notifications to valid observer.
                unsafe {
                    AXObserverAddNotification(
                        observer,
                        app_el.as_CFTypeRef(),
                        name.as_concrete_TypeRef(),
                        last_ptr,
                    );
                }
            }
        }

        // SAFETY: attaching observer runloop source to current thread's CFRunLoop.
        let source = unsafe { AXObserverGetRunLoopSource(observer) };
        // SAFETY: CFRunLoopGetCurrent returns the current thread's run loop.
        let rl = unsafe { CFRunLoopGetCurrent() };
        if !source.is_null() {
            // SAFETY: adding valid run loop source in default mode.
            unsafe { CFRunLoopAddSource(rl, source, kCFRunLoopDefaultMode) };
        }

        let mut last_change = Instant::now();
        let mut seen = last_event.load(Ordering::SeqCst);
        let mut settled = false;
        let mut aborted: Option<HelperError> = None;

        while started.elapsed() < timeout {
            if let Err(err) = self.abort.check(agent_id, started_tok) {
                aborted = Some(err);
                break;
            }
            // SAFETY: pumping current thread's CFRunLoop for 40ms increments.
            unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.04, 1) };
            let now_count = last_event.load(Ordering::SeqCst);
            if now_count != seen {
                seen = now_count;
                last_change = Instant::now();
            } else if last_change.elapsed() >= quiet {
                settled = true;
                break;
            }
        }

        if !source.is_null() {
            // SAFETY: removing source before releasing observer and Arc.
            unsafe { CFRunLoopRemoveSource(rl, source, kCFRunLoopDefaultMode) };
        }
        // SAFETY: releasing observer and reclaiming Arc refcon.
        unsafe {
            CFRelease(observer);
            let _ = Arc::from_raw(last_ptr as *const AtomicU64);
        }

        if let Some(err) = aborted {
            return Err(err);
        }

        Ok(json!({
            "settled": settled,
            "events": seen,
            "waitedMs": started.elapsed().as_millis() as u64,
            "route": "ax_observer"
        }))
    }

    pub fn isolated(&self, _req: &IsolatedRequest) -> HelperResult<Value> {
        Err(HelperError::unsupported(
            "Isolated nested desktops (weston/Xvfb) are Linux-only; macOS uses background AX/ScreenCaptureKit on the current Space.",
        ))
    }

    fn resolve_window(&self, window_id: Option<u64>, pid: Option<u32>) -> HelperResult<WindowInfo> {
        let windows = self.list_windows(pid, None)?;
        if let Some(wid) = window_id {
            return windows
                .into_iter()
                .find(|w| w.window_id == wid)
                .ok_or_else(|| {
                    HelperError::not_found(format!(
                        "window {wid} is not on the current Space or has closed"
                    ))
                });
        }
        windows
            .into_iter()
            .next()
            .ok_or_else(|| HelperError::not_found("no matching on-screen window found"))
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
        let windows = self.backend.list_windows(Some(pid), None).ok()?;
        let win = windows.into_iter().find(|w| w.window_id == window_id)?;
        let apps = self.backend.list_apps().ok().unwrap_or_default();
        let app_hidden = apps.iter().find(|a| a.pid == pid).is_some_and(|a| a.hidden);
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
                    let app = self
                        .backend
                        .list_apps()
                        .ok()
                        .and_then(|apps| apps.into_iter().find(|a| a.pid == hit_pid_u32))
                        .map(|a| a.name);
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
            let layer = number("kCGWindowLayer").unwrap_or(0.0).round() as i64;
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
            let security_owner = is_security_or_password_owner(&owner);
            if !security_owner
                && (layer < 0 || is_clickthrough_system_overlay(&owner, &win_name, layer))
            {
                continue;
            }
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
            if x >= wx && x <= wx + ww && y >= wy && y <= wy + wh {
                let top_wid = number("kCGWindowNumber").map(|v| v as u64).unwrap_or(0);
                if top_wid == window_id {
                    return OcclusionResult::Clear;
                }
                return OcclusionResult::Occluded {
                    window_id: top_wid,
                    owner,
                    layer,
                    security_surface: security_owner,
                };
            }
        }
        OcclusionResult::TargetNotVisibleAtPoint
    }

    fn focus_owner(&self) -> FocusOwnerResult {
        let mut out = FocusOwnerResult::Unavailable;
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
                        out = FocusOwnerResult::Owner {
                            pid: pid as u32,
                            app: name.map(|s| strip_bidi_controls(&s.to_string())),
                            window_id: None,
                        };
                    }
                }
            }
        });
        out
    }
}

fn wait_for_focus_owner(probe: &MacPreflightProbe<'_>, target_pid: u32, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if matches!(
            probe.focus_owner(),
            FocusOwnerResult::Owner { pid, .. } if pid == target_pid
        ) {
            return;
        }
        std::thread::sleep(Duration::from_millis(15));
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

fn is_security_or_password_owner(owner: &str) -> bool {
    let lower = owner.to_lowercase();
    [
        "securityagent",
        "coreservicesuiagent",
        "usernotificationcenter",
        "localauthentication",
        "keychain",
        "1password",
        "bitwarden",
        "keepass",
        "dashlane",
        "lastpass",
        "proton pass",
        "protonpass",
        "enpass",
        "passwords",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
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

fn browser_ax_attributes(window: &WindowInfo) -> &'static [&'static str] {
    let bid = window
        .bundle_id
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let app = window.app.trim().to_ascii_lowercase();

    let is_gecko = [
        "mozilla",
        "firefox",
        "zen-browser",
        "librewolf",
        "waterfox",
        "floorp",
        "mullvad",
        "torbrowser",
        "thunderbird",
        "gecko",
        "palemoon",
        "seamonkey",
    ]
    .iter()
    .any(|needle| bid.contains(needle) || app.contains(needle))
        || matches!(app.as_str(), "zen" | "zen browser" | "tor browser");
    if is_gecko {
        return &["AXEnhancedUserInterface"];
    }

    let is_chromium_or_electron = is_electron_like(window)
        || [
            "thebrowser",
            "brave",
            "edgemac",
            "microsoft edge",
            "vivaldi",
            "opera",
            "helium",
            "comet",
            "duckduckgo",
            "orion",
            "thorium",
            "yandex",
            "browser",
            "windsurf",
            "obsidian",
            "postman",
            "spotify",
            "insomnia",
            "visual studio code",
            "com.todesktop.230313mzl4w4u92",
        ]
        .iter()
        .any(|needle| bid.contains(needle) || app.contains(needle))
        || matches!(app.as_str(), "arc" | "dia" | "edge" | "cursor" | "code");
    if is_chromium_or_electron {
        return &["AXEnhancedUserInterface", "AXManualAccessibility"];
    }

    &[]
}

fn enable_browser_ax(app_el: &CFType, window: &WindowInfo, wait_for_tree: bool) {
    let attrs = browser_ax_attributes(window);
    if attrs.is_empty() {
        return;
    }
    let yes = CFBoolean::true_value();
    let mut newly_enabled = false;
    for &attr in attrs {
        let already_on = ax_copy_attr(app_el, attr)
            .and_then(|v| v.downcast::<CFBoolean>())
            .is_some_and(bool::from);
        if already_on {
            continue;
        }
        // SAFETY: setting boolean AX opt-in attribute on a valid retained application AXUIElementRef.
        let err = unsafe {
            AXUIElementSetAttributeValue(
                app_el.as_CFTypeRef(),
                CFString::from_static_string(attr).as_concrete_TypeRef(),
                yes.as_CFTypeRef(),
            )
        };
        if err == 0 {
            newly_enabled = true;
        }
    }
    if newly_enabled && wait_for_tree {
        std::thread::sleep(AX_BROWSER_SETTLE_DELAY);
    }
}

fn is_electron_like(window: &WindowInfo) -> bool {
    let bid = window
        .bundle_id
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    bid.contains("electron")
        || bid.contains("chromium")
        || bid.contains("chrome")
        || bid.contains("vscode")
        || bid.contains("slack")
        || bid.contains("discord")
        || bid.contains("figma")
        || bid.contains("notion")
        || bid.contains("linear")
}

fn backing_scale_for_rect(rect: Rect) -> f64 {
    let (cx, cy) = rect.center();
    let mut scale = 2.0;
    autoreleasepool(|_| {
        if let Some(screen_cls) = AnyClass::get(c"NSScreen") {
            // SAFETY: querying NSScreen.screens on macOS.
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
                    scale = primary_factor;
                }
                for i in 0..count {
                    let screen: Retained<AnyObject> = msg_send![&*screens, objectAtIndex: i];
                    let frame: NSRect = msg_send![&*screen, frame];
                    // Convert AppKit bottom-left origin to Quartz top-left origin.
                    let qx = frame.origin.x;
                    let qy = primary_h - (frame.origin.y + frame.size.height);
                    if cx >= qx
                        && cx <= qx + frame.size.width
                        && cy >= qy
                        && cy <= qy + frame.size.height
                    {
                        let factor: f64 = msg_send![&*screen, backingScaleFactor];
                        if factor.is_finite() && factor > 0.0 {
                            scale = factor;
                        }
                        break;
                    }
                }
            }
        }
    });
    scale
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

fn sck_loaded() -> bool {
    static LOADED: OnceLock<bool> = OnceLock::new();
    *LOADED.get_or_init(|| {
        let path = c"/System/Library/Frameworks/ScreenCaptureKit.framework/ScreenCaptureKit";
        // SAFETY: loading Apple's ScreenCaptureKit system framework by full path.
        let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY) };
        !handle.is_null() && AnyClass::get(c"SCScreenshotManager").is_some()
    })
}

fn capture_window_sck(window: &WindowInfo) -> HelperResult<(DynamicImage, f64)> {
    let (tx, rx) = mpsc::channel::<Result<(DynamicImage, f64), String>>();
    let target_wid = window.window_id as u32;

    let handler = RcBlock::new(move |content: *mut AnyObject, error: *mut AnyObject| {
        let tx = tx.clone();
        autoreleasepool(|_| {
            // SAFETY: ScreenCaptureKit invokes completion handler with SCShareableContent or NSError.
            if let Err(err) = unsafe { capture_sck_window(content, error, target_wid, tx.clone()) }
            {
                let _ = tx.send(Err(err));
            }
        });
    });

    let Some(cls) = AnyClass::get(c"SCShareableContent") else {
        return Err(HelperError::unsupported("ScreenCaptureKit is unavailable"));
    };
    // SAFETY: invoking SCShareableContent class method with valid RcBlock handler.
    let _: () = unsafe {
        msg_send![
            cls,
            getShareableContentExcludingDesktopWindows: true,
            onScreenWindowsOnly: window.on_current_space,
            completionHandler: &*handler
        ]
    };

    rx.recv_timeout(CAPTURE_WAIT)
        .map_err(|_| HelperError::new("capture_timeout", "ScreenCaptureKit capture timed out"))?
        .map_err(|msg| HelperError::new("capture_failed", msg))
}

/// # Safety
/// `content` must be a valid `SCShareableContent*` or null; `error` must be `NSError*` or null.
unsafe fn capture_sck_window(
    content: *mut AnyObject,
    error: *mut AnyObject,
    target_wid: u32,
    tx: mpsc::Sender<Result<(DynamicImage, f64), String>>,
) -> Result<(), String> {
    // SAFETY: caller ensures content is SCShareableContent* or null.
    let Some(content) = (unsafe { content.as_ref() }) else {
        // SAFETY: caller ensures error is NSError* or null.
        return Err(unsafe { describe_nserror(error) });
    };
    // SAFETY: reading SCShareableContent.windows NSArray.
    let windows: Retained<AnyObject> = unsafe { msg_send![content, windows] };
    // SAFETY: NSArray.count.
    let count: usize = unsafe { msg_send![&*windows, count] };
    let sc_window = (0..count)
        .map(|i| -> Retained<AnyObject> {
            // SAFETY: i < count.
            unsafe { msg_send![&*windows, objectAtIndex: i] }
        })
        .find(|w| {
            // SAFETY: element is an SCWindow.
            let wid: u32 = unsafe { msg_send![&**w, windowID] };
            wid == target_wid
        })
        .ok_or_else(|| format!("window {target_wid} is no longer available to ScreenCaptureKit"))?;

    let (Some(filter_cls), Some(cfg_cls), Some(mgr_cls)) = (
        AnyClass::get(c"SCContentFilter"),
        AnyClass::get(c"SCStreamConfiguration"),
        AnyClass::get(c"SCScreenshotManager"),
    ) else {
        return Err("ScreenCaptureKit classes missing".into());
    };

    // SAFETY: allocating and initializing SCContentFilter with a live SCWindow (nullable init).
    let filter: Allocated<AnyObject> = unsafe { msg_send![filter_cls, alloc] };
    // SAFETY: initWithDesktopIndependentWindow may return nil if the window just closed.
    let Some(filter): Option<Retained<AnyObject>> =
        (unsafe { msg_send![filter, initWithDesktopIndependentWindow: &*sc_window] })
    else {
        return Err(format!(
            "SCContentFilter rejected window {target_wid} (may have closed or moved)"
        ));
    };
    // SAFETY: SCWindow.frame returns NSRect.
    let frame: NSRect = unsafe { msg_send![&*sc_window, frame] };
    // SAFETY: SCContentFilter.pointPixelScale returns f32.
    let native_scale: f32 = unsafe { msg_send![&*filter, pointPixelScale] };
    let scale = f64::from(native_scale).max(1.0);
    let width = (frame.size.width * scale).round().max(1.0) as usize;
    let height = (frame.size.height * scale).round().max(1.0) as usize;

    // SAFETY: creating and configuring SCStreamConfiguration.
    let config: Retained<AnyObject> = unsafe { msg_send![cfg_cls, new] };
    // SAFETY: setting integer/bool configuration properties.
    unsafe {
        let _: () = msg_send![&*config, setWidth: width];
        let _: () = msg_send![&*config, setHeight: height];
        let _: () = msg_send![&*config, setShowsCursor: false];
    }

    let taken = RcBlock::new(move |image: *mut CGImage, err: *mut AnyObject| {
        autoreleasepool(|_| {
            // SAFETY: image is a CGImage* or null from SCScreenshotManager.
            let decoded = match unsafe { image.as_ref() } {
                Some(cg) => cgimage_to_rgba(cg),
                // SAFETY: err is an NSError* or null when image is null.
                None => Err(unsafe { describe_nserror(err) }),
            };
            let _ = tx.send(decoded.map(|img| (img, scale)));
        });
    });

    // SAFETY: capturing single window screenshot with valid filter, config, and block.
    let _: () = unsafe {
        msg_send![
            mgr_cls,
            captureImageWithFilter: &*filter,
            configuration: &*config,
            completionHandler: &*taken
        ]
    };
    Ok(())
}

/// # Safety
/// `error` must be a valid `NSError*` or null.
unsafe fn describe_nserror(error: *mut AnyObject) -> String {
    // SAFETY: caller guarantees valid NSError* or null.
    match unsafe { error.as_ref() } {
        Some(err) => {
            // SAFETY: NSError.localizedDescription returns NSString.
            let desc: Retained<NSString> = unsafe { msg_send![err, localizedDescription] };
            desc.to_string()
        }
        None => "macOS ScreenCaptureKit returned an unknown error".into(),
    }
}

fn cgimage_to_rgba(image: &CGImage) -> Result<DynamicImage, String> {
    const K_CG_IMAGE_ALPHA_NONE_SKIP_LAST: u32 = 6;
    let ptr: *const CGImage = image;
    // SAFETY: reading width/height from a valid CGImage reference.
    let width = unsafe { CGImageGetWidth(ptr) };
    // SAFETY: reading height from a valid CGImage reference.
    let height = unsafe { CGImageGetHeight(ptr) };
    if width == 0 || height == 0 {
        return Err("captured CGImage has zero dimensions".into());
    }
    let bytes_per_row = width
        .checked_mul(4)
        .ok_or_else(|| "CGImage row stride overflow".to_owned())?;
    let total = bytes_per_row
        .checked_mul(height)
        .ok_or_else(|| "CGImage buffer size overflow".to_owned())?;
    let mut rgba = vec![0u8; total];
    // SAFETY: creating device RGB color space and bitmap context backed by `rgba`.
    unsafe {
        let space = CGColorSpaceCreateDeviceRGB();
        if space.is_null() {
            return Err("CGColorSpaceCreateDeviceRGB failed".into());
        }
        let ctx = CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(),
            width,
            height,
            8,
            bytes_per_row,
            space,
            K_CG_IMAGE_ALPHA_NONE_SKIP_LAST,
        );
        CGColorSpaceRelease(space);
        if ctx.is_null() {
            return Err("CGBitmapContextCreate failed".into());
        }
        let rect = CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: CGSize {
                width: width as f64,
                height: height as f64,
            },
        };
        CGContextDrawImage(ctx, rect, ptr);
        CGContextRelease(ctx);
    }
    for px in rgba.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
    let buf = RgbaImage::from_raw(width as u32, height as u32, rgba)
        .ok_or_else(|| "CGImage RGBA buffer size mismatch".to_owned())?;
    Ok(DynamicImage::ImageRgba8(buf))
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

struct AxWalker {
    nodes: Vec<AxNode>,
    next_id: u32,
    max_nodes: usize,
    max_depth: usize,
    deadline: Instant,
    text_bytes: usize,
    truncated: bool,
    truncation_reason: Option<String>,
    batch_attrs: CFArray<CFString>,
}

impl AxWalker {
    fn walk(&mut self, element: &CFType, parent: Option<u32>, depth: usize, path: Vec<usize>) {
        if self.nodes.len() >= self.max_nodes {
            self.truncated = true;
            self.truncation_reason
                .get_or_insert_with(|| format!("reached maxNodes ({})", self.max_nodes));
            return;
        }
        if depth > self.max_depth {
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

        let mut raw_values: CFArrayRef = std::ptr::null();
        // SAFETY: batched IPC read for 11 standard AX attributes on valid AXUIElementRef.
        let status = unsafe {
            AXUIElementCopyMultipleAttributeValues(
                element.as_CFTypeRef(),
                self.batch_attrs.as_concrete_TypeRef(),
                0,
                &mut raw_values,
            )
        };
        if status != 0 || raw_values.is_null() {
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
        }

        // SAFETY: raw_values is a retained CFArray returned by AXUIElementCopyMultipleAttributeValues.
        let values: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(raw_values) };
        let attr_str = |idx: usize| -> Option<String> {
            values
                .get(idx as isize)
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string())
                .filter(|s| !s.trim().is_empty())
        };
        let attr_bool = |idx: usize, default: bool| -> bool {
            values
                .get(idx as isize)
                .and_then(|v| v.downcast::<CFBoolean>())
                .map(bool::from)
                .unwrap_or(default)
        };

        let raw_role = attr_str(0).unwrap_or_else(|| "AXUnknown".into());
        let role = normalize_macos_role(&raw_role);
        let subrole = attr_str(1);
        let is_secure =
            raw_role == "AXSecureTextField" || subrole.as_deref() == Some("AXSecureTextField");
        let title = attr_str(2);
        let desc = attr_str(3);
        let raw_val = if is_secure {
            None
        } else {
            attr_str(4).or_else(|| {
                values
                    .get(4)
                    .and_then(|v| v.downcast::<CFNumber>())
                    .and_then(|n| n.to_f64())
                    .map(|n| n.to_string())
            })
        };
        let help = attr_str(5);
        let enabled = attr_bool(6, true);
        let focused = attr_bool(7, false);

        let pos = values.get(8).and_then(|v| read_ax_point(v.as_CFTypeRef()));
        let size = values.get(9).and_then(|v| read_ax_size(v.as_CFTypeRef()));
        let bounds = match (pos, size) {
            (Some(p), Some(s)) if s.width > 0.0 && s.height > 0.0 => Some(Rect {
                x: p.x,
                y: p.y,
                w: s.width,
                h: s.height,
            }),
            _ => None,
        };

        let name = title
            .or_else(|| desc.clone())
            .or(help)
            .map(|s| truncate_text(s.trim(), MAX_LABEL_CHARS));
        let value = raw_val.map(|s| truncate_text(s.trim(), MAX_LABEL_CHARS));
        let description = desc.map(|s| truncate_text(s.trim(), MAX_LABEL_CHARS));

        let actions = if is_likely_interactive(&role) {
            ax_action_names(element)
        } else {
            Vec::new()
        };

        self.text_bytes += role.len()
            + name.as_ref().map_or(0, String::len)
            + value.as_ref().map_or(0, String::len)
            + description.as_ref().map_or(0, String::len);

        let id = self.next_id;
        self.next_id += 1;

        self.nodes.push(AxNode {
            id,
            parent,
            depth: depth as u16,
            role,
            subrole,
            name,
            value,
            description,
            enabled,
            focused,
            bounds,
            actions,
            path: path.clone(),
            unreadable: false,
        });

        if let Some(children_val) = values.get(10) {
            if let Some(children) = children_val.downcast::<CFArray>() {
                for (child_idx, child_ref) in children.iter().enumerate() {
                    if self.truncated {
                        break;
                    }
                    if (*child_ref).is_null() {
                        continue;
                    }
                    // SAFETY: child_ref is a non-null non-owned CFTypeRef inside the CFArray.
                    let child = unsafe { CFType::wrap_under_get_rule(*child_ref) };
                    let mut child_path = path.clone();
                    child_path.push(child_idx);
                    self.walk(&child, Some(id), depth + 1, child_path);
                }
            }
        }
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

fn ax_action_names(element: &CFType) -> Vec<String> {
    let mut names: CFArrayRef = std::ptr::null();
    // SAFETY: AXUIElementCopyActionNames returns a retained CFArray of CFString.
    let status = unsafe { AXUIElementCopyActionNames(element.as_CFTypeRef(), &mut names) };
    if status != 0 || names.is_null() {
        return Vec::new();
    }
    // SAFETY: wrapping retained CFArray of CFString.
    let arr: CFArray<CFString> = unsafe { CFArray::wrap_under_create_rule(names) };
    arr.iter().map(|s| s.to_string()).collect()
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
    let ok = unsafe { AXValueGetValue(val, AX_POINT, (&mut pt as *mut CGPoint).cast()) };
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
    let ok = unsafe { AXValueGetValue(val, AX_SIZE, (&mut sz as *mut CGSize).cast()) };
    ok.then_some(sz)
}

fn is_ax_secure_field(el: &CFType) -> bool {
    let role = ax_copy_attr(el, "AXRole")
        .and_then(|v| v.downcast::<CFString>())
        .map(|s| s.to_string());
    let subrole = ax_copy_attr(el, "AXSubrole")
        .and_then(|v| v.downcast::<CFString>())
        .map(|s| s.to_string());
    role.as_deref() == Some("AXSecureTextField") || subrole.as_deref() == Some("AXSecureTextField")
}

fn verify_element_identity(el: &CFType, req: &ActRequest) -> HelperResult<()> {
    if let Some(expected_role) = req.expected_role.as_deref() {
        let live_raw = ax_copy_attr(el, "AXRole")
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "AXUnknown".into());
        let live_role = normalize_macos_role(&live_raw);
        if !live_role.eq_ignore_ascii_case(expected_role) {
            return Err(HelperError::stale_element(format!(
                "element changed role from '{expected_role}' to '{live_role}'; re-read desktop state"
            )));
        }
    }
    if let Some(expected_name) = req.expected_name.as_deref().filter(|s| !s.is_empty()) {
        let title = ax_copy_attr(el, "AXTitle")
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty());
        let desc = ax_copy_attr(el, "AXDescription")
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty());
        let help = ax_copy_attr(el, "AXHelp")
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty());
        let live_name = title
            .or(desc)
            .or(help)
            .map(|s| truncate_text(s.trim(), MAX_LABEL_CHARS))
            .unwrap_or_default();
        if live_name != expected_name {
            return Err(HelperError::stale_element(format!(
                "element changed name from '{expected_name}' to '{live_name}'; re-read desktop state"
            )));
        }
    }
    Ok(())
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
        let title = ax_copy_attr(&win, "AXTitle")
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string())
            .unwrap_or_default();
        if !target.title.is_empty() && title == target.title {
            return Some(win);
        }
        let pos = ax_copy_attr(&win, "AXPosition").and_then(|v| read_ax_point(v.as_CFTypeRef()));
        let sz = ax_copy_attr(&win, "AXSize").and_then(|v| read_ax_size(v.as_CFTypeRef()));
        if let (Some(p), Some(s)) = (pos, sz) {
            if (p.x - target.bounds.x).abs() <= 4.0
                && (p.y - target.bounds.y).abs() <= 4.0
                && (s.width - target.bounds.w).abs() <= 4.0
                && (s.height - target.bounds.h).abs() <= 4.0
            {
                return Some(win);
            }
        }
        if best.is_none() {
            best = Some(win);
        }
    }
    best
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
    enable_browser_ax(&app_el, window, false);

    let (mut current, steps) = if path.first() == Some(&usize::MAX) {
        let menu = ax_copy_attr(&app_el, "AXMenuBar")
            .ok_or_else(|| HelperError::not_found("application has no AXMenuBar"))?;
        (menu, path.get(1..).unwrap_or(&[]))
    } else {
        let win = find_ax_window(&app_el, window).unwrap_or(app_el);
        (win, path)
    };

    for &idx in steps {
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

fn invoke_menu_path(pid: u32, path: &[String]) -> HelperResult<()> {
    // SAFETY: AXUIElementCreateApplication returns a retained handle.
    let app_raw = unsafe { AXUIElementCreateApplication(pid as i32) };
    if app_raw.is_null() {
        return Err(HelperError::not_found("could not open app AX handle"));
    }
    // SAFETY: wrapping retained handle.
    let app_el = unsafe { CFType::wrap_under_create_rule(app_raw) };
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

fn activate_pid(pid: u32) -> HelperResult<()> {
    let mut ok = false;
    autoreleasepool(|_| {
        if let Some(cls) = AnyClass::get(c"NSRunningApplication") {
            // SAFETY: looking up running app by PID and activating it.
            unsafe {
                let app: Option<Retained<AnyObject>> =
                    msg_send![cls, runningApplicationWithProcessIdentifier: pid as i32];
                if let Some(app) = app {
                    // NSApplicationActivateIgnoringOtherApps = 1 << 1
                    let res: bool = msg_send![&*app, activateWithOptions: 2usize];
                    ok = res;
                }
            }
        }
    });
    if ok {
        Ok(())
    } else {
        Err(HelperError::new(
            "activate_failed",
            format!("could not activate pid {pid}"),
        ))
    }
}

fn resolve_action_point(window: &WindowInfo, req: &ActRequest) -> HelperResult<(f64, f64)> {
    if let (Some(x), Some(y)) = (req.x, req.y) {
        return Ok((x, y));
    }
    if let Some(bounds) = req.node_bounds {
        if bounds.is_valid() {
            return Ok(bounds.center());
        }
    }
    if let Some(path) = req.node_path.as_deref() {
        if let Ok(el) = resolve_element_by_path(window, path) {
            let pos = ax_copy_attr(&el, "AXPosition").and_then(|v| read_ax_point(v.as_CFTypeRef()));
            let sz = ax_copy_attr(&el, "AXSize").and_then(|v| read_ax_size(v.as_CFTypeRef()));
            if let (Some(p), Some(s)) = (pos, sz) {
                return Ok((p.x + s.width * 0.5, p.y + s.height * 0.5));
            }
        }
    }
    Err(HelperError::invalid(
        "action requires coordinates (x, y) or a target element with bounds",
    ))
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
        // SAFETY: stamping target window ID (field 51) for background delivery.
        unsafe {
            CGEventSetIntegerValueField(
                event,
                K_CG_EVENT_TARGET_WINDOW_ID,
                window.window_id as i64,
            );
        }
        if let (Some(p), Some(set_loc)) = (pt, skylight().set_window_location) {
            let local = CGPoint {
                x: (p.x - window.bounds.x).max(0.0),
                y: (p.y - window.bounds.y).max(0.0),
            };
            // SAFETY: setting window-local coordinates via SkyLight CGEventSetWindowLocation.
            unsafe { set_loc(event, local) };
        }
        // SAFETY: posting event directly to target PID without moving the global HID cursor.
        unsafe { CGEventPostToPid(window.pid as i32, event) };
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

fn send_unicode_text(
    window: &WindowInfo,
    delivery: Delivery,
    text: &str,
    vault_fill: bool,
    abort: &AbortSignal,
    agent_id: Option<&str>,
    started_tok: AbortToken,
) -> HelperResult<()> {
    for ch in text.chars() {
        abort.check(agent_id, started_tok)?;
        // SAFETY: re-checking Secure Input mid-stream in case focus entered a password prompt.
        if !vault_fill && unsafe { IsSecureEventInputEnabled() != 0 } {
            return Err(HelperError::secure_input());
        }
        if ch == '\n' || ch == '\r' {
            // SAFETY: creating synthetic Return key down event.
            let down = unsafe { CGEventCreateKeyboardEvent(std::ptr::null_mut(), 36, true) };
            stamp_and_post(down, window, delivery, None);
            // SAFETY: creating synthetic Return key up event.
            let up = unsafe { CGEventCreateKeyboardEvent(std::ptr::null_mut(), 36, false) };
            stamp_and_post(up, window, delivery, None);
            continue;
        }
        let mut buf = [0u16; 2];
        let encoded = ch.encode_utf16(&mut buf);
        // SAFETY: creating synthetic keyboard down event and attaching UTF-16 code units.
        let down = unsafe { CGEventCreateKeyboardEvent(std::ptr::null_mut(), 0, true) };
        if !down.is_null() {
            // SAFETY: encoded slice is valid for its exact length.
            unsafe { CGEventKeyboardSetUnicodeString(down, encoded.len(), encoded.as_ptr()) };
        }
        stamp_and_post(down, window, delivery, None);

        // SAFETY: creating matching keyboard up event.
        let up = unsafe { CGEventCreateKeyboardEvent(std::ptr::null_mut(), 0, false) };
        if !up.is_null() {
            // SAFETY: encoded slice is valid for its exact length.
            unsafe { CGEventKeyboardSetUnicodeString(up, encoded.len(), encoded.as_ptr()) };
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
    let held_key = HeldInput::Key {
        code: u32::from(keycode),
    };
    // SAFETY: creating key down event with modifier flags.
    let down = unsafe { CGEventCreateKeyboardEvent(std::ptr::null_mut(), keycode, true) };
    if !down.is_null() && flags != 0 {
        // SAFETY: setting modifier flags on valid CGEvent.
        unsafe { CGEventSetFlags(down, flags) };
    }
    held.push(held_key);
    stamp_and_post(down, window, delivery, None);
    std::thread::sleep(Duration::from_millis(16));

    // SAFETY: creating matching key up event.
    let up = unsafe { CGEventCreateKeyboardEvent(std::ptr::null_mut(), keycode, false) };
    if !up.is_null() && flags != 0 {
        // SAFETY: setting modifier flags on valid CGEvent.
        unsafe { CGEventSetFlags(up, flags) };
    }
    stamp_and_post(up, window, delivery, None);
    held.remove_last(held_key);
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
            // SAFETY: releasing a held key during abort/drop cleanup.
            let up =
                unsafe { CGEventCreateKeyboardEvent(std::ptr::null_mut(), code as u16, false) };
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
    fn browser_ax_attributes_cover_gecko_chromium_and_electron_without_native_apps() {
        assert_eq!(
            browser_ax_attributes(&window("Zen", Some("app.zen-browser.zen"))),
            &["AXEnhancedUserInterface"]
        );
        assert_eq!(
            browser_ax_attributes(&window("Firefox", Some("org.mozilla.firefox"))),
            &["AXEnhancedUserInterface"]
        );
        for (app, bundle_id) in [
            ("Google Chrome", Some("com.google.Chrome")),
            ("Arc", Some("company.thebrowser.Browser")),
            ("Brave Browser", Some("com.brave.Browser")),
            ("Microsoft Edge", Some("com.microsoft.edgemac")),
            ("Slack", Some("com.tinyspeck.slackmacgap")),
            ("Code", Some("com.microsoft.VSCode")),
            ("Cursor", Some("com.todesktop.230313mzl4w4u92")),
            ("My Electron App", Some("com.example.electron.app")),
        ] {
            assert_eq!(
                browser_ax_attributes(&window(app, bundle_id)),
                &["AXEnhancedUserInterface", "AXManualAccessibility"],
                "expected browser/Electron AX attrs for {app} ({bundle_id:?})"
            );
        }
        assert!(
            browser_ax_attributes(&window("Calculator", Some("com.apple.calculator"))).is_empty()
        );
        assert!(browser_ax_attributes(&window("Finder", Some("com.apple.finder"))).is_empty());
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
}
