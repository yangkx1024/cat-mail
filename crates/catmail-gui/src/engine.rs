//! The engine, the app's and not a window's: windows come and go, the engine runs until
//! the app quits. It opens while the first window shows; views wait for it with
//! [`opened`].

use std::sync::{Mutex, MutexGuard, PoisonError};

use catmail_core::{Error, MailClient, MailClientBuilder};
use futures_channel::oneshot;

enum State {
    /// Still opening; each waiter is told when it's done.
    Opening(Vec<oneshot::Sender<()>>),
    Open(MailClient),
    /// Why it couldn't be opened, and what restores a backup in the place of what it
    /// couldn't open, if that can help.
    Failed(String, Option<Box<MailClientBuilder>>),
    /// Taken to shut down.
    Closed,
}

/// Why there is no engine.
#[derive(Clone, PartialEq)]
pub struct Failure {
    pub reason: String,
    /// Whether a backup can take the place of what couldn't be opened
    /// ([`restorer`]).
    pub restorable: bool,
}

static STATE: Mutex<State> = Mutex::new(State::Opening(Vec::new()));

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ends the opening, with the engine or why there is none. `restorer` is the builder's
/// ([`MailClientBuilder::restorer`]), kept if the engine didn't open.
pub fn opened_with(result: catmail_core::Result<MailClient>, restorer: Option<MailClientBuilder>) {
    let next = match result {
        Ok(client) => State::Open(client),
        Err(e) => {
            tracing::error!(error = format!("{e:#}"), "couldn't open the engine");
            // Another catmail has the mail data open, or it is another user's: not this
            // one's to replace.
            let theirs = matches!(e, Error::AlreadyRunning(_) | Error::DataDirNotOwned(_));
            State::Failed(e.to_string(), restorer.filter(|_| !theirs).map(Box::new))
        }
    };
    let waiters = match std::mem::replace(&mut *state(), next) {
        State::Opening(waiters) => waiters,
        _ => Vec::new(),
    };
    for waiter in waiters {
        // A view that went away meanwhile doesn't wait anymore.
        let _ = waiter.send(());
    }
}

/// The engine once it is open, or why it couldn't be.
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

/// The open engine. The mailbox shows only once [`opened`] gave it, so it is there.
pub fn client() -> MailClient {
    match &*state() {
        State::Open(client) => client.clone(),
        _ => panic!("the mailbox shows only once the engine is open"),
    }
}

/// The engine if it is open: not while it opens, nor once the app is quitting.
pub fn open() -> Option<MailClient> {
    match &*state() {
        State::Open(client) => Some(client.clone()),
        _ => None,
    }
}

/// What stages a backup in the place of the mail data the engine couldn't open
/// ([`MailClientBuilder::stage_restore`]); one for each try.
pub fn restorer() -> Option<MailClientBuilder> {
    match &*state() {
        State::Failed(_, Some(builder)) => Some(builder.restorer()),
        _ => None,
    }
}

/// Whether there is an engine to run without a window: open, or still opening.
pub fn usable() -> bool {
    matches!(&*state(), State::Opening(_) | State::Open(_))
}

/// The engine, to shut it down as the app quits.
pub fn take() -> Option<MailClient> {
    match std::mem::replace(&mut *state(), State::Closed) {
        State::Open(client) => Some(client),
        _ => None,
    }
}
