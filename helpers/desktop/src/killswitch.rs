use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::state::AbortSignal;

/// RAII lease that arms the OS physical Escape kill-switch while a drive session
/// or action is executing, keeping idle overhead at zero.
pub struct KillSwitchGuard {
    stop: Arc<AtomicBool>,
    #[cfg(target_os = "macos")]
    run_loop: Option<usize>,
    #[cfg(windows)]
    wake_event: usize,
    #[cfg(windows)]
    reg_id: u64,
    join: Option<std::thread::JoinHandle<()>>,
}

impl KillSwitchGuard {
    pub fn arm(abort: AbortSignal) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        #[cfg(target_os = "macos")]
        {
            macos::arm(abort, stop)
        }
        #[cfg(windows)]
        {
            windows_hook::arm(abort, stop)
        }
        #[cfg(target_os = "linux")]
        {
            linux_hook::arm(abort, stop)
        }
        #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
        {
            let _ = abort;
            Self { stop, join: None }
        }
    }
}

impl Drop for KillSwitchGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        #[cfg(target_os = "macos")]
        let retained_rl = self.run_loop.take();
        #[cfg(target_os = "macos")]
        if let Some(rl) = retained_rl {
            macos::stop_run_loop(rl);
        }
        #[cfg(windows)]
        if self.wake_event != 0 {
            windows_hook::signal_event(self.wake_event);
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
        #[cfg(target_os = "macos")]
        if let Some(rl) = retained_rl {
            macos::release_run_loop(rl);
        }
        #[cfg(windows)]
        {
            windows_hook::unregister(self.reg_id);
            if self.wake_event != 0 {
                windows_hook::close_event(self.wake_event);
                self.wake_event = 0;
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
    use std::sync::{mpsc, Arc};

    use super::KillSwitchGuard;
    use crate::state::AbortSignal;

    const K_CG_SESSION_EVENT_TAP: u32 = 1;
    const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
    const K_CG_EVENT_TAP_OPTION_LISTEN_ONLY: u32 = 1;
    const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
    const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;
    const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
    const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
    const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
    const K_CG_EVENT_KEY_DOWN: u32 = 10;
    const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;
    const K_CG_EVENT_SOURCE_UNIX_PROCESS_ID: u32 = 41;
    const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;
    const ESCAPE_KEYCODE: i64 = 53;
    const SYNTHETIC_TAG: i64 = 0x5349_4B45; // "SIKE"

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    type CGEventTapCallback = unsafe extern "C" fn(
        proxy: *mut c_void,
        event_type: u32,
        event: *mut c_void,
        user_info: *mut c_void,
    ) -> *mut c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightListenEventAccess() -> bool;
        fn CGEventTapCreate(
            tap: u32,
            place: u32,
            options: u32,
            events_of_interest: u64,
            callback: CGEventTapCallback,
            user_info: *mut c_void,
        ) -> *mut c_void;
        fn CGEventTapEnable(tap: *mut c_void, enable: bool);
        fn CGEventGetIntegerValueField(event: *mut c_void, field: u32) -> i64;
        fn CGEventGetLocation(event: *mut c_void) -> CGPoint;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFMachPortCreateRunLoopSource(
            allocator: *const c_void,
            port: *mut c_void,
            order: isize,
        ) -> *mut c_void;
        fn CFMachPortInvalidate(port: *mut c_void);
        fn CFRunLoopGetCurrent() -> *mut c_void;
        fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
        fn CFRunLoopRemoveSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
        fn CFRunLoopRunInMode(
            mode: *const c_void,
            seconds: f64,
            return_after_source_handled: u8,
        ) -> i32;
        fn CFRunLoopStop(rl: *mut c_void);
        fn CFRetain(cf: *const c_void) -> *const c_void;
        fn CFRelease(cf: *const c_void);
        static kCFRunLoopCommonModes: *const c_void;
        static kCFRunLoopDefaultMode: *const c_void;
    }

    struct TapContext {
        abort: AbortSignal,
        own_pid: i64,
        tap: AtomicPtr<c_void>,
        stop: Arc<AtomicBool>,
    }

    unsafe extern "C" fn callback(
        _proxy: *mut c_void,
        event_type: u32,
        event: *mut c_void,
        user_info: *mut c_void,
    ) -> *mut c_void {
        if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT
            || event_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT
        {
            if !user_info.is_null() {
                // SAFETY: user_info points to a Box<TapContext> kept alive until tap is invalidated.
                let ctx = unsafe { &*(user_info as *const TapContext) };
                if !ctx.stop.load(Ordering::Acquire) {
                    let tap = ctx.tap.load(Ordering::Acquire);
                    if !tap.is_null() {
                        // SAFETY: tap is a valid CFMachPortRef until shutdown invalidates it.
                        unsafe { CGEventTapEnable(tap, true) };
                    }
                }
            }
            return event;
        }
        if !event.is_null() && !user_info.is_null() {
            // SAFETY: user_info points to a Box<TapContext> kept alive until tap is invalidated.
            let ctx = unsafe { &*(user_info as *const TapContext) };
            // SAFETY: reading standard CGEvent integer fields from a valid event.
            let src_pid =
                unsafe { CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_UNIX_PROCESS_ID) };
            // SAFETY: reading user data tag to ignore our own synthetic events.
            let user_data =
                unsafe { CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA) };
            if src_pid != ctx.own_pid && user_data != SYNTHETIC_TAG {
                match event_type {
                    K_CG_EVENT_KEY_DOWN => {
                        ctx.abort.note_human_key();
                        // SAFETY: event is a valid CGEventRef passed by CoreGraphics.
                        let keycode = unsafe {
                            CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE)
                        };
                        if keycode == ESCAPE_KEYCODE {
                            ctx.abort.trigger_escape();
                        }
                    }
                    K_CG_EVENT_LEFT_MOUSE_DOWN | K_CG_EVENT_RIGHT_MOUSE_DOWN => {
                        ctx.abort.note_human_click();
                    }
                    K_CG_EVENT_MOUSE_MOVED => {
                        // SAFETY: event is a valid mouse CGEventRef.
                        let pt = unsafe { CGEventGetLocation(event) };
                        ctx.abort.note_human_mouse_move(pt.x, pt.y);
                    }
                    _ => {}
                }
            }
        }
        event
    }

    pub fn arm(abort: AbortSignal, stop: Arc<AtomicBool>) -> KillSwitchGuard {
        // SAFETY: read-only preflight check; never triggers an OS permission prompt.
        if !unsafe { CGPreflightListenEventAccess() } {
            return KillSwitchGuard {
                stop,
                run_loop: None,
                join: None,
            };
        }
        let (tx, rx) = mpsc::channel::<Option<usize>>();
        let stop_thread = Arc::clone(&stop);
        let join = std::thread::spawn(move || {
            let ctx = Box::new(TapContext {
                abort,
                own_pid: i64::from(std::process::id()),
                tap: AtomicPtr::new(std::ptr::null_mut()),
                stop: Arc::clone(&stop_thread),
            });
            let ctx_ptr = Box::into_raw(ctx);
            let mask = (1u64 << K_CG_EVENT_KEY_DOWN)
                | (1u64 << K_CG_EVENT_MOUSE_MOVED)
                | (1u64 << K_CG_EVENT_LEFT_MOUSE_DOWN)
                | (1u64 << K_CG_EVENT_RIGHT_MOUSE_DOWN);
            // SAFETY: valid CGEventTapCreate parameters; callback only reads ctx_ptr while tap is valid.
            let tap = unsafe {
                CGEventTapCreate(
                    K_CG_SESSION_EVENT_TAP,
                    K_CG_HEAD_INSERT_EVENT_TAP,
                    K_CG_EVENT_TAP_OPTION_LISTEN_ONLY,
                    mask,
                    callback,
                    ctx_ptr as *mut c_void,
                )
            };
            if tap.is_null() {
                let _ = tx.send(None);
                // SAFETY: tap creation failed so no callback can run; reclaim Box.
                let _ = unsafe { Box::from_raw(ctx_ptr) };
                return;
            }
            // SAFETY: ctx_ptr is exclusively owned here before enabling the tap.
            unsafe { (*ctx_ptr).tap.store(tap, Ordering::Release) };
            // SAFETY: tap is non-null CFMachPortRef.
            let source = unsafe { CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0) };
            if source.is_null() {
                let _ = tx.send(None);
                // SAFETY: invalidating and releasing tap before reclaiming Box.
                unsafe {
                    (*ctx_ptr)
                        .tap
                        .store(std::ptr::null_mut(), Ordering::Release);
                    CFMachPortInvalidate(tap);
                    CFRelease(tap);
                    let _ = Box::from_raw(ctx_ptr);
                }
                return;
            }
            // SAFETY: attaching tap source to current thread's CFRunLoop and retaining rl for parent.
            let rl = unsafe {
                let rl = CFRunLoopGetCurrent();
                CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
                CGEventTapEnable(tap, true);
                CFRetain(rl);
                rl
            };
            if tx.send(Some(rl as usize)).is_err() {
                // SAFETY: parent dropped before receiving rl; balance CFRetain here.
                unsafe { CFRelease(rl) };
            }
            while !stop_thread.load(Ordering::SeqCst) {
                // SAFETY: kCFRunLoopDefaultMode runs all common-mode sources with a 50ms timeout.
                unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.05, 0) };
            }
            // SAFETY: disable, detach, and invalidate tap before freeing TapContext.
            unsafe {
                (*ctx_ptr)
                    .tap
                    .store(std::ptr::null_mut(), Ordering::Release);
                CGEventTapEnable(tap, false);
                CFRunLoopRemoveSource(rl, source, kCFRunLoopCommonModes);
                CFMachPortInvalidate(tap);
                CFRelease(source);
                CFRelease(tap);
                let _ = Box::from_raw(ctx_ptr);
            }
        });
        let run_loop = rx.recv().ok().flatten();
        KillSwitchGuard {
            stop,
            run_loop,
            join: Some(join),
        }
    }

    pub fn stop_run_loop(rl: usize) {
        if rl != 0 {
            // SAFETY: `rl` was retained before being sent to parent and is released after join.
            unsafe { CFRunLoopStop(rl as *mut c_void) };
        }
    }

    pub fn release_run_loop(rl: usize) {
        if rl != 0 {
            // SAFETY: balances CFRetain performed in the worker thread before tx.send.
            unsafe { CFRelease(rl as *const c_void) };
        }
    }
}

