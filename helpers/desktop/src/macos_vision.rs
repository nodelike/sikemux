//! Built-in Apple Vision OCR (`Vision.framework` via `dlopen` + `objc2`, +0 B DMG)
//! and hardened macOS window capture (SingleFlight + cross-process `flock` lease,
//! `SLSHWCaptureWindowList` fast path -> `SCScreenshotManager` fallback with
//! `SCContentFilter(display:excludingWindows:)` HUD exclusion, 1536px long-edge cap,
//! and pre-encode raw BGRA/RGBA pixel hashing).

use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void, CString};
use std::os::unix::ffi::OsStrExt;
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use block2::RcBlock;
use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, TCFType};
use image::{DynamicImage, GenericImageView, RgbaImage};
use objc2::msg_send;
use objc2::rc::{autoreleasepool, Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSArray, NSDictionary, NSRect, NSString};
use sha2::{Digest, Sha256};

use crate::protocol::{HelperError, HelperResult, OcrObservation, Rect, WindowInfo};
use crate::state::{AbortSignal, AbortToken};

pub const DEFAULT_CAPTURE_MAX_DIM: u32 = 1536;
const CAPTURE_WAIT: Duration = Duration::from_secs(10);
const FLOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_ENCODED_CACHE_ENTRIES: usize = 16;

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
    fn CGImageGetWidth(image: *const CGImage) -> usize;
    fn CGImageGetHeight(image: *const CGImage) -> usize;
    fn CGImageGetTypeID() -> usize;
    fn CGImageRelease(image: *const CGImage);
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
    fn CGBitmapContextCreateImage(ctx: *mut c_void) -> *const CGImage;
    fn CGContextDrawImage(ctx: *mut c_void, rect: CGRect, image: *const CGImage);
    fn CGContextRelease(ctx: *mut c_void);
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFRetain(cf: *const c_void) -> *const c_void;
}

type SlsMainConnectionIdFn = unsafe extern "C" fn() -> u32;
type SlsHwCaptureWindowListFn = unsafe extern "C" fn(u32, *const u32, u32, u32) -> CFArrayRef;

struct SkyLightCapture {
    main_cid: Option<SlsMainConnectionIdFn>,
    hw_capture: Option<SlsHwCaptureWindowListFn>,
}

fn skylight_capture() -> &'static SkyLightCapture {
    static SYMS: OnceLock<SkyLightCapture> = OnceLock::new();
    SYMS.get_or_init(|| {
        let path = c"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight";
        // SAFETY: dlopen of Apple SkyLight system framework by absolute path.
        let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY) };
        if handle.is_null() {
            return SkyLightCapture {
                main_cid: None,
                hw_capture: None,
            };
        }
        let lookup = |sym: *const c_char| -> *mut c_void {
            // SAFETY: handle is non-null from dlopen and sym is static NUL-terminated.
            unsafe { libc::dlsym(handle, sym) }
        };
        let cid_ptr = lookup(c"SLSMainConnectionID".as_ptr());
        let cap_ptr = lookup(c"SLSHWCaptureWindowList".as_ptr());
        SkyLightCapture {
            main_cid: (!cid_ptr.is_null()).then(|| {
                // SAFETY: symbol matches SLSMainConnectionID signature.
                unsafe { std::mem::transmute::<*mut c_void, SlsMainConnectionIdFn>(cid_ptr) }
            }),
            hw_capture: (!cap_ptr.is_null()).then(|| {
                // SAFETY: symbol matches SLSHWCaptureWindowList signature.
                unsafe { std::mem::transmute::<*mut c_void, SlsHwCaptureWindowListFn>(cap_ptr) }
            }),
        }
    })
}

/// Owned `CGImageRef` released via `CGImageRelease` on drop.
pub struct OwnedCgImage(*const CGImage);

// SAFETY: Immutable CoreGraphics `CGImageRef` objects are thread-safe.
unsafe impl Send for OwnedCgImage {}
// SAFETY: Immutable CoreGraphics `CGImageRef` objects are thread-safe.
unsafe impl Sync for OwnedCgImage {}

impl OwnedCgImage {
    fn retain(ptr: *const CGImage) -> Option<Self> {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: ptr is a live CGImageRef; CFRetain balances CGImageRelease in Drop.
        let retained = unsafe { CFRetain(ptr.cast()) };
        if retained.is_null() {
            None
        } else {
            Some(Self(retained.cast()))
        }
    }

    pub fn as_ptr(&self) -> *const CGImage {
        self.0
    }
}

impl Drop for OwnedCgImage {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: balances retain/create ownership.
            unsafe { CGImageRelease(self.0) };
        }
    }
}

