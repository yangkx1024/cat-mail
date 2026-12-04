//! The accounts as the main window last read them (`MailClient::overview`), with their
//! folders, identities and status: for every part of it. The sidebar reads them and shows
//! them; the list, the commands, the panes, the settings dialog and the forms look up what
//! they need in them.

use catmail_core::AccountId;
use catmail_frontend::mailbox::AccountEntry;

use crate::engine::client;
use crate::shell::Window;
use crate::toast::report;

/// The accounts as the sidebar shows them; `None` until the first read.
#[derive(Clone, Default)]
pub struct Accounts(pub Option<Vec<AccountEntry>>);

impl Accounts {
    /// The accounts shown: none before the first read.
    pub fn list(&self) -> &[AccountEntry] {
        self.0.as_deref().unwrap_or_default()
    }
}

/// Whether there is an account to write from or sync. Tracked.
pub fn has_accounts(w: Window) -> bool {
    w.local::<Accounts>().with(|a| !a.list().is_empty())
}

pub fn with_accounts<T>(w: Window, f: impl FnOnce(&[AccountEntry]) -> T) -> T {
    w.local::<Accounts>().with_untracked(|a| f(a.list()))
}

/// `f` with account `id` as the sidebar has it; `None` while it has no such account.
pub fn with_account<T>(w: Window, id: AccountId, f: impl FnOnce(&AccountEntry) -> T) -> Option<T> {
    with_accounts(w, |a| AccountEntry::find(a, id).map(f))
}

/// `f` with account `id` as the sidebar has it, or `None`. Tracked: for what a view shows
/// of the account.
pub fn with_entry<T>(w: Window, id: AccountId, f: impl FnOnce(Option<&AccountEntry>) -> T) -> T {
    w.local::<Accounts>()
        .with(|a| f(AccountEntry::find(a.list(), id)))
}

/// The first account, which something new is for until another is chosen.
pub fn first_account(w: Window) -> Option<AccountId> {
    with_accounts(w, |a| a.first().map(|e| e.account.id))
}

/// Whether an account is syncing every folder, as the engine says.
pub fn syncing(w: Window) -> bool {
    w.local::<Accounts>()
        .with(|a| a.0.iter().flatten().any(|entry| entry.status.syncing))
}

/// Syncs every account now. The engine's background sync does it: progress and failures
/// show as the accounts' status.
pub fn sync(w: Window) {
    w.spawn(async move {
        if let Err(e) = client().sync_now().await {
            report(w, crate::shell::i18n::key("error.sync"), e);
        }
    });
}
