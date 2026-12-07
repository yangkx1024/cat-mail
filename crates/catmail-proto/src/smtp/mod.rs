//! SMTP submission client (RFC 5321, RFC 6409) for sequential message delivery.
//!
//! Transactions are split so callers can distinguish safe retries from ambiguous failures:
//! through [`Session::write_message`], the server has not seen the terminating dot and discards the
//! message on failure; once [`Session::end_message`] starts, the server may accept the message at
//! any moment, so a missing reply leaves the outcome unknown.

mod error;
mod session;

pub use error::{Error, Result};
pub use session::{Session, is_envelope_address};