/// Dynamically loads Apple's built-in `Vision.framework` (+0 B DMG).
pub fn vision_loaded() -> bool {
    static LOADED: OnceLock<bool> = OnceLock::new();
    *LOADED.get_or_init(|| {
        let path = c"/System/Library/Frameworks/Vision.framework/Vision";
        // SAFETY: dlopen of Apple's system Vision.framework by absolute path.
        let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY) };
        if handle.is_null() {
            return false;
        }
        autoreleasepool(|_| {
            AnyClass::get(c"VNImageRequestHandler").is_some()
                && AnyClass::get(c"VNRecognizeTextRequest").is_some()
                && AnyClass::get(c"VNRecognizedTextObservation").is_some()
                && AnyClass::get(c"VNRecognizedText").is_some()
        })
    })
}

/// Dynamically loads Apple's `ScreenCaptureKit.framework` (+0 B DMG).
pub fn sck_loaded() -> bool {
    static LOADED: OnceLock<bool> = OnceLock::new();
    *LOADED.get_or_init(|| {
        let path = c"/System/Library/Frameworks/ScreenCaptureKit.framework/ScreenCaptureKit";
        // SAFETY: dlopen of Apple's system ScreenCaptureKit framework by absolute path.
        let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY) };
        !handle.is_null() && AnyClass::get(c"SCScreenshotManager").is_some()
    })
}

/// Converts a `DynamicImage` (e.g., cropped region) into an owned `CGImage` for Vision OCR.
pub fn dynamic_image_to_cgimage(img: &DynamicImage) -> HelperResult<OwnedCgImage> {
    const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;
    let rgba = img.to_rgba8();
    let width = rgba.width() as usize;
    let height = rgba.height() as usize;
    if width == 0 || height == 0 {
        return Err(HelperError::new(
            "ocr_failed",
            "cannot run OCR on a zero-sized image",
        ));
    }
    let bytes_per_row = width
        .checked_mul(4)
        .ok_or_else(|| HelperError::new("ocr_failed", "image stride overflow"))?;
    let mut buf = rgba.into_raw();
    // SAFETY: creating temporary RGB bitmap context backed by `buf` to snapshot a CGImage.
    let cg = unsafe {
        let space = CGColorSpaceCreateDeviceRGB();
        if space.is_null() {
            return Err(HelperError::new(
                "ocr_failed",
                "CGColorSpaceCreateDeviceRGB failed",
            ));
        }
        let ctx = CGBitmapContextCreate(
            buf.as_mut_ptr().cast(),
            width,
            height,
            8,
            bytes_per_row,
            space,
            K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST,
        );
        CGColorSpaceRelease(space);
        if ctx.is_null() {
            return Err(HelperError::new(
                "ocr_failed",
                "CGBitmapContextCreate failed",
            ));
        }
        let image = CGBitmapContextCreateImage(ctx);
        CGContextRelease(ctx);
        image
    };
    if cg.is_null() {
        return Err(HelperError::new(
            "ocr_failed",
            "CGBitmapContextCreateImage returned null",
        ));
    }
    Ok(OwnedCgImage(cg))
}

