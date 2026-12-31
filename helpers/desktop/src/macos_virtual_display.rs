//! Dynamic `CGVirtualDisplay` manager for macOS opt-in off-screen "Agent Desk" isolation.
//!
//! Loads Apple's semi-public CoreGraphics `CGVirtualDisplay*` Objective-C classes via the
//! ObjC runtime (`AnyClass::get`) with zero hard links (+0 B DMG) and graceful fallback
//! when unavailable on any macOS version.
//!
//! Lifecycle guarantees:
//! - Hard-blocked surfaces (password managers, OS auth, System Settings, Sikemux) are
//!   never parked onto a virtual display.
//! - Original physical-display bounds are saved before moving a window and always restored
//!   before dropping the virtual display (on explicit restore/close, lease end, Escape
//!   kill-switch, helper shutdown, or `Drop`).
//! - Fixed vendor/product/serial identifiers prevent ColorSync profile accumulation.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use objc2::msg_send;
use objc2::rc::{autoreleasepool, Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use objc2_foundation::{NSArray, NSPoint, NSSize, NSString};
use serde_json::{json, Value};

use crate::protocol::{HelperError, HelperResult, IsolatedRequest, Rect, WindowInfo};

const MAX_VIRTUAL_DISPLAYS: usize = 4;
const DEFAULT_WIDTH: u32 = 1920;
const DEFAULT_HEIGHT: u32 = 1080;
const MIN_WIDTH: u32 = 640;
const MAX_WIDTH: u32 = 3840;
const MIN_HEIGHT: u32 = 480;
const MAX_HEIGHT: u32 = 2160;
const SIKEMUX_VIRTUAL_VENDOR_ID: u32 = 0x534B;
const SIKEMUX_VIRTUAL_PRODUCT_ID: u32 = 0x4456;
const SIKEMUX_VIRTUAL_SERIAL_BASE: u32 = 0x534B_0001;
const DISPLAY_READY_TIMEOUT: Duration = Duration::from_millis(400);
const PARK_VERIFY_TIMEOUT: Duration = Duration::from_millis(150);
const POST_DROP_SETTLE: Duration = Duration::from_millis(40);

/// Outcome of applying a window frame during virtual display parking or restoration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameApplyOutcome {
    /// Position (and size, if requested) succeeded cleanly.
    Applied,
    /// Position succeeded, and size was either skipped (already fit) or rejected by the app
    /// (for example Mac Catalyst returning `kAXErrorCannotComplete` / `-25204`).
    PositionOnly { note: Option<String> },
}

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

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGGetActiveDisplayList(max_displays: u32, active: *mut u32, count: *mut u32) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFPreferencesCopyKeyList(
        application_id: CFStringRef,
        user_name: CFStringRef,
        host_name: CFStringRef,
    ) -> CFArrayRef;
    fn CFPreferencesCopyAppValue(key: CFStringRef, application_id: CFStringRef) -> CFTypeRef;
    fn CFPreferencesSetAppValue(key: CFStringRef, value: CFTypeRef, application_id: CFStringRef);
    fn CFPreferencesAppSynchronize(application_id: CFStringRef) -> u8;
    static kCFPreferencesCurrentUser: CFStringRef;
    static kCFPreferencesAnyHost: CFStringRef;
}

/// Thread-safe owner for a retained `CGVirtualDisplay` Objective-C object.
struct VirtualDisplayHandle(Option<Retained<AnyObject>>);

// SAFETY: `CGVirtualDisplay` is an immutable handle whose lifetime keeps the virtual
// display alive in WindowServer; all access is serialized through `VirtualDisplayManager`'s mutex
// and release happens inside an `autoreleasepool`.
unsafe impl Send for VirtualDisplayHandle {}

impl Drop for VirtualDisplayHandle {
    fn drop(&mut self) {
        autoreleasepool(|_| {
            // Release the ObjC object strictly inside an active autorelease pool.
            drop(self.0.take());
        });
    }
}

struct VirtualDisplaySession {
    id: String,
    slot: u32,
    display_id: u32,
    width: u32,
    height: u32,
    bounds: Rect,
    lease_created: bool,
    _handle: VirtualDisplayHandle,
}

#[derive(Clone, Debug)]
struct ParkedWindow {
    window_id: u64,
    pid: u32,
    session_id: String,
    original_bounds: Rect,
    lease_scoped: bool,
}

#[derive(Default)]
struct VirtualDisplayState {
    sessions: HashMap<String, VirtualDisplaySession>,
    parked: HashMap<u64, ParkedWindow>,
    parking_in_flight: HashMap<String, usize>,
    next_id: u64,
}

enum SessionPrunePolicy {
    Explicit(Vec<String>),
    AllEmpty,
    LeaseOwned,
    CandidatesOnly,
}

struct InFlightParkGuard<'a> {
    mgr: &'a VirtualDisplayManager,
    session_id: Option<String>,
}

impl<'a> InFlightParkGuard<'a> {
    fn enter(mgr: &'a VirtualDisplayManager, session_id: String) -> HelperResult<Self> {
        let mut guard = mgr
            .state
            .lock()
            .map_err(|_| HelperError::new("lock_failed", "virtual display mutex poisoned"))?;
        *guard
            .parking_in_flight
            .entry(session_id.clone())
            .or_insert(0) += 1;
        Ok(Self {
            mgr,
            session_id: Some(session_id),
        })
    }

    fn finish_locked(&mut self, guard: &mut VirtualDisplayState) {
        if let Some(sid) = self.session_id.take() {
            decrement_in_flight(&mut guard.parking_in_flight, &sid);
        }
    }
}

impl Drop for InFlightParkGuard<'_> {
    fn drop(&mut self) {
        if let Some(sid) = self.session_id.take() {
            if let Ok(mut guard) = self.mgr.state.lock() {
                decrement_in_flight(&mut guard.parking_in_flight, &sid);
            }
        }
    }
}

fn decrement_in_flight(map: &mut HashMap<String, usize>, session_id: &str) {
    if let Some(count) = map.get_mut(session_id) {
        if *count <= 1 {
            map.remove(session_id);
        } else {
            *count -= 1;
        }
    }
}

pub struct VirtualDisplayManager {
    state: Mutex<VirtualDisplayState>,
}

impl Default for VirtualDisplayManager {
    fn default() -> Self {
        Self {
            state: Mutex::new(VirtualDisplayState::default()),
        }
    }
}

/// Returns true when CoreGraphics exposes all required `CGVirtualDisplay*` runtime classes.
pub fn virtual_display_available() -> bool {
    autoreleasepool(|_| {
        AnyClass::get(c"CGVirtualDisplay").is_some()
            && AnyClass::get(c"CGVirtualDisplayDescriptor").is_some()
            && AnyClass::get(c"CGVirtualDisplaySettings").is_some()
            && AnyClass::get(c"CGVirtualDisplayMode").is_some()
    })
}

fn is_blocked_park_target(window: &WindowInfo) -> bool {
    if window.pid == std::process::id() {
        return true;
    }
    let app_lower = window.app.trim().to_lowercase();
    let bundle_lower = window
        .bundle_id
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    const BLOCKED_FRAGMENTS: &[&str] = &[
        "1password",
        "agilebits",
        "bitwarden",
        "keychainaccess",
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
        "com.apple.coreservicesuiagent",
        "com.apple.loginwindow",
        "com.apple.screensaver",
        "com.apple.passwords",
        "com.apple.systempreferences",
        "com.nodelike.sikemux",
    ];
    if !bundle_lower.is_empty()
        && BLOCKED_FRAGMENTS
            .iter()
            .any(|frag| bundle_lower.contains(frag))
    {
        return true;
    }
    matches!(
        app_lower.as_str(),
        "1password"
            | "bitwarden"
            | "keychain access"
            | "keepassxc"
            | "proton pass"
            | "dashlane"
            | "lastpass"
            | "roboform"
            | "nordpass"
            | "enpass"
            | "passwords"
            | "system settings"
            | "system preferences"
            | "securityagent"
            | "authorizationhost"
            | "localauthentication"
            | "coreservicesuiagent"
            | "sikemux"
            | "sikemux dev"
            | "sikemux notch"
    )
}

