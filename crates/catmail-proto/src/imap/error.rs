use std::io;

use catmail_types::{ErrorKind, Security};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("connection failed: {0}")]
    Io(#[from] io::Error),

    #[error("invalid server name `{0}`")]
    InvalidServerName(String),

    /// Connection is configured for TLS, but the server replied in plaintext.
    #[error(
        "the server on port {port} doesn't start with TLS; choose STARTTLS for it, or port \
         {tls} for TLS",
        tls = Security::Tls.default_imap_port()
    )]
    NotTls { port: u16 },

    #[error("server timed out")]
    Timeout,

    #[error("connection closed by server")]
    Closed,

    #[error("server closed the connection: {0}")]
    Bye(String),

    #[error("server refused the connection: {0}")]
    Rejected(String),

    #[error("server does not support {0}")]
    Unsupported(&'static str),

    #[error("authentication failed: {0}")]
    AuthFailed(String),

    /// The server rejected the command with `NO` or `BAD`. The connection stays usable.
    #[error("{command} failed: {text}")]
    Command { command: &'static str, text: String },

    /// The server rejected the command because it named too many messages (`NO [MESSAGELIMIT
    /// <limit>]`, RFC 9738). Nothing was modified, and the connection stays usable.
    #[error("{command} failed: the server takes at most {limit} messages in one command")]
    MessageLimit { command: &'static str, limit: u32 },

    /// The server rejected the command's charset (`NO [BADCHARSET]`), such as a `SEARCH` with
    /// `CHARSET UTF-8` on an Exchange server that only searches US-ASCII. The connection stays
    /// usable.
    #[error("{command} failed: the server doesn't take the charset ({text})")]
    BadCharset { command: &'static str, text: String },

    /// The server stopped at its per-command message limit (`OK [MESSAGELIMIT]`, RFC 9738)
    /// without reporting a stop UID or without making downward progress, so the remaining
    /// messages cannot be requested. Results are partial, and a mutation may have updated only a
    /// subset of messages. The connection stays usable.
    #[error("{0} stopped short at the server's limit on messages in one command")]
    Truncated(&'static str),

    /// Part of a command response could not be parsed.
    ///
    /// Most commands require a complete response (a missing `LIST`, `SEARCH`, or `EXISTS` line
    /// would look like deleted data), so partial parse failures return this error everywhere
    /// except header `FETCH` and mailbox mutations (where only the tagged status matters). The
    /// connection stays usable.
    #[error("{0} response from the server could not be parsed completely")]
    Incomplete(&'static str),

    /// Input could not be encoded for the command (for example, a NUL byte in an `APPEND`
    /// message). Nothing was sent, and the connection stays usable.
    #[error("{0}")]
    InvalidInput(String),

    #[error("protocol error: {0}")]
    Protocol(String),
}

impl Error {
    pub fn kind(&self) -> ErrorKind {
        match self {
            _ if self.is_over_limit() => ErrorKind::OverLimit,
            // Treat garbled protocol exchanges as network errors so the caller opens a new connection.
            Self::Io(_)
            | Self::Timeout
            | Self::Closed
            | Self::Bye(_)
            | Self::Rejected(_)
            | Self::Protocol(_) => ErrorKind::Network,
            Self::AuthFailed(_) => ErrorKind::Auth,
            Self::Command { .. }
            | Self::MessageLimit { .. }
            | Self::BadCharset { .. }
            | Self::Truncated(_)
            | Self::Incomplete(_) => ErrorKind::Refused,
            Self::InvalidServerName(_)
            | Self::NotTls { .. }
            | Self::Unsupported(_)
            | Self::InvalidInput(_) => ErrorKind::Invalid,
        }
    }

    /// Returns `true` if the connection must be closed and discarded.
    ///
    /// Every error except command rejections, incomplete responses, and pre-send invalid input is
    /// fatal; account-limit errors ([`is_over_limit`](Self::is_over_limit)) are also fatal
    /// because subsequent commands will fail too.
    pub fn is_fatal(&self) -> bool {
        self.is_over_limit()
            || !matches!(
                self,
                Self::Command { .. }
                    | Self::MessageLimit { .. }
                    | Self::BadCharset { .. }
                    | Self::Truncated(_)
                    | Self::Incomplete(_)
                    | Self::InvalidServerName(_)
                    | Self::InvalidInput(_)
            )
    }

    /// Returns `true` if the server reported that the account exceeded its download limit (via
    /// `BYE`, login failure, or command rejection matching `OVER_LIMIT`). Subsequent commands
    /// will fail temporarily and worsen the quota.
    pub fn is_over_limit(&self) -> bool {
        self.over_limit().is_some()
    }

    /// Returns the server's limit-exceeded message, if any (see [`is_over_limit`](Self::is_over_limit)).
    pub fn over_limit(&self) -> Option<&str> {
        match self {
            Self::Command { text, .. }
            | Self::Bye(text)
            | Self::Rejected(text)
            | Self::AuthFailed(text) => says_over_limit(text).then_some(text.as_str()),
            _ => None,
        }
    }

    /// Returns `true` if the connection was lost rather than the command rejected (for example,
    /// when a server or NAT closes an idle connection). Retrying on a new connection may work.
    pub fn is_disconnected(&self) -> bool {
        matches!(
            self,
            Self::Io(_) | Self::Timeout | Self::Closed | Self::Bye(_)
        )
    }
}

/// Lowercase substrings indicating an account download or bandwidth limit: Gmail's `[ALERT]
/// Account exceeded command or bandwidth limits`, NetEase's `Fetch volume limit exceed`, and
/// `flow over limit`.
const OVER_LIMIT: &[&str] = &["bandwidth limit", "volume limit", "flow over limit"];

/// Returns `true` if `text` indicates an account download limit; servers use prose rather than a
/// dedicated response code.
fn says_over_limit(text: &str) -> bool {
    let text = text.to_lowercase();
    OVER_LIMIT.iter().any(|t| text.contains(t))
}

impl From<crate::net::NetError> for Error {
    fn from(e: crate::net::NetError) -> Self {
        use crate::net::NetError;
        match e {
            NetError::Io(e) => Self::Io(e),
            NetError::Timeout => Self::Timeout,
            NetError::InvalidServerName(name) => Self::InvalidServerName(name),
            NetError::NotTls { port } => Self::NotTls { port },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_saying_the_account_went_over_its_limit_are_told_apart() {
        let refused = |text: &str| Error::Command {
            command: "UID FETCH",
            text: text.into(),
        };
        assert!(refused("Fetch volume limit exceed").is_over_limit());
        let over = refused("Fetch volume limit exceed");
        assert!(over.kind() == ErrorKind::OverLimit && over.is_fatal());
        assert!(!refused("[SERVERBUG] Message can't be read").is_fatal());
        assert!(
            Error::AuthFailed("[ALERT] Account exceeded command or bandwidth limits".into())
                .is_over_limit()
        );
        assert!(Error::Bye("Account exceeded bandwidth limits".into()).is_over_limit());
        assert!(!refused("[SERVERBUG] Message can't be read").is_over_limit());
        assert!(
            !Error::AuthFailed("[AUTHENTICATIONFAILED] Invalid credentials".into()).is_over_limit()
        );
        assert!(!Error::Protocol("bandwidth limits".into()).is_over_limit());
    }
}
