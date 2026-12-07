//! Custom exit codes so scripts can distinguish queued work and uncertain delivery from
//! hard failures.

use std::fmt;

/// Outcome category for commands with partial or deferred work, ordered by severity so
/// the highest wins when multiple outcomes occur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Outcome {
    /// Local work was accepted and queued for later sync (`catmail sync`, `ops flush`,
    /// or `outbox flush`). Exits with 3.
    Queued,
    /// Command failure such as a server refusal or invalid input. Exits with 1, as do
    /// non-[`Exit`] errors.
    Failed,
    /// Delivery outcome is uncertain; user verification is required. Exits with 4.
    Unknown,
}

impl Outcome {
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Failed => 1,
            Self::Queued => 3,
            Self::Unknown => 4,
        }
    }
}

/// An error carrying an [`Outcome`] that determines the process exit code.
#[derive(Debug)]
pub(crate) struct Exit {
    pub(crate) outcome: Outcome,
    message: String,
}

impl Exit {
    pub(crate) fn new(outcome: Outcome, message: impl Into<String>) -> Self {
        Self {
            outcome,
            message: message.into(),
        }
    }
}

impl fmt::Display for Exit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Exit {}

/// 128 + SIGPIPE, matching standard shell status when a downstream consumer closes
/// stdout (e.g., `catmail search x | head` under `pipefail`).
const STDOUT_CLOSED: u8 = 141;

/// Returns the exit code for `result`. Errors take precedence over `stdout_closed` so a
/// broken pipe never masks an `Unknown` delivery status.
pub(crate) fn code(result: &anyhow::Result<()>, stdout_closed: bool) -> u8 {
    match result {
        Err(e) => outcome(e).code(),
        Ok(()) if stdout_closed => STDOUT_CLOSED,
        Ok(()) => 0,
    }
}

pub(crate) fn outcome(error: &anyhow::Error) -> Outcome {
    error
        .downcast_ref::<Exit>()
        .map_or(Outcome::Failed, |e| e.outcome)
}

#[cfg(test)]
mod tests {
    use anyhow::Context;

    use super::*;

    #[test]
    fn code_survives_context() {
        let error: anyhow::Result<()> = Err(Exit::new(Outcome::Unknown, "lost").into());
        let error = error.context("sending").unwrap_err();
        assert_eq!(outcome(&error), Outcome::Unknown);
        assert_eq!(outcome(&anyhow::anyhow!("other")), Outcome::Failed);
        assert!(Outcome::Queued < Outcome::Failed && Outcome::Failed < Outcome::Unknown);
    }

    #[test]
    fn a_failure_outranks_a_closed_stdout() {
        let unknown = Err(Exit::new(Outcome::Unknown, "lost").into());
        assert_eq!(code(&unknown, true), 4);
        assert_eq!(code(&Err(anyhow::anyhow!("other")), true), 1);
        assert_eq!(code(&Ok(()), true), 141);
        assert_eq!(code(&Ok(()), false), 0);
    }
}
