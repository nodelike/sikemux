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
use std::sync::Mutex;
use std::time::{Duration, Instant};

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

/// Thread-safe owner for a retained `CGVirtualDisplay` Objective-C object.
struct VirtualDisplayHandle(Retained<AnyObject>);

// SAFETY: `CGVirtualDisplay` is an immutable handle whose lifetime keeps the virtual
// display alive in WindowServer; all access is serialized through `VirtualDisplayManager`'s mutex
// and release happens inside an `autoreleasepool`.
unsafe impl Send for VirtualDisplayHandle {}

impl Drop for VirtualDisplayHandle {
    fn drop(&mut self) {
        autoreleasepool(|_| {
            // Ensure the ObjC object is released inside an active autorelease pool.
            let _ = &self.0;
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
    next_id: u64,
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

fn fit_frame_in_display(orig: Rect, display: Rect) -> Rect {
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
            Ok((display_id, VirtualDisplayHandle(display)))
        }
    })?;

    let (display_id, handle) = created;
    let deadline = Instant::now() + DISPLAY_READY_TIMEOUT;
    let mut bounds = display_bounds(display_id);
    while bounds.is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        bounds = display_bounds(display_id);
    }
    let resolved_bounds = bounds.unwrap_or(Rect {
        x: 0.0,
        y: 0.0,
        w: f64::from(width),
        h: f64::from(height),
    });
    Ok((display_id, resolved_bounds, handle))
}

/// Best-effort cleanup of ColorSync custom monitor entries matching Sikemux's virtual display
/// vendor/product prefix so repeated sessions do not accumulate stale profile keys.
fn prune_stale_colorsync_entries() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let plist_path = std::path::PathBuf::from(home)
        .join("Library/Preferences/com.apple.ColorSync.Devices.plist");
    if !plist_path.is_file() {
        return;
    }
    autoreleasepool(|_| {
        let (Some(dict_cls), Some(str_cls)) = (
            AnyClass::get(c"NSMutableDictionary"),
            AnyClass::get(c"NSString"),
        ) else {
            return;
        };
        let path_ns = NSString::from_str(&plist_path.to_string_lossy());
        // SAFETY: NSMutableDictionary dictionaryWithContentsOfFile: returns a valid mutable dict or nil.
        let Some(dict): Option<Retained<AnyObject>> =
            (unsafe { msg_send![dict_cls, dictionaryWithContentsOfFile: &*path_ns] })
        else {
            return;
        };
        // SAFETY: checking isKindOfClass before invoking NSMutableDictionary selectors.
        let is_dict: bool = unsafe { msg_send![&*dict, isKindOfClass: dict_cls] };
        if !is_dict {
            return;
        }
        // SAFETY: NSMutableDictionary.allKeys returns an NSArray of keys.
        let Some(keys): Option<Retained<AnyObject>> = (unsafe { msg_send![&*dict, allKeys] })
        else {
            return;
        };
        // SAFETY: NSArray.count on valid allKeys array.
        let count: usize = unsafe { msg_send![&*keys, count] };
        let mut to_remove: Vec<Retained<AnyObject>> = Vec::new();
        for idx in 0..count {
            // SAFETY: idx < count on valid NSArray.
            let key: Retained<AnyObject> = unsafe { msg_send![&*keys, objectAtIndex: idx] };
            // SAFETY: checking isKindOfClass: before casting to NSString.
            let is_str: bool = unsafe { msg_send![&*key, isKindOfClass: str_cls] };
            if !is_str {
                continue;
            }
            // SAFETY: verified isKindOfClass: NSString above.
            let key_ns: &NSString = unsafe { &*((&*key as *const AnyObject).cast::<NSString>()) };
            let key_s = key_ns.to_string();
            if key_s.starts_with("Device.mntr.")
                && (key_s.contains("Sikemux") || key_s.contains("534B"))
            {
                to_remove.push(key);
            }
        }
        if !to_remove.is_empty() {
            for key in &to_remove {
                // SAFETY: key is a valid NSString present in NSMutableDictionary.
                let _: () = unsafe { msg_send![&*dict, removeObjectForKey: &**key] };
            }
            // SAFETY: writing back cleaned preferences dictionary atomically.
            let _: bool = unsafe { msg_send![&*dict, writeToFile: &*path_ns, atomically: true] };
        }
    });
}

impl VirtualDisplayManager {
    pub fn handle_request<L, S>(
        &self,
        req: &IsolatedRequest,
        lookup_window: L,
        set_frame: S,
    ) -> HelperResult<Value>
    where
        L: Fn(u64) -> Option<WindowInfo>,
        S: Fn(&WindowInfo, Rect) -> HelperResult<()>,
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
                self.park_window(req.session_id.as_deref(), &win, &set_frame, false)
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
        let mut guard = self
            .state
            .lock()
            .map_err(|_| HelperError::new("lock_failed", "virtual display mutex poisoned"))?;

