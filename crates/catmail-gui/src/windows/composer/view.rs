//! How the composer looks: the header fields, the text, the attachments and the bar of
//! commands.

use std::cell::RefCell;
use std::rc::Rc;

use catmail_core::{DraftAttachment, format_addresses};
use catmail_frontend::composer::{Field, Finish, Lifecycle, Opening, senders, window_title};
use catmail_frontend::format;
use futures_util::StreamExt as _;
use nsh_base::rich_editor::view::rich_editor;
use nsh_base::theme;
use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::buttons::{Size, icon_button, primary_button, separator};
use crate::form;
use crate::icons::{Icon, icon};
use crate::shell::Window;
use crate::shell::chrome;
use crate::shell::i18n;
use crate::toast;

use super::{
    Attachments, Composing, Formatting, From, LinkDialog, Shared, Shown, Typed, ask_link, attach,
    changed, choose_sender, close_link_dialog, close_requested, composing, discard, dropped,
    ending, field_index, follow_identities, format, formatted, formatting_moved, insert_images,
    link_to, pasted, remove_attachment, rich, send, show_cc_bcc, text_changed,
};
use crate::shell::theme::SelectableText as _;

pub fn composer(
    w: Window,
    opening: Opening,
    close_requests: futures_channel::mpsc::UnboundedReceiver<()>,
) -> impl IntoElement {
    // Borrowed, not copied: the draft has the whole message quoted.
    let Opening {
        identities,
        draft,
        focus_body,
        images,
        ..
    } = &opening;
    let focus_body = *focus_body;
    let content = &draft.content;
    crate::windows::settings::follow(w);
    crate::windows::settings::bind_keys(w, false);
    w.local::<Shared>()
        .set(Shared(Some(Rc::new(RefCell::new(Composing {
            editor: opening.editor.clone(),
            life: Lifecycle::new(&opening),
            debounce: None,
            inputs: [None; 3],
            rich: Rc::new(rich::Rich::new(&content.body, images.clone())),
        })))));
    w.local::<Formatting>().set(Formatting::default());
    w.local::<Typed>().set(Typed {
        to: format_addresses(&content.to),
        cc: format_addresses(&content.cc),
        bcc: format_addresses(&content.bcc),
        subject: content.subject.clone(),
    });
    w.local::<From>().set(From {
        senders: senders(identities),
        chosen: Some(draft.identity),
    });
    w.local::<Attachments>()
        .set(Attachments::of(&draft.attachments));
    super::quote::start(w, &opening);
    w.local::<Shown>().set(Shown {
        cc_bcc: !content.cc.is_empty() || !content.bcc.is_empty(),
        ..Shown::default()
    });
    let mut asks = close_requests;
    spawn(async move {
        while asks.next().await.is_some() {
            close_requested(w);
        }
    });
    spawn(follow_identities(w, draft.id));
    let title =
        computed(move || i18n::text(&w.local::<Typed>().with(|t| window_title(&t.subject))));
    chrome::follow_title(title);
    // Ctrl+W is the window's, which asks the view to close.
    on_key("mod+enter", move |_| send(w));
    // The window's keys come first: Escape closes the link dialog, when it is open.
    on_key("escape", move |_| {
        if w.local::<LinkDialog>().with_untracked(|d| d.0.is_some()) {
            close_link_dialog(w);
        } else {
            close_requested(w);
        }
    });
    on_key("mod+shift+a", move |_| attach(w));
    on_key("mod+k", move |_| ask_link(w));
    w.local::<LinkDialog>().set(LinkDialog::default());

    view()
        .flex_1()
        .bg(move || theme().background)
        .on_file_drop(move |event: &_| dropped(w, event))
        .child(chrome::title_bar_of(title))
        .child(error(w))
        .child(fields(w, focus_body))
        .child(body(w, focus_body))
        .child(super::quote::quote(w))
        .child(attachments(w))
        .child(footer(w))
        .child(link_dialog(w))
        .child(toast::toasts(w))
}