fn display_bounds(display_id: u32) -> Option<Rect> {
    if display_id == 0 {
        return None;
    }
    // SAFETY: CGDisplayBounds is a pure CoreGraphics query returning a CGRect.
    let rect = unsafe { CGDisplayBounds(display_id) };
    let out = Rect {
        x: rect.origin.x,
        y: rect.origin.y,
        w: rect.size.width,
        h: rect.size.height,
    };
    out.is_valid().then_some(out)
}

fn physical_display_bounds(exclude_virtual: &HashSet<u32>) -> Vec<Rect> {
    let mut ids = [0u32; 16];
    let mut count = 0u32;
    // SAFETY: passing valid stack buffer of length 16 to CGGetActiveDisplayList.
    let err = unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut count) };
    let mut rects = Vec::new();
    if err == 0 && count > 0 {
        let n = (count as usize).min(16);
        for &did in ids.iter().take(n) {
            if exclude_virtual.contains(&did) {
                continue;
            }
            if let Some(b) = display_bounds(did) {
                rects.push(b);
            }
        }
    }
    if rects.is_empty() {
        // SAFETY: CGMainDisplayID has no preconditions.
        let main_id = unsafe { CGMainDisplayID() };
        if let Some(b) = display_bounds(main_id) {
            rects.push(b);
        }
    }
    rects
}

fn clamp_frame_to_displays(frame: Rect, displays: &[Rect]) -> Rect {
    let Some(target_display) = displays
        .iter()
        .min_by(|a, b| {
            let (fx, fy) = frame.center();
            let da = (a.center().0 - fx).hypot(a.center().1 - fy);
            let db = (b.center().0 - fx).hypot(b.center().1 - fy);
            da.total_cmp(&db)
        })
        .copied()
    else {
        return frame;
    };

    let w = frame.w.max(200.0).min(target_display.w.max(200.0));
    let h = frame.h.max(150.0).min(target_display.h.max(150.0));
    let max_x = (target_display.x + target_display.w - w).max(target_display.x);
    let max_y = (target_display.y + target_display.h - h).max(target_display.y);
    Rect {
        x: frame.x.clamp(target_display.x, max_x),
        y: frame.y.clamp(target_display.y, max_y),
        w,
        h,
    }
}

fn window_fits_in_display(orig: Rect, display: Rect) -> bool {
    orig.is_valid() && orig.w <= display.w && orig.h <= display.h
}

fn rect_is_on_display(bounds: Rect, display: Rect) -> bool {
    if !bounds.is_valid() || !display.is_valid() {
        return false;
    }
    let (cx, cy) = bounds.center();
    let center_inside = cx >= display.x
        && cx <= display.x + display.w
        && cy >= display.y
        && cy <= display.y + display.h;
    if center_inside {
        return true;
    }
    let origin_inside = bounds.x >= display.x - 2.0
        && bounds.x < display.x + display.w
        && bounds.y >= display.y - 2.0
        && bounds.y < display.y + display.h;
    let overlap_x = (bounds.x + bounds.w).min(display.x + display.w) - bounds.x.max(display.x);
    let overlap_y = (bounds.y + bounds.h).min(display.y + display.h) - bounds.y.max(display.y);
    origin_inside && overlap_x > 0.0 && overlap_y > 0.0
}

fn rect_contained_in_any_display(bounds: Rect, displays: &[Rect]) -> bool {
    if !bounds.is_valid() {
        return false;
    }
    displays.iter().any(|d| {
        d.is_valid()
            && bounds.x >= d.x - 4.0
            && bounds.y >= d.y - 4.0
            && bounds.x + bounds.w <= d.x + d.w + 4.0
            && bounds.y + bounds.h <= d.y + d.h + 4.0
    })
}

fn fit_frame_in_display(orig: Rect, display: Rect) -> Rect {
    let (w, h) = if window_fits_in_display(orig, display) {
        (orig.w, orig.h)
    } else {
        let w = if orig.is_valid() {
            orig.w.min(display.w).max(320.0_f64.min(display.w))
        } else {
            (display.w * 0.85).max(320.0_f64.min(display.w))
        };
        let h = if orig.is_valid() {
            orig.h.min(display.h).max(240.0_f64.min(display.h))
        } else {
            (display.h * 0.85).max(240.0_f64.min(display.h))
        };
        (w, h)
    };
    let x = display.x + ((display.w - w) * 0.5).max(0.0);
    let y = display.y + ((display.h - h) * 0.5).max(0.0);
    Rect { x, y, w, h }
}

