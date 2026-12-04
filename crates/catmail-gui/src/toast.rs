//! Notifications: a stack at the window's bottom right, the newest nearest the corner, each
//! going away by itself after a while. On nsh-base's unstyled toast primitives, styled
//! here.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use nsh_base::{
    Anchor, ToastManager, ToastMotion, ToastOptions, ToastStackState, ToastTransitionStatus, theme,
    toast, toast_stack,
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
    /// How long it shows: what went wrong is read more slowly than a "Saved".
    fn timeout(self) -> Duration {
        match self {
            Level::Info => Duration::from_secs(4),
            Level::Warning | Level::Error => Duration::from_secs(8),
        }
    }
}

/// What a notification offers to do about what it says: its button's label, and what a
/// press does.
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

/// What it shows: a toast's note never changes.
impl PartialEq for Note {
    fn eq(&self, other: &Self) -> bool {
        fn shown(note: &Note) -> (Level, &str, Option<&str>) {
            let label = note.offer.as_ref().map(|o| o.label.as_str());
            (note.level, &note.text, label)
        }
        shown(self) == shown(other)
    }
}

/// The toasts and their lifecycle. Not reactive: [`Shown`] is what the stack shows.
#[derive(Default)]
struct Manager {
    toasts: Option<ToastManager<u64, Note>>,
    next: u64,
    /// The lifecycle is being advanced: a task runs while there are toasts.
    ticking: bool,
}

#[derive(Clone, Default)]
struct Toasts(Rc<RefCell<Manager>>);

/// The toasts the stack shows, oldest first.
#[derive(Clone, Default)]
struct Shown(Vec<(u64, Note, ToastTransitionStatus)>);

/// Whether the pointer is on the stack, which pauses the timeouts.
#[derive(Clone, Default)]
struct Expanded(Option<ToastStackState>);

fn manager(w: Window) -> Rc<RefCell<Manager>> {
    w.local::<Toasts>().with_untracked(|t| t.0.clone())
}

/// Shows `text`, in the language shown now.
pub fn notify(w: Window, level: Level, text: impl Into<Text>) {
    show(w, level, text.into(), None);
}

/// [`notify`], with a button `label` beside the text that does `press` and closes the
/// notification.
pub fn notify_offering(
    w: Window,
    level: Level,
    text: impl Into<Text>,
    label: impl Into<Text>,
    press: impl Fn() + 'static,
) {
    let offer = Offer {
        label: i18n::text_now(&label.into()),
        press: Rc::new(press),
    };
    show(w, level, text.into(), Some(offer));
}

fn show(w: Window, level: Level, text: Text, offer: Option<Offer>) {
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
                ToastOptions::timeout(Some(level.timeout())),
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

/// Advances the toasts' lifecycle while there are any: no timer runs when there are
/// none.
fn tick(w: Window) {
    if std::mem::replace(&mut manager(w).borrow_mut().ticking, true) {
        return;
    }
    w.spawn(async move {
        loop {
            timer(Duration::from_millis(50)).await;
            let paused = w
                .local::<Expanded>()
                .with_untracked(|e| e.0.is_some_and(|s| untracked(|| s.is_expanded())));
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

pub fn toasts(w: Window) -> impl IntoElement {
    let state = ToastStackState::new();
    w.local::<Expanded>().set(Expanded(Some(state)));
    overlay().absolute().right(px(16.0)).bottom(px(16.0)).child(
        toast_stack()
            .placement(Anchor::BottomRight)
            // Escape closes the message open.
            .close_on_escape(false)
            .state(state)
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
                                press();
                                dismiss(w, item.get_untracked().0);
                            })
                            // Its text on the notification's first line.
                            .my(px(-5.0))
                            .into_element()
                        }))
                },
            )),
    )
}

/// `what` failed ("Couldn't load folders"), and why: a notification.
pub fn report(w: Window, what: impl Into<Text>, error: impl std::fmt::Display) {
    let what = what.into();
    // Untranslated: the log reads the same in every language.
    tracing::warn!(error = format!("{error:#}"), "{what:?}");
    let what = i18n::text_now(&what);
    let text = i18n::tf_now("error.with_detail", &[("what", &what), ("error", &error)]);
    notify(w, Level::Error, text);
}
