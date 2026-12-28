//! The async runtime an engine's own tasks run on, such as the browser's or
//! the simulator's. The app hands its runtime over once, since their work can
//! start on any thread, the main one included.

use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;

use tokio::runtime::Handle;
use tokio::task::JoinHandle;

type BoxedTask = Pin<Box<dyn Future<Output = ()> + Send>>;

static RUNTIME: OnceLock<Handle> = OnceLock::new();

pub fn set(handle: Handle) {
    let _ = RUNTIME.set(handle);
}

// Type-erase spawned futures through a single non-generic tokio::spawn instantiation
// so callers do not each monomorphize tokio's task harness and vtable.
fn spawn_boxed(work: BoxedTask) {
    match RUNTIME.get() {
        Some(runtime) => {
            runtime.spawn(work);
        }
        None => {
            tokio::spawn(work);
        }
    }
}

fn try_spawn_boxed(work: BoxedTask) -> bool {
    if let Some(runtime) = RUNTIME.get() {
        runtime.spawn(work);
        return true;
    }
    if let Ok(handle) = Handle::try_current() {
        handle.spawn(work);
        return true;
    }
    false
}

fn spawn_task_boxed(work: BoxedTask) -> JoinHandle<()> {
    tokio::spawn(work)
}

pub fn spawn<F>(work: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    spawn_boxed(Box::pin(work));
}

pub fn try_spawn<F>(work: F) -> bool
where
    F: Future<Output = ()> + Send + 'static,
{
    try_spawn_boxed(Box::pin(work))
}

/// Spawns on the current Tokio runtime via one shared task harness.
pub fn spawn_task<F>(work: F) -> JoinHandle<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    spawn_task_boxed(Box::pin(work))
}

/// Waits on `work` from a thread that is not one of the runtime's own.
pub fn block_on<F: Future>(work: F) -> F::Output {
    match RUNTIME.get() {
        Some(runtime) => runtime.block_on(work),
        None => {
            #[expect(
                clippy::expect_used,
                reason = "a thread that cannot start a runtime cannot run the work at all"
            )]
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime for one call");
            runtime.block_on(work)
        }
    }
}
