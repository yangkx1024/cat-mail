//! Cached account state for the main window.
//!
//! Stores the last `MailClient::overview` result (accounts, folders, identities, and status).
//! The sidebar displays this state, and the message list, commands, panes, settings dialog,
//! and forms query it as needed.

use catmail_core::AccountId;
use catmail_frontend::mailbox::AccountEntry;

use crate::engine::client;
use crate::shell::Window;
use crate::toast::report;

/// Cached accounts displayed by the sidebar; `None` until the initial load completes.
#[derive(Clone, Default)]
pub struct Accounts(pub Option<Vec<AccountEntry>>);

impl Accounts {
    /// Returns the loaded accounts, or an empty slice before the initial read.
    pub fn list(&self) -> &[AccountEntry] {
        self.0.as_deref().unwrap_or_default()
    }
}

/// Reports whether any account is available to compose from or sync. Subscribes to changes.
pub fn has_accounts(w: Window) -> bool {
    w.local::<Accounts>().with(|a| !a.list().is_empty())
}

pub fn with_accounts<T>(w: Window, f: impl FnOnce(&[AccountEntry]) -> T) -> T {
    w.local::<Accounts>().with_untracked(|a| f(a.list()))
}

/// Calls `f` with the cached entry for account `id`, returning `None` if absent.
pub fn with_account<T>(w: Window, id: AccountId, f: impl FnOnce(&AccountEntry) -> T) -> Option<T> {
    with_accounts(w, |a| AccountEntry::find(a, id).map(f))
}

/// Calls `f` with `Some(entry)` for account `id`, or `None` if absent. Subscribes to
/// changes so views re-render when the account updates.
pub fn with_entry<T>(w: Window, id: AccountId, f: impl FnOnce(Option<&AccountEntry>) -> T) -> T {
    w.local::<Accounts>()
        .with(|a| f(AccountEntry::find(a.list(), id)))
}

/// Returns the first account ID to use as the default for new items.
pub fn first_account(w: Window) -> Option<AccountId> {
    with_accounts(w, |a| a.first().map(|e| e.account.id))
}

/// Reports whether any account is currently syncing all folders.
pub fn syncing(w: Window) -> bool {
    w.local::<Accounts>()
        .with(|a| a.0.iter().flatten().any(|entry| entry.status.syncing))
}

/// Triggers an immediate sync for all accounts; background sync reports progress and
/// errors via account status.
pub fn sync(w: Window) {
    w.spawn(async move {
        if let Err(e) = client().sync_now().await {
            report(w, crate::shell::i18n::key("error.sync"), e);
        }
    });
}
