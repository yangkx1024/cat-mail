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

    /// The request makes no sense as given, e.g. moving a message to another account's
    /// folder. The text says why.
    #[error("{0}")]
    Invalid(String),

    /// The row is in a state that doesn't allow the change, e.g. editing a draft that is
    /// being sent. The text says why.
    #[error("{0}")]
    Conflict(String),

    /// The token keeps as many drafts of rules in the account as it may
    /// ([`MAX_RULE_DRAFTS`]); discarding one, or the user's review, makes room.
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
