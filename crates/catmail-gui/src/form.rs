//! Shared form primitives, dialogs (their frame, and the window's dialogs answered once:
//! [`ask`]), submission handling (`catmail_frontend::login::Submission`), confirmations and
//! notices, and the single-field name prompt dialog.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use catmail_frontend::confirm::Confirm;
use catmail_frontend::login::Submission;
use futures_channel::oneshot;
use futures_util::future::LocalBoxFuture;
use nsh_base::{
    ButtonElement, ProgressElement, SwitchElement, button, dialog, progress as progress_, switch,
    theme,
};
use nsh_core::ModalAnimation;
use nsh_core::element::{AccessibilityRole, Dialog, element_ref, input};
use nsh_core::prelude::*;

use crate::buttons::spinner;
use crate::icons::{Icon, icon};
use crate::shell::Window;
use crate::shell::i18n::{self, Label};
use crate::shell::theme::{self as app_theme, SelectableText as _};
use crate::toast;

pub const PADDING: f32 = 24.0;

/// Dialogs currently open over the window (including [`modal`] and pickers), oldest first.
#[derive(Clone, Default)]
struct OpenDialogs {
    open: Vec<u64>,
    made: u64,
}

/// Records a dialog as open over the window until the calling scope is disposed, and returns
/// its id.
fn count_as_open(w: Window) -> u64 {
    let open = w.local::<OpenDialogs>();
    let mut id = 0;
    open.update(|o| {
        o.made += 1;
        id = o.made;
        o.open.push(id);
    });
    // Guard against the window closing while a dialog is still open (its signals drop first).
    cleanup(move || {
        if let Some(mut o) = open.try_get() {
            o.open.retain(|&open| open != id);
            open.try_set(o);
        }
    });
    id
}

/// Counts a dialog as open over the window while the calling scope lives, and returns the
/// window's toasts to place in it. An overlay shows only above the dialog it is in, so toasts
/// at the window root would sit under every dialog; each dialog carries them, and only the
/// newest shows them.
fn dialog_layer(w: Window) -> impl IntoElement {
    let id = count_as_open(w);
    toast::toasts(w, move || {
        w.local::<OpenDialogs>()
            .with(|o| o.open.last() == Some(&id))
    })
}

/// Returns what goes last among a window root's children, in this order: the question dialog
/// ([`confirmed`], [`told`]), after the window's other dialogs so it stacks above the one that
/// asked, then the toasts shown while no dialog is open.
pub fn window_layers(w: Window) -> [AnyElement; 2] {
    [
        question_dialog(w).into_element(),
        toast::toasts(w, move || no_dialog(w)).into_element(),
    ]
}

fn no_dialog(w: Window) -> bool {
    w.local::<OpenDialogs>().with(|o| o.open.is_empty())
}

/// Binds keyboard shortcuts via `bind` only while no modal dialog is open over the window.
/// Window-level key handlers run before dialog handlers, so keeping them active would leak
/// message shortcuts behind dialogs and swallow Escape.
pub fn keys_without_dialog(w: Window, bind: impl Fn() + 'static) {
    effect(move || {
        if no_dialog(w) {
            untracked(&bind);
        }
    });
}

/// Binds the window's own shortcuts via `bind` only while no question or notice is open: those
/// must be answered first, and a dialog opened by a shortcut would cover them (nsh stacks
/// dialogs in the order they open).
pub fn keys_unless_asked(w: Window, bind: impl Fn() + 'static) {
    effect(move || {
        if w.local::<Asking<Question>>().with(|a| a.0.is_none()) {
            untracked(&bind);
        }
    });
}

/// Standard toggle switch used by boolean settings.
pub fn switch_(
    checked: impl Fn() -> bool + Copy + 'static,
    change: impl Fn(bool) + 'static,
) -> SwitchElement {
    switch()
        .checked(checked)
        .on_change(move |on: &bool| change(*on))
        .track_class("w-9 h-5 rounded-full p-0.5 bg-input checked:bg-primary")
        .thumb_class("size-4 rounded-full bg-background checked:translate-x-4")
}

