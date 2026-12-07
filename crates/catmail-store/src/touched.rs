//! Summary of what a write transaction changed, used to emit change events. Lives below
//! the repositories so any repository can report affected messages or queued operations and
//! callers can merge them across cascades.

use std::collections::BTreeSet;

use catmail_types::{AccountId, FolderId, PendingOpId};

/// Records what a write transaction affected so callers can emit change events. For
/// message mutations, also tracks the pending operations queued by the change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Touched {
    /// Folders whose stored messages changed (source, destination, or added/removed labels).
    pub folders: BTreeSet<(AccountId, FolderId)>,
    /// Other folders that display those messages (such as Gmail labels or Starred) and must
    /// refresh their lists even though nothing inside them was modified directly.
    pub shown: BTreeSet<(AccountId, FolderId)>,
    /// Accounts in which this change caused queued operations to fail or conflict.
    pub refused: BTreeSet<AccountId>,
    /// Accounts whose rules changed (for example, hit counts updated or a target folder deleted).
    pub rules: BTreeSet<AccountId>,
    /// Pending operations queued or redirected by this change (for example, an in-flight move).
    /// Not included in events; their folders are already listed in `folders`.
    pub ops: BTreeSet<PendingOpId>,
}

impl Touched {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if no change needs to be announced.
    pub fn is_empty(&self) -> bool {
        self.folders.is_empty()
            && self.shown.is_empty()
            && self.refused.is_empty()
            && self.rules.is_empty()
    }

    pub fn merge(&mut self, other: Touched) {
        self.folders.extend(other.folders);
        self.shown.extend(other.shown);
        self.refused.extend(other.refused);
        self.rules.extend(other.rules);
        self.ops.extend(other.ops);
    }

    /// Iterates over every unique folder whose message list changed.
    pub fn lists(&self) -> impl Iterator<Item = (AccountId, FolderId)> + '_ {
        self.folders.union(&self.shown).copied()
    }
}

#[cfg(test)]
impl Touched {
    /// Clears `ops` so tests can compare only the event-relevant fields.
    pub(crate) fn without_ops(self) -> Self {
        Self {
            ops: BTreeSet::new(),
            ..self
        }
    }
}

impl FromIterator<(AccountId, FolderId)> for Touched {
    fn from_iter<I: IntoIterator<Item = (AccountId, FolderId)>>(folders: I) -> Self {
        Self {
            folders: folders.into_iter().collect(),
            ..Self::default()
        }
    }
}

impl<const N: usize> From<[(AccountId, FolderId); N]> for Touched {
    fn from(folders: [(AccountId, FolderId); N]) -> Self {
        folders.into_iter().collect()
    }
}
