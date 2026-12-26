//! Pending actions requested by the tray, notifications or the macOS application menu for the
//! main window's mailbox.
//!
//! If no main window is open, requests wait in a queue and replay when the next window
//! opens, along with the place the last window left off.

use futures_channel::mpsc;

use super::{Destination, Place};

/// Action requested of the main window's mailbox by the tray, a notification or the macOS
/// application menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// Navigate to this destination once folders finish loading.
    GoTo(Destination),
    /// Open a new compose window for the currently selected account.
    Compose,
    /// Open the Settings dialog in the main window.
    Settings,
}

/// Process-wide queue of [`Ask`] requests for the main window's mailbox.
///
/// Buffers requests while no main window is open so the next window can handle them.
#[derive(Debug)]
pub struct Asks {
    /// Sender to the currently open main window's mailbox.
    mailbox: Option<mpsc::UnboundedSender<Ask>>,
    /// Requests queued while no main window was open.
    waiting: Vec<Ask>,
    /// Last place shown in the previous main window, restored on the next open.
    left_at: Option<Place>,
}

impl Default for Asks {
    fn default() -> Self {
        Self::new()
    }
}

impl Asks {
    pub const fn new() -> Self {
        Self {
            mailbox: None,
            waiting: Vec::new(),
            left_at: None,
        }
    }

    /// Delivers `ask` to the open mailbox, or queues it if no mailbox is listening.
    pub fn ask(&mut self, ask: Ask) {
        let sent = self
            .mailbox
            .as_ref()
            .is_some_and(|mailbox| mailbox.unbounded_send(ask.clone()).is_ok());
        if !sent {
            self.mailbox = None;
            self.waiting.push(ask);
        }
    }

    /// Registers a newly opened main window's mailbox.
    ///
    /// Returns queued requests (prepending `left_at` unless a queued `GoTo` already targets
    /// a destination) and a receiver for subsequent requests.
    pub fn follow(&mut self) -> (Vec<Ask>, mpsc::UnboundedReceiver<Ask>) {
        let (mailbox, asks) = mpsc::unbounded();
        self.mailbox = Some(mailbox);
        let mut waiting = std::mem::take(&mut self.waiting);
        if !waiting.iter().any(|ask| matches!(ask, Ask::GoTo(_)))
            && let Some(place) = self.left_at.clone()
        {
            waiting.insert(0, Ask::GoTo(Destination::Place(place)));
        }
        (waiting, asks)
    }

    /// Records the `place` shown in the main window so the next window opens there.
    pub fn left_at(&mut self, place: Option<Place>) {
        self.left_at = place;
    }

    /// Detaches the closed main window so future requests wait for the next one.
    pub fn closed(&mut self) {
        self.mailbox = None;
    }
}

#[cfg(test)]
mod tests {
    use catmail_core::{AccountId, FolderId, MessageId};

    use super::*;

    const INBOX: Destination = Destination::Inbox {
        account: AccountId(1),
        message: Some(MessageId(7)),
    };

    #[test]
    fn asks_wait_for_a_mailbox_which_starts_where_the_last_was() {
        let mut asks = Asks::new();
        // Empty queue and no saved place: nothing to replay.
        assert_eq!(asks.follow().0, []);
        asks.closed();

        asks.left_at(Some(Place::Folder(FolderId(3))));
        asks.ask(Ask::Compose);
        asks.ask(Ask::Compose);
        let (asked, mut later) = asks.follow();
        assert_eq!(
            asked,
            [
                Ask::GoTo(Destination::Place(Place::Folder(FolderId(3)))),
                Ask::Compose,
                Ask::Compose,
            ]
        );
        // Active mailbox receives new asks immediately on the stream.
        asks.ask(Ask::GoTo(INBOX));
        assert_eq!(later.try_recv(), Ok(Ask::GoTo(INBOX)));
        assert!(later.try_recv().is_err(), "nothing more");

        // Clearing `left_at` drops the remembered place for the next window.
        asks.left_at(None);
        asks.closed();
        asks.ask(Ask::Compose);
        assert_eq!(asks.follow().0, [Ask::Compose]);
    }

    #[test]
    fn where_a_notification_asks_to_go_comes_before_where_the_last_was() {
        let mut asks = Asks::new();
        asks.left_at(Some(Place::UnifiedDrafts(None)));
        asks.ask(Ask::Compose);
        asks.ask(Ask::GoTo(INBOX));
        assert_eq!(asks.follow().0, [Ask::Compose, Ask::GoTo(INBOX)]);
    }

    #[test]
    fn asks_wait_once_the_mailbox_has_stopped_following() {
        let mut asks = Asks::new();
        let (_, later) = asks.follow();
        // Receiver dropped before `closed()` was called.
        drop(later);
        asks.ask(Ask::Compose);
        let (asked, _later) = asks.follow();
        assert_eq!(asked, [Ask::Compose]);

        // After `closed()`, new asks wait for the next mailbox rather than the old one.
        asks.closed();
        asks.ask(Ask::GoTo(INBOX));
        assert_eq!(asks.follow().0, [Ask::GoTo(INBOX)]);
    }
}