/// Renders a [`switch_`] beside its descriptive label.
pub fn toggle(
    label: impl Label,
    checked: impl Fn() -> bool + Copy + 'static,
    change: impl Fn(bool) + 'static,
) -> SwitchElement {
    switch_(checked, change)
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            text(label.into_label())
                .text_sm()
                .text_color(move || theme().foreground),
        )
}

/// Renders a modal dialog of `width` points over a dimmed backdrop, calling `cancel` on
/// Escape. Backdrop clicks do not dismiss the dialog.
pub fn modal(
    w: Window,
    width: f32,
    cancel: impl Fn() + 'static,
    content: impl IntoElement,
) -> impl IntoElement {
    framed(w, dialog(), cancel, card(width, content))
}

/// Presents `card` centered over a dimmed backdrop, calling `cancel` on Escape: the frame of
/// every dialog in the app, which counts it as open over the window and carries its toasts.
pub fn dialog_frame(
    w: Window,
    cancel: impl Fn() + 'static,
    card: impl IntoElement,
) -> impl IntoElement {
    framed(w, dialog(), cancel, card)
}

fn framed(
    w: Window,
    dialog: Dialog,
    cancel: impl Fn() + 'static,
    card: impl IntoElement,
) -> impl IntoElement {
    dialog
        .animation(ModalAnimation::Fade)
        .on_cancel(cancel)
        .child(dialog_layer(w))
        .child(
            view()
                .flex_1()
                .items_center()
                .justify_center()
                .bg(hsla(0.0, 0.0, 0.0, 0.4))
                .child(card),
        )
}

fn card(width: f32, content: impl IntoElement) -> View {
    // Clamp height to the window so inner scroll containers can scroll.
    view()
        .w(px(width))
        .flex_shrink(1.0)
        .min_h(px(0.0))
        .p(px(PADDING))
        .gap(px(16.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().popover)
        .child(content)
}

pub fn title(text_: impl Label) -> Text {
    text(text_.into_label())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || theme().popover_foreground)
}

/// Renders a rounded form button. Primary buttons are filled and show a spinner in place
/// of their label while `busy` is true, preserving the button's width.
pub fn form_button(
    label: impl Label,
    primary: bool,
    busy: impl Fn() -> bool + Copy + 'static,
    press: impl Fn() + 'static,
) -> impl IntoElement {
    let look = if primary { Look::Primary } else { Look::Plain };
    styled_button(label, look, busy, press)
}

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Plain,
    Primary,
    Destructive,
}

impl Look {
    /// Fill and border; `None` for an outlined button.
    fn fill(self) -> Option<AdaptiveColor> {
        match self {
            Look::Plain => None,
            Look::Primary => Some(theme().primary),
            Look::Destructive => Some(theme().destructive),
        }
    }

    fn text(self) -> AdaptiveColor {
        match self {
            Look::Plain => theme().foreground,
            Look::Primary => theme().primary_foreground,
            Look::Destructive => app_theme::destructive_foreground(),
        }
    }
}

fn styled_button(
    label: impl Label,
    look: Look,
    busy: impl Fn() -> bool + Copy + 'static,
    press: impl Fn() + 'static,
) -> ButtonElement {
    let spinning = move || look == Look::Primary && busy();
    button()
        .disabled(busy)
        .on_press(press)
        .h(px(32.0))
        .px(px(16.0))
        .rounded(px(16.0))
        .justify_center()
        .border_1()
        .border_color(move || look.fill().unwrap_or(theme().border))
        .bg(move || look.fill().unwrap_or(AdaptiveColor::TRANSPARENT))
        .child(
            text(label.into_label())
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                // Keep the invisible label in layout to preserve button width while spinning.
                .opacity(move || if spinning() { 0.0_f32 } else { 1.0 })
                .text_color(move || look.text()),
        )
        .child(when(spinning, move || {
            view()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .child(spinner(14.0).text_color(move || theme().primary_foreground))
        }))
}

pub fn actions(
    cancel: Option<Rc<dyn Fn()>>,
    ok: impl Label,
    busy: impl Fn() -> bool + Copy + 'static,
    submit: impl Fn() + 'static,
) -> impl IntoElement {
    buttons(
        cancel.map(|cancel| {
            form_button(i18n::key("common.cancel"), false, busy, move || cancel()).into_element()
        }),
        Some(form_button(ok, true, busy, submit).into_element()),
    )
}