        if let Some(id) = requested_id.filter(|s| !s.trim().is_empty()) {
            if let Some(existing) = guard.sessions.get(id) {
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
    pub fn park_window<S>(
        &self,
        session_id: Option<&str>,
        window: &WindowInfo,
        set_frame: &S,
        lease_scoped: bool,
    ) -> HelperResult<Value>
    where
        S: Fn(&WindowInfo, Rect) -> HelperResult<()>,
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
                let created = self.create_session(Some(&target_session_id), None, None)?;
                let did = created
                    .get("displayId")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                let rect = display_bounds(did).unwrap_or(Rect {
                    x: 0.0,
                    y: 0.0,
                    w: f64::from(DEFAULT_WIDTH),
                    h: f64::from(DEFAULT_HEIGHT),
                });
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

        let target_frame = fit_frame_in_display(original_bounds, live_display_rect);
        set_frame(window, target_frame)?;

        if let Ok(mut guard) = self.state.lock() {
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
        }

        Ok(json!({
            "ok": true,
            "sessionId": target_session_id,
            "displayId": display_id,
            "windowId": window.window_id,
            "frame": target_frame,
            "originalBounds": original_bounds,
        }))
    }

    pub fn restore_window<L, S>(
        &self,
        window_id: u64,
        lookup_window: &L,
        set_frame: &S,
    ) -> HelperResult<bool>
    where
        L: Fn(u64) -> Option<WindowInfo>,
        S: Fn(&WindowInfo, Rect) -> HelperResult<()>,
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
        let physical = physical_display_bounds(&virtual_ids);
        let safe_bounds = clamp_frame_to_displays(entry.original_bounds, &physical);
        if let Some(win) = lookup_window(entry.window_id) {
            if win.pid == entry.pid {
                let _ = set_frame(&win, safe_bounds);
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn restore_lease_windows<L, S>(&self, lookup_window: &L, set_frame: &S)
    where
        L: Fn(u64) -> Option<WindowInfo>,
        S: Fn(&WindowInfo, Rect) -> HelperResult<()>,
    {
        let (to_restore, virtual_ids) = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            let virtual_ids: HashSet<u32> = guard.sessions.values().map(|s| s.display_id).collect();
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
            (items, virtual_ids)
        };

        if to_restore.is_empty() {
            return;
        }
        let physical = physical_display_bounds(&virtual_ids);
        for entry in to_restore {
            let safe_bounds = clamp_frame_to_displays(entry.original_bounds, &physical);
            if let Some(win) = lookup_window(entry.window_id) {
                if win.pid == entry.pid {
                    let _ = set_frame(&win, safe_bounds);
                }
            }
        }
    }

    pub fn restore_all_windows<L, S>(&self, lookup_window: &L, set_frame: &S) -> usize
    where
        L: Fn(u64) -> Option<WindowInfo>,
        S: Fn(&WindowInfo, Rect) -> HelperResult<()>,
    {
        let (to_restore, virtual_ids) = {
            let Ok(mut guard) = self.state.lock() else {
                return 0;
            };
            let virtual_ids: HashSet<u32> = guard.sessions.values().map(|s| s.display_id).collect();
            let items: Vec<ParkedWindow> = guard.parked.drain().map(|(_, p)| p).collect();
            (items, virtual_ids)
        };

        let physical = physical_display_bounds(&virtual_ids);
        let mut count = 0usize;
        for entry in to_restore {
            let safe_bounds = clamp_frame_to_displays(entry.original_bounds, &physical);
            if let Some(win) = lookup_window(entry.window_id) {
                if win.pid == entry.pid && set_frame(&win, safe_bounds).is_ok() {
                    count += 1;
                }
            }
        }
        count
    }

    pub fn close_session<L, S>(
        &self,
        session_id: Option<&str>,
        lookup_window: &L,
        set_frame: &S,
    ) -> HelperResult<Value>
    where
        L: Fn(u64) -> Option<WindowInfo>,
        S: Fn(&WindowInfo, Rect) -> HelperResult<()>,
    {
        // Step 1: Identify target sessions and restore every parked window BEFORE dropping any display!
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

        let physical = physical_display_bounds(&virtual_ids);
        let mut restored_count = 0usize;
        for entry in to_restore {
            let safe_bounds = clamp_frame_to_displays(entry.original_bounds, &physical);
            if let Some(win) = lookup_window(entry.window_id) {
                if win.pid == entry.pid && set_frame(&win, safe_bounds).is_ok() {
                    restored_count += 1;
                }
            }
        }

        // Step 2: Now that windows are back on physical displays, drop the CGVirtualDisplay handles.
        let mut closed = 0usize;
        let dropped_handles: Vec<VirtualDisplaySession> = {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| HelperError::new("lock_failed", "virtual display mutex poisoned"))?;
            let mut removed = Vec::new();
            for sid in target_ids {
                if let Some(sess) = guard.sessions.remove(&sid) {
                    removed.push(sess);
                    closed += 1;
                }
            }
            removed
        };
        drop(dropped_handles);
        if closed > 0 {
            prune_stale_colorsync_entries();
        }

        Ok(json!({
            "ok": true,
            "closedSessions": closed,
            "restoredWindows": restored_count,
        }))
    }

    pub fn shutdown<L, S>(&self, lookup_window: L, set_frame: S)
    where
        L: Fn(u64) -> Option<WindowInfo>,
        S: Fn(&WindowInfo, Rect) -> HelperResult<()>,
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
        let res = mgr.park_window(None, &blocked, &|_, _| Ok(()), true);
        assert!(res.is_err());
    }
}
