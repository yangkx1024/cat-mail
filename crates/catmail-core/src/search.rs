//! Searching the servers for what local search can't find: the text of messages whose
//! bodies aren't downloaded ([`MailClient::search_server`](crate::MailClient::search_server)).
//!
//! Every location the local search covers is searched in turn, EXAMINE then UID SEARCH,
//! on a connection of the account's own: the pooled ones stay free for opening messages.
//! The one the connection has open already goes first, without EXAMINE. Accounts are
//! searched at once. A frontend may have the connection made ahead of a search
//! ([`connect_ahead`]), which then doesn't wait for the login. What a server finds is mapped back to the rows stored
//! for its folder in the same UIDVALIDITY, and only those without a body are kept: local
//! search finds the others itself. Messages the server has that sync hasn't brought yet
//! are left to sync.
//!
//! A search whose caller stopped waiting for it ([`Abandoned`]) stops after the command at
//! hand and leaves the connection to the next one, so that pauses in typing don't pile
//! searches up on the server. The connection is closed once no search used it for
//! [`IDLE`].
//!
//! A server that can't search the text or can't be reached adds nothing: the local results
//! are all there are. One that can't search text at all ([`Session::uid_search_text`] or
//! [`Session::heeds_text`] says) isn't asked again; one refusing `CHARSET UTF-8`
//! (`BADCHARSET`: Exchange only searches US-ASCII) isn't asked again about text that
//! isn't ASCII ([`needs_charset`]). Both only for the engine's life. Nor are
//! accounts asked whose login was rejected, or that went over their limit, until a sync
//! gets through: each try would count against them.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use catmail_proto::imap::{self, Session, needs_charset};
use catmail_store::FolderSyncState;
use catmail_types::{AccountId, FolderId, MessageId, SearchQuery, SearchTerm};
use futures_util::future::join_all;

use crate::engine::Engine;
use crate::engine::search_slot::Searches;
use crate::{Error, Result, engine::connection};

/// How long the search connection stays open after the last search: long enough for the
/// next query typed, or refined, to need no login.
const IDLE: Duration = Duration::from_secs(2 * 60);

/// The most messages taken from what one folder's search finds, of those whose bodies
/// aren't downloaded, the newest (highest UIDs): a word in every message would otherwise
/// carry tens of thousands of ids into every read of the results.
const MAX_PER_FOLDER: usize = 1000;

/// Set once the caller of a search stopped waiting for it: the engine's task runs on
/// regardless of the caller's future (see `Runtime::run`), so it looks.
#[derive(Clone, Default)]
pub(crate) struct Abandoned(Arc<AtomicBool>);

impl Abandoned {
    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// Sets it when dropped: kept by the caller's future.
    pub fn on_drop(&self) -> impl Drop + use<> {
        struct Guard(Abandoned);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.0.store(true, Ordering::Relaxed);
            }
        }
        Guard(self.clone())
    }
}

/// Searches the servers of `query`'s accounts (of every account with none) for its text,
/// within its folder if it has one, and returns the messages found whose bodies aren't
/// downloaded, by id; what it found until then once `abandoned`.
pub(crate) async fn on_servers(
    engine: Arc<Engine>,
    query: SearchQuery,
    abandoned: Abandoned,
) -> Result<Vec<MessageId>> {
    let terms = SearchTerm::parse(&query.text);
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let (accounts, folder) = (query.accounts, query.folder);
    let accounts = engine
        .read(move |db| db.folders().searched_on_server(accounts.as_deref(), folder))
        .await?;
    let ask = Ask {
        terms: &terms,
        abandoned: &abandoned,
        limit: MAX_PER_FOLDER,
    };
    let found = join_all(
        accounts
            .into_iter()
            .map(|(account, folders)| in_account(&engine, account, folders, ask)),
    )
    .await;
    let mut found: Vec<MessageId> = found.into_iter().flat_map(|p| p.found).collect();
    found.sort_unstable();
    Ok(found)
}

/// What a search of the server for a rule found in INBOX.
pub(crate) struct RuleSearch {
    /// The messages whose bodies aren't downloaded that have the terms: every one.
    pub found: Vec<MessageId>,
    /// With `cover`, those whose bodies aren't downloaded that the search covered: it
    /// found what they have. Not those it couldn't: moved to INBOX locally, still
    /// elsewhere on the server.
    pub covered: Vec<MessageId>,
}