/// Runs Apple Vision `VNRecognizeTextRequest` in-process on `cg_image` inside an
/// `autoreleasepool`, returning observations with both top-left normalized window
/// coordinates (`normBounds`) and absolute screen coordinates (`bounds`).
pub fn recognize_text_from_cgimage(
    cg_image: *const CGImage,
    window_bounds: Rect,
    crop: Option<Rect>,
    min_confidence: f32,
    accurate: bool,
) -> HelperResult<Vec<OcrObservation>> {
    if cg_image.is_null() {
        return Err(HelperError::new(
            "ocr_failed",
            "cannot run Vision OCR on null CGImage",
        ));
    }
    if !vision_loaded() {
        return Err(HelperError::unsupported(
            "Apple Vision framework is unavailable on this macOS host.",
        ));
    }

    let min_conf = min_confidence.clamp(0.0, 1.0);
    let region_bounds = match crop {
        Some(c) if c.is_valid() => Rect {
            x: window_bounds.x + c.x,
            y: window_bounds.y + c.y,
            w: c.w,
            h: c.h,
        },
        _ => window_bounds,
    };

    autoreleasepool(|_| {
        let (
            Some(handler_cls),
            Some(req_cls),
            Some(obs_cls),
            Some(text_cls),
            Some(arr_cls),
            Some(str_cls),
        ) = (
            AnyClass::get(c"VNImageRequestHandler"),
            AnyClass::get(c"VNRecognizeTextRequest"),
            AnyClass::get(c"VNRecognizedTextObservation"),
            AnyClass::get(c"VNRecognizedText"),
            AnyClass::get(c"NSArray"),
            AnyClass::get(c"NSString"),
        )
        else {
            return Err(HelperError::unsupported(
                "Apple Vision OCR classes are unavailable on this macOS version.",
            ));
        };

        // SAFETY: All Vision Objective-C selectors and type encodings verified against macOS SDK:
        // VNRecognizeTextRequest: setRecognitionLevel:(q), setUsesLanguageCorrection:(B), results()->@
        // VNImageRequestHandler: initWithCGImage:options:(^{CGImage=}, @), performRequests:error:(@, ^@)->B
        // VNRecognizedTextObservation: boundingBox()->{CGRect}, topCandidates:(Q)->@
        // VNRecognizedText: string()->@, confidence()->f
        unsafe {
            let req_alloc: Allocated<AnyObject> = msg_send![req_cls, alloc];
            let Some(request): Option<Retained<AnyObject>> = msg_send![req_alloc, init] else {
                return Err(HelperError::new(
                    "ocr_failed",
                    "VNRecognizeTextRequest init returned nil",
                ));
            };
            let level: isize = if accurate { 0 } else { 1 }; // 0 = accurate, 1 = fast
            let _: () = msg_send![&*request, setRecognitionLevel: level];
            let _: () = msg_send![&*request, setUsesLanguageCorrection: accurate];

            let empty_options = NSDictionary::<NSString, AnyObject>::new();
            let handler_alloc: Allocated<AnyObject> = msg_send![handler_cls, alloc];
            let Some(handler): Option<Retained<AnyObject>> = msg_send![
                handler_alloc,
                initWithCGImage: cg_image,
                options: &*empty_options
            ] else {
                return Err(HelperError::new(
                    "ocr_failed",
                    "VNImageRequestHandler initWithCGImage:options: returned nil",
                ));
            };

            let req_array = NSArray::from_retained_slice(std::slice::from_ref(&request));
            let mut err_ptr: *mut AnyObject = std::ptr::null_mut();
            let ok: bool = msg_send![
                &*handler,
                performRequests: &*req_array,
                error: &mut err_ptr
            ];
            if !ok {
                return Err(HelperError::new(
                    "ocr_failed",
                    format!("Apple Vision OCR failed: {}", describe_nserror(err_ptr)),
                ));
            }

            let Some(results): Option<Retained<AnyObject>> = msg_send![&*request, results] else {
                return Ok(Vec::new());
            };
            let is_arr: bool = msg_send![&*results, isKindOfClass: arr_cls];
            if !is_arr {
                return Ok(Vec::new());
            }
            let count: usize = msg_send![&*results, count];
            let mut raw_obs: Vec<(Rect, Rect, String, f32)> = Vec::with_capacity(count);

            for idx in 0..count {
                let item: Retained<AnyObject> = msg_send![&*results, objectAtIndex: idx];
                let is_obs: bool = msg_send![&*item, isKindOfClass: obs_cls];
                if !is_obs {
                    continue;
                }
                let Some(candidates): Option<Retained<AnyObject>> =
                    msg_send![&*item, topCandidates: 1usize]
                else {
                    continue;
                };
                let cand_is_arr: bool = msg_send![&*candidates, isKindOfClass: arr_cls];
                if !cand_is_arr {
                    continue;
                }
                let cand_count: usize = msg_send![&*candidates, count];
                if cand_count == 0 {
                    continue;
                }
                let cand: Retained<AnyObject> = msg_send![&*candidates, objectAtIndex: 0usize];
                let is_text: bool = msg_send![&*cand, isKindOfClass: text_cls];
                if !is_text {
                    continue;
                }
                let conf: f32 = msg_send![&*cand, confidence];
                if !conf.is_finite() || conf < min_conf {
                    continue;
                }
                let Some(str_obj): Option<Retained<AnyObject>> = msg_send![&*cand, string] else {
                    continue;
                };
                let is_str: bool = msg_send![&*str_obj, isKindOfClass: str_cls];
                if !is_str {
                    continue;
                }
                let ns_str: &NSString = &*((&*str_obj as *const AnyObject).cast::<NSString>());
                let text = ns_str.to_string().trim().to_owned();
                if text.is_empty() {
                    continue;
                }

                // Vision boundingBox is normalized [0..1] with bottom-left origin; convert to
                // top-left normalized window coordinates and absolute screen coordinates.
                let bbox: NSRect = msg_send![&*item, boundingBox];
                let nx = bbox.origin.x.clamp(0.0, 1.0);
                let nw = bbox.size.width.clamp(0.0, 1.0 - nx);
                let nh = bbox.size.height.clamp(0.0, 1.0);
                let ny_top = (1.0 - bbox.origin.y - bbox.size.height).clamp(0.0, 1.0 - nh);

                let screen_bounds = Rect {
                    x: region_bounds.x + nx * region_bounds.w,
                    y: region_bounds.y + ny_top * region_bounds.h,
                    w: nw * region_bounds.w,
                    h: nh * region_bounds.h,
                };
                let norm_bounds = if window_bounds.is_valid() {
                    Rect {
                        x: ((screen_bounds.x - window_bounds.x) / window_bounds.w).clamp(0.0, 1.0),
                        y: ((screen_bounds.y - window_bounds.y) / window_bounds.h).clamp(0.0, 1.0),
                        w: (screen_bounds.w / window_bounds.w).clamp(0.0, 1.0),
                        h: (screen_bounds.h / window_bounds.h).clamp(0.0, 1.0),
                    }
                } else {
                    Rect {
                        x: nx,
                        y: ny_top,
                        w: nw,
                        h: nh,
                    }
                };
                raw_obs.push((screen_bounds, norm_bounds, text, conf));
            }

            // Sort in natural reading order (top-to-bottom banded by line, then left-to-right).
            raw_obs.sort_by(|a, b| {
                let row_a = (a.1.y * 50.0).round() as i32;
                let row_b = (b.1.y * 50.0).round() as i32;
                row_a.cmp(&row_b).then_with(|| a.1.x.total_cmp(&b.1.x))
            });

            let observations = raw_obs
                .into_iter()
                .enumerate()
                .map(
                    |(i, (bounds, norm_bounds, text, confidence))| OcrObservation {
                        id: (i + 1) as u32,
                        text,
                        confidence,
                        bounds,
                        norm_bounds,
                    },
                )
                .collect();

            Ok(observations)
        }
    })
}

