use serde::{Deserialize, Serialize};

/// Categorizes a failure so frontends can choose an icon and recovery action without
/// parsing error text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The server could not be reached, or the connection dropped. Retrying later may
    /// succeed.
    Network,
    /// The server rejected the login, or no password is stored. The user must update the
    /// password.
    Auth,
    /// The OAuth token expired or was revoked (for example, due to a password change or
    /// policy update). The user must sign in again through the browser.
    Reauthorize,
    /// The server reported that the account exceeded its download or command quota.
    /// Requests fail until the limit resets (usually within a day), and retrying sooner
    /// may extend the block.
    OverLimit,
    /// The server rejected the request or returned an unreadable response. Check the
    /// error message for details; some SMTP refusals are temporary (see
    /// `catmail_core::Error::is_transient`).
    Refused,
    /// Local state no longer matches the server. Syncing brings it up to date.
    OutOfSync,
    /// The requested item no longer exists, or its account was removed.
    NotFound,
    /// The request or account configuration is invalid.
    Invalid,
    /// The request conflicts with existing state, such as a draft currently being sent or
    /// a duplicate account.
    Conflict,
    /// A local failure occurred in the database, disk, or keyring.
    Internal,
}

impl ErrorKind {
    /// Returns `true` if the server or OAuth provider rejected the credentials. Retrying
    /// will fail until the user updates the password or reauthorizes, and repeated
    /// attempts may lock the account.
    pub fn login_rejected(self) -> bool {
        matches!(self, Self::Auth | Self::Reauthorize)
    }

    /// Returns the serialized snake_case name for scripts and agents.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Auth => "auth",
            Self::Reauthorize => "reauthorize",
            Self::OverLimit => "over_limit",
            Self::Refused => "refused",
            Self::OutOfSync => "out_of_sync",
            Self::NotFound => "not_found",
            Self::Invalid => "invalid",
            Self::Conflict => "conflict",
            Self::Internal => "internal",
        }
    }
}

/// Error summary reported from background work to frontends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportedError {
    pub kind: ErrorKind,
    pub message: String,
    /// Whether retrying the same operation later may succeed without user intervention
    /// (`catmail_core::Error::is_transient`). For example, a `Refused` SMTP error can be
    /// either temporary or permanent.
    pub transient: bool,
}

impl std::fmt::Display for ReportedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
