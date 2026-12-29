//! What the core asks of a feature that keeps state, so that starting, stopping, handing over
//! and a client leaving walk one list and a new feature joins them by being on it. `run_core`
//! starts what keeps no state of its own.

use std::sync::Arc;
use std::time::{Duration, Instant};

use sikemux_process::lanes::Lane;
use tokio::task::JoinHandle;

use super::connection::ClientId;
use super::wake::{self, Wake};
use super::Core;

pub trait Part: Send + Sync {
    /// The tasks it runs for as long as the core does.
    fn start(&self, _core: &Arc<Core>) -> Vec<JoinHandle<()>> {
        Vec::new()
    }

    /// Waits until every change so far is on disk, for a core about to stop or hand over.
    fn flush(&self) {}

    /// Like [`Part::flush`], bounded by `deadline`. Returns `false` if flushing was still pending
    /// when `deadline` expired.
    fn flush_until(&self, _deadline: Instant) -> bool {
        self.flush();
        true
    }

    /// Lets go of what a connection that has gone held.
    fn client_gone(&self, _core: &Arc<Core>, _client: ClientId) {}
}

/// Runs `work` each time the wake `of` the core is woken.
pub fn on_wake(core: &Arc<Core>, of: fn(&Core) -> &Wake, work: fn(&Arc<Core>)) -> JoinHandle<()> {
    sikemux_base::runtime::spawn_task(wake::serve(core.clone(), of, work))
}

/// Coalesces wakes for `debounce` and runs blocking `work` on `lane` off the async pool.
pub fn on_wake_debounced_on_lane(
    core: &Arc<Core>,
    of: fn(&Core) -> &Wake,
    debounce: Duration,
    lane: Lane,
    tag: &'static str,
    work: fn(&Arc<Core>),
) -> JoinHandle<()> {
    sikemux_base::runtime::spawn_task(wake::serve_debounced_on_lane(
        core.clone(),
        of,
        debounce,
        lane,
        tag,
        work,
    ))
}