#[cfg(windows)]
mod windows_hook {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Mutex, OnceLock};

    use windows::Win32::Foundation::{CloseHandle, HANDLE, LPARAM, LRESULT, WAIT_OBJECT_0, WPARAM};
    use windows::Win32::System::Threading::{CreateEventW, SetEvent};
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, MsgWaitForMultipleObjects, PeekMessageW,
        SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
        MSG, PM_NOREMOVE, PM_REMOVE, QS_ALLINPUT, WH_KEYBOARD_LL, WM_KEYDOWN, WM_USER,
    };

    use super::KillSwitchGuard;
    use crate::state::AbortSignal;

    static NEXT_REG_ID: AtomicU64 = AtomicU64::new(1);
    static ACTIVE_ABORTS: OnceLock<Mutex<Vec<(u64, AbortSignal)>>> = OnceLock::new();

    unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 && wparam.0 as u32 == WM_KEYDOWN && lparam.0 != 0 {
            // SAFETY: for WH_KEYBOARD_LL with code >= 0, lparam points to KBDLLHOOKSTRUCT.
            let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let injected = (info.flags.0 & LLKHF_INJECTED.0) != 0;
            if !injected && info.vkCode == u32::from(VK_ESCAPE.0) {
                if let Some(list) = ACTIVE_ABORTS.get() {
                    if let Ok(guard) = list.lock() {
                        for (_, signal) in guard.iter() {
                            signal.trigger_escape();
                        }
                    }
                }
            }
        }
        // SAFETY: forwarding to the next hook in the Windows hook chain.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    pub fn arm(abort: AbortSignal, stop: Arc<AtomicBool>) -> KillSwitchGuard {
        let reg_id = NEXT_REG_ID.fetch_add(1, Ordering::SeqCst);
        let list = ACTIVE_ABORTS.get_or_init(|| Mutex::new(Vec::new()));
        if let Ok(mut guard) = list.lock() {
            guard.push((reg_id, abort));
        }

        // SAFETY: creating an unnamed manual-reset Win32 Event to wake MsgWaitForMultipleObjects.
        let Ok(event) = (unsafe { CreateEventW(None, true, false, None) }) else {
            unregister(reg_id);
            return KillSwitchGuard {
                stop,
                wake_event: 0,
                reg_id: 0,
                join: None,
            };
        };
        let event_raw = event.0 as usize;

        let (tx, rx) = mpsc::channel::<bool>();
        let stop_thread = Arc::clone(&stop);
        let join = std::thread::spawn(move || {
            let mut msg = MSG::default();
            // SAFETY: PeekMessageW creates the thread's message queue before installing the hook.
            let _ = unsafe { PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE) };
            // SAFETY: installing a low-level keyboard hook pumped by this thread.
            let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), None, 0) };
            let Ok(hook) = hook else {
                let _ = tx.send(false);
                return;
            };
            let _ = tx.send(true);
            let handles = [HANDLE(event_raw as *mut std::ffi::c_void)];
            while !stop_thread.load(Ordering::SeqCst) {
                // SAFETY: waiting on owned wake event or any queued Win32 hook messages.
                let wait =
                    unsafe { MsgWaitForMultipleObjects(Some(&handles), false, 50, QS_ALLINPUT) };
                if wait == WAIT_OBJECT_0 {
                    break;
                }
                // SAFETY: draining pending messages for the low-level keyboard hook.
                while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() } {
                    // SAFETY: translating a valid MSG retrieved by PeekMessageW.
                    let _ = unsafe { TranslateMessage(&msg) };
                    // SAFETY: dispatching a valid MSG retrieved by PeekMessageW.
                    let _ = unsafe { DispatchMessageW(&msg) };
                }
            }
            // SAFETY: unhooking our installed low-level keyboard hook before thread exit.
            let _ = unsafe { UnhookWindowsHookEx(hook) };
        });

        let ok = rx.recv().unwrap_or(false);
        if !ok {
            let _ = join.join();
            unregister(reg_id);
            close_event(event_raw);
            return KillSwitchGuard {
                stop,
                wake_event: 0,
                reg_id: 0,
                join: None,
            };
        }
        KillSwitchGuard {
            stop,
            wake_event: event_raw,
            reg_id,
            join: Some(join),
        }
    }

    pub fn signal_event(event_raw: usize) {
        if event_raw != 0 {
            // SAFETY: event_raw is an owned Win32 Event handle valid until close_event after join.
            let _ = unsafe { SetEvent(HANDLE(event_raw as *mut std::ffi::c_void)) };
        }
    }

    pub fn close_event(event_raw: usize) {
        if event_raw != 0 {
            // SAFETY: closing owned Win32 Event handle after worker thread has exited.
            let _ = unsafe { CloseHandle(HANDLE(event_raw as *mut std::ffi::c_void)) };
        }
    }

    pub fn unregister(reg_id: u64) {
        if reg_id == 0 {
            return;
        }
        if let Some(list) = ACTIVE_ABORTS.get() {
            if let Ok(mut guard) = list.lock() {
                guard.retain(|(id, _)| *id != reg_id);
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_hook {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use super::KillSwitchGuard;
    use crate::state::AbortSignal;

    pub fn arm(abort: AbortSignal, stop: Arc<AtomicBool>) -> KillSwitchGuard {
        if std::env::var_os("DISPLAY").is_none() {
            return KillSwitchGuard { stop, join: None };
        }
        let stop_thread = Arc::clone(&stop);
        let join = std::thread::spawn(move || {
            use x11rb::protocol::xproto::ConnectionExt;
            let Ok((conn, _)) = x11rb::connect(None) else {
                return;
            };
            // Keycode 9 is standard evdev Escape on Xorg/XWayland.
            while !stop_thread.load(Ordering::SeqCst) {
                if let Ok(cookie) = conn.query_keymap() {
                    if let Ok(reply) = cookie.reply() {
                        if reply.keys.get(1).is_some_and(|byte| (byte & (1 << 1)) != 0) {
                            abort.trigger_escape();
                            break;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        });
        KillSwitchGuard {
            stop,
            join: Some(join),
        }
    }
}