fn create_cg_virtual_display(
    slot: u32,
    width: u32,
    height: u32,
) -> HelperResult<(u32, Rect, VirtualDisplayHandle)> {
    let created = autoreleasepool(|_| -> HelperResult<(u32, VirtualDisplayHandle)> {
        let (Some(desc_cls), Some(settings_cls), Some(mode_cls), Some(display_cls)) = (
            AnyClass::get(c"CGVirtualDisplayDescriptor"),
            AnyClass::get(c"CGVirtualDisplaySettings"),
            AnyClass::get(c"CGVirtualDisplayMode"),
            AnyClass::get(c"CGVirtualDisplay"),
        ) else {
            return Err(HelperError::unsupported(
                "CGVirtualDisplay is not available on this macOS version.",
            ));
        };

        // SAFETY: All selectors and parameter types verified against macOS CoreGraphics runtime:
        // CGVirtualDisplayDescriptor: setName:(@), setVendorID:(I), setProductID:(I),
        //   setSerialNum:(I), setMaxPixelsWide:(I), setMaxPixelsHigh:(I),
        //   setSizeInMillimeters:({CGSize=dd}), setRed/Green/BluePrimary/WhitePoint:({CGPoint=dd}).
        // CGVirtualDisplayMode: initWithWidth:height:refreshRate:(I,I,d).
        // CGVirtualDisplaySettings: setHiDPI:(I), setModes:(@).
        // CGVirtualDisplay: initWithDescriptor:(@), applySettings:(@)->B, displayID()->I.
        unsafe {
            let desc_alloc: Allocated<AnyObject> = msg_send![desc_cls, alloc];
            let Some(desc): Option<Retained<AnyObject>> = msg_send![desc_alloc, init] else {
                return Err(HelperError::new(
                    "virtual_display_failed",
                    "CGVirtualDisplayDescriptor init returned nil",
                ));
            };

            let name = NSString::from_str(&format!("Sikemux Agent Desk {}", slot + 1));
            let _: () = msg_send![&*desc, setName: &*name];
            let _: () = msg_send![&*desc, setVendorID: SIKEMUX_VIRTUAL_VENDOR_ID];
            let _: () = msg_send![&*desc, setProductID: SIKEMUX_VIRTUAL_PRODUCT_ID];
            let serial = SIKEMUX_VIRTUAL_SERIAL_BASE.saturating_add(slot);
            let _: () = msg_send![&*desc, setSerialNum: serial];
            let _: () = msg_send![&*desc, setMaxPixelsWide: width];
            let _: () = msg_send![&*desc, setMaxPixelsHigh: height];
            let size_mm = NSSize::new(f64::from(width) * 0.25, f64::from(height) * 0.25);
            let _: () = msg_send![&*desc, setSizeInMillimeters: size_mm];
            // Standard sRGB chromaticity coordinates.
            let _: () = msg_send![&*desc, setRedPrimary: NSPoint::new(0.64, 0.33)];
            let _: () = msg_send![&*desc, setGreenPrimary: NSPoint::new(0.30, 0.60)];
            let _: () = msg_send![&*desc, setBluePrimary: NSPoint::new(0.15, 0.06)];
            let _: () = msg_send![&*desc, setWhitePoint: NSPoint::new(0.3127, 0.3290)];

            let display_alloc: Allocated<AnyObject> = msg_send![display_cls, alloc];
            let Some(display): Option<Retained<AnyObject>> =
                msg_send![display_alloc, initWithDescriptor: &*desc]
            else {
                return Err(HelperError::new(
                    "virtual_display_failed",
                    "CGVirtualDisplay initWithDescriptor returned nil",
                ));
            };

            let mode_alloc: Allocated<AnyObject> = msg_send![mode_cls, alloc];
            let Some(mode): Option<Retained<AnyObject>> = msg_send![
                mode_alloc,
                initWithWidth: width,
                height: height,
                refreshRate: 60.0_f64
            ] else {
                return Err(HelperError::new(
                    "virtual_display_failed",
                    "CGVirtualDisplayMode initWithWidth:height:refreshRate: returned nil",
                ));
            };

            let modes = NSArray::from_retained_slice(&[mode]);
            let settings_alloc: Allocated<AnyObject> = msg_send![settings_cls, alloc];
            let Some(settings): Option<Retained<AnyObject>> = msg_send![settings_alloc, init]
            else {
                return Err(HelperError::new(
                    "virtual_display_failed",
                    "CGVirtualDisplaySettings init returned nil",
                ));
            };
            let _: () = msg_send![&*settings, setHiDPI: 0u32];
            let _: () = msg_send![&*settings, setModes: &*modes];

            let applied: bool = msg_send![&*display, applySettings: &*settings];
            if !applied {
                return Err(HelperError::new(
                    "virtual_display_failed",
                    "CGVirtualDisplay applySettings returned false",
                ));
            }
            let display_id: u32 = msg_send![&*display, displayID];
            if display_id == 0 {
                return Err(HelperError::new(
                    "virtual_display_failed",
                    "CGVirtualDisplay returned invalid displayID 0",
                ));
            }
            Ok((display_id, VirtualDisplayHandle(Some(display))))
        }
    })?;

    let (display_id, handle) = created;
    let deadline = Instant::now() + DISPLAY_READY_TIMEOUT;
    let mut bounds = display_bounds(display_id);
    while bounds.is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        bounds = display_bounds(display_id);
    }
    let Some(resolved_bounds) = bounds else {
        return Err(HelperError::new(
            "virtual_display_failed",
            "virtual display did not report valid bounds in time",
        ));
    };
    Ok((display_id, resolved_bounds, handle))
}

