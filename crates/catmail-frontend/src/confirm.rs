//! Confirmation prompts for irreversible actions (permanently deleting messages or
//! folders, removing an account, or resending an ambiguous message).

use crate::i18n::Text;

/// Prompt copy for confirming an irreversible action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirm {
    pub title: Text,
    pub description: Text,
    /// Confirm button label, such as "Delete" or "Remove".
    pub action: Text,
}
