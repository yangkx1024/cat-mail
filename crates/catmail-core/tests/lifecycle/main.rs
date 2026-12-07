//! Tests data directory lifecycle transitions across engine restarts: releasing the
//! directory lock on shutdown and restoring backups before opening a new engine.

mod backup;
#[path = "../common/mod.rs"]
mod common;
mod shut_down;