/// Renders a progress bar from `0.0` to `1.0`, or an empty indeterminate track when
/// `fraction` returns `None`. `label` describes the operation for screen readers.
pub fn progress(
    label: String,
    fraction: impl Fn() -> Option<f32> + Copy + 'static,
) -> ProgressElement {
    progress_()
        .accessibility_label(label)
        .value(move || fraction().unwrap_or(0.0) * 100.0)
        .indeterminate(move || fraction().is_none())
        .track_style(|s| s.h(px(6.0)).rounded_full().overflow_hidden())
        .indicator_style(|s| s.h_full().rounded_full())
        .track_class("bg-muted")
        // Collapse the indicator width to zero until a concrete fraction is known.
        .indicator_class(move || {
            let class = match fraction() {
                Some(_) => "bg-primary",
                None => "bg-primary w-0",
            };
            Some(SharedString::from(class))
        })
}

/// Aligns a form's footer buttons (`other` before `main`) at the trailing edge.
pub fn buttons(other: Option<AnyElement>, main: Option<AnyElement>) -> View {
    view()
        .flex_row()
        .justify_end()
        .gap(px(8.0))
        .children(other)
        .children(main)
}

pub fn text_input() -> Input {
    input()
        .h(px(34.0))
        .px(px(10.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(move || theme().input)
        .text_sm()
        .text_color(move || theme().foreground)
}

/// Renders a dropdown-style field displaying `chosen` that invokes `open` when pressed.
/// `label` names the control for screen readers.
pub fn menu_field(label: impl Label, chosen: impl Label, open: impl Fn() + 'static) -> View {
    view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .h(px(30.0))
        .px(px(10.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(move || theme().input)
        .label(label.into_label())
        .on_press(open)
        .child(
            text(chosen.into_label())
                .flex_1()
                .number_of_lines(1)
                .text_sm()
                .text_color(move || theme().foreground),
        )
        .child(icon(|| Icon::ChevronDown, 14.0).text_color(move || theme().muted_foreground))
}

/// Renders a labelled form field with an optional help caption below the input.
pub fn field(label: impl Label, help: Option<i18n::Text>, input: Input) -> View {
    let label = label.into_label();
    view()
        .gap(px(6.0))
        .child(
            text(label.clone())
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().foreground),
        )
        .child(input.label(label))
        .children(help.map(|help| {
            text(i18n::live(help))
                .text_xs()
                .text_color(move || theme().muted_foreground)
                .into_element()
        }))
}

/// Renders a two-column key-value row with a fixed-width label and selectable value.
pub fn fact(name: impl Label, value: impl Label) -> View {
    view()
        .flex_row()
        .items_start()
        .gap(px(12.0))
        .child(
            text(name.into_label())
                .w(px(64.0))
                .flex_shrink_0()
                .text_sm()
                .text_color(move || theme().muted_foreground),
        )
        .child(
            text(value.into_label())
                .flex_1()
                .text_sm()
                .selectable_text()
                .text_color(move || theme().foreground),
        )
}

pub fn error(submission: Signal<Submission>) -> impl IntoElement {
    error_text(failure(submission))
}

/// Returns a reactive error string for `submission` in the active UI language.
pub fn failure(submission: Signal<Submission>) -> impl Fn() -> Option<String> + Copy + 'static {
    move || submission.with(|s| s.error().map(|e| i18n::text(&e)))
}

/// Renders `message` in the destructive color when present.
pub fn error_text(message: impl Fn() -> Option<String> + 'static) -> impl IntoElement {
    let message = computed(message);
    when(
        move || message.with(Option::is_some),
        move || {
            text(move || message.get().unwrap_or_default())
                .text_sm()
                .selectable_text()
                .text_color(move || theme().destructive)
        },
    )
}

/// Executes `request` for `submission` unless one is already running or validation failed,
/// then passes the result to `done`. Skips `done` if the form closes before completion.
pub fn submit<T: 'static, E: std::fmt::Display + 'static>(
    w: Window,
    submission: Signal<Submission>,
    request: Result<LocalBoxFuture<'static, Result<T, E>>, i18n::Text>,
    done: impl FnOnce(T) + 'static,
) {
    let Some(request) = change(submission, |s| s.begin(request)) else {
        return;
    };
    w.spawn(async move {
        let result = request.await;
        // Return early if the form was disposed while the request was in flight.
        if submission.try_get().is_none() {
            return;
        }
        if let Some(value) = change(submission, |s| s.ended(result)) {
            done(value);
        }
    });
}

/// Mutates `signal` in place via `f` and returns `f`'s output.
pub fn change<T: Clone + 'static, R>(signal: Signal<T>, f: impl FnOnce(&mut T) -> R) -> R {
    let mut out = None;
    signal.update(|value| out = Some(f(value)));
    out.expect("`update` runs `f`")
}

/// What a window's dialog asks with: the dialog stays until it is answered once with a
/// `Self::Answer`, or given up. One of each type is open in a window at a time.
pub trait Request: Clone + 'static {
    type Answer: 'static;
}

