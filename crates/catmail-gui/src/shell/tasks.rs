//! Where the work a window starts runs: owned by the window (it ends with it), or on a
//! thread of its own.

use nsh_core::prelude::*;

/// Runs `future` for as long as the window is open, wherever in it it starts: a row's
/// press, say, starts what outlives the row.
pub fn in_view(future: impl Future<Output = ()> + 'static) {
    super::in_window(|| drop(spawn(future)));
}

/// Runs `f` on a thread of its own (reading a file, say), for its result; `None` if the
/// thread panicked.
pub async fn off_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (done, result) = futures_channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = done.send(f());
    });
    result.await.ok()
}