/// What the server finds of `terms` in the account's INBOX `inbox` (a Gmail label: in All
/// Mail), for a rule; `None` unless the server answered for every location: unreachable,
/// refusing, or unable to search text. Unlike [`on_servers`], what a rule leaves out of a
/// search it may act on: nothing is cut. With `cover`, which messages it covered too (for
/// words not to have). `None` too once `abandoned`: what it found until then is not all.
pub(crate) async fn for_rule(
    engine: &Arc<Engine>,
    account: AccountId,
    inbox: FolderId,
    terms: &[SearchTerm],
    cover: bool,
    abandoned: &Abandoned,
) -> Result<Option<RuleSearch>> {
    // Nor waits for the connection.
    if abandoned.is_set() {
        return Ok(None);
    }
    let searched = engine
        .read(move |db| {
            db.folders()
                .searched_on_server(Some(&[account]), Some(inbox))
        })
        .await?;
    // Without an entry, either the server can't search text or no body is missing: then
    // nothing could be covered anyway.
    let Some((_, folders)) = searched.into_iter().next() else {
        return Ok(None);
    };
    let of = folders.len();
    // Before the search: a message stored after it wasn't searched. Of every location,
    // as the search counts only if each answered.
    let generations: Vec<(FolderId, u32)> = (folders.iter())
        .filter_map(|f| Some((f.id, f.uidvalidity?)))
        .collect();
    let covered = match cover {
        true => {
            engine
                .read(move |db| {
                    let mut covered = Vec::new();
                    for (folder, uidvalidity) in generations {
                        covered.extend(db.messages().searched_in(folder, uidvalidity, inbox)?);
                    }
                    Ok(covered)
                })
                .await?
        }
        false => Vec::new(),
    };
    let ask = Ask {
        terms,
        abandoned,
        limit: usize::MAX,
    };
    let progress = in_account(engine, account, folders, ask).await;
    let answered = progress.answered && progress.searched == of;
    Ok(answered.then_some(RuleSearch {
        found: progress.found,
        covered,
    }))
}

/// Logs in to the servers [`on_servers`] would ask about `account`'s messages (every
/// account's with `None`) ahead of a search, so that it doesn't wait for the login: the
/// connection is the searches' own, closed after [`IDLE`] unless one used it. An account
/// whose connection is open, or in use (a search under way has one, or is making one),
/// is left alone. Failures are only logged; a rejected login keeps searches from trying
/// again, as their own would.
pub(crate) async fn connect_ahead(engine: Arc<Engine>, account: Option<AccountId>) -> Result<()> {
    let accounts = engine
        .read(move |db| {
            db.folders()
                .searched_on_server(account.as_ref().map(std::slice::from_ref), None)
        })
        .await?;
    join_all(
        accounts
            .into_iter()
            .map(|(account, _)| connect_account_ahead(&engine, account)),
    )
    .await;
    Ok(())
}

async fn connect_account_ahead(engine: &Arc<Engine>, account: AccountId) {
    let slot = engine.search_slot(account);
    let Some(mut held) = slot.try_lock() else {
        return;
    };
    // About no text: any server that searches some is logged in to.
    if !held.may_ask(
        account,
        &[],
        engine.waits_out(account),
        engine.synced(account),
    ) {
        return;
    }
    // Held meanwhile: a search starting now waits for this connection, not one of its own.
    // One open already is left as it is.
    let mut cancellation = engine.cancellation(account);
    let mut session = held.take();
    let result = tokio::select! {
        result = connection::on_session(engine, account, &mut session, async |_| Ok(())) => result,
        () = cancellation.cancelled() => Err(Error::Cancelled),
    };
    held.ended(session, result.as_ref().err(), Searches::Any);
    match result {
        Ok(()) => {}
        Err(Error::Cancelled) => return,
        Err(e) => {
            tracing::info!(%account, error = %e, kind = ?e.kind(),
                "couldn't connect ahead of a search");
            return;
        }
    }
    let uses = held.begin();
    drop(held);
    close_when_idle(engine, account, uses);
}

