//! What sync needs before running the rules on arriving mail.
//!
//! The rules themselves are run by the store ([`Rules::run`](catmail_store::Rules::run)) in
//! the transaction that stores arriving mail (`sync::fetch_new`), against the index, as a
//! search would; they are read in that transaction, so what runs is what the user sees
//! then. A rule's words may be in the body: before that transaction, the bodies the
//! rules may read ([`wanted`]) are fetched on the connection sync has open in that folder
//! ([`prefetch::ahead`](crate::body::prefetch::ahead)), and stored with the mail. The
//! server isn't asked about the words: each searches text its own way, or not at all,
//! where the index matches the same way for every account and for the rule's preview.
//! One whose body couldn't be fetched has only its headers to go by; words not to have
//! then keep a rule from taking it.

use std::collections::HashMap;
use std::sync::Arc;

use catmail_store::NewMessage;
use catmail_types::{
    AccountId, FolderId, FolderKind, FolderRole, MessageId, is_gmail, special_folder,
};

use crate::Result;
use crate::engine::Engine;

/// Whether mail arrives in location `folder` of the account (INBOX, or Gmail's All
/// Mail), where rules and blocked senders run: `None` if not, else whether a rule of the
/// account reads bodies now, worth looking for the ones to fetch ([`wanted`]). A rule
/// changed during the sync is read again as each batch is stored.
pub(crate) async fn arriving(
    engine: &Arc<Engine>,
    account: AccountId,
    folder: FolderId,
) -> Result<Option<bool>> {
    engine
        .read(move |db| {
            let folders = db.folders().list(account)?;
            let arrives = match is_gmail(&folders) {
                true => special_folder(&folders, FolderRole::All),
                false => special_folder(&folders, FolderRole::Inbox),
            }
            .is_some_and(|f| f.id == folder && f.kind == FolderKind::Location);
            if !arrives {
                return Ok(None);
            }
            let rules = db.rules().runnable(account)?;
            Ok(Some(rules.iter().any(|r| r.spec.criteria.reads_bodies())))
        })
        .await
}

/// Of `fetched`, a batch about to be stored in location `folder`, the arriving mail
/// (at UID `from` or above) whose bodies the rules may read: as the store finds them
/// ([`Rules::reading_bodies`](catmail_store::Rules::reading_bodies)), with the batch
/// stored in a transaction that is then undone. UIDs and sizes, for
/// [`prefetch::ahead`](crate::body::prefetch::ahead).
pub(crate) async fn wanted(
    engine: &Arc<Engine>,
    account: AccountId,
    folder: FolderId,
    from: u32,
    fetched: Arc<Vec<NewMessage>>,
) -> Result<Vec<(u32, Option<u32>)>> {
    let sizes: HashMap<u32, Option<u32>> = fetched.iter().map(|m| (m.state.uid, m.size)).collect();
    let uids = engine
        .write(move |db| {
            db.rolled_back(|db| {
                let messages = db.messages();
                let added = messages.upsert(account, folder, &fetched)?.added;
                let Some((inbox, _)) = db.folders().by_role(account, FolderRole::Inbox)? else {
                    return Ok(Vec::new());
                };
                let arrived = messages.arrived(&added, from, inbox)?;
                let rules = db.rules().runnable(account)?;
                let reading = db.rules().reading_bodies(account, &arrived, &rules)?;
                let uids: Vec<u32> = fetched.iter().map(|m| m.state.uid).collect();
                let at: HashMap<MessageId, u32> = (messages.at_uids(folder, &uids)?)
                    .into_iter()
                    .map(|(uid, id)| (id, uid))
                    .collect();
                Ok(reading
                    .iter()
                    .filter_map(|id| at.get(id).copied())
                    .collect())
            })
        })
        .await?;
    Ok(uids
        .into_iter()
        .map(|uid: u32| (uid, sizes[&uid]))
        .collect())
}
