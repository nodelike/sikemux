//! 4-worker bounded parallel AX sibling prefetch pool + dedicated CFRunLoop `AXObserver`
//! registry for live snapshot cache invalidation and 6-signal quiet settle on macOS.
//!
//! Safety invariants:
//! - Parallel AX prefetch is strictly capped at 4 worker threads (16+ causes 20-26% regression
//!   due to WindowServer/target main-thread Mach IPC contention).
//! - Every prefetched AXUIElementRef receives a per-element `AXUIElementSetMessagingTimeout`
//!   (macOS does not inherit timeouts from the app element).
//! - Every `AXObserver` lives exclusively on the dedicated RunLoop thread; on removal or
//!   shutdown, the source is removed from the RunLoop, every notification is unregistered,
//!   `CFRelease` runs on the observer and target element, and the `Arc` refcon is reclaimed
//!   only after the RunLoop source can no longer fire. `shutdown()` joins the RunLoop thread
//!   and all 4 prefetch workers cleanly.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};

use crate::protocol::{Rect, TreeSnapshot};

/// Empirically optimal worker cap for macOS AX sibling prefetch (never exceed 4).
pub const AX_PREFETCH_WORKERS: usize = 4;
/// Minimum sibling count to fan out across the 4-worker prefetch pool.
pub const AX_PREFETCH_MIN_SIBLINGS: usize = 4;
/// Per-element AX IPC timeout (150ms, within the required 50-250ms envelope).
pub const AX_PREFETCH_TIMEOUT_SECS: f32 = 0.15;

const MAX_ACTIVE_OBSERVERS: usize = 16;
const MAX_CACHED_SNAPSHOTS: usize = 16;
const SNAPSHOT_CACHE_MAX_AGE: Duration = Duration::from_secs(10);

const AX_POINT_TYPE: u32 = 1;
const AX_SIZE_TYPE: u32 = 2;

const OBSERVER_NOTIFICATIONS: &[&str] = &[
    "AXValueChanged",
    "AXTitleChanged",
    "AXUIElementDestroyed",
    "AXLayoutChanged",
    "AXFocusedUIElementChanged",
    "AXCreated",
];

const PREFETCH_ATTR_NAMES: &[&str] = &[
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

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementCopyMultipleAttributeValues(
        element: CFTypeRef,
        attributes: CFArrayRef,
        options: u32,
        values: *mut CFArrayRef,
    ) -> i32;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> i32;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> u8;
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
    fn AXObserverRemoveNotification(
        observer: *mut c_void,
        element: CFTypeRef,
        notification: CFStringRef,
    ) -> i32;
    fn AXObserverGetRunLoopSource(observer: *mut c_void) -> *mut c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFRetain(cf: *const c_void) -> *const c_void;
    fn CFRelease(cf: *const c_void);
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopRemoveSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopRunInMode(
        mode: *const c_void,
        seconds: f64,
        return_after_source_handled: u8,
    ) -> i32;
    fn CFRunLoopWakeUp(rl: *mut c_void);
    fn CFRunLoopStop(rl: *mut c_void);
    static kCFRunLoopDefaultMode: *const c_void;
}

/// Thread-safe retained `AXUIElementRef`.
pub struct RetainedAxRef(CFTypeRef);

// SAFETY: macOS `AXUIElementRef` handles are thread-safe opaque CoreFoundation objects.
unsafe impl Send for RetainedAxRef {}
// SAFETY: macOS `AXUIElementRef` handles are thread-safe opaque CoreFoundation objects.
unsafe impl Sync for RetainedAxRef {}

impl RetainedAxRef {
    pub fn retain_raw(raw: CFTypeRef) -> Option<Self> {
        if raw.is_null() {
            return None;
        }
        // SAFETY: raw is a non-null CFTypeRef; CFRetain balances CFRelease in Drop.
        let retained = unsafe { CFRetain(raw) };
        if retained.is_null() {
            None
        } else {
            Some(Self(retained))
        }
    }

    pub fn as_cftype(&self) -> CFType {
        // SAFETY: self.0 is live and retained for the lifetime of self.
        unsafe { CFType::wrap_under_get_rule(self.0) }
    }

    pub fn as_raw(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for RetainedAxRef {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: self.0 was retained in retain_raw and is released once on drop.
            unsafe { CFRelease(self.0) };
        }
    }
}

/// Pre-fetched batched attributes for a single AX element.
pub struct PrefetchedAxAttrs {
    pub raw_role: String,
    pub subrole: Option<String>,
    pub title: Option<String>,
    pub desc: Option<String>,
    pub raw_val: Option<String>,
    pub help: Option<String>,
    pub enabled: bool,
    pub focused: bool,
    pub pos: Option<(f64, f64)>,
    pub size: Option<(f64, f64)>,
    pub children: Vec<RetainedAxRef>,
}