/// What one account's server found in `folders`; nothing if it couldn't be asked, and
/// what it found until then if it failed on the way. Failures are only logged.
async fn in_account(
    engine: &Arc<Engine>,
    account: AccountId,
    folders: Vec<FolderSyncState>,
    ask: Ask<'_>,
) -> Progress {
    let Ask {
        terms, abandoned, ..
    } = ask;
    let mut cancellation = engine.cancellation(account);
    let slot = engine.search_slot(account);
    // An abandoned search finishes its command first.
    let mut held = slot.lock().await;
    if abandoned.is_set()
        || !held.may_ask(
            account,
            terms,
            engine.waits_out(account),
            engine.synced(account),
        )
    {
        return Progress::default();
    }
    let uses = held.begin();
    let mut session = held.take();
    let began = Instant::now();
    let mut progress = Progress::default();
    let result = tokio::select! {
        result = in_folders(engine, account, &mut session, &folders, ask, &mut progress) => result,
        () = cancellation.cancelled() => Err(Error::Cancelled),
    };
    // Which syntax the server got, known once connected; never the text searched.
    let syntax = session
        .as_ref()
        .map(|s| tracing::field::debug(s.text_search()));
    let charset = needs_charset(terms);
    let error = result.err();
    progress.answered = error.is_none();
    held.ended(session, error.as_ref(), progress.searches);
    // What tells "the server found nothing" (matched) from "it found only what is here"
    // (found), and where the time went: opening folders or the server searching them.
    tracing::info!(%account, searched = progress.searched, of = folders.len(),
        matched = progress.matched, found = progress.found.len(), syntax, charset,
        terms = terms.len(), opened = progress.opened, examine = ?progress.examine,
        search = ?progress.search,
        abandoned = abandoned.is_set(), error = error.as_ref().map(tracing::field::display),
        kind = error.as_ref().map(|e| tracing::field::debug(e.kind())),
        took = ?began.elapsed(), "searched the server");
    drop(held);
    close_when_idle(engine, account, uses);
    progress
}

/// What the search of an account came to so far: kept when it fails on the way.
#[derive(Default)]
struct Progress {
    found: Vec<MessageId>,
    /// Folders searched, and the messages the server matched in them, with a body or not.
    searched: usize,
    matched: usize,
    /// Folders of those that had to be opened (the others were open already), the time
    /// spent opening them, and the server searching all of them.
    opened: usize,
    examine: Duration,
    search: Duration,
    /// What text the server turned out to search: left at `Any` unless it refused some.
    searches: Searches,
    /// The search ended without an error: each folder not searched (fewer than asked
    /// for) was still left out for a reason, logged.
    answered: bool,
}

/// What a search asks each folder: `terms`, keeping at most `limit` of the messages
/// found there, until `abandoned`.
#[derive(Clone, Copy)]
struct Ask<'a> {
    terms: &'a [SearchTerm],
    abandoned: &'a Abandoned,
    limit: usize,
}

