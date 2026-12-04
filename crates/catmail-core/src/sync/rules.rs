//! What sync asks the server about arriving mail before running the rules on it.
//!
//! The rules themselves are run by the store ([`Rules::run`](catmail_store::Rules::run)) in
//! the transaction that stores arriving mail (`sync::fetch_new`). A rule's words may be in
//! a body that isn't downloaded: before that transaction, the server is asked which of the
//! arriving messages have them ([`words_found`]), on the connection sync has open in that
//! folder. A server that can't search text leaves the rule to what is stored: the
//! headers, and bodies once downloaded; words not to have then keep it from taking mail
//! whose body isn't (see [`WordsFound::not`]).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use catmail_proto::imap::Session;
use catmail_store::{Db, WordsFound};
use catmail_types::{
    AccountId, FolderId, FolderKind, FolderRole, MessageId, Rule, RuleId, SearchTerm, is_gmail,
    special_folder,
};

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

/// What the server found of rules' words in arriving mail, by UID in the selected
/// location.
#[derive(Default)]
pub(crate) struct WordsAsked {
    /// The UIDs searched, which every rule answered for covers.
    uids: Vec<u32>,
    /// By rule answered for: those having all of its words to have, and those having one
    /// of its words not to have.
    found: HashMap<RuleId, (Vec<u32>, Vec<u32>)>,
}

/// Asks the server which of `uids` have the words of `rules` with words. A rule the
/// server couldn't answer for is left out. Fails only for what leaves the connection
/// unusable.
pub(crate) async fn words_found(
    session: &mut Session,
    rules: &[Rule],
    uids: Vec<u32>,
) -> Result<WordsAsked> {
    let mut found = HashMap::new();
    if uids.is_empty() {
        return Ok(WordsAsked::default());
    }
    // What the notification of new mail waits for: whether to search fewer messages, or
    // send the searches together, depends on it.
    let began = Instant::now();
    let (mut asking, mut searches) = (0, 0);
    'rules: for rule in rules.iter().filter(|r| r.spec.criteria.asks_words()) {
        asking += 1;
        let criteria = &rule.spec.criteria;
        let has_terms = SearchTerm::parse(&criteria.has_words);
        let mut has = Vec::new();
        if !has_terms.is_empty() {
            searches += 1;
            match asked(session, &uids, &has_terms).await? {
                Some(uids) => has = uids,
                None => continue,
            }
        }
        let mut not = Vec::new();
        for term in SearchTerm::parse(&criteria.not_words) {
            searches += 1;
            match asked(session, &uids, std::slice::from_ref(&term)).await? {
                Some(uids) => not.extend(uids),
                None => continue 'rules,
            }
        }
        found.insert(rule.id, (has, not));
    }
    if searches > 0 {
        tracing::info!(rules = asking, searches, messages = uids.len(),
            took = ?began.elapsed(), "asked the server about rules' words in arriving mail");
    }
    Ok(WordsAsked { uids, found })
}

/// What the server finds of `terms` among `uids`; `None` if it can't say.
async fn asked(
    session: &mut Session,
    uids: &[u32],
    terms: &[SearchTerm],
) -> Result<Option<Vec<u32>>> {
    match session.uid_search_text_in(uids, terms).await {
        Ok(found) => Ok(found),
        Err(e) if !e.is_fatal() => {
            tracing::info!(error = %e, "the server didn't search arriving mail for a rule's words");
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

/// What was `asked`, by UID in location `folder`, as rows: looked up together, in one
/// query.
pub(crate) fn found_rows(
    db: &Db<'_>,
    folder: FolderId,
    asked: &WordsAsked,
) -> catmail_store::Result<HashMap<RuleId, WordsFound>> {
    let WordsAsked { uids, found } = asked;
    if found.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: HashMap<u32, _> = db.messages().at_uids(folder, uids)?.into_iter().collect();
    let to_rows = |uids: &[u32]| -> Vec<MessageId> {
        uids.iter()
            .filter_map(|uid| rows.get(uid).copied())
            .collect()
    };
    let searched = to_rows(uids);
    Ok(found
        .iter()
        .map(|(&rule, (has, not))| {
            let words = WordsFound {
                has: to_rows(has),
                not: to_rows(not),
                asked: searched.clone(),
            };
            (rule, words)
        })
        .collect())
}
