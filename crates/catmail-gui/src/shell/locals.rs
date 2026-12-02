//! What each window keeps for itself: [`Window::local`] is to a window what nsh's `global`
//! is to the app. Every window renders from the app's one engine, so a global would be
//! shared by the main window and every composer (one composer's typing in another's
//! fields, a composer's notices in the main window); and kept while the app runs on with
//! no window, so the main window opened again would show what the last one left.
//!
//! A [`Window`] is a handle, made once with the window's content and handed down to what
//! reads the window's state, not a context looked up where it is read. nsh's rule: never
//! read a context in an event handler or a timer, but keep the handles the body was given.
//! A handler runs under the owner it was made under, and a press that takes away its own
//! button (unchecking the last message checked takes the list heading's commands away)
//! disposes that owner while the handler still runs: a lookup after that finds no window.
//! The handle keeps working for as long as the window is open. `use_context` and
//! `provide_context` are disallowed in the crate (`clippy.toml`).
//!
//! What a handler starts runs under that same owner, and goes with it: work meant to
//! outlive the pressed element runs in a [`Scope`] kept from the body, the window's
//! ([`Window::spawn`]) or a narrower one, a page's or a dialog's, whose work stops when it
//! goes.

use std::any::{Any, TypeId};
use std::collections::HashMap;

use nsh_core::prelude::*;

/// Where work runs, and what it makes goes: an owner kept from a body, for its handlers
/// and tasks to start what lives as long as it does, not as long as the handler's own.
#[derive(Clone, Copy)]
pub struct Scope(Owner);

impl Scope {
    /// The scope of the component being made.
    pub fn current() -> Self {
        Self(Owner::current())
    }

    /// Runs `f` in the scope: what it makes goes with the scope.
    pub fn run<R>(self, f: impl FnOnce() -> R) -> R {
        self.0.run(f)
    }

    /// Runs `future` until the scope goes, or the task is cancelled.
    pub fn spawn(self, future: impl Future<Output = ()> + 'static) -> Spawned<()> {
        self.run(|| spawn(future))
    }
}

/// A window's own state: its signals, one per type, and the scope they go with, its
/// content's. `Copy`: what reads the state is given it, handlers and tasks keep it.
#[derive(Clone, Copy)]
pub struct Window {
    scope: Scope,
    signals: Stored<HashMap<TypeId, Box<dyn Any>>>,
}

impl Window {
    /// The state of the window whose content is being made, in the content's scope: once
    /// per window, by the shell.
    pub(super) fn new() -> Self {
        Self {
            scope: Scope::current(),
            signals: stored(HashMap::new()),
        }
    }

    /// A window's state for a test of what reads it, under the current owner.
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self::new()
    }

    /// The window's `T`: one signal per type, made with `Default` the first time, as
    /// nsh's `global` is, and gone with the window. Every write notifies.
    pub fn local<T: Default + 'static>(self) -> Signal<T> {
        let id = TypeId::of::<T>();
        let kept = self.signals.with(|s| {
            s.get(&id)
                .and_then(|s| s.downcast_ref::<Signal<T>>().copied())
        });
        if let Some(signal) = kept {
            return signal;
        }
        let signal = self.run(|| signal_with(T::default(), SignalEquals::Never));
        self.signals.with(|s| s.insert(id, Box::new(signal)));
        signal
    }

    /// Runs `f` under the window's owner: what it makes goes with the window, not with
    /// the component that happened to ask first.
    pub fn run<R>(self, f: impl FnOnce() -> R) -> R {
        self.scope.run(f)
    }

    /// Runs `future` for as long as the window is open, wherever in it it starts: a row's
    /// press, say, starts what outlives the row. The task, to cancel it sooner.
    pub fn spawn(self, future: impl Future<Output = ()> + 'static) -> Spawned<()> {
        self.scope.spawn(future)
    }
}
