pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("database migration failed: {0}")]
    Migration(String),

    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    #[error("{0} already exists")]
    AlreadyExists(String),

    #[error("message {0} not found")]
    MessageNotFound(catmail_types::MessageId),

    #[error("rule {0} not found")]
    RuleNotFound(catmail_types::RuleId),

    /// The request is invalid as given, for example moving a message to another account's
    /// folder. The message explains why.
    #[error("{0}")]
    Invalid(String),

    /// The row is in a state that forbids the change, for example editing a draft while
    /// it is being sent. The message explains why.
    #[error("{0}")]
    Conflict(String),

    /// The token already holds the maximum number of rule drafts allowed in the account
    /// ([`MAX_RULE_DRAFTS`]). Room opens up when a draft is discarded or reviewed.
    ///
    /// [`MAX_RULE_DRAFTS`]: catmail_types::MAX_RULE_DRAFTS
    #[error(
        "you have {} drafts of rules in the account waiting for the user already",
        catmail_types::MAX_RULE_DRAFTS
    )]
    TooManyRuleDrafts,
}

pub(crate) fn is_unique_violation(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(e, _)
            if e.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
    )
}
