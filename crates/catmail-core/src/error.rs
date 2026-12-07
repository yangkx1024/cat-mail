use catmail_proto::{http, imap, oauth, smtp};
use catmail_types::{ErrorKind, OAuthProvider, ReportedError};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Store(StoreError),

    /// IMAP or network failure without a dedicated variant.
    #[error(transparent)]
    Imap(ImapError),

    /// SMTP failure without a dedicated variant.
    #[error(transparent)]
    Smtp(SmtpError),

    #[error(transparent)]
    Http(HttpError),

    /// Outgoing SMTP server check failed during account or identity verification.
    #[error("outgoing mail server (SMTP): {0}")]
    OutgoingServer(Box<Error>),

    /// Attaching a file to a new draft failed; no draft was created.
    #[error("failed to attach {file}: {error}")]
    Attach {
        /// File path, or the name given with raw attachment bytes.
        file: String,
        error: Box<Error>,
    },

    #[error("login rejected by the server ({0}); check the username and password")]
    AuthFailed(String),

    /// Server rejected a freshly issued OAuth access token, indicating that IMAP or SMTP
    /// is disabled for the account or blocked by policy.
    #[error(
        "the server turned down the sign-in ({0}); IMAP or SMTP may be turned off for the account"
    )]
    SignInRejected(String),

    /// Account OAuth grant expired or was revoked; the user must sign in again via
    /// [`MailClient::reauthorize`](crate::MailClient::reauthorize).
    #[error("{0}; sign in to the account again")]
    Reauthorize(String),

    /// OAuth browser sign-in or token refresh failed.
    #[error(transparent)]
    OAuth(OAuthError),

    /// This build has no OAuth client registered for the provider (see
    /// [`MailClient::oauth_providers`](crate::MailClient::oauth_providers)).
    #[error("this build of catmail can't sign in to {}", .0.name())]
    NoOAuthClient(OAuthProvider),

    /// Browser sign-in timed out before returning an authorization code.
    #[error("the sign-in in the browser took too long; start it again")]
    SignInTimedOut,

    /// Server rejected login or commands because the account exceeded its download or
    /// command limit.
    #[error(
        "the account went over the server's download limit ({0}); this lifts on its own, within a day at most"
    )]
    OverLimit(String),

    /// Server lacks a capability required by the account settings (such as STARTTLS).
    #[error("the server does not support {0}; check the security setting and port")]
    Unsupported(&'static str),

    #[error("TLS setup failed: {0}")]
    Tls(String),

    #[error("credential store error: {0}")]
    Secrets(String),

    /// Keyring has no stored password for this account or identity (for example, after
    /// restoring a backup or deleting the keyring entry).
    ///
    /// Call [`MailClient::set_account_password`](crate::MailClient::set_account_password)
    /// or [`MailClient::set_identity_password`](crate::MailClient::set_identity_password)
    /// to restore it.
    #[error("no stored password for {0}; enter it again")]
    NoPassword(String),

    #[error("account {0} not found")]
    AccountNotFound(String),

    #[error("identity {0} not found")]
    IdentityNotFound(catmail_types::IdentityId),

    #[error("folder {0} not found")]
    FolderNotFound(catmail_types::FolderId),

    #[error("message {0} not found")]
    MessageNotFound(catmail_types::MessageId),

    #[error("attachment {0} not found")]
    AttachmentNotFound(catmail_types::AttachmentId),

    #[error("draft {0} not found")]
    DraftNotFound(catmail_types::DraftId),

    #[error("draft attachment {0} not found")]
    DraftAttachmentNotFound(catmail_types::DraftAttachmentId),

    #[error("outbox entry {0} not found")]
    OutboxNotFound(catmail_types::OutboxId),

    #[error("rule {0} not found")]
    RuleNotFound(catmail_types::RuleId),

    /// Account already holds the maximum number of pending rule drafts awaiting user review.
    #[error(
        "you have {} drafts of rules in the account waiting for the user already",
        catmail_types::MAX_RULE_DRAFTS
    )]
    TooManyRuleDrafts,

    /// Resource with the same identity already exists (such as an account with the same
    /// email address).
    #[error("{0} already exists")]
    AlreadyExists(String),

    /// Operation is invalid in the draft or outbox entry's current state (such as editing
    /// a draft while it is sending).
    #[error("{0}")]
    Conflict(String),

    /// Local state no longer matches the server (the message was expunged or folder
    /// `UIDVALIDITY` changed); sync the account first.
    #[error("{0}; sync the account and try again")]
    OutOfSync(&'static str),

    /// Prerequisite folder sync failed (such as `INBOX` before applying a rule).
    #[error("couldn't sync {folder} first: {error}")]
    FolderNotSynced {
        folder: String,
        error: ReportedError,
    },

    /// Operation was cancelled because the account was removed or the caller aborted a
    /// backup or restore.
    #[error("cancelled")]
    Cancelled,

    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// Backup file is unreadable, corrupted, truncated, or created by a newer version;
    /// no state changed.
    #[error("{0}")]
    Backup(String),

    /// Backup is encrypted and requires the passphrase it was created with; no state
    /// changed.
    #[error("the backup is encrypted: it takes the passphrase it was made with")]
    PassphraseNeeded,

    /// Provided passphrase did not decrypt the backup; no state changed.
    #[error("the passphrase isn't the one the backup was made with")]
    WrongPassphrase,

    #[error("could not determine a data directory; pass one explicitly")]
    NoDataDir,

    /// Called a background-sync method on a client created without
    /// [`MailClientBuilder::sync_in_background`](crate::MailClientBuilder::sync_in_background).
    #[error("accounts aren't kept in sync in the background; sync each one instead")]
    NoBackgroundSync,

    #[error("another catmail instance is already using {}", .0.display())]
    AlreadyRunning(std::path::PathBuf),

    /// Data directory belongs to another user who could read or modify its contents.
    #[error("{} belongs to another user; choose a data directory of your own", .0.display())]
    DataDirNotOwned(std::path::PathBuf),

    /// Client was shut down via [`MailClient::shut_down`](crate::MailClient::shut_down).
    #[error("the engine was shut down")]
    Closed,

    #[error("background task failed: {0}")]
    Task(String),

    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// Database failure; callers can only report the error text.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct StoreError(catmail_store::Error);

/// Uncategorized IMAP failure; inspect [`Error::kind`] to decide how to handle it.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct ImapError(pub(crate) imap::Error);

/// Uncategorized SMTP failure; inspect [`Error::kind`] to decide how to handle it.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct SmtpError(pub(crate) smtp::Error);

/// Remote image HTTP fetch failure; inspect [`Error::kind`] to decide how to handle it.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct HttpError(pub(crate) http::Error);

/// OAuth failure (missing callback code, refused token endpoint, or unreachable server);
/// inspect [`Error::kind`] to decide how to handle it.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct OAuthError(pub(crate) oauth::Error);

impl Error {
    pub fn kind(&self) -> ErrorKind {
        use ErrorKind as K;
        match self {
            Self::Store(_) => K::Internal,
            Self::Imap(ImapError(e)) => e.kind(),
            Self::Smtp(SmtpError(e)) => e.kind(),
            Self::Http(HttpError(e)) => e.kind(),
            Self::OAuth(OAuthError(e)) => e.kind(),
            Self::OutgoingServer(e) | Self::Attach { error: e, .. } => e.kind(),
            Self::AuthFailed(_) | Self::SignInRejected(_) | Self::NoPassword(_) => K::Auth,
            Self::Reauthorize(_) => K::Reauthorize,
            Self::OverLimit(_) | Self::TooManyRuleDrafts => K::OverLimit,
            Self::Unsupported(_)
            | Self::InvalidInput(_)
            | Self::Backup(_)
            | Self::PassphraseNeeded
            | Self::WrongPassphrase
            | Self::NoDataDir
            | Self::NoBackgroundSync
            | Self::NoOAuthClient(_)
            | Self::SignInTimedOut
            | Self::DataDirNotOwned(_) => K::Invalid,
            Self::AccountNotFound(_)
            | Self::IdentityNotFound(_)
            | Self::FolderNotFound(_)
            | Self::MessageNotFound(_)
            | Self::AttachmentNotFound(_)
            | Self::DraftNotFound(_)
            | Self::DraftAttachmentNotFound(_)
            | Self::OutboxNotFound(_)
            | Self::RuleNotFound(_)
            | Self::Cancelled => K::NotFound,
            Self::AlreadyExists(_) | Self::Conflict(_) | Self::AlreadyRunning(_) | Self::Closed => {
                K::Conflict
            }
            Self::OutOfSync(_) => K::OutOfSync,
            Self::FolderNotSynced { error, .. } => error.kind,
            Self::Tls(_) | Self::Secrets(_) | Self::Task(_) | Self::Io(_) => K::Internal,
        }
    }

    /// Returns `true` if retrying later without changes may succeed (for example, network
    /// errors, SMTP 4xx replies, or rate limits).
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Smtp(SmtpError(e)) => !e.is_permanent(),
            Self::OutgoingServer(e) => e.is_transient(),
            Self::FolderNotSynced { error, .. } => error.transient,
            _ => matches!(self.kind(), ErrorKind::Network | ErrorKind::OverLimit),
        }
    }

    /// Delegates to [`ErrorKind::login_rejected`].
    pub(crate) fn login_rejected(&self) -> bool {
        self.kind().login_rejected()
    }

    /// Returns `true` if the server refused a command or returned an incomplete response
    /// while leaving the connection usable.
    pub fn is_refusal(&self) -> bool {
        match self {
            Self::Imap(ImapError(e)) => !e.is_fatal(),
            Self::Smtp(SmtpError(e)) => !e.is_fatal(),
            _ => false,
        }
    }

    /// Returns `true` if this error makes the IMAP connection unusable (connection dropped
    /// or over limit).
    pub(crate) fn breaks_connection(&self) -> bool {
        match self {
            Self::OverLimit(_) => true,
            Self::Imap(ImapError(e)) => e.is_fatal(),
            _ => false,
        }
    }

    /// Returns `true` if the IMAP connection dropped mid-command (see
    /// [`imap::Error::is_disconnected`]), meaning the command may have executed.
    pub(crate) fn is_disconnected(&self) -> bool {
        self.imap().is_some_and(imap::Error::is_disconnected)
    }

    /// Returns the underlying uncategorized IMAP error, if this is [`Error::Imap`].
    pub(crate) fn imap(&self) -> Option<&imap::Error> {
        match self {
            Self::Imap(ImapError(e)) => Some(e),
            _ => None,
        }
    }
}