fn error(w: Window) -> impl IntoElement {
    let error = move || {
        w.local::<Shown>()
            .with(|s| s.error.as_ref().map(i18n::text))
    };
    when(
        move || error().is_some(),
        move || {
            view()
                .mx(px(20.0))
                .mt(px(12.0))
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(move || theme().destructive)
                .child(
                    text(move || error().unwrap_or_default())
                        .text_sm()
                        .selectable_text()
                        .text_color(move || theme().destructive),
                )
        },
    )
}

fn field_row(label: impl Fn() -> String + Copy + 'static) -> View {
    view()
        .flex_row()
        .items_center()
        .h(px(40.0))
        .gap(px(12.0))
        .child(
            text(label)
                .w(px(64.0))
                .flex_shrink_0()
                .text_sm()
                .text_color(move || theme().muted_foreground),
        )
}

/// A text field of the header, borderless in its row. Read-only while the window is
/// ending: what it is saving or sending was taken when that began.
fn header_input(
    w: Window,
    value: String,
    on_change: impl Fn(&mut Typed, String) + 'static,
) -> Input {
    input()
        .default_value(value)
        .on_change(move |text: &str| {
            w.local::<Typed>().update(|t| on_change(t, text.to_owned()));
            changed(w);
        })
        .readonly(move || ending(w))
        .flex_1()
        .text_sm()
        .text_color(move || theme().foreground)
}

fn fields(w: Window, focus_body: bool) -> impl IntoElement {
    let typed = w.local::<Typed>().with_untracked(Clone::clone);
    let border = move || theme().border;
    let cc_bcc = move || w.local::<Shown>().with(|s| s.cc_bcc);
    view()
        .flex_shrink_0()
        .px(px(20.0))
        .child(
            field_row(|| i18n::t("field.from"))
                .border_b_1()
                .border_color(border)
                .child(from(w)),
        )
        .child(address_row(
            w,
            || i18n::t("field.to"),
            Field::To,
            typed.to,
            !focus_body,
            when(
                move || !cc_bcc(),
                move || {
                    view()
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .on_press(move || show_cc_bcc(w))
                        .child(
                            text(|| i18n::t("composer.cc_bcc"))
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || theme().foreground),
                        )
                },
            )
            .into_element(),
        ))
        .child(when(cc_bcc, move || {
            let typed = w.local::<Typed>().with_untracked(Clone::clone);
            let focus = w.local::<Shown>().with_untracked(|s| s.cc_bcc_focus);
            view()
                .child(address_row(
                    w,
                    || i18n::t("field.cc"),
                    Field::Cc,
                    typed.cc,
                    focus == Some(Field::Cc),
                    view().into_element(),
                ))
                .child(address_row(
                    w,
                    || i18n::t("field.bcc"),
                    Field::Bcc,
                    typed.bcc,
                    focus == Some(Field::Bcc),
                    view().into_element(),
                ))
        }))
        .child(
            field_row(|| i18n::t("field.subject"))
                .border_b_1()
                .border_color(border)
                .child(
                    header_input(w, typed.subject, |t, text| t.subject = text)
                        .label(|| i18n::t("field.subject"))
                        .placeholder(|| i18n::t("field.subject").to_owned()),
                ),
        )
}

/// From: who the draft is from, or a choice when it can be sent as more than one
/// identity.
fn from(w: Window) -> impl IntoElement {
    let title = move || {
        w.local::<From>().with(|f| {
            f.senders
                .iter()
                .find(|s| Some(s.identity) == f.chosen)
                .map(|s| s.title.clone())
                .unwrap_or_default()
        })
    };
    let choice = move || w.local::<From>().with(|f| f.senders.len() > 1);
    view()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .min_w(px(0.0))
        .opacity(move || if choice() && ending(w) { 0.4_f32 } else { 1.0 })
        .on_press(move || {
            if untracked(choice) && !untracked(move || ending(w)) {
                choose_sender(w);
            }
        })
        .child(
            text(title)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_sm()
                .text_color(move || theme().foreground),
        )
        .child(when(choice, || {
            icon(|| Icon::ChevronDown, 12.0).text_color(move || theme().muted_foreground)
        }))
}

