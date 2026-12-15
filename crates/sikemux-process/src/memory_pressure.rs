//! How short of memory the system is, told by the kernel as it changes.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressure {
    Normal,
    Warn,
    Critical,
}

/// Calls `changed` with the pressure now and each time it changes, from a
/// thread of its own. Does nothing where the system cannot tell.
pub fn watch(changed: impl Fn(Pressure) + Send + Sync + 'static) {
    platform::watch(Box::new(changed));
}

type Changed = Box<dyn Fn(Pressure) + Send + Sync>;

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::{c_int, c_void};

    use super::{Changed, Pressure};

    const NORMAL: usize = 1;
    const WARN: usize = 2;
    const CRITICAL: usize = 4;

    #[repr(C)]
    struct SourceType {
        _private: [u8; 0],
    }

    extern "C" {
        static _dispatch_source_type_memorypressure: SourceType;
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
    }

    struct Watch {
        source: *mut c_void,
        changed: Changed,
    }

    pub(super) fn watch(changed: Changed) {
        changed(now());
        // SAFETY: the source and its context live for the rest of the process:
        // neither is ever released, so the handler never sees a freed one.
        unsafe {
            let source = dispatch_source_create(
                &_dispatch_source_type_memorypressure,
                0,
                NORMAL | WARN | CRITICAL,
                dispatch_get_global_queue(0, 0),
            );
            if source.is_null() {
                return;
            }
            let watch = Box::into_raw(Box::new(Watch { source, changed }));
            dispatch_set_context(source, watch.cast());
            dispatch_source_set_event_handler_f(source, fired);
            dispatch_resume(source);
        }
    }

    extern "C" fn fired(context: *mut c_void) {
        // SAFETY: the context is the `Watch` that `watch` leaked for this source.
        let watch = unsafe { &*context.cast::<Watch>() };
        // SAFETY: the source is alive, as above.
        let level = unsafe { dispatch_source_get_data(watch.source) };
        (watch.changed)(pressure(level));
    }

    fn now() -> Pressure {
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
        if read == 0 {
            pressure(level.max(0) as usize)
        } else {
            Pressure::Normal
        }
    }

    fn pressure(level: usize) -> Pressure {
        if level & CRITICAL != 0 {
            Pressure::Critical
        } else if level & WARN != 0 {
            Pressure::Warn
        } else {
            Pressure::Normal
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
    pub(super) fn watch(_: super::Changed) {}
}
