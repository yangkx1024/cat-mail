//! Server-side text search for messages whose bodies are not downloaded locally
//! ([`MailClient::search_server`](crate::MailClient::search_server)).
//!
//! How server search works:
//! - Each account uses a dedicated search connection so the pooled connections remain free
//!   for opening messages. Callers can pre-connect with [`connect_ahead`] to avoid login
//!   latency when typing starts.
//! - All target accounts are searched concurrently. Within an account, the already-open
//!   folder is searched first (skipping `EXAMINE`), followed by the remaining folders via
//!   `EXAMINE` and `UID SEARCH`.
//! - Server matches are mapped back to local rows matching the folder and `UIDVALIDITY`,
//!   keeping only messages without a downloaded body (local search already covers the
//!   rest). Unsynced server messages are left for sync.
//! - If the caller drops the future ([`Abandoned`]), the search finishes only the
//!   in-flight command and yields the connection to the next search so typing pauses do
//!   not queue up server commands. Idle connections close after [`IDLE`].
//! - Unreachable or incapable servers return no extra matches. Servers that do not search
//!   text ([`Session::uid_search_text`] or [`Session::heeds_text`]) or reject `UTF-8`
//!   (`BADCHARSET`, such as Exchange supporting only US-ASCII via [`needs_charset`]) are
//!   remembered for the engine's lifetime. Accounts with rejected logins or rate limits
//!   are skipped until a sync succeeds.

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

/// Idle timeout before closing an unused search connection, chosen so typing pauses or
/// query refinements reuse the session without re-authenticating.
const IDLE: Duration = Duration::from_secs(2 * 60);

/// Maximum uncached matches kept per folder (newest by UID) to prevent broad terms from
/// flooding every result query with tens of thousands of IDs.
const MAX_PER_FOLDER: usize = 1000;

/// Signals that the caller dropped the search future; the engine task runs detached
/// (see `Runtime::run`), so it polls this flag between commands.
#[derive(Clone, Default)]
pub(crate) struct Abandoned(Arc<AtomicBool>);

