//! Bottom-right notification toast stack, built on `nsh-base` toast primitives.
//!
//! Displays the newest toast nearest the corner and auto-dismisses each item after its
//! timeout expires.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use nsh_base::{
    Anchor, ToastManager, ToastMotion, ToastOptions, ToastTransitionStatus, theme, toast,
    toast_stack,
};
use nsh_core::prelude::*;

use nsh_core::time::now;

use crate::buttons::text_button;
use crate::icons::{Icon, icon};
use crate::shell::Window;
use crate::shell::i18n::{self, Text};
use crate::shell::theme::SelectableText as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warning,
    Error,
}

impl Level {
    /// Returns how long the toast remains visible; warnings and errors stay longer than info.
    fn timeout(self) -> Duration {
        match self {
            Level::Info => Duration::from_secs(4),
            Level::Warning | Level::Error => Duration::from_secs(8),
        }
    }
}

/// Optional action button displayed inside a toast notification.
#[derive(Clone)]
struct Offer {
    label: String,
    press: Rc<dyn Fn()>,
}

#[derive(Clone)]
struct Note {
    level: Level,
    text: String,
    offer: Option<Offer>,
}

/// Compares rendered toast fields, since toast content never mutates after creation.
impl PartialEq for Note {
    fn eq(&self, other: &Self) -> bool {
        fn shown(note: &Note) -> (Level, &str, Option<&str>) {
            let label = note.offer.as_ref().map(|o| o.label.as_str());
            (note.level, &note.text, label)
        }
        shown(self) == shown(other)
    }
}

/// Non-reactive toast lifecycle manager; [`Shown`] mirrors the visible items to views.
#[derive(Default)]
struct Manager {
    toasts: Option<ToastManager<u64, Note>>,
    next: u64,
    /// True while a polling task is advancing active toast animations and timeouts.
    ticking: bool,
}

#[derive(Clone, Default)]
struct Toasts(Rc<RefCell<Manager>>);

/// Visible toasts ordered oldest first.
#[derive(Clone, Default)]
struct Shown(Vec<(u64, Note, ToastTransitionStatus)>);

/// Whether the pointer hovers over the stack, pausing auto-dismiss timers. Window-owned so the
/// ticking task can read it after a stack is gone; each stack starts it again (see [`stack`]).
#[derive(Clone, Copy, Default)]
struct Expanded(bool);

fn manager(w: Window) -> Rc<RefCell<Manager>> {
    w.local::<Toasts>().with_untracked(|t| t.0.clone())
}

/// Displays a toast notification with `text` in the active UI language.
pub fn notify(w: Window, level: Level, text: impl Into<Text>) {
    show(w, level, text.into(), None, level.timeout());
}

/// Displays a toast notification with an action button `label` that invokes `press` and
/// dismisses the toast.
pub fn notify_offering(
    w: Window,
    level: Level,
    text: impl Into<Text>,
    label: impl Into<Text>,
    press: impl Fn() + 'static,
) {
    notify_offering_for(w, level, text, label, level.timeout(), press);
}

/// Like [`notify_offering`] with an explicit toast lifetime (for timed undo actions).
pub fn notify_offering_for(
    w: Window,
    level: Level,
    text: impl Into<Text>,
    label: impl Into<Text>,
    timeout: Duration,
    press: impl Fn() + 'static,
) {
    let offer = Offer {
        label: i18n::text_now(&label.into()),
        press: Rc::new(press),
    };
    show(w, level, text.into(), Some(offer), timeout);
}

fn show(w: Window, level: Level, text: Text, offer: Option<Offer>, timeout: Duration) {
    let text = i18n::text_now(&text);
    let manager = manager(w);
    {
        let mut m = manager.borrow_mut();
        m.next += 1;
        let id = m.next;
        m.toasts
            .get_or_insert_with(|| ToastManager::new(ToastMotion::sonner()))
            .push(
                id,
                Note { level, text, offer },
                ToastOptions::timeout(Some(timeout)),
                now(),
            );
    }
    sync(w);
    tick(w);
}

fn sync(w: Window) {
    let shown = manager(w).borrow().toasts.as_ref().map(|t| {
        t.visible(3)
            .map(|(id, note, status)| (*id, note.clone(), status))
            .collect()
    });
    w.local::<Shown>().set(Shown(shown.unwrap_or_default()));
}

