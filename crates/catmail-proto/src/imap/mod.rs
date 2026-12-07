//! IMAP client with custom command encoding and connection management, using `imap-proto` for
//! response parsing.

mod body;
mod command;
mod connection;
mod error;
mod framing;
mod session;
mod types;
pub mod utf7;

pub use error::{Error, Result};
pub use session::{CopyUid, Session, TextSearch, needs_charset};
pub use types::{
    Capabilities, ChangedFlags, FetchedMessage, Items, ListedMailbox, MailboxStatus, UidStatus,
};
