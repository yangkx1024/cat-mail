//! Detail pane for inspecting, editing, or deleting a selected draft.

use std::rc::Rc;

use catmail_core::{DraftId, DraftSummary};
use catmail_frontend::composer::ComposeFrom;
use catmail_frontend::composer::draft_deletion;
use catmail_frontend::format;
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::buttons::{Size, icon_button, primary_button, separator};
use crate::engine::client;
use crate::form::confirmed;
use crate::form::fact;
use crate::icons::{Icon, icon};
use crate::mailbox::compose;
use crate::mailbox::list::back_button;
use crate::mailbox::listing;
use crate::shell::Window;
use crate::shell::chrome;
use crate::shell::i18n;
use crate::shell::theme::SelectableText as _;
use crate::toast::report;

/// Builds the draft detail pane bound to the currently selected draft.
pub fn pane(w: Window) -> impl IntoElement {
    let draft = computed(move || listing::selected_draft(w));
    view()
        .flex_1()
        .min_w(px(0.0))
        .child(toolbar(w, draft))
        .child(dynamic(move || match draft.get() {
            Some(draft) => page(draft).into_element(),
            None => view().flex_1().into_element(),
        }))
}

fn toolbar(w: Window, draft: Memo<Option<Rc<DraftSummary>>>) -> impl IntoElement {
    let id = move || draft.with(|d| d.as_ref().map(|d| d.id));
    chrome::toolbar()
        .gap(px(2.0))
        .child(back_button(w))
        .child(separator(Size::Bar))
        .child(primary_button(
            Icon::PencilSquare,
            i18n::key("common.edit"),
            i18n::key("common.edit"),
            move || id().is_some(),
            move || {
                if let Some(id) = untracked(id) {
                    compose::open(w, ComposeFrom::Draft(id));
                }
            },
        ))
        .child(view().flex_1())
        .child(icon_button(
            || Icon::Trash,
            i18n::key("draft.delete_button"),
            move || id().is_some(),
            Size::Bar,
            move || {
                if let Some(draft) = draft.get_untracked() {
                    confirm_delete(w, draft.id, Some(&draft.subject));
                }
            },
        ))
}

fn confirm_delete(w: Window, id: DraftId, subject: Option<&str>) {
    let answer = confirmed(w, draft_deletion(subject));
    w.spawn(async move {
        if answer.await
            && let Err(e) = client().delete_draft(id).await
        {
            report(w, i18n::key("error.delete_draft"), e);
        }
    });
}

/// Renders the draft preview: any server upload error, subject, recipients, attachments, and plain-text body.
fn page(draft: Rc<DraftSummary>) -> impl IntoElement {
    let muted = move || theme().muted_foreground;
    let lines = [
        ("field.to", &draft.to),
        ("field.cc", &draft.cc),
        ("field.bcc", &draft.bcc),
    ]
    .into_iter()
    .filter(|(_, list)| !list.is_empty())
    .map(|(key, list)| fact(i18n::key(key), format::addresses(list)).into_element())
    .collect::<Vec<_>>();
    let upload_error = draft.upload_error.clone().map(|error| {
        view()
            .gap(px(4.0))
            .px(px(12.0))
            .py(px(10.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(move || theme().destructive)
            .child(
                text(|| i18n::t("draft.upload_failed"))
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || theme().destructive),
            )
            .child(
                text(error)
                    .text_sm()
                    .selectable_text()
                    .text_color(move || theme().foreground),
            )
            .into_element()
    });
    let attachments = (!draft.attachments.is_empty()).then(|| {
        view()
            .flex_row()
            .flex_wrap()
            .gap(px(8.0))
            .children(draft.attachments.iter().map(|a| {
                // The body preview below is plain text, so inline images appear in the attachment list too.
                let which = if a.in_text() {
                    Icon::Photo
                } else {
                    Icon::Document
                };
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .child(icon(move || which, 16.0).text_color(muted))
                    .child(
                        text(format!("{} · {}", a.filename, format::size(a.size)))
                            .text_sm()
                            .text_color(move || theme().foreground),
                    )
                    .into_element()
            }))
            .into_element()
    });
    let subject = draft.subject.clone();
    scroll().flex_1().child(
        view()
            .px(px(24.0))
            .pt(px(20.0))
            .pb(px(32.0))
            .gap(px(12.0))
            .children(upload_error)
            .child(
                text(i18n::live(format::subject(Some(&subject))))
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .selectable_text()
                    .text_color(move || theme().foreground),
            )
            .children(lines)
            .children(attachments)
            .child(
                text(draft.text_as_sent())
                    .pt(px(12.0))
                    .border_t_1()
                    .border_color(move || theme().border)
                    .text_sm()
                    .selectable_text()
                    .text_color(move || theme().foreground),
            ),
    )
}
