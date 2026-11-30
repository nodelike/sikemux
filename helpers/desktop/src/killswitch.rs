use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::state::AbortSignal;

/// RAII lease that arms the OS physical Escape kill-switch ONLY while a mutation
/// action is executing, keeping idle overhead at zero.
pub struct KillSwitchGuard {
    stop: Arc<AtomicBool>,
    #[cfg(target_os = "macos")]
    run_loop: Option<usize>,
    #[cfg(windows)]
    thread_id: u32,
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
        if let Some(rl) = self.run_loop.take() {
            macos::stop_run_loop(rl);
        }
        #[cfg(windows)]
        if self.thread_id != 0 {
            windows_hook::post_quit(self.thread_id);
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};

    use super::KillSwitchGuard;
    use crate::state::AbortSignal;

    const K_CG_SESSION_EVENT_TAP: u32 = 1;
    const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
    const K_CG_EVENT_TAP_OPTION_LISTEN_ONLY: u32 = 1;
    const K_CG_EVENT_KEY_DOWN: u32 = 10;
    const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;
    const K_CG_EVENT_SOURCE_UNIX_PROCESS_ID: u32 = 41;
    const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;
    const ESCAPE_KEYCODE: i64 = 53;
    const SYNTHETIC_TAG: i64 = 0x5349_4B45; // "SIKE"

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
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFMachPortCreateRunLoopSource(
            allocator: *const c_void,
            port: *mut c_void,
            order: isize,
        ) -> *mut c_void;
        fn CFRunLoopGetCurrent() -> *mut c_void;
        fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
        fn CFRunLoopRun();
        fn CFRunLoopStop(rl: *mut c_void);
        fn CFRelease(cf: *const c_void);
        static kCFRunLoopCommonModes: *const c_void;
    }

    struct TapContext {
        abort: AbortSignal,
        own_pid: i64,
    }

    unsafe extern "C" fn callback(
        _proxy: *mut c_void,
        event_type: u32,
        event: *mut c_void,
        user_info: *mut c_void,
    ) -> *mut c_void {
        if event_type == K_CG_EVENT_KEY_DOWN && !event.is_null() && !user_info.is_null() {
            // SAFETY: user_info points to a Box<TapContext> kept alive for the run loop lifetime.
            let ctx = unsafe { &*(user_info as *const TapContext) };
            // SAFETY: event is a valid CGEventRef passed by CoreGraphics.
            let keycode =
                unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE) };
            if keycode == ESCAPE_KEYCODE {
                // SAFETY: reading standard CGEvent integer fields from a valid event.
                let src_pid = unsafe {
                    CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_UNIX_PROCESS_ID)
                };
                // SAFETY: reading user data tag to ignore our own synthetic keystrokes.
                let user_data =
                    unsafe { CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA) };
                if src_pid != ctx.own_pid && user_data != SYNTHETIC_TAG {
                    ctx.abort.trigger();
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
            });
            let ctx_ptr = Box::into_raw(ctx);
            let mask = 1u64 << K_CG_EVENT_KEY_DOWN;
            // SAFETY: valid CGEventTapCreate parameters; callback only reads ctx_ptr while run loop lives.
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
            // SAFETY: tap is non-null CFMachPortRef.
            let source = unsafe { CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0) };
            if source.is_null() {
                let _ = tx.send(None);
                // SAFETY: releasing tap and reclaiming Box before returning.
                unsafe {
                    CFRelease(tap);
                    let _ = Box::from_raw(ctx_ptr);
                }
                return;
            }
            // SAFETY: attaching tap source to current thread's CFRunLoop.
            let rl = unsafe {
                let rl = CFRunLoopGetCurrent();
                CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
                CGEventTapEnable(tap, true);
                rl
            };
            let _ = tx.send(Some(rl as usize));
            if !stop_thread.load(Ordering::SeqCst) {
                // SAFETY: runs current thread's run loop until CFRunLoopStop is called on Drop.
                unsafe { CFRunLoopRun() };
            }
            // SAFETY: run loop has stopped; disable and release resources before freeing TapContext.
            unsafe {
                CGEventTapEnable(tap, false);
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
            // SAFETY: CFRunLoopStop is thread-safe and `rl` stays valid until the thread joins.
            unsafe { CFRunLoopStop(rl as *mut c_void) };
        }
    }
}

