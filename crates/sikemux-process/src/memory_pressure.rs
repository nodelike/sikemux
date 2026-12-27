//! How short of memory the system is, told by the kernel as it changes.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressure {
    Normal,
    Warn,
    Critical,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const NORMAL: usize = 1;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const WARN: usize = 2;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const CRITICAL: usize = 4;

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn decode_level(level: usize) -> Pressure {
    if level & CRITICAL != 0 {
        Pressure::Critical
    } else if level & WARN != 0 {
        Pressure::Warn
    } else {
        Pressure::Normal
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ReconcileState {
    last: Pressure,
    reconcile_scheduled: bool,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Transition {
    emit: Option<Pressure>,
    schedule_reconcile: bool,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl ReconcileState {
    fn new(initial: Pressure) -> Self {
        Self {
            last: initial,
            reconcile_scheduled: initial != Pressure::Normal,
        }
    }

    fn observe(&mut self, next: Pressure) -> Transition {
        let emit = (self.last != next).then(|| {
            self.last = next;
            next
        });
        let schedule_reconcile = next != Pressure::Normal && !self.reconcile_scheduled;
        if schedule_reconcile {
            self.reconcile_scheduled = true;
        }
        Transition {
            emit,
            schedule_reconcile,
        }
    }

    fn reconcile_fired(&mut self, live: Option<Pressure>) -> Transition {
        self.reconcile_scheduled = false;
        match live {
            Some(next) => self.observe(next),
            None => {
                let schedule_reconcile = self.last != Pressure::Normal;
                self.reconcile_scheduled = schedule_reconcile;
                Transition {
                    emit: None,
                    schedule_reconcile,
                }
            }
        }
    }
}

/// Reads the kernel's current memory pressure level directly where supported (macOS sysctl).
pub fn current() -> Option<Pressure> {
    platform::current()
}

/// Calls `changed` with the pressure now and each time it changes, from a
/// thread of its own. Does nothing where the system cannot tell.
pub fn watch(changed: impl Fn(Pressure) + Send + Sync + 'static) {
    platform::watch(Box::new(changed));
}

type Changed = Box<dyn Fn(Pressure) + Send + Sync>;

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::{c_char, c_int, c_void};
    use std::sync::Mutex;

    use super::{decode_level, Changed, Pressure, ReconcileState, CRITICAL, NORMAL, WARN};

    const DISPATCH_TIME_NOW: u64 = 0;
    /// macOS `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` does not reliably deliver a step-down event
    /// from `CRITICAL` (4) to `WARN` (2); reconcile against sysctl while pressure is elevated.
    const RECONCILE_NS: i64 = 5 * 1_000_000_000;

    #[repr(C)]
    struct SourceType {
        _private: [u8; 0],
    }

    extern "C" {
        static _dispatch_source_type_memorypressure: SourceType;
        fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> *mut c_void;
        fn dispatch_get_global_queue(identifier: isize, flags: usize) -> *mut c_void;
        fn dispatch_source_create(
            kind: *const SourceType,
            handle: usize,
            mask: usize,
            queue: *mut c_void,
        ) -> *mut c_void;
        fn dispatch_set_context(object: *mut c_void, context: *mut c_void);
        fn dispatch_source_set_event_handler_f(
            source: *mut c_void,
            handler: extern "C" fn(*mut c_void),
        );
        fn dispatch_source_get_data(source: *mut c_void) -> usize;
        fn dispatch_resume(object: *mut c_void);
        fn dispatch_time(when: u64, delta: i64) -> u64;
        fn dispatch_after_f(
            when: u64,
            queue: *mut c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    struct Watch {
        source: *mut c_void,
        queue: *mut c_void,
        changed: Changed,
        state: Mutex<ReconcileState>,
    }

    pub(super) fn current() -> Option<Pressure> {
        let mut level: c_int = 0;
        let mut size = size_of::<c_int>();
        // SAFETY: the name is NUL-terminated and `level` has `size` bytes.
        let read = unsafe {
            libc::sysctlbyname(
                c"kern.memorystatus_vm_pressure_level".as_ptr(),
                (&raw mut level).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        (read == 0).then(|| decode_level(level.max(0) as usize))
    }

    pub(super) fn watch(changed: Changed) {
        let initial = current().unwrap_or(Pressure::Normal);
        changed(initial);
        // SAFETY: the queue, source, and context live for the rest of the process:
        // none are ever released, so the handlers never see freed objects.
        unsafe {
            let mut queue = dispatch_queue_create(
                c"com.nodelike.sikemux.memory-pressure".as_ptr(),
                std::ptr::null(),
            );
            if queue.is_null() {
                queue = dispatch_get_global_queue(0, 0);
            }
            let source = dispatch_source_create(
                &_dispatch_source_type_memorypressure,
                0,
                NORMAL | WARN | CRITICAL,
                queue,
            );
            if source.is_null() {
                return;
            }
            let state = ReconcileState::new(initial);
            let schedule_initial = state.reconcile_scheduled;
            let watch = Box::into_raw(Box::new(Watch {
                source,
                queue,
                changed,
                state: Mutex::new(state),
            }));
            dispatch_set_context(source, watch.cast());
            dispatch_source_set_event_handler_f(source, fired);
            dispatch_resume(source);
            if schedule_initial {
                schedule_reconcile(watch);
            }
        }
    }

    unsafe fn schedule_reconcile(watch: *mut Watch) {
        let when = dispatch_time(DISPATCH_TIME_NOW, RECONCILE_NS);
        dispatch_after_f(when, (*watch).queue, watch.cast(), reconcile);
    }

    extern "C" fn fired(context: *mut c_void) {
        // SAFETY: the context is the `Watch` that `watch` leaked for this source.
        let watch = unsafe { &*context.cast::<Watch>() };
        // Query live sysctl rather than trusting the coalesced event bitmask from
        // `dispatch_source_get_data`, which can OR `CRITICAL | WARN` after a step-down.
        let next = current().unwrap_or_else(|| {
            // SAFETY: the source is alive, as above.
            let level = unsafe { dispatch_source_get_data(watch.source) };
            decode_level(level)
        });
        let transition = watch
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .observe(next);
        if let Some(pressure) = transition.emit {
            (watch.changed)(pressure);
        }
        if transition.schedule_reconcile {
            // SAFETY: `context` is the leaked `Watch` pointer.
            unsafe { schedule_reconcile(context.cast()) };
        }
    }

    extern "C" fn reconcile(context: *mut c_void) {
        // SAFETY: the context is the `Watch` that `watch` leaked for this source.
        let watch = unsafe { &*context.cast::<Watch>() };
        let live = current();
        let transition = watch
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .reconcile_fired(live);
        if let Some(pressure) = transition.emit {
            (watch.changed)(pressure);
        }
        if transition.schedule_reconcile {
            // SAFETY: `context` is the leaked `Watch` pointer.
            unsafe { schedule_reconcile(context.cast()) };
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::time::{Duration, Instant};

    use super::{Changed, Pressure};

    pub(super) fn current() -> Option<Pressure> {
        None
    }

    /// Some task stalled on memory for half a second in two, the finest an
    /// unprivileged process may ask the kernel to watch.
    const WARN_TRIGGER: &[u8] = b"some 500000 2000000\0";
    /// All non-idle tasks stalled on memory for half a second in two: throttle
    /// shared build jobs to one before systemd-oomd reaches its kill threshold.
    const CRITICAL_TRIGGER: &[u8] = b"full 500000 2000000\0";
    const CALM_AFTER: Duration = Duration::from_secs(30);

    fn open_trigger(trigger: &[u8]) -> Option<File> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/proc/pressure/memory")
            .ok()?;
        file.write_all(trigger).ok()?;
        Some(file)
    }

    pub(super) fn watch(changed: Changed) {
        changed(Pressure::Normal);
        let _ = std::thread::Builder::new()
            .name("sikemux-memory".into())
            .spawn(move || {
                let Some(warn) = open_trigger(WARN_TRIGGER) else {
                    return;
                };
                let critical = open_trigger(CRITICAL_TRIGGER);
                let mut fds = vec![libc::pollfd {
                    fd: warn.as_raw_fd(),
                    events: libc::POLLPRI,
                    revents: 0,
                }];
                if let Some(ref critical) = critical {
                    fds.push(libc::pollfd {
                        fd: critical.as_raw_fd(),
                        events: libc::POLLPRI,
                        revents: 0,
                    });
                }
                let mut current = Pressure::Normal;
                let mut warn_until: Option<Instant> = None;
                let mut critical_until: Option<Instant> = None;
                loop {
                    let now = Instant::now();
                    let next_deadline = [warn_until, critical_until]
                        .into_iter()
                        .flatten()
                        .filter(|deadline| *deadline > now)
                        .min();
                    let timeout_ms = next_deadline.map_or(-1, |deadline| {
                        let ms = deadline.saturating_duration_since(now).as_millis();
                        i32::try_from(ms.max(1)).unwrap_or(i32::MAX)
                    });
                    for fd in &mut fds {
                        fd.revents = 0;
                    }
                    // SAFETY: `fds` points to `fds.len()` valid pollfds.
                    let ready = unsafe {
                        libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms)
                    };
                    if ready < 0 {
                        if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
                        {
                            continue;
                        }
                        return;
                    }
                    if fds.iter().any(|fd| fd.revents & libc::POLLERR != 0) {
                        return;
                    }
                    let now = Instant::now();
                    if fds
                        .first()
                        .is_some_and(|fd| fd.revents & libc::POLLPRI != 0)
                    {
                        warn_until = Some(now + CALM_AFTER);
                    }
                    if fds.get(1).is_some_and(|fd| fd.revents & libc::POLLPRI != 0) {
                        critical_until = Some(now + CALM_AFTER);
                    }
                    if warn_until.is_some_and(|until| now >= until) {
                        warn_until = None;
                    }
                    if critical_until.is_some_and(|until| now >= until) {
                        critical_until = None;
                    }
                    let next = if critical_until.is_some() {
                        Pressure::Critical
                    } else if warn_until.is_some() {
                        Pressure::Warn
                    } else {
                        Pressure::Normal
                    };
                    if next != current {
                        current = next;
                        changed(current);
                    }
                }
            });
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod platform {
    pub(super) fn current() -> Option<super::Pressure> {
        None
    }

    pub(super) fn watch(_: super::Changed) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_level_maps_macos_sysctl_values() {
        assert_eq!(decode_level(NORMAL), Pressure::Normal);
        assert_eq!(decode_level(WARN), Pressure::Warn);
        assert_eq!(decode_level(CRITICAL), Pressure::Critical);
        assert_eq!(decode_level(0), Pressure::Normal);
    }

    #[test]
    fn reconcile_steps_down_from_critical_to_warn_and_stops_at_normal() {
        let mut state = ReconcileState::new(Pressure::Normal);
        assert!(!state.reconcile_scheduled);

        let t = state.observe(Pressure::Critical);
        assert_eq!(
            t,
            Transition {
                emit: Some(Pressure::Critical),
                schedule_reconcile: true,
            }
        );

        // Duplicate Critical while reconcile is already armed emits nothing and schedules no duplicate timer.
        let t = state.observe(Pressure::Critical);
        assert_eq!(
            t,
            Transition {
                emit: None,
                schedule_reconcile: false,
            }
        );

        // Reconcile polls live sysctl and detects step-down from Critical (4) to Warn (2).
        let t = state.reconcile_fired(Some(Pressure::Warn));
        assert_eq!(
            t,
            Transition {
                emit: Some(Pressure::Warn),
                schedule_reconcile: true,
            }
        );

        // Transient sysctl failure while still Warn keeps reconciling.
        let t = state.reconcile_fired(None);
        assert_eq!(
            t,
            Transition {
                emit: None,
                schedule_reconcile: true,
            }
        );

        // Once pressure returns to Normal (1), emit Normal and stop scheduling timers.
        let t = state.reconcile_fired(Some(Pressure::Normal));
        assert_eq!(
            t,
            Transition {
                emit: Some(Pressure::Normal),
                schedule_reconcile: false,
            }
        );
        assert!(!state.reconcile_scheduled);
    }
}
