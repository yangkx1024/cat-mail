//! IMAP client with custom command encoding and connection management, using `imap-proto` for
//! response parsing.

mod body;
mod command;
mod connection;
mod error;
mod framing;
// Not in use yet: the connection still runs on `imap-proto`, and checks this parser against
// it in test builds (#598).
#[cfg(any(test, feature = "parser-check"))]
mod parse;
mod session;
mod types;
pub mod utf7;

pub use error::{Error, Result};
pub use session::{CopyUid, Session, TextSearch, needs_charset};
pub use types::{
    Capabilities, ChangedFlags, FetchedMessage, Items, ListedMailbox, MailboxStatus, UidStatus,
};