/// Drives toast timeouts and exit transitions only while at least one toast is active.
fn tick(w: Window) {
    if std::mem::replace(&mut manager(w).borrow_mut().ticking, true) {
        return;
    }
    w.spawn(async move {
        loop {
            timer(Duration::from_millis(50)).await;
            let paused = w.local::<Expanded>().with_untracked(|e| e.0);
            let manager = manager(w);
            let (changed, empty) = {
                let mut m = manager.borrow_mut();
                let Some(toasts) = m.toasts.as_mut() else {
                    break;
                };
                let changed = toasts.advance(now(), paused).changed;
                (changed, toasts.is_empty())
            };
            if changed {
                sync(w);
            }
            if empty {
                break;
            }
        }
        manager(w).borrow_mut().ticking = false;
    });
}

fn dismiss(w: Window, id: u64) {
    if let Some(toasts) = manager(w).borrow_mut().toasts.as_mut() {
        toasts.dismiss(&id, now());
    }
    sync(w);
    tick(w);
}

/// Renders the window's toast stack while `shown` is true: one place in the window at a time,
/// the newest dialog or the root (`form::dialog_layer`, `form::window_layers`).
pub fn toasts(w: Window, shown: impl Fn() -> bool + 'static) -> impl IntoElement {
    // Build the stack only while it has toasts: it moves each time a dialog opens or closes.
    let any = move || w.local::<Shown>().with(|s| !s.0.is_empty());
    when(move || shown() && any(), move || stack(w))
}

fn stack(w: Window) -> impl IntoElement {
    // The stack moves between the window and its dialogs (`form::dialog_layer`), and one that
    // goes while hovered never hears the pointer leave: a new one starts unhovered.
    let expanded = w.local::<Expanded>();
    expanded.set(Expanded(false));
    overlay().absolute().right(px(16.0)).bottom(px(16.0)).child(
        toast_stack()
            .placement(Anchor::BottomRight)
            // Keep Escape available for closing the open message.
            .close_on_escape(false)
            .on_expanded_change(move |e: &bool| expanded.set(Expanded(*e)))
            .w(px(360.0))
            .child(each(
                move || w.local::<Shown>().with(|s| s.0.clone()),
                |(id, _, _)| *id,
                move |item, _| {
                    let level = move || item.with(|(_, note, _)| note.level);
                    let offer = item.with_untracked(|(_, note, _)| note.offer.clone());
                    toast()
                        .transition_status(move || item.get().2)
                        .accessibility_label(move || Some(SharedString::from(item.get().1.text)))
                        .on_dismiss_request(move || dismiss(w, item.get().0))
                        .flex_row()
                        .items_start()
                        .gap(px(10.0))
                        .px(px(14.0))
                        .py(px(12.0))
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().popover)
                        .shadow_lg()
                        .transition_all()
                        .duration(200.0)
                        .starting_class("opacity-0 translate-y-4")
                        .ending_class("opacity-0 scale-95")
                        .child(
                            icon(
                                move || match level() {
                                    Level::Info => Icon::InformationCircle,
                                    Level::Warning => Icon::ExclamationTriangle,
                                    Level::Error => Icon::XCircle,
                                },
                                18.0,
                            )
                            .flex_shrink_0()
                            .text_color(move || match level() {
                                Level::Info => theme().muted_foreground,
                                Level::Warning | Level::Error => theme().destructive,
                            }),
                        )
                        .child(
                            text(move || item.get().1.text)
                                .flex_1()
                                .text_sm()
                                .selectable_text()
                                .text_color(move || theme().popover_foreground),
                        )
                        .children(offer.map(|Offer { label, press }| {
                            text_button(label, true, move || {
                                // Read the id first: an offer that opens a dialog moves the
                                // stack into it, disposing this one.
                                let id = item.get_untracked().0;
                                press();
                                dismiss(w, id);
                            })
                            // Align the button label with the first line of notification text.
                            .my(px(-5.0))
                            .into_element()
                        }))
                },
            )),
    )
}

/// Logs `what` and `error`, then displays an error toast combining both messages.
pub fn report(w: Window, what: impl Into<Text>, error: impl std::fmt::Display) {
    let what = what.into();
    // Log untranslated text so log files stay consistent across locales.
    tracing::warn!(error = format!("{error:#}"), "{what:?}");
    let what = i18n::text_now(&what);
    let text = i18n::tf_now("error.with_detail", &[("what", &what), ("error", &error)]);
    notify(w, Level::Error, text);
}
