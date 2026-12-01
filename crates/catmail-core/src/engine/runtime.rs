use std::future::Future;
use std::sync::Mutex;

use tokio::runtime::{Handle, Runtime as TokioRuntime};
use tokio::task::JoinError;

use crate::task::{join_error, lock};
use crate::{Error, Result};

/// The tokio runtime engine work runs on: either owned by the client (GUI, where the UI
/// executor is not tokio) or borrowed from the caller (CLI, already inside tokio).
pub(crate) struct Runtime {
    /// Taken when shut down.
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

    /// Runs `fut` on the engine runtime. The returned future can be polled by any executor.
    pub(crate) async fn run<F, T>(&self, fut: F) -> Result<T>
    where
        F: Future<Output = Result<T>> + Send + 'static,
        T: Send + 'static,
    {
        // Not `run_on`: awaiting another async fn that takes `fut` would hold it twice,
        // in this future and that one, and every engine call's future is in here: twice
        // the size is enough to overflow the main thread's stack on Windows.
        self.handle.spawn(fut).await.map_err(run_error)?
    }

    /// For what runs work on the runtime after the call that made it returned.
    pub(crate) fn handle(&self) -> Handle {
        self.handle.clone()
    }

    pub(crate) fn spawn<F>(&self, fut: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.handle.spawn(fut);
    }

    /// Runs blocking work (SQLite, keyring) on the runtime's blocking pool.
    pub(crate) async fn run_blocking<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce() -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        self.handle.spawn_blocking(f).await.map_err(run_error)?
    }

    /// Shuts the runtime down if it is the client's own: the tasks on it are dropped at
    /// their next await, and the work they hold with them. Blocking work that started
    /// runs to its end. A borrowed runtime is left alone.
    pub(crate) fn shut_down(&self) {
        // A plain drop would block until every task finishes and panics inside async
        // contexts; the engine's state is persisted in SQLite, so don't wait.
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

/// [`Runtime::run`] with a handle to the runtime, for what runs work on it after the
/// call that made it returned (`SignIn`): once it is shut down, [`Error::Closed`].
pub(crate) async fn run_on<F, T>(handle: &Handle, fut: F) -> Result<T>
where
    F: Future<Output = Result<T>> + Send + 'static,
    T: Send + 'static,
{
    handle.spawn(fut).await.map_err(run_error)?
}

/// Why a call's task on the runtime ended without its result. Nothing aborts those: one
/// cancelled was dropped as the runtime shut down.
fn run_error(e: JoinError) -> Error {
    if e.is_cancelled() {
        Error::Closed
    } else {
        join_error(e)
    }
}
