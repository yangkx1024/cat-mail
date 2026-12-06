//! The data directory from one engine to the next: an engine letting go of it as it
//! shuts down, and a backup of it put in its place before the next one opens it.

mod backup;
#[path = "../common/mod.rs"]
mod common;
mod shut_down;
