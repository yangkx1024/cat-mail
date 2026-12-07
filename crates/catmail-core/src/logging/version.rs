//! Build version and git commit metadata embedded by `build.rs` for `--version` and logs.

/// Crate version and commit string formatted for `--version`.
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("CATMAIL_COMMIT"), ")");
/// Short git commit hash (with `-dirty` on modified trees), or `"unknown"` when unavailable.
pub(crate) const COMMIT: &str = env!("CATMAIL_COMMIT");

/// Returns the short git commit hash (with `-dirty` if modified), or `None` if the build
/// had no git metadata (such as un-tagged development builds).
pub fn commit() -> Option<&'static str> {
    (COMMIT != "unknown").then_some(COMMIT)
}
