//! Tests data directory lifecycle transitions across engine restarts: releasing the
//! directory lock on shutdown and restoring backups before opening a new engine.

mod backup;
mod shut_down;