fn read_ax_point(val: CFTypeRef) -> Option<(f64, f64)> {
    if val.is_null() {
        return None;
    }
    // SAFETY: checking AXValue type ID before calling AXValueGetValue.
    unsafe {
        if CFGetTypeID(val) != AXValueGetTypeID() {
            return None;
        }
        let mut pt = CGPoint { x: 0.0, y: 0.0 };
        if AXValueGetValue(val, AX_POINT_TYPE, (&mut pt as *mut CGPoint).cast()) != 0 {
            Some((pt.x, pt.y))
        } else {
            None
        }
    }
}

fn read_ax_size(val: CFTypeRef) -> Option<(f64, f64)> {
    if val.is_null() {
        return None;
    }
    // SAFETY: checking AXValue type ID before calling AXValueGetValue.
    unsafe {
        if CFGetTypeID(val) != AXValueGetTypeID() {
            return None;
        }
        let mut sz = CGSize {
            width: 0.0,
            height: 0.0,
        };
        if AXValueGetValue(val, AX_SIZE_TYPE, (&mut sz as *mut CGSize).cast()) != 0 {
            Some((sz.width, sz.height))
        } else {
            None
        }
    }
}

fn build_prefetch_attr_array() -> CFArray<CFString> {
    let strings: Vec<CFString> = PREFETCH_ATTR_NAMES
        .iter()
        .map(|s| CFString::from_static_string(s))
        .collect();
    CFArray::from_CFTypes(&strings)
}