/// Cross-process advisory `flock` guard preventing concurrent ScreenCaptureKit / `replayd`
/// capture deadlocks across multiple Sikemux helper processes.
struct CrossProcessCaptureLease {
    fd: libc::c_int,
}

impl CrossProcessCaptureLease {
    fn acquire(
        abort: &AbortSignal,
        agent_id: Option<&str>,
        token: AbortToken,
    ) -> HelperResult<Self> {
        let lock_path = std::env::temp_dir().join("sikemux-desktop-capture.lock");
        let c_path = CString::new(lock_path.as_os_str().as_bytes())
            .map_err(|_| HelperError::new("capture_failed", "invalid capture lock path"))?;
        // SAFETY: opening advisory lock file with O_CREAT | O_RDWR and 0600 permissions.
        let fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_CREAT | libc::O_RDWR | libc::O_CLOEXEC,
                0o600 as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(HelperError::new(
                "capture_failed",
                "could not open cross-process capture lock file",
            ));
        }

        let deadline = Instant::now() + FLOCK_WAIT_TIMEOUT;
        loop {
            if let Err(err) = abort.check(agent_id, token) {
                // SAFETY: closing fd on abort.
                unsafe { libc::close(fd) };
                return Err(err);
            }
            // SAFETY: non-blocking advisory exclusive lock on open fd.
            if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Ok(Self { fd });
            }
            if Instant::now() >= deadline {
                // SAFETY: closing fd on timeout.
                unsafe { libc::close(fd) };
                return Err(HelperError::new(
                    "capture_timeout",
                    "timed out waiting for cross-process capture lease",
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for CrossProcessCaptureLease {
    fn drop(&mut self) {
        if self.fd >= 0 {
            // SAFETY: unlocking and closing owned advisory lock fd.
            unsafe {
                let _ = libc::flock(self.fd, libc::LOCK_UN);
                let _ = libc::close(self.fd);
            }
        }
    }
}

/// Captured window raster + pre-encode raw pixel SHA-256 hash.
#[derive(Clone)]
pub struct CapturedFrame {
    pub image: Arc<DynamicImage>,
    pub scale: f64,
    pub raw_sha256: String,
}

type FlightOutcome = Result<CapturedFrame, (String, String)>;

struct InFlightCapture {
    done: Mutex<Option<FlightOutcome>>,
    cv: Condvar,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct EncodedCacheKey {
    pub window_id: u64,
    pub raw_sha256: String,
    pub format: String,
    pub max_dimension: u32,
    pub crop_key: Option<[i32; 4]>,
    pub som: bool,
}

#[derive(Clone)]
pub struct CachedEncodedScreenshot {
    pub width: u32,
    pub height: u32,
    pub effective_scale: f64,
    pub mime_type: String,
    pub sha256: String,
    pub data_b64: String,
    pub cached_at: Instant,
}

/// Coordinates SingleFlight deduplication, cross-process `flock` leasing, excluded HUD
/// window IDs, and pre-encode raw-BGRA-hash encoded-output caching.
#[derive(Default)]
pub struct CaptureCoordinator {
    in_flight: Mutex<HashMap<u64, Arc<InFlightCapture>>>,
    excluded_windows: Mutex<HashSet<u64>>,
    encoded_cache: Mutex<HashMap<EncodedCacheKey, CachedEncodedScreenshot>>,
}

impl CaptureCoordinator {
    pub fn set_excluded_windows(&self, ids: Vec<u64>) {
        if let Ok(mut guard) = self.excluded_windows.lock() {
            guard.clear();
            guard.extend(ids);
        }
    }

    pub fn merged_excluded_windows(&self, extra: &[u64]) -> Vec<u64> {
        let mut set: HashSet<u64> = extra.iter().copied().collect();
        if let Ok(guard) = self.excluded_windows.lock() {
            set.extend(guard.iter().copied());
        }
        let mut out: Vec<u64> = set.into_iter().collect();
        out.sort_unstable();
        out
    }

    pub fn get_encoded_cache(&self, key: &EncodedCacheKey) -> Option<CachedEncodedScreenshot> {
        self.encoded_cache.lock().ok()?.get(key).cloned()
    }

    pub fn put_encoded_cache(&self, key: EncodedCacheKey, val: CachedEncodedScreenshot) {
        let Ok(mut guard) = self.encoded_cache.lock() else {
            return;
        };
        if guard.len() >= MAX_ENCODED_CACHE_ENTRIES && !guard.contains_key(&key) {
            if let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, v)| v.cached_at)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest);
            }
        }
        guard.insert(key, val);
    }

    /// Captures `window` behind in-process SingleFlight + cross-process `flock` lease,
    /// trying `SLSHWCaptureWindowList` first and falling back to `SCScreenshotManager`
    /// (with 1536px long-edge cap and `exceptingWindows` exclusion).
    pub fn capture_window(
        &self,
        window: &WindowInfo,
        max_dimension: Option<u32>,
        extra_excluded: &[u64],
        abort: &AbortSignal,
        agent_id: Option<&str>,
        token: AbortToken,
    ) -> HelperResult<CapturedFrame> {
        let excluded = self.merged_excluded_windows(extra_excluded);
        if excluded.contains(&window.window_id) {
            return Err(HelperError::new(
                "blocked_surface",
                format!(
                    "window {} is excluded from screen capture (HUD/protected surface)",
                    window.window_id
                ),
            ));
        }

        // SingleFlight: coalesce concurrent captures targeting the same window_id.
        let (flight, is_leader) = {
            let mut map = self
                .in_flight
                .lock()
                .map_err(|_| HelperError::new("lock_failed", "capture flight mutex poisoned"))?;
            if let Some(existing) = map.get(&window.window_id) {
                (Arc::clone(existing), false)
            } else {
                let created = Arc::new(InFlightCapture {
                    done: Mutex::new(None),
                    cv: Condvar::new(),
                });
                map.insert(window.window_id, Arc::clone(&created));
                (created, true)
            }
        };

        if !is_leader {
            let guard = flight
                .done
                .lock()
                .map_err(|_| HelperError::new("lock_failed", "capture wait mutex poisoned"))?;
            let mut guard = guard;
            let wait_deadline = Instant::now() + CAPTURE_WAIT;
            while guard.is_none() {
                let rem = wait_deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    return Err(HelperError::new(
                        "capture_timeout",
                        "timed out waiting for in-flight window capture",
                    ));
                }
                let Ok((next, _)) = flight
                    .cv
                    .wait_timeout(guard, rem.min(Duration::from_millis(50)))
                else {
                    return Err(HelperError::new(
                        "lock_failed",
                        "capture wait mutex poisoned",
                    ));
                };
                guard = next;
                abort.check(agent_id, token)?;
            }
            return match guard.as_ref() {
                Some(Ok(frame)) => Ok(frame.clone()),
                Some(Err((code, msg))) => {
                    Err(HelperError::new(static_capture_code(code), msg.clone()))
                }
                None => Err(HelperError::new(
                    "capture_failed",
                    "in-flight capture ended without a result",
                )),
            };
        }

        // Leader: acquire cross-process flock lease and capture, always waking followers on exit.
        let outcome: HelperResult<CapturedFrame> = (|| {
            let _flock = CrossProcessCaptureLease::acquire(abort, agent_id, token)?;
            abort.check(agent_id, token)?;
            capture_window_cascade(window, max_dimension, &excluded)
        })();

        let shared_outcome: FlightOutcome = match &outcome {
            Ok(frame) => Ok(frame.clone()),
            Err(err) => Err((err.code.to_owned(), err.message.clone())),
        };
        if let Ok(mut map) = self.in_flight.lock() {
            map.remove(&window.window_id);
        }
        if let Ok(mut done) = flight.done.lock() {
            *done = Some(shared_outcome);
            flight.cv.notify_all();
        }
        outcome
    }
}