impl From<&Error> for ReportedError {
    fn from(e: &Error) -> Self {
        Self {
            kind: e.kind(),
            message: e.to_string(),
            transient: e.is_transient(),
        }
    }
}

impl From<imap::Error> for Error {
    /// Lifts actionable IMAP failures into dedicated [`Error`] variants.
    ///
    /// Over-limit alerts take precedence over auth failures, `BYE`, and command refusals
    /// so callers do not retry them on a new connection.
    fn from(e: imap::Error) -> Self {
        use imap::Error as E;
        if let Some(text) = e.over_limit() {
            return Self::OverLimit(text.to_owned());
        }
        match e {
            E::AuthFailed(text) => Self::AuthFailed(text),
            E::Unsupported(what) => Self::Unsupported(what),
            other => Self::Imap(ImapError(other)),
        }
    }
}

impl From<smtp::Error> for Error {
    /// Lifts actionable SMTP failures into dedicated [`Error`] variants.
    fn from(e: smtp::Error) -> Self {
        use smtp::Error as E;
        match e {
            E::AuthFailed(text) => Self::AuthFailed(text),
            E::Unsupported(what) => Self::Unsupported(what),
            other => Self::Smtp(SmtpError(other)),
        }
    }
}

impl From<http::Error> for Error {
    fn from(e: http::Error) -> Self {
        Self::Http(HttpError(e))
    }
}

