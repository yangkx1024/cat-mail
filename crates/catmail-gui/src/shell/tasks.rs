//! Where the work a window starts runs that isn't the window's ([`super::Window::spawn`]):
//! on a thread of its own.

/// Runs `f` on a thread of its own (reading a file, say), for its result; `None` if the
/// thread panicked.
pub async fn off_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (done, result) = futures_channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = done.send(f());
    });
    result.await.ok()
}