fn address_row(
    w: Window,
    label: impl Fn() -> String + Copy + 'static,
    field: Field,
    value: String,
    auto_focus: bool,
    trailing: AnyElement,
) -> impl IntoElement {
    let input_ref = element_ref();
    composing(w).borrow_mut().inputs[field_index(field)] = Some(input_ref);
    let error = move || {
        w.local::<Shown>().with(|s| {
            s.field_error
                .as_ref()
                .filter(|(f, _)| *f == field)
                .map(|(_, message)| message.clone())
        })
    };
    let on_change = move |t: &mut Typed, text: String| match field {
        Field::To => t.to = text,
        Field::Cc => t.cc = text,
        Field::Bcc => t.bcc = text,
    };
    view()
        .border_b_1()
        .border_color(move || theme().border)
        .child(
            field_row(label)
                .child(
                    header_input(w, value, on_change)
                        .label(move || SharedString::from(label()))
                        .auto_focus(auto_focus)
                        .element_ref(&input_ref),
                )
                .child(trailing),
        )
        .child(when(
            move || error().is_some(),
            move || {
                text(move || error().map(|e| i18n::text(&e)).unwrap_or_default())
                    // Under the field, past the label column and the row's gap.
                    .pl(px(76.0))
                    .pb(px(8.0))
                    .text_xs()
                    .text_color(move || theme().destructive)
            },
        ))
}

fn body(w: Window, focus_body: bool) -> impl IntoElement {
    rich_editor()
        .editor(super::rich(w).session())
        .editable(move || !ending(w))
        .auto_focus(focus_body)
        .accessibility_label(|| Some(i18n::t("composer.message_body").into()))
        .classes(rich::classes())
        .on_change(move |_: &_| text_changed(w))
        .on_selection_change(move |_: &_| formatting_moved(w))
        .on_paste_files(move |paste: &_| pasted(w, paste))
        .flex_1()
        .min_h(px(0.0))
        .text_sm()
        .text_color(move || theme().foreground)
}

/// Many of them scroll, in no more than a few rows: the bar under them stays in the
/// window, however small.
fn attachments(w: Window) -> impl IntoElement {
    when(
        move || w.local::<Attachments>().with(|a| !a.0.is_empty()),
        move || {
            scroll().flex_shrink_0().max_h(px(128.0)).child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .px(px(20.0))
                    .py(px(10.0))
                    .child(each(
                        move || w.local::<Attachments>().with(|a| a.0.clone()),
                        |a| a.id,
                        move |attachment, _| attachment_chip(w, attachment),
                    )),
            )
        },
    )
}

