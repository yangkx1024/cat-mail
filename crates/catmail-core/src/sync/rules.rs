//! What sync needs before running the rules on arriving mail.
//!
//! The rules themselves are run by the store ([`Rules::run`](catmail_store::Rules::run)) in
//! the transaction that stores arriving mail (`sync::fetch_new`), against the index, as a
//! search would. A rule's words may be in the body: before that transaction, the bodies
//! of the arriving messages a rule with words could take ([`wanted`]) are fetched on the
//! connection sync has open in that folder
//! ([`prefetch::ahead`](crate::body::prefetch::ahead)), and stored with them. The server
//! isn't asked about the words: each searches text its own way, or not at all, where the
//! index matches the same way for every account and for the rule's preview. One whose
//! body couldn't be fetched has only its headers to go by; words not to have then keep a
//! rule from taking it.

use std::sync::Arc;

use catmail_store::NewMessage;
use catmail_types::{AccountId, FolderId, FolderKind, FolderRole, Rule, is_gmail, special_folder};

use crate::Result;
use crate::engine::Engine;

/// The rules to run on mail arriving in location `folder` of the account
/// ([`Rules::runnable`](catmail_store::Rules::runnable)), read once for all its batches;
/// `None` unless mail arrives there (INBOX, or Gmail's All Mail), where neither rules nor
/// blocked senders are run.
pub(crate) async fn arriving(
    engine: &Arc<Engine>,
    account: AccountId,
    folder: FolderId,
) -> Result<Option<Arc<Vec<Rule>>>> {
    engine
        .read(move |db| {
            let folders = db.folders().list(account)?;
            let arrives = match is_gmail(&folders) {
                true => special_folder(&folders, FolderRole::All),
                false => special_folder(&folders, FolderRole::Inbox),
            }
            .is_some_and(|f| f.id == folder && f.kind == FolderKind::Location);
            Ok(match arrives {
                true => Some(Arc::new(db.rules().runnable(account)?)),
                false => None,
            })
        })
        .await
}

/// The arriving messages of `arriving` whose bodies `rules` read: a rule with words
/// whose size bounds let them through, the one condition known before they are stored.
/// UIDs and sizes, for [`prefetch::ahead`](crate::body::prefetch::ahead).
pub(crate) fn wanted<'a>(
    rules: &[Rule],
    arriving: impl IntoIterator<Item = &'a NewMessage>,
) -> Vec<(u32, Option<u32>)> {
    let reading: Vec<_> = rules
        .iter()
        .map(|r| &r.spec.criteria)
        .filter(|c| c.reads_bodies())
        .collect();
    arriving
        .into_iter()
        .filter(|m| reading.iter().any(|c| c.fits_size(m.size)))
        .map(|m| (m.state.uid, m.size))
        .collect()
}
