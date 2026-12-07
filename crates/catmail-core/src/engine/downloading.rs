//! Tracks active on-demand body fetches held by the engine so [`body`](crate::body) and
//! background prefetch do not race to download the same message.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use catmail_types::MessageId;
use tokio::sync::watch;

use crate::task::lock;

/// Tracks bodies currently being fetched on demand (for an opened message or newly arrived
/// mail). Another caller requesting the same body waits for the active fetch instead of
/// opening a second download. Background prefetch stores batches at a time and skips
/// claimed messages instead.
#[derive(Default)]
pub(crate) struct Downloading(Claims);

/// Map of claimed message IDs to completion receivers.
type Claims = Arc<Mutex<HashMap<MessageId, watch::Receiver<()>>>>;

/// Ownership result returned by [`Downloading::claim`].
pub(crate) enum Claim {
    /// This caller owns the fetch until it drops the guard after storing the body,
    /// failing, or cancelling.
    Mine(Claimed),
    /// Another caller owns the fetch; this receiver resolves when that claim drops and
    /// closes the sender.
    Theirs(watch::Receiver<()>),
}

/// Guard for a claimed body fetch (see [`Downloading`]); releases the claim on drop.
pub(crate) struct Claimed {
    set: Claims,
    id: MessageId,
    /// Dropped after `Drop` removes the entry from `set`, waking waiters to see it gone.
    _done: watch::Sender<()>,
}

impl Drop for Claimed {
    fn drop(&mut self) {
        lock(&self.set).remove(&self.id);
    }
}

impl Downloading {
    /// Claims the body fetch for `id` unless another caller already claimed it.
    pub fn claim(&self, id: MessageId) -> Claim {
        let mut set = lock(&self.0);
        if let Some(theirs) = set.get(&id) {
            return Claim::Theirs(theirs.clone());
        }
        let (done, waiting) = watch::channel(());
        set.insert(id, waiting);
        Claim::Mine(Claimed {
            set: self.0.clone(),
            id,
            _done: done,
        })
    }

    /// Returns whether an active fetch currently claims the body of `id`.
    pub fn claimed(&self, id: MessageId) -> bool {
        lock(&self.0).contains_key(&id)
    }
}