fn static_capture_code(code: &str) -> &'static str {
    match code {
        "capture_timeout" => "capture_timeout",
        "permission_denied" => "permission_denied",
        "unsupported" => "unsupported",
        "human_takeover" => "human_takeover",
        _ => "capture_failed",
    }
}

fn capture_window_cascade(
    window: &WindowInfo,
    max_dimension: Option<u32>,
    excluded_window_ids: &[u64],
) -> HelperResult<CapturedFrame> {
    let cap_dim = max_dimension
        .unwrap_or(DEFAULT_CAPTURE_MAX_DIM)
        .clamp(256, 4096);

    // Path 1: Fast direct backing-store capture via SLSHWCaptureWindowList (~20-50ms,
    // works across Spaces with zero focus change, and captures only `window.window_id`
    // so Sikemux's HUD overlay window is never included).
    if let Some(frame) = try_capture_window_skylight(window) {
        return Ok(frame);
    }

    // Path 2: Bounded ScreenCaptureKit fallback with 1536px long-edge cap and HUD exclusion.
    if !sck_loaded() {
        return Err(HelperError::unsupported(
            "ScreenCaptureKit requires macOS 14 or later.",
        ));
    }
    capture_window_sck(window, cap_dim, excluded_window_ids)
}

fn try_capture_window_skylight(window: &WindowInfo) -> Option<CapturedFrame> {
    let sl = skylight_capture();
    let (Some(main_cid), Some(hw_capture)) = (sl.main_cid, sl.hw_capture) else {
        return None;
    };
    let wid = u32::try_from(window.window_id).ok()?;
    // SAFETY: SLSMainConnectionID returns the current process WindowServer connection ID.
    let cid = unsafe { main_cid() };
    if cid == 0 {
        return None;
    }
    // kCGSWindowCaptureNominalResolution (0x0200) | kCGSWindowCaptureIgnoreGlobalClipShape (0x0800)
    const CAPTURE_OPTIONS: u32 = 0x0200 | 0x0800;
    // SAFETY: passing valid single-element window ID pointer and count 1 to SLSHWCaptureWindowList.
    let arr_ref = unsafe { hw_capture(cid, &wid, 1, CAPTURE_OPTIONS) };
    if arr_ref.is_null() {
        return None;
    }
    // SAFETY: arr_ref is a retained CFArrayRef returned by SLSHWCaptureWindowList.
    let arr: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(arr_ref) };
    let first = arr.get(0)?;
    let raw_ptr = first.as_CFTypeRef();
    if raw_ptr.is_null() {
        return None;
    }
    // SAFETY: verifying CFTypeID == CGImageGetTypeID before casting to *const CGImage.
    let is_cgimage = unsafe { CFGetTypeID(raw_ptr) == CGImageGetTypeID() };
    if !is_cgimage {
        return None;
    }
    let owned = OwnedCgImage::retain(raw_ptr.cast::<CGImage>())?;
    // SAFETY: owned holds a retained valid CGImageRef.
    let cg_ref = unsafe { &*owned.as_ptr() };
    let (img, raw_sha256) = cgimage_to_rgba_and_hash(cg_ref).ok()?;
    let (pw, _ph) = img.dimensions();
    let scale = if window.bounds.w > 1.0 {
        (f64::from(pw) / window.bounds.w).clamp(0.25, 4.0)
    } else {
        window.scale.max(1.0)
    };
    Some(CapturedFrame {
        image: Arc::new(img),
        scale,
        raw_sha256,
    })
}

