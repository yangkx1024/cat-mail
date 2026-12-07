//! Process-wide engine lifecycle shared across all windows.
//!
//! Windows open and close independently, while the engine runs until the app quits. Views
//! await [`opened`] while the engine opens in the background.

use std::sync::{Mutex, MutexGuard, PoisonError};

use catmail_core::{Error, MailClient, MailClientBuilder};
use futures_channel::oneshot;

enum State {
    /// Engine is still opening; notifies each waiter upon completion.
    Opening(Vec<oneshot::Sender<()>>),
    Open(MailClient),
    /// Startup failed with an error message and an optional builder for backup restore.
    Failed(String, Option<Box<MailClientBuilder>>),
    /// Taken during shutdown.
    Closed,
}

/// Details explaining why the engine failed to open.
#[derive(Clone, PartialEq)]
pub struct Failure {
    pub reason: String,
    /// Whether a backup restore ([`restorer`]) may recover from this failure.
    pub restorable: bool,
}

static STATE: Mutex<State> = Mutex::new(State::Opening(Vec::new()));

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Completes engine startup with `result` and wakes all waiters. Keeps `restorer` if opening
/// failed so the user can restore a backup.
pub fn opened_with(result: catmail_core::Result<MailClient>, restorer: Option<MailClientBuilder>) {
    let next = match result {
        Ok(client) => State::Open(client),
        Err(e) => {
            tracing::error!(error = format!("{e:#}"), "couldn't open the engine");
            // Do not offer to replace data locked by another instance or owned by another user.
            let theirs = matches!(e, Error::AlreadyRunning(_) | Error::DataDirNotOwned(_));
            State::Failed(e.to_string(), restorer.filter(|_| !theirs).map(Box::new))
        }
    };
    let waiters = match std::mem::replace(&mut *state(), next) {
        State::Opening(waiters) => waiters,
        _ => Vec::new(),
    };
    for waiter in waiters {
        // Ignore waiters that were dropped while opening.
        let _ = waiter.send(());
    }
}

/// Waits until the engine opens, or returns the [`Failure`] explaining why it could not.
pub async fn opened() -> Result<MailClient, Failure> {
    loop {
        let wait = match &mut *state() {
            State::Open(client) => return Ok(client.clone()),
            State::Failed(reason, restorer) => {
                return Err(Failure {
                    reason: reason.clone(),
                    restorable: restorer.is_some(),
                });
            }
            State::Closed => {
                return Err(Failure {
                    reason: "catmail is quitting".into(),
                    restorable: false,
                });
            }
            State::Opening(waiters) => {
                let (sender, wait) = oneshot::channel();
                waiters.push(sender);
                wait
            }
        };
        let _ = wait.await;
    }
}

/// Returns the open engine client. Panics if called before [`opened`] succeeds.
pub fn client() -> MailClient {
    match &*state() {
        State::Open(client) => client.clone(),
        _ => panic!("the mailbox shows only once the engine is open"),
    }
}

/// Returns the engine client if it is open, or `None` while opening or shutting down.
pub fn open() -> Option<MailClient> {
    match &*state() {
        State::Open(client) => Some(client.clone()),
        _ => None,
    }
}

/// Returns a builder configured to stage a backup restore ([`MailClientBuilder::stage_restore`])
/// over the data directory that failed to open.
pub fn restorer() -> Option<MailClientBuilder> {
    match &*state() {
        State::Failed(_, Some(builder)) => Some(builder.restorer()),
        _ => None,
    }
}

/// Reports whether the engine is still usable (open or currently opening) so the app can run
/// in the background without windows.
pub fn usable() -> bool {
    matches!(&*state(), State::Opening(_) | State::Open(_))
}

/// Takes the engine client out of global state for shutdown.
pub fn take() -> Option<MailClient> {
    match std::mem::replace(&mut *state(), State::Closed) {
        State::Open(client) => Some(client),
        _ => None,
    }
}
