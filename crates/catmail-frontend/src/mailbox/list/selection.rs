//! Selection tracking across message-list reloads ([`ListModel`]):
//!
//! - [`Select`]: resulting selection action after applying new rows
//! - [`Removal`]: advances to the next row once a user-moved or deleted message leaves
//! - [`Reveal`]: opens a target message from a notification once it appears in the list
//!
//! [`ListModel`]: super::ListModel

use catmail_core::MessageId;

use super::{Row, RowId};

/// Selection update returned after reloading rows ([`Loaded`](super::Loaded)), or when a
/// message to reveal is listed already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Select {
    Keep,
    /// Select and open the given row (either the neighbor after a removal or a revealed
    /// notification target).
    Open(RowId),
    /// Select the given row and open the given message, one of the others the row stands
    /// for: a revealed notification target that isn't the newest of its conversation.
    OpenUnder(RowId, MessageId),
    /// Select the given row without opening it: the selected row's message is now one of
    /// those it stands for (a newer message of its conversation arrived), and what is
    /// being read stays open.
    Follow(RowId),
    /// Clear the selection because the selected row vanished on its own (expunged, sent,
    /// or UIDVALIDITY reset).
    Clear,
}

/// Internal result of re-resolving the selected row against refreshed rows.
#[derive(Debug, PartialEq, Eq)]
enum Reselect {
    /// Selected row survived at `ix` (or nothing was selected when `ix` is `None`).
    /// `removing` stays populated while awaiting a post-commit read or if the op failed.
    Keep {
        ix: Option<usize>,
        removing: Option<MessageId>,
    },
    /// User-removed message left the list; advance to the neighboring row at this index.
    Next(usize),
    /// Selected row disappeared unexpectedly.
    Gone,
}

/// Resolves the new selection from `selected` (`(index, id)` in `before`) against `rows`.
/// If `removing` matches `selected` and left the list, advances to the nearest surviving
/// neighbor.
fn reselect(
    selected: Option<(usize, RowId)>,
    removing: Option<MessageId>,
    before: &[Row],
    rows: &[Row],
) -> Reselect {
    let Some((at, id)) = selected else {
        return Reselect::Keep {
            ix: None,
            removing: None,
        };
    };
    // Only advance if the user did not select a different row while waiting.
    let removing = removing.filter(|m| id == RowId::Message(*m));
    // Its own row, else the row of its conversation.
    let position = |id: RowId| {
        let own = rows.iter().position(|r| r.id() == id);
        own.or_else(|| match id {
            RowId::Message(message) => rows.iter().position(|r| r.holds(message)),
            _ => None,
        })
    };
    match position(id) {
        Some(ix) => Reselect::Keep {
            ix: Some(ix),
            removing,
        },
        // Prefer the first surviving row below, then above, because adjacent rows may also
        // have moved or new rows may have arrived.
        None if removing.is_some() => {
            let after = before.get(at + 1..).unwrap_or_default().iter();
            let before = before.get(..at).unwrap_or_default().iter().rev();
            after
                .chain(before)
                .find_map(|r| position(r.id()))
                .map_or(Reselect::Gone, Reselect::Next)
        }
        None => Reselect::Gone,
    }
}

/// Tracks an in-flight user removal (move or delete) of the selected message so the list
/// advances to the next row once it disappears (see `docs/architecture/gui.md`, "读与改").
///
/// The store decides whether an operation removes the message from the current view (for
/// example, labeling a message in Gmail All Mail keeps it listed). Once the operation
/// commits, the list refreshes; if a read at or after settlement still contains the
/// message, waiting ends and the message stays selected. Each removal gets a sequence
/// number so an earlier operation's read cannot cancel a newer operation's wait. Reads of
/// the visible rows are numbered starting from 1 (excluding Load More pages).
#[derive(Debug, Default)]
pub(super) struct Removal {
    removing: Option<MessageId>,
    /// Monotonic counter identifying the latest removal.
    count: u64,
    /// `(removal_id, min_read_id)` recorded once the operation commits locally.
    settled: Option<(u64, u64)>,
}

impl Removal {
    /// Marks `id` (the currently selected message) as pending removal and returns its
    /// sequence number for [`settled`](Self::settled).
    pub fn expect(&mut self, id: MessageId) -> u64 {
        self.removing = Some(id);
        self.count += 1;
        self.settled = None;
        self.count
    }