fn capture_window_sck(
    window: &WindowInfo,
    max_dim: u32,
    excluded_window_ids: &[u64],
) -> HelperResult<CapturedFrame> {
    let (tx, rx) = mpsc::channel::<Result<CapturedFrame, String>>();
    let target_wid = window.window_id as u32;
    let target_bounds = window.bounds;
    let excluded_set: HashSet<u32> = excluded_window_ids
        .iter()
        .filter_map(|&id| u32::try_from(id).ok())
        .collect();

    let handler = RcBlock::new(move |content: *mut AnyObject, error: *mut AnyObject| {
        let tx = tx.clone();
        let excluded_clone = excluded_set.clone();
        autoreleasepool(|_| {
            // SAFETY: ScreenCaptureKit invokes completion handler with SCShareableContent or NSError.
            if let Err(err) = unsafe {
                capture_sck_window(
                    content,
                    error,
                    target_wid,
                    target_bounds,
                    max_dim,
                    &excluded_clone,
                    tx.clone(),
                )
            } {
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

/// Builds an `SCContentFilter(display:excludingWindows:)` excluding any Sikemux HUD window IDs.
/// Used when display-level capture is needed as fallback if desktop-independent window capture
/// is unavailable for a target window.
///
/// # Safety
/// `content` must be a valid `SCShareableContent` reference.
unsafe fn build_display_excluding_filter(
    content: &AnyObject,
    target_bounds: Rect,
    excluded_wids: &HashSet<u32>,
) -> Option<(Retained<AnyObject>, f64, NSRect)> {
    let filter_cls = AnyClass::get(c"SCContentFilter")?;
    // SAFETY: reading SCShareableContent.displays NSArray.
    let displays: Retained<AnyObject> = unsafe { msg_send![content, displays] };
    // SAFETY: NSArray.count on displays.
    let disp_count: usize = unsafe { msg_send![&*displays, count] };
    if disp_count == 0 {
        return None;
    }

    let (cx, cy) = target_bounds.center();
    let mut best_display: Option<(Retained<AnyObject>, NSRect)> = None;
    for i in 0..disp_count {
        // SAFETY: i < disp_count on valid SCDisplay NSArray.
        let disp: Retained<AnyObject> = unsafe { msg_send![&*displays, objectAtIndex: i] };
        // SAFETY: SCDisplay.frame returns NSRect.
        let frame: NSRect = unsafe { msg_send![&*disp, frame] };
        let contains = cx >= frame.origin.x
            && cx <= frame.origin.x + frame.size.width
            && cy >= frame.origin.y
            && cy <= frame.origin.y + frame.size.height;
        if contains {
            best_display = Some((disp, frame));
            break;
        }
        if best_display.is_none() {
            best_display = Some((disp, frame));
        }
    }
    let (display, disp_frame) = best_display?;

    // SAFETY: reading SCShareableContent.windows NSArray.
    let windows: Retained<AnyObject> = unsafe { msg_send![content, windows] };
    // SAFETY: NSArray.count on windows.
    let win_count: usize = unsafe { msg_send![&*windows, count] };
    let mut excluded_objs: Vec<Retained<AnyObject>> = Vec::new();
    for i in 0..win_count {
        // SAFETY: i < win_count on valid SCWindow NSArray.
        let w: Retained<AnyObject> = unsafe { msg_send![&*windows, objectAtIndex: i] };
        // SAFETY: SCWindow.windowID returns CGWindowID (u32).
        let wid: u32 = unsafe { msg_send![&*w, windowID] };
        if excluded_wids.contains(&wid) {
            excluded_objs.push(w);
        }
    }
    let excluded_ns = NSArray::from_retained_slice(&excluded_objs);
    // SAFETY: allocating SCContentFilter.
    let alloc: Allocated<AnyObject> = unsafe { msg_send![filter_cls, alloc] };
    // SAFETY: initializing SCContentFilter with display and excluded SCWindow NSArray.
    let filter: Option<Retained<AnyObject>> = unsafe {
        msg_send![
            alloc,
            initWithDisplay: &*display,
            excludingWindows: &*excluded_ns
        ]
    };
    let filter = filter?;
    // SAFETY: SCContentFilter.pointPixelScale returns f32.
    let native_scale: f32 = unsafe { msg_send![&*filter, pointPixelScale] };
    let local_rect = NSRect::new(
        objc2_foundation::NSPoint::new(
            (target_bounds.x - disp_frame.origin.x).max(0.0),
            (target_bounds.y - disp_frame.origin.y).max(0.0),
        ),
        objc2_foundation::NSSize::new(target_bounds.w, target_bounds.h),
    );
    Some((filter, f64::from(native_scale).max(1.0), local_rect))
}

/// # Safety
/// `content` must be a valid `SCShareableContent*` or null; `error` must be `NSError*` or null.
#[allow(clippy::too_many_arguments)]
unsafe fn capture_sck_window(
    content: *mut AnyObject,
    error: *mut AnyObject,
    target_wid: u32,
    target_bounds: Rect,
    max_dim: u32,
    excluded_wids: &HashSet<u32>,
    tx: mpsc::Sender<Result<CapturedFrame, String>>,
) -> Result<(), String> {
    // SAFETY: caller ensures content is SCShareableContent* or null.
    let Some(content) = (unsafe { content.as_ref() }) else {
        // SAFETY: caller ensures error is NSError* or null.
        return Err(unsafe { describe_nserror(error) });
    };
    // SAFETY: reading SCShareableContent.windows NSArray.
    let windows: Retained<AnyObject> = unsafe { msg_send![content, windows] };
    // SAFETY: NSArray.count on windows.
    let count: usize = unsafe { msg_send![&*windows, count] };
    let sc_window = (0..count)
        .map(|i| -> Retained<AnyObject> {
            // SAFETY: i < count on valid SCWindow NSArray.
            unsafe { msg_send![&*windows, objectAtIndex: i] }
        })
        .find(|w| {
            // SAFETY: SCWindow.windowID returns CGWindowID (u32).
            let wid: u32 = unsafe { msg_send![&**w, windowID] };
            wid == target_wid
        });

    let (Some(filter_cls), Some(cfg_cls), Some(mgr_cls)) = (
        AnyClass::get(c"SCContentFilter"),
        AnyClass::get(c"SCStreamConfiguration"),
        AnyClass::get(c"SCScreenshotManager"),
    ) else {
        return Err("ScreenCaptureKit classes missing".into());
    };

    // Prefer single-window desktop-independent filter (inherently excludes HUD overlays and
    // works even when covered). If unavailable, fall back to display filter explicitly excluding
    // all registered HUD / excluded window IDs via `initWithDisplay:excludingWindows:`.
    let (filter, raw_w, raw_h, native_scale, source_rect_opt): (
        Retained<AnyObject>,
        f64,
        f64,
        f64,
        Option<NSRect>,
    ) = if let Some(sc_window) = sc_window {
        // SAFETY: allocating SCContentFilter.
        let alloc: Allocated<AnyObject> = unsafe { msg_send![filter_cls, alloc] };
        // SAFETY: initializing SCContentFilter for a single SCWindow.
        let Some(filter): Option<Retained<AnyObject>> =
            (unsafe { msg_send![alloc, initWithDesktopIndependentWindow: &*sc_window] })
        else {
            return Err(format!(
                "SCContentFilter rejected window {target_wid} (may have closed or moved)"
            ));
        };
        // SAFETY: SCWindow.frame returns NSRect.
        let frame: NSRect = unsafe { msg_send![&*sc_window, frame] };
        // SAFETY: SCContentFilter.pointPixelScale returns f32.
        let scale: f32 = unsafe { msg_send![&*filter, pointPixelScale] };
        let scale = f64::from(scale).max(1.0);
        (
            filter,
            frame.size.width * scale,
            frame.size.height * scale,
            scale,
            None,
        )
    } else if target_bounds.is_valid() {
        // SAFETY: `content` is a valid SCShareableContent reference.
        let Some((filter, scale, local_rect)) =
            (unsafe { build_display_excluding_filter(content, target_bounds, excluded_wids) })
        else {
            return Err(format!(
                "window {target_wid} is no longer available to ScreenCaptureKit"
            ));
        };
        (
            filter,
            target_bounds.w * scale,
            target_bounds.h * scale,
            scale,
            Some(local_rect),
        )
    } else {
        return Err(format!(
            "window {target_wid} is no longer available to ScreenCaptureKit"
        ));
    };

    // Enforce long-edge cap (1536px default) right at capture time to minimize GPU/CPU cost.
    let longest = raw_w.max(raw_h).max(1.0);
    let cap_ratio = if longest > f64::from(max_dim) {
        f64::from(max_dim) / longest
    } else {
        1.0
    };
    let width = (raw_w * cap_ratio).round().max(1.0) as usize;
    let height = (raw_h * cap_ratio).round().max(1.0) as usize;
    let effective_scale = native_scale * cap_ratio;

    // SAFETY: creating SCStreamConfiguration instance.
    let config: Retained<AnyObject> = unsafe { msg_send![cfg_cls, new] };
    // SAFETY: setting capture dimensions, cursor visibility, and optional sourceRect.
    unsafe {
        let _: () = msg_send![&*config, setWidth: width];
        let _: () = msg_send![&*config, setHeight: height];
        let _: () = msg_send![&*config, setShowsCursor: false];
        if let Some(src_rect) = source_rect_opt {
            let _: () = msg_send![&*config, setSourceRect: src_rect];
        }
    }

    let taken = RcBlock::new(move |image: *mut CGImage, err: *mut AnyObject| {
        autoreleasepool(|_| {
            // SAFETY: image is a CGImage* or null from SCScreenshotManager.
            let decoded = match unsafe { image.as_ref() } {
                Some(cg) => cgimage_to_rgba_and_hash(cg),
                // SAFETY: err is an NSError* or null when image is null.
                None => Err(unsafe { describe_nserror(err) }),
            };
            let _ = tx.send(decoded.map(|(img, raw_sha256)| CapturedFrame {
                image: Arc::new(img),
                scale: effective_scale,
                raw_sha256,
            }));
        });
    });

    // SAFETY: capturing screenshot with valid filter, config, and block.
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
    // SAFETY: caller guarantees `error` is a valid NSError* or null.
    match unsafe { error.as_ref() } {
        Some(err) => {
            if let Some(err_cls) = AnyClass::get(c"NSError") {
                // SAFETY: checking isKindOfClass: before reading localizedDescription.
                let is_err: bool = unsafe { msg_send![err, isKindOfClass: err_cls] };
                if is_err {
                    // SAFETY: verified isKindOfClass: NSError above.
                    let desc: Option<Retained<NSString>> =
                        unsafe { msg_send![err, localizedDescription] };
                    if let Some(s) = desc {
                        return s.to_string();
                    }
                }
            }
            "macOS returned an error".into()
        }
        None => "macOS returned an unknown error".into(),
    }
}

/// Renders a `CGImage` into a tightly packed RGBA buffer and hashes the raw pixels
/// pre-encode so identical frames skip PNG/JPEG encoding (<1ms dedup).
pub fn cgimage_to_rgba_and_hash(image: &CGImage) -> Result<(DynamicImage, String), String> {
    const K_CG_IMAGE_ALPHA_NONE_SKIP_LAST: u32 = 6;
    let ptr: *const CGImage = image;
    // SAFETY: reading width from a valid CGImage reference.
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
    let raw_sha256 = hex::encode(Sha256::digest(&rgba));
    let buf = RgbaImage::from_raw(width as u32, height as u32, rgba)
        .ok_or_else(|| "CGImage RGBA buffer size mismatch".to_owned())?;
    Ok((DynamicImage::ImageRgba8(buf), raw_sha256))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vision_framework_loads_cleanly_on_macos() {
        assert!(vision_loaded());
    }

    #[test]
    fn dynamic_image_ocr_on_blank_image_returns_empty_without_panicking() {
        let blank = DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            128,
            64,
            image::Rgba([255, 255, 255, 255]),
        ));
        let cg = dynamic_image_to_cgimage(&blank).expect("cgimage created");
        let obs = recognize_text_from_cgimage(
            cg.as_ptr(),
            Rect {
                x: 0.0,
                y: 0.0,
                w: 128.0,
                h: 64.0,
            },
            None,
            0.3,
            false,
        )
        .expect("ocr succeeds");
        assert!(obs.is_empty());
    }
}