impl Abandoned {
    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// Returns a guard owned by the caller's future that sets this flag when dropped.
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

/// Searches the servers for `query`'s text across `query.accounts` (or all accounts) and
/// returns matching message IDs without downloaded bodies, stopping early if `abandoned`.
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

/// Results of a rule search on `INBOX`.
pub(crate) struct RuleSearch {
    /// All messages without a downloaded body that matched the search terms.
    pub found: Vec<MessageId>,
    /// Messages without a downloaded body that the search covered (omitting messages moved
    /// to `INBOX` locally that still reside elsewhere on the server), populated when `cover`
    /// is true.
    pub covered: Vec<MessageId>,
}

/// Searches `account`'s `inbox` (or All Mail for Gmail labels) for `terms` on behalf of a
/// rule, returning `None` if abandoned or if any location fails to answer.
///
/// Unlike [`on_servers`], this does not truncate matches per folder because rules can act
/// on excluded messages. When `cover` is true, also returns all message IDs covered by the
/// search (for negated term evaluation).
pub(crate) async fn for_rule(
    engine: &Arc<Engine>,
    account: AccountId,
    inbox: FolderId,
    terms: &[SearchTerm],
    cover: bool,
    abandoned: &Abandoned,
) -> Result<Option<RuleSearch>> {
    // Skip waiting for the search connection if already abandoned.
    if abandoned.is_set() {
        return Ok(None);
    }
    let searched = engine
        .read(move |db| {
            db.folders()
                .searched_on_server(Some(&[account]), Some(inbox))
        })
        .await?;
    // If no folders are returned, the server cannot search text or no bodies are missing.
    let Some((_, folders)) = searched.into_iter().next() else {
        return Ok(None);
    };
    let of = folders.len();
    // Snapshot covered messages before searching so messages synced later are excluded.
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

/// Pre-connects search sessions for `account` (or all searchable accounts when `None`) so
/// upcoming searches do not wait for login.
///
/// Accounts whose search connection is already open or in use are skipped. Errors are only
/// logged, though rejected logins still pause further search attempts until a sync
/// succeeds.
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
    // Pass empty terms to pre-connect any server that supports at least ASCII search.
    if !held.may_ask(
        account,
        &[],
        engine.waits_out(account),
        engine.synced(account),
    ) {
        return;
    }
    // Hold the slot while connecting so incoming searches wait on this connection; leave
    // an already-open session untouched.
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

/// Searches `folders` for one account and returns partial matches if a later step fails.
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
    // Wait for any in-flight search (which stops after its current command when abandoned).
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
    // Log the negotiated search syntax without logging the query text.
    let syntax = session
        .as_ref()
        .map(|s| tracing::field::debug(s.text_search()));
    let charset = needs_charset(terms);
    let error = result.err();
    progress.answered = error.is_none();
    held.ended(session, error.as_ref(), progress.searches);
    // Distinguish "server found nothing" (`matched`) from "server found only downloaded
    // messages" (`found`), and break down time spent opening vs. searching folders.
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

/// Accumulated search progress for one account, preserved across partial failures.
#[derive(Default)]
struct Progress {
    found: Vec<MessageId>,
    /// Number of folders searched and total server matches (with or without local bodies).
    searched: usize,
    matched: usize,
    /// Number of folders that required `EXAMINE`, plus time spent opening and searching.
    opened: usize,
    examine: Duration,
    search: Duration,
    /// Detected server text-search capability; stays `Any` unless the server refuses.
    searches: Searches,
    /// True when the search completed without error; any skipped folders were logged.
    answered: bool,
}

/// Parameters for searching each folder: `terms`, per-folder result `limit`, and
/// `abandoned` signal.
#[derive(Clone, Copy)]
struct Ask<'a> {
    terms: &'a [SearchTerm],
    abandoned: &'a Abandoned,
    limit: usize,
}

/// Searches `folders` sequentially on `session` (connecting on demand) until finished or
/// abandoned, recording results in `progress`.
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
    // Search the currently examined folder first to skip an `EXAMINE` and reduce folder
    // switches across back-to-back searches.
    let open = session.as_ref().and_then(|s| s.examined_mailbox());
    let mut folders: Vec<&FolderSyncState> = folders.iter().collect();
    folders.sort_by_key(|f| open.is_none_or(|(name, _)| f.remote_name != name));
    for state in folders {
        if abandoned.is_set() {
            return Ok(());
        }
        // Clone values for the `'static` closure required by `connection::on_session`.
        let (remote, synced, terms) =
            (state.remote_name.clone(), state.uidvalidity, terms.to_vec());
        let abandoned = abandoned.clone();
        let began = Instant::now();
        let searched = connection::on_session(engine, account, session, async move |s| {
            let began = Instant::now();
            // Reuse the open mailbox if its name and `UIDVALIDITY` still match; if sync
            // detected a rebuild since then, the next command either triggers server
            // disconnect or `EXAMINE` reveals the new `UIDVALIDITY`.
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
            // Check cancellation before scanning folder text.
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
            // Check cancellation before issuing a verification text search.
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
            // Wait for sync to refresh the rebuilt folder.
            Searched::Rebuilt => {
                tracing::debug!(%account, folder, "folder rebuilt on the server; not searched");
            }
            Searched::Unopened(e) => {
                tracing::debug!(%account, folder, error = %e, "couldn't open the folder to search it");
            }
            // Stop searching remaining folders once the server refuses search.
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
    /// Matching UIDs in ascending order, plus `EXAMINE` duration (`None` if already open)
    /// and search duration.
    Found {
        uids: Vec<u32>,
        examine: Option<Duration>,
        search: Duration,
    },
    /// Search was abandoned after opening the folder or before verifying matches.
    Abandoned,
    /// Server `UIDVALIDITY` differs from the synced local state.
    Rebuilt,
    Unopened(Error),
    /// Server refused to search this folder.
    Refused(Error),
    /// Server rejected `CHARSET UTF-8`, indicating it supports only ASCII search.
    AsciiOnly(Error),
    /// Server cannot search message text in any folder.
    Unsearchable,
}

/// Closes `account`'s search connection after [`IDLE`] if no newer search started after
/// generation `uses`; holds a weak engine reference while waiting.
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
