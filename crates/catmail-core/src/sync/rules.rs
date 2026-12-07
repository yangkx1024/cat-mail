//! Prepares message bodies for rules that evaluate arriving mail during sync.
//!
//! [`Rules::run`](catmail_store::Rules::run) runs inside the `sync::fetch_new`
//! transaction against the local full-text index using the latest committed rules. When
//! active rules inspect message bodies, [`wanted`] identifies which arriving messages
//! need their bodies preloaded on the open sync connection via
//! [`prefetch::ahead`](crate::body::prefetch::ahead) before committing.
//!
//! Rules always evaluate against the local index rather than server `SEARCH` so matching
//! behaves identically across all providers and rule previews. If a body fails to download,
//! rules see headers only, and negated body terms prevent that rule from matching.

use std::collections::HashMap;
use std::sync::Arc;

use catmail_store::NewMessage;
use catmail_types::{
    AccountId, FolderId, FolderKind, FolderRole, MessageId, is_gmail, special_folder,
};

use crate::Result;
use crate::engine::Engine;

/// Checks whether `folder` receives arriving mail for `account` (`INBOX`, or `All Mail`
/// on Gmail). Returns `None` for other folders, or `Some(reads_bodies)` indicating
/// whether any enabled rule currently inspects message bodies and needs [`wanted`]. Rules
/// edited mid-sync are re-read when each batch commits.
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

/// Returns `(uid, size)` pairs for newly arriving messages in `fetched` (at or above
/// `from`) whose bodies active rules may inspect, for
/// [`prefetch::ahead`](crate::body::prefetch::ahead). Stages `fetched` inside a rolled-back
/// transaction so [`Rules::reading_bodies`](catmail_store::Rules::reading_bodies) can
/// evaluate header and folder criteria before committing.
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