fn cf_value_matches_sikemux_virtual_display(val: &CFType, depth: usize) -> bool {
    if depth > 6 {
        return false;
    }
    if let Some(s) = val.downcast::<CFString>() {
        return s.to_string().contains("Sikemux Agent Desk");
    }
    if let Some(dict) = val.downcast::<CFDictionary>() {
        // SAFETY: downcast verified `dict` is a CFDictionaryRef.
        let typed: CFDictionary<CFType, CFType> =
            unsafe { CFDictionary::wrap_under_get_rule(dict.as_concrete_TypeRef()) };
        let (keys, vals) = typed.get_keys_and_values();
        let mut saw_vendor = false;
        let mut saw_product = false;
        for (k_ptr, v_ptr) in keys.into_iter().zip(vals) {
            if k_ptr.is_null() || v_ptr.is_null() {
                continue;
            }
            // SAFETY: pointers come from CFDictionaryGetKeysAndValues on a live dictionary.
            let key_cf = unsafe { CFType::wrap_under_get_rule(k_ptr) };
            // SAFETY: pointers come from CFDictionaryGetKeysAndValues on a live dictionary.
            let val_cf = unsafe { CFType::wrap_under_get_rule(v_ptr) };
            if let Some(k_str) = key_cf.downcast::<CFString>() {
                let k = k_str.to_string();
                if matches!(k.as_str(), "VendorID" | "DisplayVendorID") {
                    if let Some(num) = val_cf.downcast::<CFNumber>().and_then(|n| n.to_i64()) {
                        if num == i64::from(SIKEMUX_VIRTUAL_VENDOR_ID) {
                            saw_vendor = true;
                        }
                    }
                } else if matches!(k.as_str(), "ProductID" | "DisplayProductID") {
                    if let Some(num) = val_cf.downcast::<CFNumber>().and_then(|n| n.to_i64()) {
                        if num == i64::from(SIKEMUX_VIRTUAL_PRODUCT_ID) || num == 0x534D {
                            saw_product = true;
                        }
                    }
                }
            }
            if cf_value_matches_sikemux_virtual_display(&val_cf, depth + 1) {
                return true;
            }
        }
        return saw_vendor && saw_product;
    }
    if let Some(arr) = val.downcast::<CFArray>() {
        for i in 0..arr.len() {
            if let Some(item_ref) = arr.get(i) {
                let ptr: *const c_void = *item_ref;
                if !ptr.is_null() {
                    // SAFETY: element comes from live CFArray.
                    let item = unsafe { CFType::wrap_under_get_rule(ptr) };
                    if cf_value_matches_sikemux_virtual_display(&item, depth + 1) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Best-effort cleanup of ColorSync custom monitor entries via `CFPreferences` (safe with
/// `cfprefsd`), inspecting each `Device.mntr.*` value dictionary so unrelated displays are
/// never removed.
fn prune_stale_colorsync_entries() {
    let app_id = CFString::from_static_string("com.apple.ColorSync.Devices");
    // SAFETY: CFPreferencesCopyKeyList returns a retained CFArrayRef of CFStringRef keys or null.
    let keys_ref = unsafe {
        CFPreferencesCopyKeyList(
            app_id.as_concrete_TypeRef(),
            kCFPreferencesCurrentUser,
            kCFPreferencesAnyHost,
        )
    };
    if keys_ref.is_null() {
        return;
    }
    // SAFETY: keys_ref is a retained CFArrayRef of CFStringRef keys.
    let keys: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(keys_ref) };
    let mut removed_any = false;
    for i in 0..keys.len() {
        let Some(item) = keys.get(i) else {
            continue;
        };
        let Some(key_cf) = item.downcast::<CFString>() else {
            continue;
        };
        let key_s = key_cf.to_string();
        if !key_s.starts_with("Device.mntr.") {
            continue;
        }
        // SAFETY: reading single preference value for verified key and static app_id.
        let val_ref = unsafe {
            CFPreferencesCopyAppValue(key_cf.as_concrete_TypeRef(), app_id.as_concrete_TypeRef())
        };
        if val_ref.is_null() {
            continue;
        }
        // SAFETY: val_ref is a retained CFPropertyListRef owned by this call.
        let val_cf = unsafe { CFType::wrap_under_create_rule(val_ref) };
        if cf_value_matches_sikemux_virtual_display(&val_cf, 0) {
            // SAFETY: passing NULL value removes only this matching key via cfprefsd.
            unsafe {
                CFPreferencesSetAppValue(
                    key_cf.as_concrete_TypeRef(),
                    std::ptr::null(),
                    app_id.as_concrete_TypeRef(),
                );
            }
            removed_any = true;
        }
    }
    if removed_any {
        // SAFETY: synchronizes updated ColorSync preferences cleanly through cfprefsd.
        let _ = unsafe { CFPreferencesAppSynchronize(app_id.as_concrete_TypeRef()) };
    }
}

impl VirtualDisplayManager {
    pub fn is_window_parked(&self, window_id: u64) -> bool {
        self.state
            .lock()
            .ok()
            .is_some_and(|guard| guard.parked.contains_key(&window_id))
    }

    pub fn handle_request<L, S>(
        &self,
        req: &IsolatedRequest,
        lookup_window: L,
        set_frame: S,
    ) -> HelperResult<Value>
    where
        L: Fn(u64) -> Option<WindowInfo>,
        S: Fn(&WindowInfo, Rect, bool) -> HelperResult<FrameApplyOutcome>,
    {
        match req.operation.as_str() {
            "create" => self.create_session(req.session_id.as_deref(), req.width, req.height),
            "list" => Ok(self.list_sessions()),
            "park" => {
                let wid = req
                    .window_id
                    .ok_or_else(|| HelperError::invalid("isolated park requires windowId"))?;
                let win = lookup_window(wid).ok_or_else(|| {
                    HelperError::not_found(format!("window {wid} not found for virtual display"))
                })?;
                self.park_window(
                    req.session_id.as_deref(),
                    &win,
                    &lookup_window,
                    &set_frame,
                    false,
                )
            }
            "restore" => {
                if let Some(wid) = req.window_id {
                    let restored = self.restore_window(wid, &lookup_window, &set_frame)?;
                    Ok(json!({ "ok": true, "windowId": wid, "restored": restored }))
                } else {
                    let count = self.restore_all_windows(&lookup_window, &set_frame);
                    Ok(json!({ "ok": true, "restoredCount": count }))
                }
            }
            "close" => self.close_session(req.session_id.as_deref(), &lookup_window, &set_frame),
            other => Err(HelperError::invalid(format!(
                "unsupported macOS isolated operation '{other}' (expected create, list, park, restore, close)"
            ))),
        }
    }

    pub fn create_session(
        &self,
        requested_id: Option<&str>,
        width: Option<u32>,
        height: Option<u32>,
    ) -> HelperResult<Value> {
        self.create_session_with_origin(requested_id, width, height, false)
    }

    fn create_session_with_origin(
        &self,
        requested_id: Option<&str>,
        width: Option<u32>,
        height: Option<u32>,
        lease_created: bool,
    ) -> HelperResult<Value> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| HelperError::new("lock_failed", "virtual display mutex poisoned"))?;

        if let Some(id) = requested_id.filter(|s| !s.trim().is_empty()) {
            if let Some(existing) = guard.sessions.get_mut(id) {
                if !lease_created {
                    existing.lease_created = false;
                }
                return Ok(json!({
                    "sessionId": existing.id,
                    "displayId": existing.display_id,
                    "width": existing.width,
                    "height": existing.height,
                    "bounds": existing.bounds,
                    "backend": "cg_virtual_display",
                    "reused": true,
                }));
            }
        }

        if guard.sessions.len() >= MAX_VIRTUAL_DISPLAYS {
            return Err(HelperError::new(
                "limit_reached",
                format!("at most {MAX_VIRTUAL_DISPLAYS} virtual displays may be active at once"),
            ));
        }

        let used_slots: HashSet<u32> = guard.sessions.values().map(|s| s.slot).collect();
        let slot = (0..MAX_VIRTUAL_DISPLAYS as u32)
            .find(|s| !used_slots.contains(s))
            .unwrap_or(0);
        let w = width.unwrap_or(DEFAULT_WIDTH).clamp(MIN_WIDTH, MAX_WIDTH);
        let h = height
            .unwrap_or(DEFAULT_HEIGHT)
            .clamp(MIN_HEIGHT, MAX_HEIGHT);

        let (display_id, bounds, handle) = create_cg_virtual_display(slot, w, h)?;
        let session_id = requested_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                guard.next_id += 1;
                format!("vd-{}", guard.next_id)
            });

        let session = VirtualDisplaySession {
            id: session_id.clone(),
            slot,
            display_id,
            width: w,
            height: h,
            bounds,
            lease_created,
            _handle: handle,
        };
        guard.sessions.insert(session_id.clone(), session);

        Ok(json!({
            "sessionId": session_id,
            "displayId": display_id,
            "width": w,
            "height": h,
            "bounds": bounds,
            "backend": "cg_virtual_display",
            "reused": false,
        }))
    }

    pub fn list_sessions(&self) -> Value {
        let Ok(guard) = self.state.lock() else {
            return json!({ "sessions": [], "parkedWindows": [] });
        };
        let sessions: Vec<Value> = guard
            .sessions
            .values()
            .map(|s| {
                json!({
                    "sessionId": s.id,
                    "displayId": s.display_id,
                    "width": s.width,
                    "height": s.height,
                    "bounds": s.bounds,
                    "backend": "cg_virtual_display",
                })
            })
            .collect();
        let parked: Vec<Value> = guard
            .parked
            .values()
            .map(|p| {
                json!({
                    "windowId": p.window_id,
                    "pid": p.pid,
                    "sessionId": p.session_id,
                    "originalBounds": p.original_bounds,
                    "leaseScoped": p.lease_scoped,
                })
            })
            .collect();
        json!({
            "available": virtual_display_available(),
            "sessions": sessions,
            "parkedWindows": parked,
        })
    }

    /// Parks a non-protected window onto a virtual display so it stays actively composited
    /// off the physical monitor. Records its original bounds for guaranteed restoration.
    pub fn park_window<L, S>(
        &self,
        session_id: Option<&str>,
        window: &WindowInfo,
        lookup_window: &L,
        set_frame: &S,
        lease_scoped: bool,
    ) -> HelperResult<Value>
    where
        L: Fn(u64) -> Option<WindowInfo>,
        S: Fn(&WindowInfo, Rect, bool) -> HelperResult<FrameApplyOutcome>,
    {
        if is_blocked_park_target(window) {
            return Err(HelperError::new(
                "blocked_surface",
                format!(
                    "Refusing to move protected window '{}' onto a virtual display.",
                    window.app
                ),
            ));
        }

        let target_session_id = {
            let guard = self
                .state
                .lock()
                .map_err(|_| HelperError::new("lock_failed", "virtual display mutex poisoned"))?;
            if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
                sid.to_owned()
            } else if let Some(first) = guard.sessions.keys().next() {
                first.clone()
            } else {
                "default".to_owned()
            }
        };
        let mut in_flight = InFlightParkGuard::enter(self, target_session_id.clone())?;

        // Ensure the target virtual display session exists.
        let (display_id, display_rect) = {
            let existing = self.state.lock().ok().and_then(|g| {
                g.sessions
                    .get(&target_session_id)
                    .map(|s| (s.display_id, s.bounds))
            });
            if let Some(pair) = existing {
                pair
            } else {
                let created = self.create_session_with_origin(
                    Some(&target_session_id),
                    None,
                    None,
                    lease_scoped,
                )?;
                let did = created
                    .get("displayId")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .filter(|&v| v != 0)
                    .ok_or_else(|| {
                        HelperError::new(
                            "virtual_display_failed",
                            "virtual display session did not report a valid displayId",
                        )
                    })?;
                let rect = display_bounds(did)
                    .or_else(|| {
                        created
                            .get("bounds")
                            .and_then(|b| serde_json::from_value::<Rect>(b.clone()).ok())
                            .filter(|r| r.is_valid())
                    })
                    .ok_or_else(|| {
                        HelperError::new(
                            "virtual_display_failed",
                            "virtual display did not report valid bounds",
                        )
                    })?;
                (did, rect)
            }
        };

        let live_display_rect = display_bounds(display_id).unwrap_or(display_rect);
        let original_bounds = {
            let guard = self
                .state
                .lock()
                .map_err(|_| HelperError::new("lock_failed", "virtual display mutex poisoned"))?;
            guard
                .parked
                .get(&window.window_id)
                .map(|p| p.original_bounds)
                .unwrap_or(window.bounds)
        };

        // Only resize when the window does not already fit inside the virtual display.
        let needs_resize = !window_fits_in_display(window.bounds, live_display_rect);
        let target_frame = fit_frame_in_display(original_bounds, live_display_rect);
        let outcome = set_frame(window, target_frame, needs_resize)?;

        let mut reported_frame = target_frame;
        let mut resize_note: Option<String> = None;
        if let FrameApplyOutcome::PositionOnly { note: Some(note) } = outcome {
            // `AXPosition` succeeded but `AXSize` was rejected (common on Mac Catalyst apps
            // returning `-25204`). Verify the window's live bounds are on the virtual display
            // before recording the park lease so `restore()` remains reliable.
            let deadline = Instant::now() + PARK_VERIFY_TIMEOUT;
            let mut moved_bounds: Option<Rect> = None;
            loop {
                if let Some(live) = lookup_window(window.window_id) {
                    if rect_is_on_display(live.bounds, live_display_rect) {
                        moved_bounds = Some(live.bounds);
                        break;
                    }
                }
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            let Some(live_bounds) = moved_bounds else {
                return Err(HelperError::new(
                    "ax_failed",
                    format!("window did not move onto virtual display ({note})"),
                ));
            };
            reported_frame = live_bounds;
            resize_note = Some(note);
        } else if let Some(live) = lookup_window(window.window_id) {
            if rect_is_on_display(live.bounds, live_display_rect) {
                reported_frame = live.bounds;
            }
        }

        if let Ok(mut guard) = self.state.lock() {
            if !lease_scoped {
                if let Some(sess) = guard.sessions.get_mut(&target_session_id) {
                    sess.lease_created = false;
                }
            }
            guard
                .parked
                .entry(window.window_id)
                .and_modify(|entry| {
                    entry.session_id = target_session_id.clone();
                    if !lease_scoped {
                        entry.lease_scoped = false;
                    }
                })
                .or_insert(ParkedWindow {
                    window_id: window.window_id,
                    pid: window.pid,
                    session_id: target_session_id.clone(),
                    original_bounds,
                    lease_scoped,
                });
            in_flight.finish_locked(&mut guard);
        }

        let mut payload = json!({
            "ok": true,
            "sessionId": target_session_id,
            "displayId": display_id,
            "windowId": window.window_id,
            "frame": reported_frame,
            "originalBounds": original_bounds,
        });
        if let Some(note) = resize_note {
            if let Some(map) = payload.as_object_mut() {
                map.insert("resizeSkipped".into(), json!(true));
                map.insert("note".into(), json!(note));
            }
        }
        Ok(payload)
    }

    #[allow(clippy::too_many_arguments)]
    fn restore_entries_and_prune_sessions<L, S, P>(
        &self,
        entries: Vec<ParkedWindow>,
        virtual_ids: &HashSet<u32>,
        policy: SessionPrunePolicy,
        can_prune: &P,
        lookup_window: &L,
        set_frame: &S,
    ) -> (usize, usize)
    where
        L: Fn(u64) -> Option<WindowInfo>,
        S: Fn(&WindowInfo, Rect, bool) -> HelperResult<FrameApplyOutcome>,
        P: Fn() -> bool,
    {
        let physical = physical_display_bounds(virtual_ids);
        let mut candidate_sessions: HashSet<String> = HashSet::new();
        let mut restored_targets: Vec<(ParkedWindow, Rect)> = Vec::with_capacity(entries.len());
        let mut restored_count = 0usize;

        // Step 1: Move every restored window back to a physical display BEFORE dropping any
        // virtual display handle so apps return to their exact saved screen & frame.
        for entry in entries {
            candidate_sessions.insert(entry.session_id.clone());
            let safe_bounds = clamp_frame_to_displays(entry.original_bounds, &physical);
            if let Some(win) = lookup_window(entry.window_id) {
                if win.pid == entry.pid {
                    let needs_resize = (safe_bounds.w - win.bounds.w).abs() > 1.0
                        || (safe_bounds.h - win.bounds.h).abs() > 1.0;
                    if set_frame(&win, safe_bounds, needs_resize).is_ok() {
                        restored_count += 1;
                    }
                    restored_targets.push((entry, safe_bounds));
                }
            }
        }

        // Step 2: Tear down any virtual display session that is explicitly closed or eligible
        // under `policy`, skipping any session with parked windows or in-flight parks, and
        // aborting pruning if a newer lease epoch superseded this cleanup.
        let (dropped_handles, remaining_virtual_ids): (Vec<VirtualDisplaySession>, HashSet<u32>) = {
            let Ok(mut guard) = self.state.lock() else {
                return (restored_count, 0);
            };
            let occupied_sessions: HashSet<String> = guard
                .parked
                .values()
                .map(|p| p.session_id.clone())
                .collect();
            let is_busy = |sid: &str| {
                occupied_sessions.contains(sid)
                    || guard.parking_in_flight.get(sid).copied().unwrap_or(0) > 0
            };
            let to_close: Vec<String> = match policy {
                SessionPrunePolicy::Explicit(explicit) => explicit,
                SessionPrunePolicy::AllEmpty => {
                    if can_prune() {
                        guard
                            .sessions
                            .keys()
                            .filter(|sid| !is_busy(sid))
                            .cloned()
                            .collect()
                    } else {
                        Vec::new()
                    }
                }
                SessionPrunePolicy::LeaseOwned => {
                    if can_prune() {
                        guard
                            .sessions
                            .iter()
                            .filter(|(sid, sess)| sess.lease_created && !is_busy(sid))
                            .map(|(sid, _)| sid.clone())
                            .collect()
                    } else {
                        Vec::new()
                    }
                }
                SessionPrunePolicy::CandidatesOnly => {
                    if can_prune() {
                        candidate_sessions
                            .into_iter()
                            .filter(|sid| guard.sessions.contains_key(sid) && !is_busy(sid))
                            .collect()
                    } else {
                        Vec::new()
                    }
                }
            };
            let mut removed = Vec::with_capacity(to_close.len());
            for sid in to_close {
                if let Some(sess) = guard.sessions.remove(&sid) {
                    removed.push(sess);
                }
            }
            let remaining_ids: HashSet<u32> =
                guard.sessions.values().map(|s| s.display_id).collect();
            (removed, remaining_ids)
        };

        let closed_count = dropped_handles.len();
        let dropped_real_display = dropped_handles.iter().any(|s| s._handle.0.is_some());
        drop(dropped_handles);

        // Step 3: If a virtual display was torn down and WindowServer/Catalyst nudged a restored
        // window partially off the physical screen while the virtual display was still attached,
        // re-apply its physical-display frame once the display is gone (excluding any surviving
        // persistent virtual displays from the physical-monitor pool).
        if closed_count > 0 && !restored_targets.is_empty() {
            if dropped_real_display {
                std::thread::sleep(POST_DROP_SETTLE);
            }
            let live_physical = physical_display_bounds(&remaining_virtual_ids);
            let bounds_pool = if live_physical.is_empty() {
                &physical
            } else {
                &live_physical
            };
            for (entry, safe_bounds) in restored_targets {
                if let Some(live) = lookup_window(entry.window_id) {
                    if live.pid == entry.pid
                        && !rect_contained_in_any_display(live.bounds, bounds_pool)
                    {
                        let final_bounds = clamp_frame_to_displays(safe_bounds, bounds_pool);
                        let _ = set_frame(&live, final_bounds, false);
                    }
                }
            }
        }

        if dropped_real_display {
            prune_stale_colorsync_entries();
        }
        (restored_count, closed_count)
    }

    pub fn restore_window<L, S>(
        &self,
        window_id: u64,
        lookup_window: &L,
        set_frame: &S,
    ) -> HelperResult<bool>
    where
        L: Fn(u64) -> Option<WindowInfo>,
        S: Fn(&WindowInfo, Rect, bool) -> HelperResult<FrameApplyOutcome>,
    {
        let (parked, virtual_ids) = {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| HelperError::new("lock_failed", "virtual display mutex poisoned"))?;
            let virtual_ids: HashSet<u32> = guard.sessions.values().map(|s| s.display_id).collect();
            (guard.parked.remove(&window_id), virtual_ids)
        };

        let Some(entry) = parked else {
            return Ok(false);
        };
        let (restored, _) = self.restore_entries_and_prune_sessions(
            vec![entry],
            &virtual_ids,
            SessionPrunePolicy::CandidatesOnly,
            &|| true,
            lookup_window,
            set_frame,
        );
        Ok(restored > 0)
    }

    pub fn restore_lease_windows<L, S, P>(
        &self,
        lookup_window: &L,
        set_frame: &S,
        epoch_matches: &P,
    ) where
        L: Fn(u64) -> Option<WindowInfo>,
        S: Fn(&WindowInfo, Rect, bool) -> HelperResult<FrameApplyOutcome>,
        P: Fn() -> bool,
    {
        let (to_restore, virtual_ids, has_lease_sessions) = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            if !epoch_matches() {
                return;
            }
            let virtual_ids: HashSet<u32> = guard.sessions.values().map(|s| s.display_id).collect();
            let has_lease_sessions = guard.sessions.values().any(|s| s.lease_created);
            let lease_wids: Vec<u64> = guard
                .parked
                .values()
                .filter(|p| p.lease_scoped)
                .map(|p| p.window_id)
                .collect();
            let mut items = Vec::with_capacity(lease_wids.len());
            for wid in lease_wids {
                if let Some(p) = guard.parked.remove(&wid) {
                    items.push(p);
                }
            }
            (items, virtual_ids, has_lease_sessions)
        };

        if to_restore.is_empty() && !has_lease_sessions {
            return;
        }
        let _ = self.restore_entries_and_prune_sessions(
            to_restore,
            &virtual_ids,
            SessionPrunePolicy::LeaseOwned,
            epoch_matches,
            lookup_window,
            set_frame,
        );
    }

    pub fn restore_all_windows<L, S>(&self, lookup_window: &L, set_frame: &S) -> usize
    where
        L: Fn(u64) -> Option<WindowInfo>,
        S: Fn(&WindowInfo, Rect, bool) -> HelperResult<FrameApplyOutcome>,
    {
        let (to_restore, virtual_ids) = {
            let Ok(mut guard) = self.state.lock() else {
                return 0;
            };
            let virtual_ids: HashSet<u32> = guard.sessions.values().map(|s| s.display_id).collect();
            let items: Vec<ParkedWindow> = guard.parked.drain().map(|(_, p)| p).collect();
            (items, virtual_ids)
        };

        let (restored, _) = self.restore_entries_and_prune_sessions(
            to_restore,
            &virtual_ids,
            SessionPrunePolicy::AllEmpty,
            &|| true,
            lookup_window,
            set_frame,
        );
        restored
    }

    /// Best-effort non-blocking restore safe for panic hooks (never blocks on mutexes or joins threads).
    pub fn try_restore_all_windows_nonblocking<L, S>(&self, lookup_window: L, set_frame: S)
    where
        L: Fn(u64) -> Option<WindowInfo>,
        S: Fn(&WindowInfo, Rect, bool) -> HelperResult<FrameApplyOutcome>,
    {
        let Ok(mut guard) = self.state.try_lock() else {
            return;
        };
        let virtual_ids: HashSet<u32> = guard.sessions.values().map(|s| s.display_id).collect();
        let to_restore: Vec<ParkedWindow> = guard.parked.drain().map(|(_, p)| p).collect();
        let dropped_handles: Vec<VirtualDisplaySession> =
            guard.sessions.drain().map(|(_, s)| s).collect();
        drop(guard);

        let physical = physical_display_bounds(&virtual_ids);
        for entry in to_restore {
            let safe_bounds = clamp_frame_to_displays(entry.original_bounds, &physical);
            if let Some(win) = lookup_window(entry.window_id) {
                if win.pid == entry.pid {
                    let needs_resize = (safe_bounds.w - win.bounds.w).abs() > 1.0
                        || (safe_bounds.h - win.bounds.h).abs() > 1.0;
                    let _ = set_frame(&win, safe_bounds, needs_resize);
                }
            }
        }
        drop(dropped_handles);
    }

    pub fn close_session<L, S>(
        &self,
        session_id: Option<&str>,
        lookup_window: &L,
        set_frame: &S,
    ) -> HelperResult<Value>
    where
        L: Fn(u64) -> Option<WindowInfo>,
        S: Fn(&WindowInfo, Rect, bool) -> HelperResult<FrameApplyOutcome>,
    {
        let (target_ids, to_restore, virtual_ids) = {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| HelperError::new("lock_failed", "virtual display mutex poisoned"))?;
            let virtual_ids: HashSet<u32> = guard.sessions.values().map(|s| s.display_id).collect();
            let target_ids: Vec<String> = if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
                if guard.sessions.contains_key(sid) {
                    vec![sid.to_owned()]
                } else {
                    Vec::new()
                }
            } else {
                guard.sessions.keys().cloned().collect()
            };
            let target_set: HashSet<&str> = target_ids.iter().map(String::as_str).collect();
            let wids: Vec<u64> = guard
                .parked
                .values()
                .filter(|p| target_set.contains(p.session_id.as_str()))
                .map(|p| p.window_id)
                .collect();
            let mut items = Vec::with_capacity(wids.len());
            for wid in wids {
                if let Some(p) = guard.parked.remove(&wid) {
                    items.push(p);
                }
            }
            (target_ids, items, virtual_ids)
        };

        let (restored_count, closed) = self.restore_entries_and_prune_sessions(
            to_restore,
            &virtual_ids,
            SessionPrunePolicy::Explicit(target_ids),
            &|| true,
            lookup_window,
            set_frame,
        );

        Ok(json!({
            "ok": true,
            "closedSessions": closed,
            "restoredWindows": restored_count,
        }))
    }

    pub fn shutdown<L, S>(&self, lookup_window: L, set_frame: S)
    where
        L: Fn(u64) -> Option<WindowInfo>,
        S: Fn(&WindowInfo, Rect, bool) -> HelperResult<FrameApplyOutcome>,
    {
        let _ = self.close_session(None, &lookup_window, &set_frame);
    }
}

