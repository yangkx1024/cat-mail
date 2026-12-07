use std::future::Future;
use std::sync::Mutex;

use tokio::runtime::{Handle, Runtime as TokioRuntime};
use tokio::task::JoinError;

use crate::task::{join_error, lock};
use crate::{Error, Result};

/// Tokio runtime for engine tasks. The client owns it in the GUI (where the UI loop is
/// not tokio) or borrows a handle from the caller in the CLI.
pub(crate) struct Runtime {
    /// Taken when the runtime shuts down.
    owned: Mutex<Option<TokioRuntime>>,
    handle: Handle,
}

impl Runtime {
    pub(crate) fn owned() -> Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .thread_name("catmail-engine")
            .enable_all()
            .build()?;
        Ok(Self {
            handle: rt.handle().clone(),
            owned: Mutex::new(Some(rt)),
        })
    }

    pub(crate) fn shared(handle: Handle) -> Self {
        Self {
            owned: Mutex::new(None),
            handle,
        }
    }

    /// Runs `fut` on the engine runtime. Any executor can poll the returned future.
    pub(crate) async fn run<F, T>(&self, fut: F) -> Result<T>
    where
        F: Future<Output = Result<T>> + Send + 'static,
        T: Send + 'static,
    {
        // Spawn directly rather than calling `run_on`, because wrapping `fut` in another
        // async fn doubles its frame size and can overflow the Windows main-thread stack.
        self.handle.spawn(fut).await.map_err(run_error)?
    }

    /// Returns a handle for spawning work that outlives the originating call.
    pub(crate) fn handle(&self) -> Handle {
        self.handle.clone()
    }

    pub(crate) fn spawn<F>(&self, fut: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.handle.spawn(fut);
    }

    /// Runs blocking work (such as SQLite or keyring calls) on the runtime's blocking pool.
    pub(crate) async fn run_blocking<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce() -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        self.handle.spawn_blocking(f).await.map_err(run_error)?
    }

    /// Shuts down an owned runtime without waiting for async tasks, dropping them at their
    /// next await point. Blocking work that already started runs to completion. Borrowed
    /// runtimes are left untouched.
    pub(crate) fn shut_down(&self) {
        // A plain drop blocks until all tasks finish and panics inside async contexts;
        // engine state lives in SQLite, so background shutdown is safe.
        if let Some(rt) = lock(&self.owned).take() {
            rt.shutdown_background();
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.shut_down();
    }
}

/// Runs `fut` on `handle` for operations whose work outlives the originating call (such
/// as `SignIn`). Returns [`Error::Closed`] if the runtime has shut down.
pub(crate) async fn run_on<F, T>(handle: &Handle, fut: F) -> Result<T>
where
    F: Future<Output = Result<T>> + Send + 'static,
    T: Send + 'static,
{
    handle.spawn(fut).await.map_err(run_error)?
}

/// Converts a failed runtime join into an engine error. Engine calls are never aborted
/// individually, so cancellation means the runtime shut down.
fn run_error(e: JoinError) -> Error {
    if e.is_cancelled() {
        Error::Closed
    } else {
        join_error(e)
    }
}