/// Searches `folders` one by one on the connection in `session` (connecting if it is
/// empty), adding what each finds to `progress`, until the search is abandoned.
async fn in_folders(
    engine: &Arc<Engine>,
    account: AccountId,
    session: &mut Option<Session>,
    folders: &[FolderSyncState],
    ask: Ask<'_>,
    progress: &mut Progress,
) -> Result<()> {
    let Ask {
        terms,
        abandoned,
        limit,
    } = ask;
    // The one the connection has open first, which needs no EXAMINE: the last searched,
    // so each search of several folders opens one fewer.
    let open = session.as_ref().and_then(|s| s.examined_mailbox());
    let mut folders: Vec<&FolderSyncState> = folders.iter().collect();
    folders.sort_by_key(|f| open.is_none_or(|(name, _)| f.remote_name != name));
    for state in folders {
        if abandoned.is_set() {
            return Ok(());
        }
        // Owned, not borrowed: see `connection::with_session`.
        let (remote, synced, terms) =
            (state.remote_name.clone(), state.uidvalidity, terms.to_vec());
        let abandoned = abandoned.clone();
        let began = Instant::now();
        let searched = connection::on_session(engine, account, session, async move |s| {
            let began = Instant::now();
            // Its UIDVALIDITY holds while it is open; what else EXAMINE would bring
            // (EXISTS) the connection keeps up to date. Not if sync found the folder
            // rebuilt since: only a command lets the server end the connection, as it
            // should then, or EXAMINE tell of the new generation.
            let examined = s
                .examined_mailbox()
                .filter(|&(name, uidvalidity)| name == remote && synced == Some(uidvalidity))
                .map(|(_, uidvalidity)| uidvalidity);
            let (uidvalidity, examine) = match examined {
                Some(uidvalidity) => (uidvalidity, None),
                None => match s.examine(&remote).await {
                    Ok(status) => (status.uidvalidity, Some(began.elapsed())),
                    Err(e) if !e.is_fatal() => return Ok(Searched::Unopened(e.into())),
                    Err(e) => return Err(e.into()),
                },
            };
            if synced != Some(uidvalidity) {
                return Ok(Searched::Rebuilt);
            }
            // Searching the text may scan the whole folder.
            if abandoned.is_set() {
                return Ok(Searched::Abandoned);
            }
            let began = Instant::now();
            let refused = |e: imap::Error| -> Result<Searched> {
                match e {
                    e @ imap::Error::BadCharset { .. } => Ok(Searched::AsciiOnly(e.into())),
                    e if !e.is_fatal() => Ok(Searched::Refused(e.into())),
                    e => Err(e.into()),
                }
            };
            let uids = match s.uid_search_text(&terms).await {
                Ok(Some(uids)) => uids,
                Ok(None) => return Ok(Searched::Unsearchable),
                Err(e) => return refused(e),
            };
            // Making sure of them may take another search of the text.
            if abandoned.is_set() {
                return Ok(Searched::Abandoned);
            }
            match s.heeds_text(&terms, &uids).await {
                Ok(true) => Ok(Searched::Found {
                    uids,
                    examine,
                    search: began.elapsed(),
                }),
                Ok(false) => Ok(Searched::Unsearchable),
                Err(e) => refused(e),
            }
        })
        .await?;
        let folder = &state.name;
        match searched {
            Searched::Found {
                uids,
                examine,
                search,
            } => {
                let matched = uids.len();
                let (id, uidvalidity) = (state.id, synced.unwrap_or_default());
                let ids = engine
                    .read(move |db| {
                        let messages = db.messages();
                        messages.without_body(id, uidvalidity, &uids, limit)
                    })
                    .await?;
                tracing::debug!(%account, folder, matched, without_body = ids.len(), ?examine,
                    ?search, took = ?began.elapsed(), "searched a folder on the server");
                progress.searched += 1;
                progress.matched += matched;
                if let Some(examine) = examine {
                    progress.opened += 1;
                    progress.examine += examine;
                }
                progress.search += search;
                progress.found.extend(ids);
            }
            Searched::Abandoned => return Ok(()),
            // Its messages are about to be synced again.
            Searched::Rebuilt => {
                tracing::debug!(%account, folder, "folder rebuilt on the server; not searched");
            }
            Searched::Unopened(e) => {
                tracing::debug!(%account, folder, error = %e, "couldn't open the folder to search it");
            }
            // As it would be in every other folder.
            Searched::Refused(e) => {
                tracing::info!(%account, folder, error = %e,
                    "the server refused to search; no more of its folders searched");
                return Ok(());
            }
            Searched::AsciiOnly(e) => {
                tracing::info!(%account, folder, error = %e,
                    "the server only searches ASCII text; not asked about other text again");
                progress.searches = Searches::Ascii;
                return Ok(());
            }
            Searched::Unsearchable => {
                tracing::info!(%account, folder, "the server can't search text; not asked again");
                progress.searches = Searches::Nothing;
                return Ok(());
            }
        }
    }
    Ok(())
}

enum Searched {
    /// The UIDs matching, ascending, and how long opening the folder (`None` if it was
    /// open already) and searching it took.
    Found {
        uids: Vec<u32>,
        examine: Option<Duration>,
        search: Duration,
    },
    /// Abandoned once the folder was open, or before making sure of what was found.
    Abandoned,
    /// Its UIDVALIDITY on the server isn't the one synced.
    Rebuilt,
    Unopened(Error),
    /// The server wouldn't search it.
    Refused(Error),
    /// The server refused `CHARSET UTF-8`, as it would in any folder: it only searches
    /// ASCII text.
    AsciiOnly(Error),
    /// The server can't search text, in any folder.
    Unsearchable,
}

/// Closes the account's search connection after [`IDLE`], unless another search used it
/// after the one numbered `uses`. Holds the engine weakly meanwhile.
fn close_when_idle(engine: &Arc<Engine>, account: AccountId, uses: u64) {
    let (weak, mut closing): (Weak<Engine>, _) = (Arc::downgrade(engine), engine.closing());
    tokio::spawn(async move {
        tokio::select! {
            () = tokio::time::sleep(IDLE) => {}
            () = closing.closed() => return,
        }
        let Some(slot) = weak.upgrade().map(|engine| engine.search_slot(account)) else {
            return;
        };
        if slot.close_unused(uses) {
            tracing::debug!(%account, "closed the idle search connection");
        }
    });
}