    /// Records whether `removal` committed (`made = true`) or failed (`made = false`).
    ///
    /// On success, records `next_read` as the first read guaranteed to reflect the change
    /// and returns `true` to trigger a refresh. Ignores stale removals superseded by newer
    /// calls to [`expect`](Self::expect).
    pub fn settled(&mut self, removal: u64, made: bool, next_read: u64) -> bool {
        if self.count != removal || self.removing.is_none() {
            return false;
        }
        if !made {
            self.removing = None;
            return false;
        }
        self.settled = Some((removal, next_read));
        true
    }

    /// Processes rows from read number `read`.
    /// Clears the pending removal if `read` reflects the settled change and the message
    /// still appears in `rows`.
    pub fn read(&mut self, read: u64, rows: &[Row]) {
        let Some((removal, from)) = self.settled else {
            return;
        };
        if read < from {
            return;
        }
        self.settled = None;
        // `expect` always clears `settled` for earlier removals.
        debug_assert_eq!(removal, self.count);
        if let Some(id) = self.removing
            && rows.iter().any(|r| r.holds(id))
        {
            self.removing = None;
        }
    }

    /// Computes the [`Select`] transition when `before` is replaced by `rows`, preserving
    /// the wait state if the removed message is still listed.
    pub fn reselect(&mut self, selected: Option<RowId>, before: &[Row], rows: &[Row]) -> Select {
        let at = selected.and_then(|id| before.iter().position(|r| r.id() == id));
        match reselect(at.zip(selected), self.removing.take(), before, rows) {
            Reselect::Keep { ix, removing } => {
                self.removing = removing;
                match ix.map(|ix| rows[ix].id()) {
                    Some(row) if Some(row) != selected => Select::Follow(row),
                    _ => Select::Keep,
                }
            }
            Reselect::Next(ix) => Select::Open(rows[ix].id()),
            Reselect::Gone => Select::Clear,
        }
    }

    /// Resets pending removal state when switching to a different source.
    pub fn clear(&mut self) {
        self.removing = None;
        self.settled = None;
    }

    /// Returns whether a removal is currently pending.
    #[cfg(test)]
    fn is_waiting(&self) -> bool {
        self.removing.is_some()
    }
}

/// Tracks a message requested from a notification click until it appears in the list.
///
/// Waits until the first read started after [`ask`](Self::ask) completes; switching
/// sources or manually opening another row cancels the wait ([`Reveal::forget`]). Reads
/// use the same monotonic numbering as [`Removal`].
#[derive(Debug, Default)]
pub(super) struct Reveal(Option<(MessageId, u64)>);

impl Reveal {
    /// Waits for `id`, expecting it to appear by read `next_read` or later.
    pub fn ask(&mut self, id: MessageId, next_read: u64) {
        self.0 = Some((id, next_read));
    }

    pub fn forget(&mut self) {
        self.0 = None;
    }

    /// Checks `rows` from `read` for the target message, returning the index of the row
    /// that holds it and the message if found (the row may be its conversation's).
    /// Clears the wait once the message is found or once `read >= expected_read`.
    pub fn read(&mut self, read: u64, rows: &[Row]) -> Option<(usize, MessageId)> {
        let (id, from) = self.0?;
        let at = rows.iter().position(|r| r.holds(id));
        if at.is_some() || read >= from {
            self.0 = None;
        }
        Some((at?, id))
    }

    pub fn is_waiting(&self) -> bool {
        self.0.is_some()
    }
}

#[cfg(test)]
mod tests {
    use catmail_core::{DraftId, MessageSummary};

    use super::*;
    use crate::fixtures;

    fn message(id: i64) -> Row {
        let message = MessageSummary {
            date: None,
            ..fixtures::message(id, 1, 1)
        };
        Row::Message(message.into())
    }