/// Fetches the 11 standard AX attributes for `element` with per-element timeout enforced.
pub fn fetch_element_attrs(
    element_raw: CFTypeRef,
    batch_attrs: &CFArray<CFString>,
) -> Option<PrefetchedAxAttrs> {
    if element_raw.is_null() {
        return None;
    }
    // macOS does not inherit app-level AX timeouts on child elements; enforce per-element.
    // SAFETY: setting messaging timeout on a live AXUIElementRef.
    unsafe {
        AXUIElementSetMessagingTimeout(element_raw, AX_PREFETCH_TIMEOUT_SECS);
    }
    let mut raw_values: CFArrayRef = std::ptr::null();
    // SAFETY: batched IPC read for 11 standard AX attributes.
    let status = unsafe {
        AXUIElementCopyMultipleAttributeValues(
            element_raw,
            batch_attrs.as_concrete_TypeRef(),
            0,
            &mut raw_values,
        )
    };
    if status != 0 || raw_values.is_null() {
        return None;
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

    let mut children = Vec::new();
    if let Some(children_arr) = values.get(10).and_then(|v| v.downcast::<CFArray>()) {
        children.reserve(usize::try_from(children_arr.len()).unwrap_or(0));
        for child_ref in children_arr.iter() {
            if let Some(retained) = RetainedAxRef::retain_raw(*child_ref) {
                children.push(retained);
            }
        }
    }

    Some(PrefetchedAxAttrs {
        raw_role,
        subrole,
        title,
        desc,
        raw_val,
        help,
        enabled,
        focused,
        pos,
        size,
        children,
    })
}

struct PrefetchTask {
    elements: Vec<(usize, RetainedAxRef)>,
    deadline: Instant,
    reply: mpsc::Sender<Vec<(usize, Option<PrefetchedAxAttrs>)>>,
}

struct PrefetchQueue {
    tasks: VecDeque<PrefetchTask>,
    stopped: bool,
}

/// Strictly bounded 4-worker persistent thread pool for parallel AX sibling prefetch.
pub struct AxPrefetchPool {
    queue: Arc<(Mutex<PrefetchQueue>, Condvar)>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl Default for AxPrefetchPool {
    fn default() -> Self {
        Self::new()
    }
}

impl AxPrefetchPool {
    pub fn new() -> Self {
        let queue = Arc::new((
            Mutex::new(PrefetchQueue {
                tasks: VecDeque::new(),
                stopped: false,
            }),
            Condvar::new(),
        ));
        let mut workers = Vec::with_capacity(AX_PREFETCH_WORKERS);
        for worker_idx in 0..AX_PREFETCH_WORKERS {
            let shared = Arc::clone(&queue);
            let builder = thread::Builder::new().name(format!("ax-prefetch-{worker_idx}"));
            if let Ok(handle) = builder.spawn(move || {
                let batch_attrs = build_prefetch_attr_array();
                loop {
                    let task = {
                        let (lock, cv) = &*shared;
                        let Ok(mut guard) = lock.lock() else {
                            return;
                        };
                        while guard.tasks.is_empty() && !guard.stopped {
                            let Ok(next) = cv.wait(guard) else {
                                return;
                            };
                            guard = next;
                        }
                        if guard.stopped && guard.tasks.is_empty() {
                            return;
                        }
                        guard.tasks.pop_front()
                    };
                    let Some(task) = task else {
                        continue;
                    };
                    let mut results = Vec::with_capacity(task.elements.len());
                    for (idx, el) in task.elements {
                        if Instant::now() >= task.deadline {
                            results.push((idx, None));
                        } else {
                            let fetched = fetch_element_attrs(el.as_raw(), &batch_attrs);
                            results.push((idx, fetched));
                        }
                    }
                    let _ = task.reply.send(results);
                }
            }) {
                workers.push(handle);
            }
        }
        Self {
            queue,
            workers: Mutex::new(workers),
        }
    }

    /// Prefetches sibling elements across at most `AX_PREFETCH_WORKERS` (4) workers,
    /// returning results in exact sibling index order.
    pub fn prefetch_siblings(
        &self,
        children: &[RetainedAxRef],
        deadline: Instant,
    ) -> Vec<Option<PrefetchedAxAttrs>> {
        let count = children.len();
        if count == 0 {
            return Vec::new();
        }
        let mut out: Vec<Option<PrefetchedAxAttrs>> = (0..count).map(|_| None).collect();
        if Instant::now() >= deadline {
            return out;
        }

        // Split siblings into at most AX_PREFETCH_WORKERS (4) balanced chunks.
        let chunk_size = count.div_ceil(AX_PREFETCH_WORKERS).max(1);
        let (tx, rx) = mpsc::channel();
        let mut dispatched_chunks = 0usize;

        {
            let (lock, cv) = &*self.queue;
            let Ok(mut guard) = lock.lock() else {
                return out;
            };
            if guard.stopped {
                return out;
            }
            for chunk_start in (0..count).step_by(chunk_size) {
                let chunk_end = (chunk_start + chunk_size).min(count);
                let mut elements = Vec::with_capacity(chunk_end - chunk_start);
                let Some(slice) = children.get(chunk_start..chunk_end) else {
                    continue;
                };
                for (offset, child) in slice.iter().enumerate() {
                    if let Some(retained) = RetainedAxRef::retain_raw(child.as_raw()) {
                        elements.push((chunk_start + offset, retained));
                    }
                }
                if !elements.is_empty() {
                    guard.tasks.push_back(PrefetchTask {
                        elements,
                        deadline,
                        reply: tx.clone(),
                    });
                    dispatched_chunks += 1;
                }
            }
            cv.notify_all();
        }
        drop(tx);

        for _ in 0..dispatched_chunks {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let wait_for = remaining.saturating_add(Duration::from_millis(200));
            match rx.recv_timeout(wait_for) {
                Ok(batch) => {
                    for (idx, attrs) in batch {
                        if let Some(slot) = out.get_mut(idx) {
                            *slot = attrs;
                        }
                    }
                }
                Err(_) => break,
            }
        }
        out
    }

    pub fn shutdown(&self) {
        {
            let (lock, cv) = &*self.queue;
            if let Ok(mut guard) = lock.lock() {
                guard.stopped = true;
                guard.tasks.clear();
            }
            cv.notify_all();
        }
        if let Ok(mut workers) = self.workers.lock() {
            for handle in workers.drain(..) {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for AxPrefetchPool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Shared invalidation state updated directly from the `AXObserver` callback.
pub struct WindowDirtyState {
    dirty: AtomicBool,
    mutation_seq: AtomicU64,
    destroyed: AtomicBool,
    wait_lock: Mutex<()>,
    wait_cv: Condvar,
}

impl Default for WindowDirtyState {
    fn default() -> Self {
        Self {
            dirty: AtomicBool::new(true),
            mutation_seq: AtomicU64::new(0),
            destroyed: AtomicBool::new(false),
            wait_lock: Mutex::new(()),
            wait_cv: Condvar::new(),
        }
    }
}

impl WindowDirtyState {
    pub fn mark_dirty(&self, is_destroyed: bool) {
        self.dirty.store(true, Ordering::SeqCst);
        self.mutation_seq.fetch_add(1, Ordering::SeqCst);
        if is_destroyed {
            self.destroyed.store(true, Ordering::SeqCst);
        }
        if let Ok(_guard) = self.wait_lock.lock() {
            self.wait_cv.notify_all();
        }
    }

    pub fn mark_clean_if_unchanged(&self, expected_seq: u64) -> bool {
        if self.mutation_seq.load(Ordering::SeqCst) != expected_seq {
            return false;
        }
        self.dirty.store(false, Ordering::SeqCst);
        // Re-check sequence to close any race between store and concurrent callback.
        if self.mutation_seq.load(Ordering::SeqCst) != expected_seq {
            self.dirty.store(true, Ordering::SeqCst);
            return false;
        }
        true
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::SeqCst)
    }

    pub fn mutation_seq(&self) -> u64 {
        self.mutation_seq.load(Ordering::SeqCst)
    }

    pub fn wait_for_change(&self, last_seq: u64, timeout: Duration) -> u64 {
        let cur = self.mutation_seq.load(Ordering::SeqCst);
        if cur != last_seq {
            return cur;
        }
        let Ok(guard) = self.wait_lock.lock() else {
            return self.mutation_seq.load(Ordering::SeqCst);
        };
        let cur = self.mutation_seq.load(Ordering::SeqCst);
        if cur != last_seq {
            return cur;
        }
        let _ = self.wait_cv.wait_timeout(guard, timeout);
        self.mutation_seq.load(Ordering::SeqCst)
    }
}

enum ObserverCmd {
    Observe {
        pid: u32,
        window_id: u64,
        state: Arc<WindowDirtyState>,
        ack: mpsc::Sender<bool>,
    },
    Unobserve {
        pid: u32,
        window_id: u64,
    },
    UnobserveAll,
    Stop,
}

struct ObserverEntry {
    pid: u32,
    observer: *mut c_void,
    app_el: CFTypeRef,
    source: *mut c_void,
    refcon: *mut c_void,
    registered: Vec<&'static str>,
    last_used: Instant,
}

impl ObserverEntry {
    /// Unregisters all notifications, detaches the runloop source, releases CF handles,
    /// and reclaims the `Arc<WindowDirtyState>` refcon safely on the RunLoop thread.
    fn teardown(self, rl: *mut c_void) {
        if !self.source.is_null() && !rl.is_null() {
            // SAFETY: removing source on the owning RunLoop thread prevents any further callbacks.
            unsafe { CFRunLoopRemoveSource(rl, self.source, kCFRunLoopDefaultMode) };
        }
        for notif in &self.registered {
            let name = CFString::from_static_string(notif);
            // SAFETY: observer and app_el are live retained refs until released below.
            unsafe {
                let _ = AXObserverRemoveNotification(
                    self.observer,
                    self.app_el,
                    name.as_concrete_TypeRef(),
                );
            }
        }
        if !self.observer.is_null() {
            // SAFETY: observer was created by AXObserverCreate and owned exclusively here.
            unsafe { CFRelease(self.observer) };
        }
        if !self.app_el.is_null() {
            // SAFETY: app_el was created by AXUIElementCreateApplication and owned exclusively here.
            unsafe { CFRelease(self.app_el) };
        }
        if !self.refcon.is_null() {
            // SAFETY: refcon came from Arc::into_raw and can no longer be called after removal.
            unsafe {
                let _ = Arc::from_raw(self.refcon as *const WindowDirtyState);
            }
        }
    }
}

unsafe extern "C" fn on_ax_notification(
    _observer: *mut c_void,
    _element: CFTypeRef,
    notification: CFStringRef,
    refcon: *mut c_void,
) {
    if refcon.is_null() {
        return;
    }
    let is_destroyed = if notification.is_null() {
        false
    } else {
        // SAFETY: notification is a valid CFStringRef passed by ApplicationServices.
        let name = unsafe { CFString::wrap_under_get_rule(notification) };
        name == "AXUIElementDestroyed"
    };
    // SAFETY: refcon points to an Arc<WindowDirtyState> kept alive until ObserverEntry::teardown.
    let state = unsafe { &*(refcon as *const WindowDirtyState) };
    state.mark_dirty(is_destroyed);
}

fn pid_is_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: kill(pid, 0) checks process existence without sending a signal.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SnapshotCacheKey {
    pub pid: u32,
    pub window_id: u64,
    pub include_menus: bool,
    pub max_nodes: usize,
    pub max_depth: usize,
}

struct CachedSnapshotEntry {
    snapshot: TreeSnapshot,
    captured_seq: u64,
    captured_at: Instant,
    window_bounds: Rect,
    window_title: String,
    on_current_space: bool,
}

struct ObserverRunner {
    cmd_tx: mpsc::Sender<ObserverCmd>,
    /// Protects the retained `CFRunLoopRef` (stored as `usize`) so `CFRunLoopWakeUp`/
    /// `CFRunLoopStop` can never race with `CFRelease` on runner thread exit.
    run_loop_ptr: Arc<Mutex<usize>>,
    thread: Option<JoinHandle<()>>,
}

type ObserverStateMap = HashMap<(u32, u64), (Arc<WindowDirtyState>, Instant)>;
type UpsertStateResult = (Arc<WindowDirtyState>, Option<(u32, u64)>);

/// Manages live per-`(pid, window_id)` `AXObserver`s on a single dedicated CFRunLoop thread
/// plus a live snapshot cache invalidated instantaneously on AX mutations.
pub struct AxObserverRegistry {
    runner: Mutex<Option<ObserverRunner>>,
    states: Arc<Mutex<ObserverStateMap>>,
    snapshots: Mutex<HashMap<SnapshotCacheKey, CachedSnapshotEntry>>,
}

impl Default for AxObserverRegistry {
    fn default() -> Self {
        Self {
            runner: Mutex::new(None),
            states: Arc::new(Mutex::new(HashMap::new())),
            snapshots: Mutex::new(HashMap::new()),
        }
    }
}

fn handle_observer_cmd(
    cmd: ObserverCmd,
    entries: &mut HashMap<(u32, u64), ObserverEntry>,
    states_shared: &Arc<Mutex<ObserverStateMap>>,
    rl: *mut c_void,
) -> bool {
    match cmd {
        ObserverCmd::Observe {
            pid,
            window_id,
            state,
            ack,
        } => {
            let key = (pid, window_id);
            let want_refcon = Arc::as_ptr(&state) as *mut c_void;
            if let Some(existing) = entries.get_mut(&key) {
                if existing.refcon == want_refcon {
                    existing.last_used = Instant::now();
                    let _ = ack.send(true);
                    return true;
                }
                if let Some(stale) = entries.remove(&key) {
                    stale.teardown(rl);
                }
            }
            if entries.len() >= MAX_ACTIVE_OBSERVERS {
                if let Some(oldest_key) = entries
                    .iter()
                    .min_by_key(|(_, e)| e.last_used)
                    .map(|(k, _)| *k)
                {
                    if let Some(old) = entries.remove(&oldest_key) {
                        old.teardown(rl);
                    }
                    if let Ok(mut states) = states_shared.lock() {
                        states.remove(&oldest_key);
                    }
                }
            }
            let created = create_observer_entry(pid, Arc::clone(&state), rl);
            match created {
                Some(entry) => {
                    entries.insert(key, entry);
                    let _ = ack.send(true);
                }
                None => {
                    if let Ok(mut states) = states_shared.lock() {
                        if states
                            .get(&key)
                            .is_some_and(|(cur, _)| Arc::ptr_eq(cur, &state))
                        {
                            states.remove(&key);
                        }
                    }
                    let _ = ack.send(false);
                }
            }
            true
        }
        ObserverCmd::Unobserve { pid, window_id } => {
            if let Some(old) = entries.remove(&(pid, window_id)) {
                old.teardown(rl);
            }
            true
        }
        ObserverCmd::UnobserveAll => {
            for (_, entry) in entries.drain() {
                entry.teardown(rl);
            }
            true
        }
        ObserverCmd::Stop => false,
    }
}

impl AxObserverRegistry {
    fn ensure_runner(&self) -> Option<(mpsc::Sender<ObserverCmd>, Arc<Mutex<usize>>)> {
        let mut guard = self.runner.lock().ok()?;
        if let Some(ref r) = *guard {
            return Some((r.cmd_tx.clone(), Arc::clone(&r.run_loop_ptr)));
        }

        let (cmd_tx, cmd_rx) = mpsc::channel::<ObserverCmd>();
        let run_loop_ptr = Arc::new(Mutex::new(0usize));
        let rl_slot = Arc::clone(&run_loop_ptr);
        let states_shared = Arc::clone(&self.states);
        let (ready_tx, ready_rx) = mpsc::channel::<()>();

        let handle = thread::Builder::new()
            .name("ax-observer-rl".into())
            .spawn(move || {
                // SAFETY: CFRunLoopGetCurrent returns the current thread's CFRunLoopRef.
                let rl = unsafe { CFRunLoopGetCurrent() };
                if !rl.is_null() {
                    if let Ok(mut slot) = rl_slot.lock() {
                        // SAFETY: retaining rl while stored in rl_slot so wakeup/stop cannot race exit.
                        unsafe { CFRetain(rl) };
                        *slot = rl as usize;
                    }
                }
                let _ = ready_tx.send(());

                let mut entries: HashMap<(u32, u64), ObserverEntry> = HashMap::new();
                let mut last_sweep = Instant::now();

                'outer: loop {
                    // When no observers are registered, block on cmd_rx instead of calling
                    // CFRunLoopRunInMode on an empty runloop (which returns immediately and
                    // would busy-spin a full CPU core).
                    if entries.is_empty() {
                        match cmd_rx.recv() {
                            Ok(cmd) => {
                                if !handle_observer_cmd(cmd, &mut entries, &states_shared, rl) {
                                    break 'outer;
                                }
                            }
                            Err(_) => break 'outer,
                        }
                    }

                    // Drain all queued commands before pumping the runloop.
                    while let Ok(cmd) = cmd_rx.try_recv() {
                        if !handle_observer_cmd(cmd, &mut entries, &states_shared, rl) {
                            break 'outer;
                        }
                    }

                    if entries.is_empty() {
                        continue;
                    }

                    // Periodically prune observers for exited PIDs in lockstep with `states`.
                    if last_sweep.elapsed() >= Duration::from_secs(2) {
                        last_sweep = Instant::now();
                        let dead: Vec<(u32, u64)> = entries
                            .iter()
                            .filter(|(_, e)| !pid_is_alive(e.pid))
                            .map(|(k, _)| *k)
                            .collect();
                        if !dead.is_empty() {
                            for key in &dead {
                                if let Some(entry) = entries.remove(key) {
                                    entry.teardown(rl);
                                }
                            }
                            if let Ok(mut states) = states_shared.lock() {
                                for key in &dead {
                                    states.remove(key);
                                }
                            }
                        }
                    }

                    if entries.is_empty() {
                        continue;
                    }

                    // Pump CFRunLoop briefly so AXObserver callbacks deliver promptly while still
                    // checking control commands with low latency.
                    // SAFETY: running this thread's own CFRunLoop in default mode for 50ms.
                    unsafe {
                        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.05, 1);
                    }
                }

                for (_, entry) in entries.drain() {
                    entry.teardown(rl);
                }

                if let Ok(mut slot) = rl_slot.lock() {
                    let raw_rl = std::mem::replace(&mut *slot, 0) as *mut c_void;
                    if !raw_rl.is_null() {
                        // SAFETY: balances CFRetain performed at thread startup under rl_slot lock.
                        unsafe { CFRelease(raw_rl) };
                    }
                }
            })
            .ok()?;

        let _ = ready_rx.recv_timeout(Duration::from_millis(500));
        *guard = Some(ObserverRunner {
            cmd_tx: cmd_tx.clone(),
            run_loop_ptr: Arc::clone(&run_loop_ptr),
            thread: Some(handle),
        });
        Some((cmd_tx, run_loop_ptr))
    }

    fn wake_runner(run_loop_ptr: &Mutex<usize>) {
        if let Ok(slot) = run_loop_ptr.lock() {
            let rl = *slot as *mut c_void;
            if !rl.is_null() {
                // SAFETY: rl_slot lock guarantees rl remains retained for this call.
                unsafe { CFRunLoopWakeUp(rl) };
            }
        }
    }

    fn upsert_state_entry(&self, key: (u32, u64)) -> Option<UpsertStateResult> {
        let mut states = self.states.lock().ok()?;
        let now = Instant::now();
        if let Some((existing, last_used)) = states.get_mut(&key) {
            *last_used = now;
            return Some((Arc::clone(existing), None));
        }
        let mut evicted = None;
        if states.len() >= MAX_ACTIVE_OBSERVERS {
            if let Some(oldest_key) = states
                .iter()
                .min_by_key(|(_, (_, ts))| *ts)
                .map(|(k, _)| *k)
            {
                states.remove(&oldest_key);
                evicted = Some(oldest_key);
            }
        }
        let state = Arc::new(WindowDirtyState::default());
        states.insert(key, (Arc::clone(&state), now));
        Some((state, evicted))
    }

    /// Ensures an `AXObserver` is active for `(pid, window_id)` and returns its shared state.
    pub fn ensure_observing(&self, pid: u32, window_id: u64) -> Option<Arc<WindowDirtyState>> {
        let key = (pid, window_id);
        let (state, evicted) = self.upsert_state_entry(key)?;

        let (cmd_tx, rl_ptr) = self.ensure_runner()?;
        if let Some((ev_pid, ev_wid)) = evicted {
            let _ = cmd_tx.send(ObserverCmd::Unobserve {
                pid: ev_pid,
                window_id: ev_wid,
            });
        }
        let (ack_tx, ack_rx) = mpsc::channel();
        if cmd_tx
            .send(ObserverCmd::Observe {
                pid,
                window_id,
                state: Arc::clone(&state),
                ack: ack_tx,
            })
            .is_err()
        {
            return None;
        }
        Self::wake_runner(&rl_ptr);
        match ack_rx.recv_timeout(Duration::from_millis(250)) {
            Ok(true) => Some(state),
            _ => None,
        }
    }

    /// Marks any cached snapshot for `window_id` dirty immediately (e.g. after a mutating action).
    pub fn mark_window_dirty(&self, window_id: u64) {
        if let Ok(states) = self.states.lock() {
            for ((_, wid), (state, _)) in states.iter() {
                if *wid == window_id {
                    state.mark_dirty(false);
                }
            }
        }
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.retain(|k, _| k.window_id != window_id);
        }
    }

    /// Returns a cached snapshot if an active `AXObserver` confirms no UI mutation occurred
    /// and the live window metadata matches.
    pub fn get_fresh_snapshot(
        &self,
        key: &SnapshotCacheKey,
        state: &WindowDirtyState,
        live_bounds: Rect,
        live_title: &str,
        live_on_space: bool,
    ) -> Option<TreeSnapshot> {
        if state.is_dirty() {
            return None;
        }
        let current_seq = state.mutation_seq();
        let guard = self.snapshots.lock().ok()?;
        let entry = guard.get(key)?;
        if entry.captured_seq != current_seq {
            return None;
        }
        if entry.captured_at.elapsed() >= SNAPSHOT_CACHE_MAX_AGE {
            return None;
        }
        if entry.window_bounds != live_bounds
            || entry.window_title != live_title
            || entry.on_current_space != live_on_space
        {
            return None;
        }
        let mut snap = entry.snapshot.clone();
        snap.elapsed_ms = 0;
        Some(snap)
    }

    pub fn store_snapshot(
        &self,
        key: SnapshotCacheKey,
        state: &WindowDirtyState,
        captured_seq: u64,
        snapshot: &TreeSnapshot,
    ) {
        if !state.mark_clean_if_unchanged(captured_seq) {
            return;
        }
        let Ok(mut guard) = self.snapshots.lock() else {
            return;
        };
        if guard.len() >= MAX_CACHED_SNAPSHOTS && !guard.contains_key(&key) {
            if let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, e)| e.captured_at)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest);
            }
        }
        guard.insert(
            key,
            CachedSnapshotEntry {
                window_bounds: snapshot.window.bounds,
                window_title: snapshot.window.title.clone(),
                on_current_space: snapshot.window.on_current_space,
                snapshot: snapshot.clone(),
                captured_seq,
                captured_at: Instant::now(),
            },
        );
    }

    /// Cleans up all active `AXObserver`s and cached snapshots (e.g. when all leases drain).
    pub fn clear_all(&self) {
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.clear();
        }
        if let Ok(mut states) = self.states.lock() {
            states.clear();
        }
        if let Ok(guard) = self.runner.lock() {
            if let Some(ref r) = *guard {
                let _ = r.cmd_tx.send(ObserverCmd::UnobserveAll);
                Self::wake_runner(&r.run_loop_ptr);
            }
        }
    }

    /// Stops the dedicated CFRunLoop thread and joins it before returning so no observer
    /// callback can outlive the registry or leak refcon pointers.
    pub fn shutdown(&self) {
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.clear();
        }
        if let Ok(mut states) = self.states.lock() {
            states.clear();
        }
        let runner = self.runner.lock().ok().and_then(|mut g| g.take());
        if let Some(mut r) = runner {
            let _ = r.cmd_tx.send(ObserverCmd::Stop);
            if let Ok(slot) = r.run_loop_ptr.lock() {
                let rl = *slot as *mut c_void;
                if !rl.is_null() {
                    // SAFETY: rl_slot lock guarantees rl remains retained for stop + wakeup.
                    unsafe {
                        CFRunLoopStop(rl);
                        CFRunLoopWakeUp(rl);
                    }
                }
            }
            if let Some(handle) = r.thread.take() {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for AxObserverRegistry {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn create_observer_entry(
    pid: u32,
    state: Arc<WindowDirtyState>,
    rl: *mut c_void,
) -> Option<ObserverEntry> {
    if pid == 0 || rl.is_null() {
        return None;
    }
    let mut observer: *mut c_void = std::ptr::null_mut();
    // SAFETY: AXObserverCreate creates a retained AXObserverRef for `pid`.
    let status = unsafe { AXObserverCreate(pid as i32, on_ax_notification, &mut observer) };
    if status != 0 || observer.is_null() {
        return None;
    }
    // SAFETY: AXUIElementCreateApplication returns a retained AXUIElementRef.
    let app_el = unsafe { AXUIElementCreateApplication(pid as i32) };
    if app_el.is_null() {
        // SAFETY: releasing observer on error path.
        unsafe { CFRelease(observer) };
        return None;
    }
    // SAFETY: AXObserverGetRunLoopSource returns a non-owned CFRunLoopSourceRef owned by observer.
    let source = unsafe { AXObserverGetRunLoopSource(observer) };
    if source.is_null() {
        // SAFETY: releasing owned CF objects on error path.
        unsafe {
            CFRelease(app_el);
            CFRelease(observer);
        }
        return None;
    }

    let refcon = Arc::into_raw(state) as *mut c_void;
    let mut registered = Vec::with_capacity(OBSERVER_NOTIFICATIONS.len());
    for &notif in OBSERVER_NOTIFICATIONS {
        let name = CFString::from_static_string(notif);
        // SAFETY: adding notification to valid observer and app_el with valid Arc refcon.
        let err = unsafe {
            AXObserverAddNotification(observer, app_el, name.as_concrete_TypeRef(), refcon)
        };
        if err == 0 {
            registered.push(notif);
        }
    }

    if registered.is_empty() {
        // SAFETY: no notifications succeeded; release CF objects and reclaim Arc.
        unsafe {
            CFRelease(app_el);
            CFRelease(observer);
            let _ = Arc::from_raw(refcon as *const WindowDirtyState);
        }
        return None;
    }

    // SAFETY: adding valid observer source to this thread's CFRunLoop.
    unsafe { CFRunLoopAddSource(rl, source, kCFRunLoopDefaultMode) };

    Some(ObserverEntry {
        pid,
        observer,
        app_el,
        source,
        refcon,
        registered,
        last_used: Instant::now(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefetch_worker_cap_is_strictly_four() {
        assert_eq!(AX_PREFETCH_WORKERS, 4);
    }

    #[test]
    fn dirty_state_invalidates_and_re_arms_cleanly() {
        let state = WindowDirtyState::default();
        assert!(state.is_dirty());
        let seq0 = state.mutation_seq();
        assert!(state.mark_clean_if_unchanged(seq0));
        assert!(!state.is_dirty());

        state.mark_dirty(false);
        assert!(state.is_dirty());
        assert_eq!(state.mutation_seq(), seq0 + 1);
        assert!(!state.mark_clean_if_unchanged(seq0));
        assert!(state.mark_clean_if_unchanged(seq0 + 1));
        assert!(!state.is_dirty());
    }

    #[test]
    fn prefetch_pool_starts_and_shuts_down_cleanly() {
        let pool = AxPrefetchPool::new();
        let empty = pool.prefetch_siblings(&[], Instant::now() + Duration::from_secs(1));
        assert!(empty.is_empty());
        pool.shutdown();
    }

    #[test]
    fn observer_registry_shuts_down_cleanly() {
        let reg = AxObserverRegistry::default();
        // Spin up the runner thread with 0 entries so it blocks on cmd_rx.recv() rather than spinning.
        assert!(reg.ensure_runner().is_some());
        std::thread::sleep(Duration::from_millis(20));
        reg.clear_all();
        reg.shutdown();
    }

    #[test]
    fn observer_states_evict_single_oldest_entry_without_clearing_active_entries() {
        let reg = AxObserverRegistry::default();
        let mut first_states = Vec::new();
        for i in 0..MAX_ACTIVE_OBSERVERS {
            let (st, evicted) = reg
                .upsert_state_entry((1000 + i as u32, i as u64))
                .expect("upsert");
            assert!(evicted.is_none());
            first_states.push(st);
            std::thread::sleep(Duration::from_millis(1));
        }

        // Adding one more entry evicts ONLY the oldest entry (1000, 0), leaving the other 15 intact.
        let (_newest, evicted) = reg.upsert_state_entry((2000, 99)).expect("upsert past cap");
        assert_eq!(evicted, Some((1000, 0)));

        let map = reg.states.lock().expect("states lock");
        assert_eq!(map.len(), MAX_ACTIVE_OBSERVERS);
        assert!(!map.contains_key(&(1000, 0)));
        assert!(map.contains_key(&(2000, 99)));
        for (idx, st) in first_states.iter().enumerate().skip(1) {
            let (stored, _) = map.get(&(1000 + idx as u32, idx as u64)).expect("kept");
            assert!(
                Arc::ptr_eq(stored, st),
                "existing WindowDirtyState Arc pointer must stay identical for refcon lockstep"
            );
        }
    }
}
