//! Per-window state and reactive lifetimes.
//!
//! - [`Window::local`] isolates state per window. All windows share one nsh engine, so
//!   nsh `global` signals would leak across windows and outlive closed windows during
//!   background residency.
//! - Pass [`Window`] handles down from component bodies instead of calling context lookups in
//!   event handlers or timers (`use_context` and `provide_context` are banned in `clippy.toml`).
//!   If a click removes its own button (for example, clearing the last selection hides the
//!   toolbar), its reactive owner disposes immediately while the handler is still running.
//! - Use [`Scope`] or [`Window::spawn`] for tasks that must outlive the triggering element.

use std::any::{Any, TypeId};
use std::collections::HashMap;

use nsh_core::element::desktop::MenuItem;
use nsh_core::prelude::*;

/// Reactive lifetime handle captured from a component body so event handlers and tasks can
/// spawn work bound to that view, dialog, or window rather than the pressed element.
#[derive(Clone, Copy)]
pub struct Scope(Owner);

impl Scope {
    /// Captures the reactive scope of the currently building component.
    pub fn current() -> Self {
        Self(Owner::current())
    }

    /// Runs `f` inside this scope so created signals and tasks share its lifetime.
    pub fn run<R>(self, f: impl FnOnce() -> R) -> R {
        self.0.run(f)
    }

    /// Spawns `future` until this scope disposes or the task is cancelled.
    pub fn spawn(self, future: impl Future<Output = ()> + 'static) -> Spawned<()> {
        self.run(|| spawn(future))
    }

    /// Displays a context menu of `items` at the pointer and binds callbacks to this scope.
    ///
    /// nsh drops menu handlers when the spawning owner disposes. If a click rebuilds a
    /// list row while its menu is open, binding to the row's owner would silence the menu;
    /// binding to a scope wider than the target state (like the window for a dialog form)
    /// would panic on writes to disposed signals.
    pub fn open_menu(self, items: Vec<MenuItem>) {
        // nsh retains one popup menu's callbacks at a time, replacing any earlier menu.
        #[allow(clippy::disallowed_methods)]
        self.run(|| drop(nsh_core::element::desktop::popup_menu(items)));
    }
}

/// Handle to a window's isolated local signals and root scope. `Copy` so views, handlers,
/// and async tasks can pass and capture it freely.
#[derive(Clone, Copy)]
pub struct Window {
    scope: Scope,
    signals: Stored<HashMap<TypeId, Box<dyn Any>>>,
}

impl Window {
    /// Creates per-window state in the window content's root scope (called once per window).
    pub(super) fn new() -> Self {
        Self {
            scope: Scope::current(),
            signals: stored(HashMap::new()),
        }
    }

    /// Creates a [`Window`] under the current reactive owner for unit tests.
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self::new()
    }

    /// Returns the per-window signal for `T`, initializing it with `Default` on first access.
    /// Every write notifies subscribers and the signal disposes when the window closes.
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

    /// Runs `f` under the window's root scope rather than the first caller's component scope.
    pub fn run<R>(self, f: impl FnOnce() -> R) -> R {
        self.scope.run(f)
    }

    /// Spawns `future` for the lifetime of the window so row or button presses can start
    /// tasks that outlive the pressed element.
    pub fn spawn(self, future: impl Future<Output = ()> + 'static) -> Spawned<()> {
        self.scope.spawn(future)
    }

    /// Displays a context menu bound to the window's lifetime ([`Scope::open_menu`]).
    pub fn open_menu(self, items: Vec<MenuItem>) {
        self.scope.open_menu(items);
    }
}
