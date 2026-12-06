use catmail_proto::{http, imap, oauth, smtp};
use catmail_types::{ErrorKind, OAuthProvider, ReportedError};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Store(StoreError),

    /// Any other IMAP or network failure.
    #[error(transparent)]
    Imap(ImapError),

    /// Any other SMTP failure.
    #[error(transparent)]
    Smtp(SmtpError),

    #[error(transparent)]
    Http(HttpError),

    /// Checking an account's or identity's settings, its SMTP server failed so.
    #[error("outgoing mail server (SMTP): {0}")]
    OutgoingServer(Box<Error>),

    /// Attaching a file to a new draft failed so; no draft was made.
    #[error("failed to attach {file}: {error}")]
    Attach {
        /// Its path, or the name it was given with its content.
        file: String,
        error: Box<Error>,
    },

    #[error("login rejected by the server ({0}); check the username and password")]
    AuthFailed(String),

    /// An account that signs in with OAuth: the server turned down an access token just
    /// handed out, so the sign-in is fine and the mailbox isn't open to it (IMAP or SMTP
    /// turned off for it, an administrator's policy). The server's words say which.
    #[error(
        "the server turned down the sign-in ({0}); IMAP or SMTP may be turned off for the account"
    )]
    SignInRejected(String),

    /// The account's OAuth sign-in is over (revoked, run out, or the provider wants the
    /// user back in the browser), with why. Only signing in again helps
    /// ([`MailClient::reauthorize`](crate::MailClient::reauthorize)); until then the
    /// provider isn't asked again.
    #[error("{0}; sign in to the account again")]
    Reauthorize(String),

    /// Signing in with OAuth, or getting an account a new access token, failed so.
    #[error(transparent)]
    OAuth(OAuthError),

    /// This build of catmail has no client registered with the provider (see
    /// [`MailClient::oauth_providers`](crate::MailClient::oauth_providers)).
    #[error("this build of catmail can't sign in to {}", .0.name())]
    NoOAuthClient(OAuthProvider),

    /// The browser didn't come back from signing in before it was given up on.
    #[error("the sign-in in the browser took too long; start it again")]
    SignInTimedOut,

    /// The server said the account went over its download (or command) limit, with
    /// these words; on logging in too. It lifts on its own.
    #[error(
        "the account went over the server's download limit ({0}); this lifts on its own, within a day at most"
    )]
    OverLimit(String),

    /// The server lacks something the account's settings require, e.g. STARTTLS.
    #[error("the server does not support {0}; check the security setting and port")]
    Unsupported(&'static str),

    #[error("TLS setup failed: {0}")]
    Tls(String),

    #[error("credential store error: {0}")]
    Secrets(String),

    /// The keyring has no password for the account or identity with this address (any
    /// more): its data came from a backup, or the entry was deleted. Nothing is tried
    /// until the user gives the password again
    /// ([`MailClient::set_account_password`](crate::MailClient::set_account_password),
    /// [`MailClient::set_identity_password`](crate::MailClient::set_identity_password)).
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

    /// The token keeps as many drafts of rules in the account as it may; discarding one,
    /// or the user's review, makes room.
    #[error(
        "you have {} drafts of rules in the account waiting for the user already",
        catmail_types::MAX_RULE_DRAFTS
    )]
    TooManyRuleDrafts,

    /// Something with the same identity is stored already, e.g. an account with that
    /// address.
    #[error("{0} already exists")]
    AlreadyExists(String),

    /// The draft or outbox entry is in a state that doesn't allow this, e.g. editing a
    /// draft that is being sent. The text says why.
    #[error("{0}")]
    Conflict(String),

    /// The local copy no longer matches the server: the message was expunged, or its
    /// folder got a new UIDVALIDITY. The next sync brings it up to date.
    #[error("{0}; sync the account and try again")]
    OutOfSync(&'static str),

    /// A folder that had to be synced first wasn't: the server refused something about
    /// it, as the folder's sync report says (INBOX, before a rule is applied to it).
    #[error("couldn't sync {folder} first: {error}")]
    FolderNotSynced {
        folder: String,
        error: ReportedError,
    },

    /// The account was removed while the operation ran, or whoever started it stopped it
    /// (a backup, a restore).
    #[error("cancelled")]
    Cancelled,

    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// The file can't be restored: not a backup, damaged or cut short, or made by a
    /// later catmail. The text says which. Nothing was changed.
    #[error("{0}")]
    Backup(String),

    /// The backup is encrypted with a passphrase, and none was given. Nothing was
    /// changed.
    #[error("the backup is encrypted: it takes the passphrase it was made with")]
    PassphraseNeeded,

    /// The backup is encrypted, and the passphrase given isn't the one it was made
    /// with. Nothing was changed; another may be tried.
    #[error("the passphrase isn't the one the backup was made with")]
    WrongPassphrase,

    #[error("could not determine a data directory; pass one explicitly")]
    NoDataDir,

    /// Asked of background sync, which this client doesn't run
    /// ([`MailClientBuilder::sync_in_background`](crate::MailClientBuilder::sync_in_background)).
    #[error("accounts aren't kept in sync in the background; sync each one instead")]
    NoBackgroundSync,

    #[error("another catmail instance is already using {}", .0.display())]
    AlreadyRunning(std::path::PathBuf),

    /// Whoever owns the data directory could read or replace what is stored in it.
    #[error("{} belongs to another user; choose a data directory of your own", .0.display())]
    DataDirNotOwned(std::path::PathBuf),

    /// The client was shut down ([`MailClient::shut_down`](crate::MailClient::shut_down)).
    #[error("the engine was shut down")]
    Closed,

    #[error("background task failed: {0}")]
    Task(String),

    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// A database failure. Its text says what happened; there is nothing to act on but
/// reporting it.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct StoreError(catmail_store::Error);

/// An IMAP failure without a variant of its own. Its text says what happened, and
/// [`Error::kind`] what to make of it.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct ImapError(pub(crate) imap::Error);

/// An SMTP failure without a variant of its own, as for [`ImapError`].
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct SmtpError(pub(crate) smtp::Error);

/// A failure to fetch a remote image, as for [`ImapError`].
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct HttpError(pub(crate) http::Error);

/// An OAuth failure: the browser came back without a code, the token endpoint refused or
/// couldn't be reached. As for [`ImapError`].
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

    /// Whether trying the same again later may work, with nothing changed meanwhile: the
    /// network failed, or the server refused for now (an SMTP 4xx reply, an account over
    /// its download limit).
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Smtp(SmtpError(e)) => !e.is_permanent(),
            Self::OutgoingServer(e) => e.is_transient(),
            Self::FolderNotSynced { error, .. } => error.transient,
            _ => matches!(self.kind(), ErrorKind::Network | ErrorKind::OverLimit),
        }
    }

    /// See [`ErrorKind::login_rejected`].
    pub(crate) fn login_rejected(&self) -> bool {
        self.kind().login_rejected()
    }

    /// Whether a command failed but the connection to the server is still usable, so
    /// whatever else was to be done on it can go on: the server refused the command, or
    /// its answer couldn't be read completely, or the input was wrong for it.
    pub fn is_refusal(&self) -> bool {
        match self {
            Self::Imap(ImapError(e)) => !e.is_fatal(),
            Self::Smtp(SmtpError(e)) => !e.is_fatal(),
            _ => false,
        }
    }

    /// Whether the IMAP connection this happened on can no longer be used: it broke, or
    /// the server said the account went over its limit.
    pub(crate) fn breaks_connection(&self) -> bool {
        match self {
            Self::OverLimit(_) => true,
            Self::Imap(ImapError(e)) => e.is_fatal(),
            _ => false,
        }
    }

    /// Whether the IMAP connection broke (see [`imap::Error::is_disconnected`]): a command
    /// sent on it may have been carried out, and a new connection may work.
    pub(crate) fn is_disconnected(&self) -> bool {
        self.imap().is_some_and(imap::Error::is_disconnected)
    }

    /// The IMAP failure this is, if it is one without a variant of its own.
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
    /// Lifts the failures a user can act on, so frontends needn't interpret protocol
    /// errors. An account over its download limit is that first, whatever it came with:
    /// a refused login, a BYE or a refused command. Then it isn't a refusal either: the
    /// next command would fare no better.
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
    /// Lifts the failures a user can act on, as for IMAP.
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
