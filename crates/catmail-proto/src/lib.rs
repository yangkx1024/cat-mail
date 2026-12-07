//! Remote protocol adapters for catmail.
//!
//! - [`imap`]: IMAP session handling (read-only sync, body fetches, queued mutations such as
//!   flags, moves, deletions, labels, and `APPEND`, plus `IDLE`).
//! - [`smtp`]: SMTP submission client.
//! - [`mime`]: Header parsing, message content extraction (text, sanitized HTML, attachments),
//!   and outgoing message building.
//! - [`http`]: Remote image fetcher used when the user chooses to load images.
//! - [`oauth`]: Browser OAuth sign-in and token exchange/refresh.

#![forbid(unsafe_code)]

mod credentials;
pub mod graph;
pub mod http;
pub mod imap;
pub mod mime;
mod net;
pub mod oauth;
pub mod smtp;
mod tls;

pub use credentials::{Credentials, Secret};
pub use tls::TlsConfig;

pub(crate) use net::Stream;