#[cfg(windows)]
mod windows_hook {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc, OnceLock};

    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
        KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_QUIT,
    };

    use super::KillSwitchGuard;
    use crate::state::AbortSignal;

    static ACTIVE_ABORT: OnceLock<std::sync::Mutex<Option<AbortSignal>>> = OnceLock::new();

    unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 && wparam.0 as u32 == WM_KEYDOWN && lparam.0 != 0 {
            // SAFETY: for WH_KEYBOARD_LL with code >= 0, lparam points to KBDLLHOOKSTRUCT.
            let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let injected = (info.flags.0 & LLKHF_INJECTED.0) != 0;
            if !injected && info.vkCode == u32::from(VK_ESCAPE.0) {
                if let Some(slot) = ACTIVE_ABORT.get() {
                    if let Ok(guard) = slot.lock() {
                        if let Some(signal) = guard.as_ref() {
                            signal.trigger();
                        }
                    }
                }
            }
        }
        // SAFETY: forwarding to the next hook in the Windows hook chain.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    pub fn arm(abort: AbortSignal, stop: Arc<AtomicBool>) -> KillSwitchGuard {
        let slot = ACTIVE_ABORT.get_or_init(|| std::sync::Mutex::new(None));
        if let Ok(mut guard) = slot.lock() {
            *guard = Some(abort);
        }
        let (tx, rx) = mpsc::channel::<u32>();
        let stop_thread = Arc::clone(&stop);
        let join = std::thread::spawn(move || {
            // SAFETY: Win32 GetCurrentThreadId has no safety preconditions.
            let tid = unsafe { GetCurrentThreadId() };
            // SAFETY: installing a thread-local low-level keyboard hook.
            let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), None, 0) };
            let Ok(hook) = hook else {
                let _ = tx.send(0);
                return;
            };
            let _ = tx.send(tid);
            let mut msg = MSG::default();
            while !stop_thread.load(Ordering::SeqCst) {
                // SAFETY: pumping messages for the low-level keyboard hook until WM_QUIT.
                let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                if status.0 <= 0 {
                    break;
                }
            }
            // SAFETY: unhooking our installed low-level keyboard hook before thread exit.
            let _ = unsafe { UnhookWindowsHookEx(hook) };
        });
        let thread_id = rx.recv().unwrap_or(0);
        KillSwitchGuard {
            stop,
            thread_id,
            join: Some(join),
        }
    }

    pub fn post_quit(thread_id: u32) {
        // SAFETY: PostThreadMessageW safely wakes GetMessageW with WM_QUIT.
        let _ = unsafe { PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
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
        // Only arm an X11 polling listener when DISPLAY is set and we are not on pure Wayland.
        if std::env::var_os("DISPLAY").is_none() {
            return KillSwitchGuard { stop, join: None };
        }
        let stop_thread = Arc::clone(&stop);
        let join = std::thread::spawn(move || {
            use x11rb::connection::Connection;
            use x11rb::protocol::xproto::ConnectionExt;
            let Ok((conn, _)) = x11rb::connect(None) else {
                return;
            };
            // Keycode 9 is standard evdev Escape on Xorg/XWayland.
            while !stop_thread.load(Ordering::SeqCst) {
                if let Ok(cookie) = conn.query_keymap() {
                    if let Ok(reply) = cookie.reply() {
                        if reply.keys.get(1).is_some_and(|byte| (byte & (1 << 1)) != 0) {
                            abort.trigger();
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
