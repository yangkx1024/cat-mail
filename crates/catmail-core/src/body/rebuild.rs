//! Rebuilding stored bodies when parsing or sanitization rules advance
//! ([`mime::CONTENT_VERSION`]), ensuring stricter sanitization reaches older cached
//! messages.
//!
//! - Messages with a stored raw `.eml` blob are re-parsed in full (text, HTML,
//!   attachments, snippet, and search index).
//! - Large messages fetched in parts have no raw blob; their stored HTML is re-sanitized
//!   idempotently while keeping existing text (re-fetching would consume download budget).
//! - Opening a stale message rebuilds it first ([`on_open`]); background work ([`run`])
//!   rebuilds all remaining stale bodies for search.

use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, Weak};
use std::time::Duration;

use catmail_proto::mime::{self, CONTENT_VERSION};
use catmail_store::{Messages, NewBody, StaleBody};
use catmail_types::{AccountId, Event, FolderId, MessageId};

use crate::Result;
use crate::body::content::new_body;
use crate::engine::Engine;
use crate::engine::storage::Storage;
use crate::task::{Closing, blocking};

/// Number of bodies rebuilt per write transaction.
const BATCH: usize = 20;

/// Rebuilt body payload ready to overwrite a stale entry.
struct Rebuilt {
    stale: StaleBody,
    made: Made,
}

enum Made {
    /// Parsed in full from the raw message blob.
    Whole(NewBody),
    /// Re-sanitized HTML paired with referenced inline `Content-ID`s.
    Html(Option<String>, HashSet<String>),
}

impl Rebuilt {
    /// Stores the rebuilt body; returns `false` if the message vanished or was already
    /// rebuilt.
    fn store(&self, messages: &Messages<'_>) -> catmail_store::Result<bool> {
        let (id, from) = (self.stale.id, self.stale.version);
        match &self.made {
            Made::Whole(body) => messages.rebuild_body(id, from, body),
            Made::Html(html, images) => {
                messages.refresh_html(id, from, CONTENT_VERSION, html.as_deref(), |a| {
                    mime::is_inline(a.content_id.as_deref(), &a.mime_type, images)
                })
            }
        }
    }
}

/// Rebuilds message `id` if it exists and is still below [`CONTENT_VERSION`] (blocking).
fn make(storage: &Storage, id: MessageId) -> Result<Option<Rebuilt>> {
    let Some(stale) = storage.read(|db| db.messages().stale_body(id, CONTENT_VERSION))? else {
        return Ok(None);
    };
    let raw = match &stale.raw {
        Some(hash) => {
            let raw = storage.blob(hash)?;
            if raw.is_none() {
                tracing::warn!(%hash, %id, "raw message is missing; sanitizing the HTML again");
            }
            raw
        }
        None => None,
    };
    let made = match raw {
        // Keep the existing raw blob reference unchanged.
        Some(raw) => Made::Whole(new_body(storage, mime::parse_message(&raw), None)?),
        None => match stale.html.as_deref().map(mime::sanitized_html) {
            Some((html, images)) => Made::Html(Some(html), images),
            None => Made::Html(None, HashSet::new()),
        },
    };
    Ok(Some(Rebuilt { stale, made }))
}

/// Rebuilds a single stale message when opened; errors leave the existing body intact.
pub(crate) async fn on_open(engine: &Arc<Engine>, id: MessageId) {
    rebuild(engine, vec![id]).await;
}

/// Rebuilds all stale bodies once after `delay`, batch by batch, holding only a weak
/// engine reference between batches.
pub(crate) async fn run(engine: Weak<Engine>, delay: Duration, mut closing: Closing) {
    tokio::select! {
        () = tokio::time::sleep(delay) => {}
        () = closing.closed() => return,
    }
    let Some(strong) = engine.upgrade() else {
        return;
    };
    let stale = match strong
        .read(|db| db.messages().stale_bodies(CONTENT_VERSION))
        .await
    {
        Ok(stale) => stale,
        Err(e) => {
            tracing::warn!(error = %e, "listing bodies to rebuild failed");
            return;
        }
    };
    drop(strong);
    if stale.is_empty() {
        return;
    }
    tracing::info!(
        bodies = stale.len(),
        version = CONTENT_VERSION,
        "rebuilding bodies made by an older content version"
    );
    let (mut rebuilt, mut failed) = (0, 0);
    for batch in stale.chunks(BATCH) {
        let Some(engine) = engine.upgrade() else {
            return;
        };
        let (stored, failures) = rebuild(&engine, batch.to_vec()).await;
        rebuilt += stored;
        failed += failures;
    }
    tracing::info!(rebuilt, failed, "rebuilt bodies");
}

/// Rebuilds `ids` (skipping individual failures), commits them together, and emits folder
/// change events; returns `(stored, failed)` counts.
async fn rebuild(engine: &Arc<Engine>, ids: Vec<MessageId>) -> (usize, usize) {
    let count = ids.len();
    let done = blocking({
        let storage = engine.storage();
        move || {
            let mut failed = 0;
            let made: Vec<Rebuilt> = ids
                .iter()
                .filter_map(|&id| match make(&storage, id) {
                    Ok(made) => made,
                    Err(e) => {
                        tracing::warn!(%id, error = %e, "rebuilding the body failed");
                        failed += 1;
                        None
                    }
                })
                .collect();
            let changed = storage.write(|db| {
                let messages = db.messages();
                let mut changed = BTreeSet::<(AccountId, FolderId)>::new();
                let mut stored = 0;
                for rebuilt in &made {
                    if rebuilt.store(&messages)? {
                        // Notify the message's folder plus any Gmail labels (and Starred)
                        // displaying it.
                        let account = rebuilt.stale.account;
                        changed.insert((account, rebuilt.stale.folder));
                        let labels = messages.touched_labels();
                        changed.extend(labels.into_iter().map(|folder| (account, folder)));
                        stored += 1;
                    }
                }
                Ok((changed, stored))
            })?;
            Ok((changed, failed))
        }
    })
    .await;
    match done {
        Ok(((changed, stored), failed)) => {
            for (account, folder) in changed {
                engine.emit(Event::MessagesChanged { account, folder });
            }
            (stored, failed)
        }
        Err(e) => {
            tracing::warn!(error = %e, "storing rebuilt bodies failed");
            (0, count)
        }
    }
}