/// Where the answer to an open dialog goes, taken once.
type Tell<A> = Rc<Cell<Option<oneshot::Sender<A>>>>;

/// The window's open dialog of type `R`, and where its answer goes.
struct Asking<R: Request>(Option<(R, Tell<R::Answer>)>);

impl<R: Request> Default for Asking<R> {
    fn default() -> Self {
        Self(None)
    }
}

// By hand: a derive would ask `R::Answer: Clone`, which the shared sender doesn't need.
impl<R: Request> Clone for Asking<R> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// Opens the window's dialog for `request` and resolves to its answer: `None` if the user gives
/// it up, another request of the type replaces it, or the window closes.
pub fn ask<R: Request>(w: Window, request: R) -> impl Future<Output = Option<R::Answer>> {
    let (tell, told) = oneshot::channel();
    let open = (request, Rc::new(Cell::new(Some(tell))));
    let replaced = change(w.local::<Asking<R>>(), |a| a.0.replace(open));
    // Give the replaced one up now: the form it is shown in may hold the sender a while longer.
    if let Some((_, tell)) = replaced {
        drop(tell.take());
    }
    async move { told.await.ok() }
}

/// Closes the window's dialog of type `R` with `answer`, or gives it up with `None`.
pub fn answer<R: Request>(w: Window, answer: Option<R::Answer>) {
    let Some((_, tell)) = change(w.local::<Asking<R>>(), |a| a.0.take()) else {
        return;
    };
    if let (Some(tell), Some(answer)) = (tell.take(), answer) {
        let _ = tell.send(answer);
    }
}

/// Whether the window's dialog of type `R` is open.
pub fn asking<R: Request>(w: Window) -> bool {
    w.local::<Asking<R>>().with_untracked(|a| a.0.is_some())
}

/// Renders the window's dialog of type `R` with `form` while it is open. Mount once, at the
/// window root, so any page can ask.
pub fn asked<R: Request>(w: Window, form: impl Fn(R) -> AnyElement + 'static) -> impl IntoElement {
    dynamic(move || {
        let request = w
            .local::<Asking<R>>()
            .with(|a| a.0.as_ref().map(|(r, _)| r.clone()));
        match request {
            Some(request) => form(request),
            None => view().into_element(),
        }
    })
}

/// A confirmation or a notice ([`confirmed`], [`told`]), answered when the user chooses its
/// action.
#[derive(Clone)]
struct Question {
    copy: Confirm,
    /// Whether it asks before something destructive (Cancel and the action) rather than tells
    /// (the action alone).
    asks: bool,
}

impl Request for Question {
    type Answer = ();
}

/// Asks the destructive confirmation `confirm` in the window and resolves to `true` if the
/// user confirms.
pub fn confirmed(w: Window, confirm: Confirm) -> impl Future<Output = bool> {
    let answer = ask(
        w,
        Question {
            copy: confirm,
            asks: true,
        },
    );
    async move { answer.await.is_some() }
}

/// Tells the window's user `notice`, with its action as the only button, and resolves once
/// dismissed.
pub fn told(w: Window, notice: Confirm) -> impl Future<Output = ()> {
    let answer = ask(
        w,
        Question {
            copy: notice,
            asks: false,
        },
    );
    async move {
        answer.await;
    }
}