    #[test]
    fn the_selection_follows_the_row_or_moves_on() {
        use Reselect::*;
        let m = |id| RowId::Message(MessageId(id));
        let rows = |ids: &[i64]| -> Vec<Row> { ids.iter().map(|&id| message(id)).collect() };
        let removing = Some(MessageId(2));
        #[rustfmt::skip]
        let cases = [
            // No selection: clear any stale pending removal.
            (None, removing, &[1, 2][..], &[1, 2][..], Keep { ix: None, removing: None }),
            // Survives at its new index after rows shift.
            (Some((1, m(2))), None, &[1, 2], &[0, 1, 2], Keep { ix: Some(2), removing: None }),
            // Still listed while removal is pending: keep waiting.
            (Some((1, m(2))), removing, &[1, 2, 3], &[1, 2, 3], Keep { ix: Some(1), removing }),
            // User moved selection away from the removing message: stop waiting.
            (Some((0, m(1))), removing, &[1, 2, 3], &[1, 3], Keep { ix: Some(0), removing: None }),
            // Removed: advance to next surviving row, or fall back to previous row.
            (Some((1, m(2))), removing, &[1, 2, 3, 4], &[1, 3, 4], Next(1)),
            (Some((1, m(2))), removing, &[1, 2], &[1], Next(0)),
            // Batch removal: skip removed neighbors to find the next surviving row.
            (Some((1, m(2))), removing, &[1, 2, 3, 4, 5], &[3, 4, 5], Next(0)),
            // Removed along with neighbors while new mail arrived at the top.
            (Some((0, m(2))), removing, &[2, 3, 4], &[9, 4], Next(1)),
            // No surviving neighbors or unexpected disappearance: clear selection.
            (Some((0, m(2))), removing, &[2], &[], Gone),
            (Some((0, m(2))), removing, &[2, 3], &[9], Gone),
            (Some((1, m(2))), None, &[1, 2, 3], &[1, 3], Gone),
            (Some((0, RowId::Draft(DraftId(2)))), removing, &[1], &[1], Gone),
        ];
        for (selected, removing, before, ids, expected) in cases {
            assert_eq!(
                reselect(selected, removing, &rows(before), &rows(ids)),
                expected,
                "{selected:?} {removing:?} {before:?} {ids:?}"
            );
        }
    }

    #[test]
    fn a_message_to_reveal_is_waited_for_until_a_read_that_should_have_it() {
        let rows = |ids: &[i64]| -> Vec<Row> { ids.iter().map(|&id| message(id)).collect() };
        let mut reveal = Reveal::default();
        // Already present in the current rows.
        reveal.ask(MessageId(2), 4);
        assert_eq!(reveal.read(3, &rows(&[1, 2])), Some((1, MessageId(2))));
        assert!(!reveal.is_waiting());

        // Older in-flight read does not cancel the wait; read 4 ends it.
        reveal.ask(MessageId(5), 4);
        assert_eq!(reveal.read(3, &rows(&[1, 2])), None);
        assert!(reveal.is_waiting());
        assert_eq!(reveal.read(4, &rows(&[1, 2])), None);
        assert!(!reveal.is_waiting());

        reveal.ask(MessageId(5), 4);
        assert_eq!(reveal.read(4, &rows(&[5, 1, 2])), Some((0, MessageId(5))));
        reveal.ask(MessageId(5), 4);
        reveal.forget();
        assert_eq!(reveal.read(4, &rows(&[5])), None);
    }

    #[test]
    fn a_removal_waits_until_a_read_after_the_change() {
        let rows = |ids: &[i64]| -> Vec<Row> { ids.iter().map(|&id| message(id)).collect() };
        let selected = Some(RowId::Message(MessageId(2)));
        let mut removal = Removal::default();
        let first = removal.expect(MessageId(2));
        // Read 1 started before the commit, so it does not settle the removal.
        assert!(removal.settled(first, true, 2));
        removal.read(1, &rows(&[1, 2, 3]));
        assert!(removal.is_waiting());
        // Read 2 reflects the commit and still includes the message (e.g., Gmail All Mail):
        // clear the wait and keep the message selected.
        removal.read(2, &rows(&[1, 2, 3]));
        assert!(!removal.is_waiting());
        let rows_now = rows(&[1, 3]);
        assert_eq!(
            removal.reselect(selected, &rows(&[1, 2, 3]), &rows_now),
            Select::Clear
        );

        // Archiving then deleting: settling the archive does not cancel waiting for delete.
        let archive = removal.expect(MessageId(2));
        let delete = removal.expect(MessageId(2));
        assert!(!removal.settled(archive, true, 3));
        removal.read(3, &rows(&[1, 2, 3]));
        assert!(removal.is_waiting());
        assert_eq!(
            removal.reselect(selected, &rows(&[1, 2, 3]), &rows(&[1, 2, 3])),
            Select::Keep
        );
        assert!(removal.is_waiting(), "still listed: still waited for");
        assert_eq!(
            removal.reselect(selected, &rows(&[1, 2, 3]), &rows(&[1, 3])),
            Select::Open(RowId::Message(MessageId(3)))
        );
        // Settling after the row already left is a no-op.
        assert!(!removal.settled(delete, true, 4));

        // Failed operations stop waiting immediately.
        let failed = removal.expect(MessageId(2));
        assert!(!removal.settled(failed, false, 5));
        assert!(!removal.is_waiting());
    }
}
