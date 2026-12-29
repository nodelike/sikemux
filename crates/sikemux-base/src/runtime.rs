//! The async runtime an engine's own tasks run on, such as the browser's or
//! the simulator's. The app hands its runtime over once, since their work can
//! start on any thread, the main one included.

use std::any::Any;
use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::OnceLock;
use std::task::{Context, Poll};

use tokio::runtime::Handle;
use tokio::task::JoinHandle;

type BoxedTask = Pin<Box<dyn Future<Output = ()> + Send>>;
type AnySend = Box<dyn Any + Send>;
type BoxedAnyTask = Pin<Box<dyn Future<Output = AnySend> + Send>>;

#[derive(Debug)]
pub struct TaskJoinError(String);

impl fmt::Display for TaskJoinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TaskJoinError {}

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

fn spawn_task_any_boxed(work: BoxedAnyTask) -> JoinHandle<AnySend> {
    tokio::spawn(work)
}

fn spawn_blocking_unit_boxed(work: Box<dyn FnOnce() + Send>) -> JoinHandle<()> {
    tokio::task::spawn_blocking(work)
}

fn spawn_blocking_any_boxed(work: Box<dyn FnOnce() -> AnySend + Send>) -> JoinHandle<AnySend> {
    tokio::task::spawn_blocking(work)
}

fn poll_any_join(
    handle: &mut JoinHandle<AnySend>,
    cx: &mut Context<'_>,
) -> Poll<Result<AnySend, TaskJoinError>> {
    Pin::new(handle)
        .poll(cx)
        .map_err(|error| TaskJoinError(format!("task failed: {error}")))
}

/// Join handle for a type-erased Tokio task or blocking closure.
pub struct TaskJoin<T> {
    handle: JoinHandle<AnySend>,
    _marker: PhantomData<fn() -> T>,
}

impl<T> TaskJoin<T> {
    pub fn abort(&self) {
        self.handle.abort();
    }

    pub fn is_finished(&self) -> bool {
        self.handle.is_finished()
    }
}

impl<T: Send + 'static> Future for TaskJoin<T> {
    type Output = Result<T, TaskJoinError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match poll_any_join(&mut self.handle, cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(boxed)) => Poll::Ready(
                boxed
                    .downcast::<T>()
                    .map(|value| *value)
                    .map_err(|_| TaskJoinError("task result type mismatch".to_owned())),
            ),
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        }
    }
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

/// Spawns a value-returning future on the current Tokio runtime via one shared task harness.
pub fn spawn_task_value<T, F>(work: F) -> TaskJoin<T>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let handle = spawn_task_any_boxed(Box::pin(async move { Box::new(work.await) as AnySend }));
    TaskJoin {
        handle,
        _marker: PhantomData,
    }
}

/// Runs a unit blocking closure via one shared Tokio blocking task harness.
pub fn spawn_blocking_detached<F>(work: F) -> JoinHandle<()>
where
    F: FnOnce() + Send + 'static,
{
    spawn_blocking_unit_boxed(Box::new(work))
}

/// Runs a blocking closure via one shared Tokio blocking task harness and returns its value.
pub fn spawn_blocking<T, F>(work: F) -> TaskJoin<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let handle = spawn_blocking_any_boxed(Box::new(move || Box::new(work()) as AnySend));
    TaskJoin {
        handle,
        _marker: PhantomData,
    }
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
