//! IMAP client: our own command encoding, connection management and response parsing.

mod command;
mod connection;
mod error;
mod framing;
mod parse;
mod session;
mod types;
pub mod utf7;

pub use error::{Error, Result};
pub use session::{CopyUid, Session, TextSearch, needs_charset};
pub use types::{
    Capabilities, ChangedFlags, FetchedMessage, Items, ListedMailbox, MailboxStatus, UidStatus,
};
