//! Shared form primitives, dialogs, submission handling (`catmail_frontend::login::Submission`),
//! and the single-field name prompt dialog.

use std::cell::Cell;
use std::rc::Rc;

use catmail_frontend::confirm::Confirm;
use catmail_frontend::login::Submission;
use futures_channel::oneshot;
use futures_util::future::LocalBoxFuture;
use nsh_base::{
    ProgressElement, SwitchElement, alert_dialog, button, dialog, progress as progress_, switch,
    theme,
};
use nsh_core::ModalAnimation;
use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::buttons::spinner;
use crate::icons::{Icon, icon};
use crate::shell::Window;
use crate::shell::i18n::{self, Label};
use crate::shell::theme::SelectableText as _;

pub const PADDING: f32 = 24.0;

/// Number of dialogs currently open over the window (including [`modal`] and pickers).
#[derive(Clone, Copy, Default)]
struct OpenDialogs(u32);

/// Increments the window's open-dialog count until the calling scope is disposed.
pub fn count_as_open(w: Window) {
    let open = w.local::<OpenDialogs>();
    open.update(|o| o.0 += 1);
    // Guard against the window closing while a dialog is still open (its signals drop first).
    cleanup(move || {
        if let Some(OpenDialogs(n)) = open.try_get() {
            open.try_set(OpenDialogs(n - 1));
        }
    });
}

/// Binds keyboard shortcuts via `bind` only while no modal dialog is open over the window.
/// Window-level key handlers run before dialog handlers, so keeping them active would leak
/// message shortcuts behind dialogs and swallow Escape.
pub fn keys_without_dialog(w: Window, bind: impl Fn() + 'static) {
    effect(move || {
        if w.local::<OpenDialogs>().with(|o| o.0 == 0) {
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
    count_as_open(w);
    dialog()
        .animation(ModalAnimation::Fade)
        .on_cancel(cancel)
        .child(
            view()
                .flex_1()
                .items_center()
                .justify_center()
                .bg(hsla(0.0, 0.0, 0.0, 0.4))
                .child(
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
                        .child(content),
                ),
        )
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
    let spinning = move || primary && busy();
    button()
        .disabled(busy)
        .on_press(press)
        .h(px(32.0))
        .px(px(16.0))
        .rounded(px(16.0))
        .justify_center()
        .border_1()
        .border_color(move || {
            if primary {
                theme().primary
            } else {
                theme().border
            }
        })
        .bg(move || {
            if primary {
                theme().primary
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .child(
            text(label.into_label())
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                // Keep the invisible label in layout to preserve button width while spinning.
                .opacity(move || if spinning() { 0.0_f32 } else { 1.0 })
                .text_color(move || {
                    if primary {
                        theme().primary_foreground
                    } else {
                        theme().foreground
                    }
                }),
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

/// Displays a destructive confirmation alert and resolves to `true` if the user confirms.
pub fn confirmed(confirm: Confirm) -> impl Future<Output = bool> {
    let answer = alert_dialog()
        .title(i18n::text_now(&confirm.title))
        .description(i18n::text_now(&confirm.description))
        .cancel("cancel", i18n::t_now("common.cancel"))
        .destructive("go-on", i18n::text_now(&confirm.action))
        .show();
    async move {
        answer
            .await
            .is_ok_and(|r| r.action.as_deref() == Some("go-on"))
    }
}

/// Displays a single-button notice alert and resolves once dismissed.
pub fn told(notice: Confirm) -> impl Future<Output = ()> {
    let answer = alert_dialog()
        .title(i18n::text_now(&notice.title))
        .description(i18n::text_now(&notice.description))
        .action("ok", i18n::text_now(&notice.action))
        .show();
    async move {
        let _ = answer.await;
    }
}

/// Prompts for confirmation via [`confirmed`] and runs `go` if the user accepts.
pub fn confirm_then(w: Window, confirm: Confirm, go: impl FnOnce() + 'static) {
    let answer = confirmed(confirm);
    w.spawn(async move {
        if answer.await {
            go();
        }
    });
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

/// Active state of the window's single-field prompt dialog.
#[derive(Clone, Default)]
struct NameDialog(Option<AskedName>);

#[derive(Clone)]
struct AskedName {
    request: NameRequest,
    /// Invoked when the user cancels or replaces the dialog before submitting.
    given_up: Rc<dyn Fn()>,
}

/// Opens the window's single-field prompt dialog for `request`, replacing any open prompt.
/// Keeps the dialog open until `request` succeeds or the user cancels.
pub fn ask_name(w: Window, request: NameRequest) {
    open_name_dialog(w, request, Rc::new(|| {}));
}

/// Opens the window's single-field prompt dialog and resolves to `Some(value)` on success
/// or `None` if cancelled or closed.
pub fn asked_name<T: 'static>(
    w: Window,
    request: NameRequest<T>,
) -> impl Future<Output = Option<T>> + use<T> {
    let (tell, told) = oneshot::channel();
    let tell = Rc::new(Cell::new(Some(tell)));
    let answer = move |value: Option<T>| {
        if let Some(tell) = tell.take() {
            let _ = tell.send(value);
        }
    };
    let (made, ask) = (answer.clone(), request.request);
    let request = NameRequest {
        title: request.title,
        name: request.name,
        placeholder_key: request.placeholder_key,
        ok_key: request.ok_key,
        failure_key: request.failure_key,
        may_be_empty: request.may_be_empty,
        masked: request.masked,
        request: Rc::new(move |name| {
            let (asked, made) = (ask(name), made.clone());
            Box::pin(async move {
                made(Some(asked.await?));
                Ok(())
            })
        }),
    };
    open_name_dialog(w, request, Rc::new(move || answer(None)));
    // Return `None` if the sender drops when the window closes.
    async move { told.await.ok().flatten() }
}

fn open_name_dialog(w: Window, request: NameRequest, given_up: Rc<dyn Fn()>) {
    give_up_name(w);
    let asked = AskedName { request, given_up };
    w.local::<NameDialog>().set(NameDialog(Some(asked)));
}

pub fn asking_name(w: Window) -> bool {
    w.local::<NameDialog>().with_untracked(|n| n.0.is_some())
}

/// Closes the prompt dialog after its request succeeds.
fn close_name_dialog(w: Window) {
    w.local::<NameDialog>().set(NameDialog(None));
}

/// Closes the prompt dialog without submitting and invokes its cancel callback.
fn give_up_name(w: Window) {
    let dialog = w.local::<NameDialog>();
    let Some(asked) = dialog.with_untracked(|n| n.0.clone()) else {
        return;
    };
    dialog.set(NameDialog(None));
    (asked.given_up)();
}

/// Renders the active single-field prompt dialog over the window, displaying any error
/// returned by the engine. Mount once at the window root so any page can invoke it.
pub fn name_dialog(w: Window) -> impl IntoElement {
    dynamic(move || match w.local::<NameDialog>().get().0 {
        Some(asked) => name_form(w, asked.request).into_element(),
        None => view().into_element(),
    })
}

fn name_form(w: Window, request: NameRequest) -> impl IntoElement {
    let value = signal(request.name.clone());
    let submission = signal(Submission::new(request.failure_key));
    let busy = move || submission.with(Submission::busy);
    let (may_be_empty, masked) = (request.may_be_empty, request.masked);
    let ask = request.request.clone();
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
        submit(w, submission, Ok(ask(name)), move |()| close_name_dialog(w));
    };
    let submit_ = Rc::new(submit_);
    let on_enter = submit_.clone();
    let cancel = move || {
        if !untracked(busy) {
            give_up_name(w);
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

        let dialog = || create_root(move || count_as_open(w));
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