impl From<oauth::Error> for Error {
    fn from(e: oauth::Error) -> Self {
        Self::OAuth(OAuthError(e))
    }
}

impl From<catmail_store::Error> for Error {
    fn from(e: catmail_store::Error) -> Self {
        use catmail_store::Error as E;
        match e {
            E::AlreadyExists(what) => Self::AlreadyExists(what),
            E::Conflict(text) => Self::Conflict(text),
            E::MessageNotFound(id) => Self::MessageNotFound(id),
            E::RuleNotFound(id) => Self::RuleNotFound(id),
            E::TooManyRuleDrafts => Self::TooManyRuleDrafts,
            E::Invalid(text) => Self::InvalidInput(text),
            other => Self::Store(StoreError(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smtp_replies_are_transient_only_below_500() {
        let reply = |code| {
            Error::from(smtp::Error::Reply {
                command: "RCPT",
                code,
                text: String::new(),
            })
        };
        let (busy, refused) = (reply(451), reply(550));
        assert_eq!(
            (busy.kind(), refused.kind()),
            (ErrorKind::Refused, ErrorKind::Refused)
        );
        assert!(busy.is_transient() && !refused.is_transient());
        assert!(busy.is_refusal() && refused.is_refusal());
    }

    #[test]
    fn a_lost_connection_is_transient_but_no_refusal() {
        let closed = Error::from(imap::Error::Closed);
        assert_eq!(closed.kind(), ErrorKind::Network);
        assert!(closed.is_transient() && !closed.is_refusal());

        let refused = Error::from(imap::Error::Command {
            command: "SELECT",
            text: "NO no such mailbox".into(),
        });
        assert_eq!(refused.kind(), ErrorKind::Refused);
        assert!(refused.is_refusal() && !refused.is_transient());
    }

    #[test]
    fn an_account_over_its_limit_is_neither_a_rejected_login_nor_a_refusal() {
        let gmail = "[ALERT] Account exceeded command or bandwidth limits. (Failure)";
        let over = [
            imap::Error::AuthFailed(gmail.into()),
            imap::Error::Bye(gmail.into()),
            imap::Error::Command {
                command: "UID FETCH",
                text: "Fetch volume limit exceed".into(),
            },
        ];
        for e in over.map(Error::from) {
            assert!(matches!(e, Error::OverLimit(_)), "{e:?}");
            assert_eq!(e.kind(), ErrorKind::OverLimit);
            assert!(
                e.breaks_connection() && e.is_transient() && !e.is_refusal(),
                "{e:?}"
            );
            assert!(e.imap().is_none(), "not retried on a new connection");
        }
        let gmail = Error::from(imap::Error::AuthFailed(gmail.into()));
        assert!(gmail.to_string().contains("bandwidth limits"), "{gmail}");
    }

    #[test]
    fn user_facing_failures_are_lifted() {
        let rejected = Error::from(imap::Error::AuthFailed("NO".into()));
        assert!(matches!(rejected, Error::AuthFailed(_)));
        assert_eq!(rejected.kind(), ErrorKind::Auth);

        let dup = Error::from(catmail_store::Error::AlreadyExists("account a".into()));
        assert!(matches!(dup, Error::AlreadyExists(_)));
        assert_eq!(dup.kind(), ErrorKind::Conflict);
    }
}