impl Drop for VirtualDisplayManager {
    fn drop(&mut self) {
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        let had_sessions = !guard.sessions.is_empty();
        // Best-effort clear; normal shutdown restores via Backend::shutdown with AX handles first.
        guard.parked.clear();
        guard.sessions.clear();
        drop(guard);
        if had_sessions {
            prune_stale_colorsync_entries();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_frame_to_displays_keeps_window_on_physical_screen() {
        let phys = vec![Rect {
            x: 0.0,
            y: 0.0,
            w: 1440.0,
            h: 900.0,
        }];
        let stranded = Rect {
            x: 3200.0,
            y: 200.0,
            w: 800.0,
            h: 600.0,
        };
        let restored = clamp_frame_to_displays(stranded, &phys);
        assert!(restored.x >= 0.0 && restored.x + restored.w <= 1440.0);
        assert!(restored.y >= 0.0 && restored.y + restored.h <= 900.0);
    }

    #[test]
    fn blocked_targets_cannot_be_parked_on_virtual_display() {
        let blocked = WindowInfo {
            window_id: 99,
            pid: 99999,
            app: "1Password".into(),
            bundle_id: Some("com.1password.1password".into()),
            title: "Vault".into(),
            bounds: Rect {
                x: 100.0,
                y: 100.0,
                w: 800.0,
                h: 600.0,
            },
            scale: 2.0,
            frontmost: false,
            on_current_space: true,
            minimized: false,
            elevated: false,
        };
        assert!(is_blocked_park_target(&blocked));

        let mgr = VirtualDisplayManager::default();
        let res = mgr.park_window(
            None,
            &blocked,
            &|_| Some(blocked.clone()),
            &|_, _, _| Ok(FrameApplyOutcome::Applied),
            true,
        );
        assert!(res.is_err());
    }

    fn insert_test_session_with_origin(
        mgr: &VirtualDisplayManager,
        id: &str,
        bounds: Rect,
        lease_created: bool,
        display_id: u32,
    ) {
        let mut guard = mgr.state.lock().expect("lock");
        let slot = guard.sessions.len() as u32;
        guard.sessions.insert(
            id.to_owned(),
            VirtualDisplaySession {
                id: id.to_owned(),
                slot,
                display_id,
                width: bounds.w as u32,
                height: bounds.h as u32,
                bounds,
                lease_created,
                _handle: VirtualDisplayHandle(None),
            },
        );
    }

    fn insert_test_session(mgr: &VirtualDisplayManager, id: &str, bounds: Rect) {
        insert_test_session_with_origin(mgr, id, bounds, false, 0);
    }

    fn sample_window(bounds: Rect) -> WindowInfo {
        WindowInfo {
            window_id: 113850,
            pid: 4242,
            app: "WhatsApp".into(),
            bundle_id: Some("net.whatsapp.WhatsApp".into()),
            title: "WhatsApp".into(),
            bounds,
            scale: 2.0,
            frontmost: false,
            on_current_space: true,
            minimized: false,
            elevated: false,
        }
    }

    #[test]
    fn park_skips_resize_when_window_already_fits_and_records_lease() {
        let mgr = VirtualDisplayManager::default();
        let vd_bounds = Rect {
            x: 1800.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        insert_test_session(&mgr, "wa-send", vd_bounds);
        let orig = Rect {
            x: 100.0,
            y: 80.0,
            w: 1100.0,
            h: 820.0,
        };
        let win = sample_window(orig);
        let saw_resize = std::cell::Cell::new(true);
        let moved_bounds = std::cell::Cell::new(orig);
        let res = mgr
            .park_window(
                Some("wa-send"),
                &win,
                &|wid| {
                    (wid == win.window_id).then(|| WindowInfo {
                        bounds: moved_bounds.get(),
                        ..win.clone()
                    })
                },
                &|_w, frame, resize| {
                    saw_resize.set(resize);
                    moved_bounds.set(frame);
                    Ok(FrameApplyOutcome::PositionOnly { note: None })
                },
                false,
            )
            .expect("park should succeed");
        assert!(
            !saw_resize.get(),
            "should not resize window that already fits"
        );
        assert_eq!(res["ok"], json!(true));
        assert!(mgr.is_window_parked(win.window_id));

        let restored = mgr
            .restore_window(
                win.window_id,
                &|wid| {
                    (wid == win.window_id).then(|| WindowInfo {
                        bounds: moved_bounds.get(),
                        ..win.clone()
                    })
                },
                &|_w, _frame, _resize| Ok(FrameApplyOutcome::PositionOnly { note: None }),
            )
            .expect("restore");
        assert!(restored);
        assert!(!mgr.is_window_parked(win.window_id));
    }

    #[test]
    fn park_succeeds_and_records_lease_when_catalyst_rejects_resize_after_pos_moved() {
        let mgr = VirtualDisplayManager::default();
        let vd_bounds = Rect {
            x: 1800.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        insert_test_session(&mgr, "wa-send", vd_bounds);
        // Oversized Catalyst window taller than virtual display triggers resize attempt.
        let orig = Rect {
            x: 100.0,
            y: 50.0,
            w: 1400.0,
            h: 1120.0,
        };
        let win = sample_window(orig);
        let moved = Rect {
            x: 1876.0,
            y: 0.0,
            w: 1400.0,
            h: 1120.0,
        };
        let res = mgr
            .park_window(
                Some("wa-send"),
                &win,
                &|wid| {
                    (wid == win.window_id).then(|| WindowInfo {
                        bounds: moved,
                        ..win.clone()
                    })
                },
                &|_w, _frame, resize| {
                    assert!(resize, "oversized window should attempt resize");
                    Ok(FrameApplyOutcome::PositionOnly {
                        note: Some(
                            "position set (pos=0), resize rejected by app (size=-25204)".into(),
                        ),
                    })
                },
                false,
            )
            .expect("park should succeed when pos=0 moved onto virtual display");
        assert_eq!(res["ok"], json!(true));
        assert_eq!(res["resizeSkipped"], json!(true));
        assert!(mgr.is_window_parked(win.window_id));

        let restored = mgr
            .restore_window(
                win.window_id,
                &|wid| (wid == win.window_id).then(|| win.clone()),
                &|_w, _frame, _resize| Ok(FrameApplyOutcome::PositionOnly { note: None }),
            )
            .expect("restore");
        assert!(restored);
    }

    #[test]
    fn park_fails_without_recording_lease_when_resize_rejected_and_window_did_not_move() {
        let mgr = VirtualDisplayManager::default();
        let vd_bounds = Rect {
            x: 1800.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        insert_test_session(&mgr, "wa-send", vd_bounds);
        let orig = Rect {
            x: 100.0,
            y: 50.0,
            w: 1400.0,
            h: 1120.0,
        };
        let win = sample_window(orig);
        let res = mgr.park_window(
            Some("wa-send"),
            &win,
            &|wid| (wid == win.window_id).then(|| win.clone()),
            &|_w, _frame, _resize| {
                Ok(FrameApplyOutcome::PositionOnly {
                    note: Some("position set (pos=0), resize rejected by app (size=-25204)".into()),
                })
            },
            false,
        );
        assert!(res.is_err());
        assert!(!mgr.is_window_parked(win.window_id));
    }

    #[test]
    fn lease_end_restores_parked_windows_tears_down_empty_display_and_heals_offscreen_drift() {
        let mgr = VirtualDisplayManager::default();
        let vd_bounds = Rect {
            x: 1800.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        insert_test_session_with_origin(&mgr, "default", vd_bounds, true, 0);

        let orig = Rect {
            x: 32.0,
            y: 80.0,
            w: 1200.0,
            h: 800.0,
        };
        let win = sample_window(orig);
        let live_bounds = std::cell::Cell::new(orig);
        let set_calls = std::cell::RefCell::new(Vec::new());

        mgr.park_window(
            Some("default"),
            &win,
            &|wid| {
                (wid == win.window_id).then(|| WindowInfo {
                    bounds: live_bounds.get(),
                    ..win.clone()
                })
            },
            &|_w, frame, _resize| {
                live_bounds.set(frame);
                Ok(FrameApplyOutcome::Applied)
            },
            true,
        )
        .expect("lease-scoped park should succeed");
        assert!(mgr.is_window_parked(win.window_id));
        assert_eq!(
            mgr.list_sessions()["sessions"].as_array().map(Vec::len),
            Some(1)
        );

        // Simulate Catalyst jumping to X = -626 on first pre-drop restore; post-drop safety net
        // must detect the off-screen bounds and re-apply the physical frame.
        mgr.restore_lease_windows(
            &|wid| {
                (wid == win.window_id).then(|| WindowInfo {
                    bounds: live_bounds.get(),
                    ..win.clone()
                })
            },
            &|_w, frame, _resize| {
                let mut calls = set_calls.borrow_mut();
                calls.push(frame);
                if calls.len() == 1 {
                    live_bounds.set(Rect {
                        x: -626.0,
                        y: frame.y,
                        w: frame.w,
                        h: frame.h,
                    });
                } else {
                    live_bounds.set(frame);
                }
                Ok(FrameApplyOutcome::Applied)
            },
            &|| true,
        );

        assert!(!mgr.is_window_parked(win.window_id));
        assert_eq!(
            mgr.list_sessions()["sessions"].as_array().map(Vec::len),
            Some(0),
            "empty virtual display session must be torn down after lease-scoped windows restore"
        );
        assert_eq!(
            set_calls.borrow().len(),
            2,
            "post-drop verification must re-apply physical frame when Catalyst drifted off-left"
        );
        assert!(live_bounds.get().x >= 0.0);
    }

    #[test]
    fn persistent_park_survives_lease_end_while_single_restore_tears_down_empty_session() {
        let mgr = VirtualDisplayManager::default();
        let vd_bounds = Rect {
            x: 1800.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        insert_test_session(&mgr, "persist-desk", vd_bounds);
        let orig = Rect {
            x: 100.0,
            y: 80.0,
            w: 1000.0,
            h: 700.0,
        };
        let win = sample_window(orig);
        let live_bounds = std::cell::Cell::new(orig);

        mgr.park_window(
            Some("persist-desk"),
            &win,
            &|wid| {
                (wid == win.window_id).then(|| WindowInfo {
                    bounds: live_bounds.get(),
                    ..win.clone()
                })
            },
            &|_w, frame, _resize| {
                live_bounds.set(frame);
                Ok(FrameApplyOutcome::Applied)
            },
            false,
        )
        .expect("explicit persist park should succeed");

        mgr.restore_lease_windows(
            &|wid| {
                (wid == win.window_id).then(|| WindowInfo {
                    bounds: live_bounds.get(),
                    ..win.clone()
                })
            },
            &|_w, frame, _resize| {
                live_bounds.set(frame);
                Ok(FrameApplyOutcome::Applied)
            },
            &|| true,
        );
        assert!(
            mgr.is_window_parked(win.window_id),
            "explicit persist:true park must survive lease end"
        );
        assert_eq!(
            mgr.list_sessions()["sessions"].as_array().map(Vec::len),
            Some(1)
        );

        let restored = mgr
            .restore_window(
                win.window_id,
                &|wid| {
                    (wid == win.window_id).then(|| WindowInfo {
                        bounds: live_bounds.get(),
                        ..win.clone()
                    })
                },
                &|_w, frame, _resize| {
                    live_bounds.set(frame);
                    Ok(FrameApplyOutcome::Applied)
                },
            )
            .expect("restore_window");
        assert!(restored);
        assert_eq!(
            mgr.list_sessions()["sessions"].as_array().map(Vec::len),
            Some(0),
            "restoring the last window on a virtual display must tear down the empty session"
        );
    }

    #[test]
    fn lease_end_preserves_explicit_empty_sessions_in_flight_parks_and_newer_epochs() {
        let mgr = VirtualDisplayManager::default();
        let vd_bounds = Rect {
            x: 1800.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        // Explicit `isolated create` empty persistent session (`lease_created = false`).
        insert_test_session_with_origin(&mgr, "explicit-empty", vd_bounds, false, 9901);
        // Lease-created session currently undergoing an in-flight park.
        insert_test_session_with_origin(&mgr, "in-flight-lease", vd_bounds, true, 9902);
        // Lease-created session with a parked window whose lease epoch changes mid-restore.
        insert_test_session_with_origin(&mgr, "epoch-raced", vd_bounds, true, 9903);

        let in_flight = InFlightParkGuard::enter(&mgr, "in-flight-lease".into())
            .expect("in-flight guard enter");

        let orig = Rect {
            x: 80.0,
            y: 60.0,
            w: 900.0,
            h: 700.0,
        };
        let win = sample_window(orig);
        let live_bounds = std::cell::Cell::new(orig);
        mgr.park_window(
            Some("epoch-raced"),
            &win,
            &|wid| {
                (wid == win.window_id).then(|| WindowInfo {
                    bounds: live_bounds.get(),
                    ..win.clone()
                })
            },
            &|_w, frame, _resize| {
                live_bounds.set(frame);
                Ok(FrameApplyOutcome::Applied)
            },
            true,
        )
        .expect("park into epoch-raced");

        // 1. If a newer lease epoch already started before Step 0, restore_lease_windows is a no-op.
        mgr.restore_lease_windows(
            &|wid| {
                (wid == win.window_id).then(|| WindowInfo {
                    bounds: live_bounds.get(),
                    ..win.clone()
                })
            },
            &|_w, frame, _resize| {
                live_bounds.set(frame);
                Ok(FrameApplyOutcome::Applied)
            },
            &|| false,
        );
        assert!(mgr.is_window_parked(win.window_id));
        assert_eq!(
            mgr.list_sessions()["sessions"].as_array().map(Vec::len),
            Some(3)
        );

        // 2. If epoch flips DURING Step 1 (after window restore, before Step 2 pruning),
        //    no session is pruned in Step 2.
        let epoch_still_valid = std::cell::Cell::new(true);
        mgr.restore_lease_windows(
            &|wid| {
                (wid == win.window_id).then(|| WindowInfo {
                    bounds: live_bounds.get(),
                    ..win.clone()
                })
            },
            &|_w, frame, _resize| {
                live_bounds.set(frame);
                epoch_still_valid.set(false);
                Ok(FrameApplyOutcome::Applied)
            },
            &|| epoch_still_valid.get(),
        );
        assert_eq!(
            mgr.list_sessions()["sessions"].as_array().map(Vec::len),
            Some(3),
            "stale epoch at Step 2 must not close sessions"
        );

        // 3. On a clean matching epoch: `epoch-raced` (empty lease-created) IS closed, while
        //    `explicit-empty` (`lease_created = false`) AND `in-flight-lease` (park in flight)
        //    BOTH survive!
        mgr.restore_lease_windows(
            &|_| None,
            &|_, _, _| Ok(FrameApplyOutcome::Applied),
            &|| true,
        );
        let remaining: Vec<String> = mgr.list_sessions()["sessions"]
            .as_array()
            .expect("sessions array")
            .iter()
            .filter_map(|s| s["sessionId"].as_str().map(str::to_owned))
            .collect();
        assert!(remaining.contains(&"explicit-empty".to_owned()));
        assert!(remaining.contains(&"in-flight-lease".to_owned()));
        assert!(!remaining.contains(&"epoch-raced".to_owned()));

        // 4. Once the in-flight park guard drops without inserting a parked window, the next
        //    lease_end cleans up `in-flight-lease` while still preserving `explicit-empty`.
        drop(in_flight);
        mgr.restore_lease_windows(
            &|_| None,
            &|_, _, _| Ok(FrameApplyOutcome::Applied),
            &|| true,
        );
        let final_sessions: Vec<String> = mgr.list_sessions()["sessions"]
            .as_array()
            .expect("sessions array")
            .iter()
            .filter_map(|s| s["sessionId"].as_str().map(str::to_owned))
            .collect();
        assert_eq!(final_sessions, vec!["explicit-empty".to_owned()]);
    }
}
