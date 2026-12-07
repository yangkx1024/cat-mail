//! Helper for running blocking work off the UI thread (`super::Window::spawn` stays on it).

/// Runs `f` on a dedicated OS thread (for example, file I/O) and resolves with `None` if
/// the thread panics.
pub async fn off_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (done, result) = futures_channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = done.send(f());
    });
    result.await.ok()
}
