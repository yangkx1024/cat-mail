//! Returns freed heap memory to the OS after all windows close.

/// Trims freed allocator pages back to the OS.
///
/// On glibc, arenas only shrink from the top, so freed UI allocations (layouts, message
/// rows, and toolkit buffers) remain mapped in background processes unless trimmed. Other
/// allocators release unused pages automatically, so this is a no-op elsewhere.
pub fn release_freed() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    glibc::release_freed();
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[allow(unsafe_code)]
mod glibc {
    pub fn release_freed() {
        let before = resident_kib();
        // SAFETY: `malloc_trim(0)` takes no pointers and locks arenas internally.
        let released = unsafe { libc::malloc_trim(0) } == 1;
        tracing::info!(
            released,
            rss_before_kib = before,
            rss_after_kib = resident_kib(),
            "returned freed memory to the system"
        );
    }

    /// Reads the process's current RSS in KiB from `/proc/self/status`.
    fn resident_kib() -> Option<u64> {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
        line.split_whitespace().nth(1)?.parse().ok()
    }
}