fn attachment_chip(w: Window, attachment: ReadSignal<DraftAttachment>) -> impl IntoElement {
    let name = move || attachment.with(|a| a.filename.clone());
    view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .h(px(30.0))
        .pl(px(10.0))
        .pr(px(2.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(move || theme().border)
        .child(icon(|| Icon::Document, 16.0).text_color(move || theme().muted_foreground))
        .child(
            text(move || attachment.with(|a| format!("{} · {}", a.filename, format::size(a.size))))
                .text_sm()
                .text_color(move || theme().foreground),
        )
        .child(icon_button(
            || Icon::XMark,
            move || i18n::tf("composer.remove_attachment", &[("name", &name())]),
            move || !ending(w),
            Size::Row,
            move || remove_attachment(w, attachment.get_untracked().id),
        ))
}

fn footer(w: Window) -> impl IntoElement {
    let sending = move || w.local::<Shown>().with(|s| s.ending == Some(Finish::Send));
    let status = move || w.local::<Shown>().with(|s| s.status.clone());
    view()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .h(px(56.0))
        .px(px(16.0))
        .gap(px(8.0))
        .border_t_1()
        .border_color(move || theme().border)
        .child(primary_button(
            Icon::PaperAirplane,
            move || {
                i18n::t(if sending() {
                    "composer.sending"
                } else {
                    "composer.send"
                })
                .to_owned()
            },
            || {
                i18n::tf(
                    "composer.send_hint",
                    &[("shortcut", &key_label("mod+enter"))],
                )
            },
            move || !ending(w),
            move || send(w),
        ))
        .child(icon_button(
            || Icon::PaperClip,
            || i18n::t("composer.attach_files").to_owned(),
            move || !ending(w),
            Size::Bar,
            move || attach(w),
        ))
        .child(icon_button(
            || Icon::Photo,
            || i18n::t("composer.insert_images").to_owned(),
            move || !ending(w),
            Size::Bar,
            move || insert_images(w),
        ))
        .child(separator(Size::Bar))
        .children(FORMATS.map(|format| format_button(w, format)))
        .child(
            icon_button(
                || Icon::Link,
                || {
                    i18n::tf(
                        "composer.format.with_shortcut",
                        &[
                            ("name", &i18n::t("composer.format.link")),
                            ("shortcut", &key_label("mod+k")),
                        ],
                    )
                },
                move || !ending(w),
                Size::Bar,
                move || ask_link(w),
            )
            .bg(move || {
                if formatted(w, "link") {
                    theme().accent
                } else {
                    AdaptiveColor::TRANSPARENT
                }
            }),
        )
        .child(view().flex_1())
        .child(
            text(move || status().map(|s| i18n::text(&s.text())).unwrap_or_default())
                .text_xs()
                .text_color(move || theme().muted_foreground),
        )
        .child(icon_button(
            || Icon::Trash,
            || i18n::t("composer.discard_draft").to_owned(),
            move || !ending(w),
            Size::Bar,
            move || discard(w),
        ))
}

/// The formatting the bar has: the icon, the name key, the key, the mark or node it puts
/// on (or takes off) the selection, and the editor's command that does.
const FORMATS: [(Icon, &str, &str, &str, &str); 5] = [
    (
        Icon::Bold,
        "composer.format.bold",
        "mod+b",
        "bold",
        "toggleBold",
    ),
    (
        Icon::Italic,
        "composer.format.italic",
        "mod+i",
        "italic",
        "toggleItalic",
    ),
    (
        Icon::Underline,
        "composer.format.underline",
        "mod+u",
        "underline",
        "toggleUnderline",
    ),
    (
        Icon::ListBullet,
        "composer.format.bulleted_list",
        "mod+shift+8",
        "bulletList",
        "toggleBulletList",
    ),
    (
        Icon::NumberedList,
        "composer.format.numbered_list",
        "mod+shift+7",
        "orderedList",
        "toggleOrderedList",
    ),
];

/// One of [`FORMATS`]: on while the selection has its mark, or is in its node.
fn format_button(
    w: Window,
    (which, name_key, key, active, command): (
        Icon,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
    ),
) -> View {
    icon_button(
        move || which,
        move || {
            i18n::tf(
                "composer.format.with_shortcut",
                &[("name", &i18n::t(name_key)), ("shortcut", &key_label(key))],
            )
        },
        move || !ending(w),
        Size::Bar,
        move || format(w, command),
    )
    .bg(move || {
        if formatted(w, active) {
            theme().accent
        } else {
            AdaptiveColor::TRANSPARENT
        }
    })
}

/// Where the selection links to, asked while the dialog is open: an address, or none to
/// take the link off.
fn link_dialog(w: Window) -> impl IntoElement {
    dynamic(move || match w.local::<LinkDialog>().get().0 {
        Some(href) => link_form(w, href).into_element(),
        None => view().into_element(),
    })
}

fn link_form(w: Window, href: String) -> impl IntoElement {
    let value = signal(href.clone());
    let refused = signal(false);
    // Linked, the dialog and its signals are gone.
    let submit = move || {
        if !link_to(w, &value.get_untracked()) {
            refused.set(true);
        }
    };
    let length = href.chars().count() as u32;
    form::modal(
        w,
        400.0,
        move || close_link_dialog(w),
        view()
            .gap(px(12.0))
            .child(form::title(|| i18n::t("composer.format.link")))
            .child(
                form::text_input()
                    .label(|| i18n::t("composer.format.link"))
                    .default_value(href)
                    .placeholder("https://".to_owned())
                    .selected_range((0, length))
                    .auto_focus(true)
                    .on_change(move |typed: &str| {
                        value.set(typed.to_owned());
                        refused.set(false);
                    })
                    .on_submit(move |_: &str| submit()),
            )
            .child(when(
                move || refused.get(),
                || {
                    text(|| i18n::t("composer.link.invalid"))
                        .text_sm()
                        .text_color(move || theme().destructive)
                },
            ))
            .child(form::actions(
                Some(Rc::new(move || close_link_dialog(w))),
                || i18n::t("composer.format.link"),
                || false,
                submit,
            )),
    )
}