/// Prompts for confirmation via [`confirmed`] and runs `go` if the user accepts.
pub fn confirm_then(w: Window, confirm: Confirm, go: impl FnOnce() + 'static) {
    let answer = confirmed(w, confirm);
    w.spawn(async move {
        if answer.await {
            go();
        }
    });
}

fn question_dialog(w: Window) -> impl IntoElement {
    asked(w, move |question| question_form(w, question).into_element())
}

fn question_form(w: Window, question: Question) -> impl IntoElement {
    let Question { copy, asks } = question;
    let cancel = move || answer::<Question>(w, None);
    let main = move |look| {
        let chosen = move || answer::<Question>(w, Some(()));
        styled_button(copy.action.clone(), look, || false, chosen)
    };
    // Start the keyboard on the button that does nothing irreversible: Cancel when asking.
    let first = element_ref();
    let (other, main) = if asks {
        let cancel = styled_button(i18n::key("common.cancel"), Look::Plain, || false, cancel);
        (Some(cancel.element_ref(&first)), main(Look::Destructive))
    } else {
        (None, main(Look::Primary).element_ref(&first))
    };
    spawn(async move {
        // Wait for the dialog's first commit so the button exists to take the focus.
        timer(Duration::ZERO).await;
        first.focus();
    });
    let dialog = dialog()
        .role(AccessibilityRole::AlertDialog)
        .label(i18n::text_now(&copy.title));
    framed(
        w,
        dialog,
        cancel,
        card(
            400.0,
            // A long description (a backup's accounts, an error) scrolls in a short window, and
            // the buttons stay in view below it.
            view()
                .gap(px(8.0))
                .flex_shrink(1.0)
                .min_h(px(0.0))
                .child(title(copy.title).flex_shrink_0())
                .child(
                    scroll().flex_shrink(1.0).min_h(px(0.0)).child(
                        text(copy.description.into_label())
                            .text_sm()
                            .selectable_text()
                            .text_color(move || theme().muted_foreground),
                    ),
                )
                .child(
                    buttons(
                        other.map(IntoElement::into_element),
                        Some(main.into_element()),
                    )
                    .flex_shrink_0()
                    .pt(px(8.0)),
                ),
        ),
    )
}

#[derive(Clone)]
pub struct NameRequest<T = ()> {
    pub title: i18n::Text,
    /// Initial text placed in the field and selected so typing replaces it.
    pub name: String,
    /// Optional i18n key for the input placeholder.
    pub placeholder_key: Option<&'static str>,
    /// Translation key for the submit button.
    pub ok_key: &'static str,
    /// Translation key (with `{error}`) for a failed submit.
    pub failure_key: &'static str,
    /// Whether an empty input is allowed (valid for display names, not for folders).
    pub may_be_empty: bool,
    /// Whether to mask characters (for password prompts).
    pub masked: bool,
    /// Async operation executed with the entered text.
    pub request: Rc<dyn Fn(String) -> LocalBoxFuture<'static, catmail_core::Result<T>>>,
}

/// Answered once the request succeeds.
impl Request for NameRequest {
    type Answer = ();
}

/// Opens the window's single-field prompt dialog for `request`, replacing any open prompt.
/// Keeps the dialog open until `request` succeeds or the user cancels.
pub fn ask_name(w: Window, request: NameRequest) {
    drop(ask(w, request));
}

/// Opens the window's single-field prompt dialog and resolves to `Some(value)` on success
/// or `None` if cancelled or closed.
pub fn asked_name<T: 'static>(
    w: Window,
    request: NameRequest<T>,
) -> impl Future<Output = Option<T>> + use<T> {
    let made = Rc::new(Cell::new(None));
    let (keep, make) = (made.clone(), request.request);
    let request = NameRequest {
        title: request.title,
        name: request.name,
        placeholder_key: request.placeholder_key,
        ok_key: request.ok_key,
        failure_key: request.failure_key,
        may_be_empty: request.may_be_empty,
        masked: request.masked,
        request: Rc::new(move |name| {
            let (making, keep) = (make(name), keep.clone());
            Box::pin(async move {
                keep.set(Some(making.await?));
                Ok(())
            })
        }),
    };
    let answer = ask(w, request);
    async move {
        answer.await?;
        made.take()
    }
}

