//! What each window keeps for itself: [`local`] is to a window what nsh's `global` is to
//! the app. Every window renders from the app's one engine, so a global would be shared
//! by the main window and every composer (one composer's typing in another's fields, a
//! composer's notices in the main window); and kept while the app runs on with no window,
//! so the main window opened again would show what the last one left.

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use nsh_core::prelude::*;

/// A window's own signals, one per type, and the owner they go with: its content's.
#[derive(Clone)]
struct Locals {
    owner: Owner,
    signals: Rc<RefCell<HashMap<TypeId, Box<dyn Any>>>>,
}

/// Gives what the current owner makes from now on a window's own state: called first in
/// a window's content.
pub fn provide() {
    provide_context(Locals {
        owner: Owner::current(),
        signals: Rc::default(),
    });
}

/// The window's `T`: one signal per type, made with `Default` the first time, as nsh's
/// `global` is, and gone with the window. Every write notifies.
///
/// # Panics
///
/// Outside a window's content: what runs there (its components, their handlers and
/// tasks) runs under the window's owner.
#[track_caller]
pub fn local<T: Default + 'static>() -> Signal<T> {
    let locals = use_context::<Locals>().expect("a window's own state, read in the window");
    let id = TypeId::of::<T>();
    let kept = locals
        .signals
        .borrow()
        .get(&id)
        .and_then(|s| s.downcast_ref::<Signal<T>>().copied());
    if let Some(signal) = kept {
        return signal;
    }
    let signal = locals
        .owner
        .run(|| signal_with(T::default(), SignalEquals::Never));
    locals.signals.borrow_mut().insert(id, Box::new(signal));
    signal
}

/// Runs `f` under the window's owner: what it makes goes with the window, not with the
/// component that happened to ask first.
///
/// # Panics
///
/// Outside a window's content, as [`local`].
#[track_caller]
pub fn in_window<R>(f: impl FnOnce() -> R) -> R {
    let locals = use_context::<Locals>().expect("a window's own state, read in the window");
    locals.owner.run(f)
}

/// What gives the current window's own state to another root: a test's stand-in for a
/// dialog in the window.
#[cfg(test)]
pub fn sharing() -> impl Fn() + Clone {
    let locals = use_context::<Locals>().expect("a window's own state, read in the window");
    move || provide_context(locals.clone())
}
