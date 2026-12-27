use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

use super::{StopPhase, StopStep};

/// A core has no console or window to be asked through, so it is forced at once.
pub(super) const STOPS: [StopStep; 1] =
    [(StopPhase::ForceStopping, terminate, Duration::from_secs(2))];

pub(super) fn wait_for_exit(pid: u32, deadline: Instant) -> bool {
    // SAFETY: the handle is checked before use and closed after.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            return true;
        }
        let wait_ms = u32::try_from(
            deadline
                .saturating_duration_since(Instant::now())
                .as_millis(),
        )
        .unwrap_or(u32::MAX);
        let waited = WaitForSingleObject(process, wait_ms);
        CloseHandle(process);
        waited == WAIT_OBJECT_0
    }
}

fn terminate(pid: u32) {
    // SAFETY: the handle is checked before use and closed after; ending a process by id is
    // what the call is for.
    unsafe {
        let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if process.is_null() {
            return;
        }
        TerminateProcess(process, 1);
        CloseHandle(process);
    }
}