pub fn asking_name(w: Window) -> bool {
    asking::<NameRequest>(w)
}

/// Renders the active single-field prompt dialog over the window, displaying any error
/// returned by the engine. Mount once at the window root so any page can invoke it.
pub fn name_dialog(w: Window) -> impl IntoElement {
    asked(w, move |request| name_form(w, request).into_element())
}

fn name_form(w: Window, request: NameRequest) -> impl IntoElement {
    let value = signal(request.name.clone());
    let submission = signal(Submission::new(request.failure_key));
    let busy = move || submission.with(Submission::busy);
    let (may_be_empty, masked) = (request.may_be_empty, request.masked);
    let make = request.request.clone();
    let submit_ = move || {
        let name = value.get_untracked();
        // Preserve leading and trailing spaces in passwords.
        let none = if masked {
            name.is_empty()
        } else {
            name.trim().is_empty()
        };
        if !may_be_empty && none {
            return;
        }
        submit(w, submission, Ok(make(name)), move |()| {
            answer::<NameRequest>(w, Some(()));
        });
    };
    let submit_ = Rc::new(submit_);
    let on_enter = submit_.clone();
    let cancel = move || {
        if !untracked(busy) {
            answer::<NameRequest>(w, None);
        }
    };
    let length = request.name.chars().count() as u32;
    let placeholder_key = request.placeholder_key;
    let ok_key = request.ok_key;
    modal(
        w,
        400.0,
        cancel,
        view()
            .gap(px(12.0))
            .child(title(request.title.clone()))
            .child(
                text_input()
                    // Reuse the dialog title as the accessible input label.
                    .label(i18n::text(&request.title))
                    .default_value(request.name.clone())
                    .placeholder(move || placeholder_key.map(i18n::t).unwrap_or_default())
                    .selected_range((0, length))
                    .masked(request.masked)
                    .auto_focus(true)
                    .on_change(move |name: &str| value.set(name.to_owned()))
                    .on_submit(move |_: &str| on_enter()),
            )
            .child(error(submission))
            .child(actions(
                Some(Rc::new(cancel)),
                move || i18n::t(ok_key),
                busy,
                move || submit_(),
            )),
    )
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use nsh_core::element::{Runtime, create_root};

    use super::*;

    thread_local! {
        static BOUND: Cell<u32> = const { Cell::new(0) };
    }

    /// Simulates an `on_key` binding that remains active until its reactive owner disposes.
    fn bind() {
        BOUND.with(|b| b.set(b.get() + 1));
        cleanup(|| BOUND.with(|b| b.set(b.get() - 1)));
    }

    fn bound() -> bool {
        BOUND.with(|b| b.get()) > 0
    }

    #[derive(Clone)]
    struct Probe;

    impl Request for Probe {
        type Answer = u8;
    }

    #[test]
    fn a_request_is_answered_once_and_given_up_when_replaced_or_cancelled() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (_window, w) = create_root(Window::for_test);

        let first = ask(w, Probe);
        let second = ask(w, Probe);
        assert!(asking::<Probe>(w));
        answer::<Probe>(w, Some(7));
        assert!(!asking::<Probe>(w));
        assert_eq!(
            pollster::block_on(first),
            None,
            "the replaced one is given up"
        );
        assert_eq!(pollster::block_on(second), Some(7));

        let third = ask(w, Probe);
        answer::<Probe>(w, None);
        assert_eq!(pollster::block_on(third), None);
        // Answering again, with nothing open, changes nothing.
        answer::<Probe>(w, Some(8));
        assert!(!asking::<Probe>(w));
    }

    #[test]
    fn keys_unbind_while_any_dialog_is_open() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (_window, w) = create_root(|| {
            let w = Window::for_test();
            keys_without_dialog(w, bind);
            w
        });
        assert!(bound());

        let dialog = || {
            create_root(move || {
                count_as_open(w);
            })
        };
        let (settings, ()) = dialog();
        assert!(!bound(), "bound behind the dialog");
        let (picker, ()) = dialog();
        picker.dispose();
        assert!(!bound(), "bound again with a dialog still open");

        settings.dispose();
        assert!(bound(), "not bound again once the dialogs closed");
        assert_eq!(BOUND.with(|b| b.get()), 1);
    }
}
