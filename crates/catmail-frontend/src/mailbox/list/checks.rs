//! The messages checked in a list, and where a Shift-click range starts.

use std::collections::HashSet;

use catmail_core::MessageId;

/// The checked messages of a list. They are kept apart from the selection: checking one
/// doesn't open it.
///
/// They follow the usual rules of a list: one message is checked or unchecked on its own
/// ([`toggle`](Self::toggle): a Ctrl-click, the avatar, X), and a range runs from that
/// message to another ([`range_to`](Self::range_to): a Shift-click).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checks {
    ids: HashSet<MessageId>,
    /// The message last checked or unchecked on its own, where a range starts, and whether
    /// that checked it: a range does to its messages what was done to this one.
    anchor: Option<(MessageId, bool)>,
    /// The messages the range from the anchor changed, to put back when its other end moves.
    ranged: Vec<MessageId>,
}

impl Checks {
    /// Checks every one of `listed`, the list's messages from the top. A range then starts
    /// at the first.
    pub fn all(listed: impl IntoIterator<Item = MessageId>) -> Self {
        let listed: Vec<MessageId> = listed.into_iter().collect();
        Self {
            anchor: listed.first().map(|&first| (first, true)),
            ids: listed.into_iter().collect(),
            ranged: Vec::new(),
        }
    }

    pub fn ids(&self) -> &HashSet<MessageId> {
        &self.ids
    }

    /// Checks `id`, or unchecks it, and starts the next range there.
    pub fn toggle(&mut self, id: MessageId) {
        let checks = !self.ids.contains(&id);
        self.set(id, checks);
        self.anchor = Some((id, checks));
        self.ranged.clear();
    }

    /// Runs the range from where it starts through `target`, both included, whichever comes
    /// first in `listed`: its messages are checked if the start was checked, unchecked if it
    /// was unchecked. The range has one other end: what an earlier range from the same start
    /// changed is put back first, so a nearer `target` shortens it. When the start isn't
    /// listed (any more), `target` alone is checked and the next range starts there.
    pub fn range_to(&mut self, listed: impl IntoIterator<Item = MessageId>, target: MessageId) {
        let listed: Vec<MessageId> = listed.into_iter().collect();
        let at = |id| listed.iter().position(|&l| l == id);
        let ends = self
            .anchor
            .and_then(|(start, checks)| Some((at(start)?, at(target)?, checks)));
        let Some((from, to, checks)) = ends else {
            self.ids.insert(target);
            self.anchor = Some((target, true));
            self.ranged.clear();
            return;
        };
        for id in std::mem::take(&mut self.ranged) {
            self.set(id, !checks);
        }
        for &id in &listed[from.min(to)..=from.max(to)] {
            if self.ids.contains(&id) != checks {
                self.set(id, checks);
                self.ranged.push(id);
            }
        }
    }

    /// Unchecks `ids`: messages a command moved or deleted.
    pub fn remove(&mut self, ids: &[MessageId]) {
        self.ids.retain(|id| !ids.contains(id));
        self.ranged.clear();
    }

    /// Unchecks what isn't among `listed`: a reload no longer lists it.
    pub fn drop_unlisted(&mut self, listed: &HashSet<MessageId>) {
        self.ids.retain(|id| listed.contains(id));
        self.ranged.clear();
    }

    fn set(&mut self, id: MessageId, checked: bool) {
        if checked {
            self.ids.insert(id);
        } else {
            self.ids.remove(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(ids: &[i64]) -> Vec<MessageId> {
        ids.iter().copied().map(MessageId).collect()
    }

    fn checked(checks: &Checks) -> Vec<i64> {
        let mut ids: Vec<i64> = checks.ids().iter().map(|id| id.0).collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn a_range_runs_from_the_last_single_check_and_follows_its_other_end() {
        let listed = ids(&[1, 2, 3, 4, 5, 6]);
        let mut checks = Checks::default();
        checks.toggle(MessageId(6));
        checks.toggle(MessageId(3));
        checks.range_to(listed.clone(), MessageId(5));
        assert_eq!(checked(&checks), [3, 4, 5, 6]);
        // A nearer end shortens the range. What was checked on its own stays.
        checks.range_to(listed.clone(), MessageId(4));
        assert_eq!(checked(&checks), [3, 4, 6]);
        // An end above the start turns the range around it.
        checks.range_to(listed.clone(), MessageId(1));
        assert_eq!(checked(&checks), [1, 2, 3, 6]);
        // One reaching what was checked already leaves it checked when it draws back.
        checks.range_to(listed.clone(), MessageId(6));
        assert_eq!(checked(&checks), [3, 4, 5, 6]);
        checks.range_to(listed, MessageId(3));
        assert_eq!(checked(&checks), [3, 6]);
    }

    #[test]
    fn a_range_from_an_unchecked_message_unchecks() {
        let listed = ids(&[1, 2, 3, 4, 5]);
        let mut checks = Checks::all(listed.clone());
        checks.toggle(MessageId(2));
        checks.range_to(listed.clone(), MessageId(4));
        assert_eq!(checked(&checks), [1, 5]);
        // Drawn back, it checks again what it had unchecked.
        checks.range_to(listed.clone(), MessageId(3));
        assert_eq!(checked(&checks), [1, 4, 5]);
        // A single check ends that range: the next one starts over from it.
        checks.toggle(MessageId(2));
        checks.range_to(listed, MessageId(1));
        assert_eq!(checked(&checks), [1, 2, 4, 5]);
    }

    #[test]
    fn a_range_without_a_listed_start_checks_the_one_and_starts_there() {
        let mut checks = Checks::default();
        checks.range_to(ids(&[1, 2, 3]), MessageId(2));
        assert_eq!(checked(&checks), [2]);
        checks.range_to(ids(&[1, 2, 3]), MessageId(3));
        assert_eq!(checked(&checks), [2, 3]);

        // The start was archived meanwhile.
        checks.remove(&ids(&[2]));
        checks.range_to(ids(&[1, 3, 4]), MessageId(4));
        assert_eq!(checked(&checks), [3, 4]);
        checks.range_to(ids(&[1, 3, 4]), MessageId(1));
        assert_eq!(checked(&checks), [1, 3, 4]);
    }

    #[test]
    fn checking_all_starts_the_next_range_at_the_top() {
        let listed = ids(&[1, 2, 3]);
        let mut checks = Checks::all(listed.clone());
        assert_eq!(checked(&checks), [1, 2, 3]);
        checks.drop_unlisted(&HashSet::from([MessageId(1), MessageId(9)]));
        checks.range_to(listed, MessageId(2));
        assert_eq!(checked(&checks), [1, 2]);
        assert_eq!(Checks::all([]), Checks::default());
    }
}
