//! Dragging messages from the list onto a folder in the sidebar, which moves them there
//! as "Move to" does: the same eligibility rules and the same change
//! (`catmail_frontend::mailbox::commands::movable`).
//!
//! A drag carries only the row it started on (`Dragged`); the messages it stands for are
//! read from the list when a folder is asked whether it takes them and again on the drop, so
//! what is moved is what the list shows then.

use catmail_core::{FolderId, MessageId, MessageSummary};
use catmail_frontend::mailbox::commands::{self, Change};
use catmail_frontend::mailbox::list;
use nsh_base::theme;
use nsh_core::prelude::*;
use nsh_core::{DragEvent, DragValue};

use crate::accounts::with_accounts;
use crate::icons::{Icon, icon};
use crate::mailbox::listing;
use crate::shell::Window;
use crate::shell::i18n;

/// The value of a drag: the message row it started on.
struct Dragged(Option<MessageId>);

/// The sidebar folder a drag it takes is over, which the sidebar shows lit.
#[derive(Clone, Copy, Default, PartialEq)]
struct Over(Option<FolderId>);

/// Makes a message row of the list a drag source for the message `id` names (and, when that
/// row is checked, every checked message).
pub fn source(row: View, w: Window, id: impl Fn() -> Option<MessageId> + Copy + 'static) -> View {
    row.drag_value(move || DragValue::new(Dragged(id())))
        .drag_preview(preview(w, id))
}

/// Makes a sidebar row a drop destination that moves the dragged messages to `folder`.
/// A row with no folder, and a folder none of the messages can move to, takes nothing.
pub fn destination(
    row: View,
    w: Window,
    folder: impl Fn() -> Option<FolderId> + Copy + 'static,
) -> View {
    let leave = move || {
        let over = w.local::<Over>();
        if over.with_untracked(|o| o.0.is_some() && o.0 == folder()) {
            over.set(Over(None));
        }
    };
    row.can_drop(move |value: &DragValue| change(w, value, folder()).is_some())
        .on_drag_enter(move |_: &DragEvent| w.local::<Over>().set(Over(folder())))
        .on_drag_leave(move |_: &DragEvent| leave())
        .on_drop(move |drop: &DragEvent| {
            leave();
            if let Some(change) = change(w, &drop.value, folder()) {
                listing::run_change(w, change);
            }
        })
}

/// Returns `true` while a drag that `folder` takes is over its row.
pub fn over(w: Window, folder: Option<FolderId>) -> bool {
    folder.is_some() && w.local::<Over>().with(|o| o.0) == folder
}

/// The messages the drag of row `id` carries now.
fn carried(w: Window, id: Option<MessageId>) -> Vec<MessageSummary> {
    id.map(|id| listing::dragged(w, id)).unwrap_or_default()
}

/// The move a drop of `value` on `folder` makes, or `None` when it would move nothing.
fn change(w: Window, value: &DragValue, folder: Option<FolderId>) -> Option<Change> {
    let folder = folder?;
    let messages = carried(w, value.downcast_ref::<Dragged>()?.0);
    let source = listing::source(w);
    let sidebar = crate::shell::settings().sidebar;
    let change = with_accounts(w, |a| {
        commands::movable(&messages, a, source.as_ref(), folder, &sidebar)
    });
    Some(change).filter(|change| !change.is_empty())
}

/// What follows the pointer: the subject of the one message dragged, or how many.
fn preview(w: Window, id: impl Fn() -> Option<MessageId> + Copy + 'static) -> impl IntoElement {
    // Below and beside the pointer, so the cursor doesn't cover it.
    view().pl(px(12.0)).pt(px(12.0)).child(
        view()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .h(px(28.0))
            .max_w(px(280.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().popover)
            .shadow_lg()
            .child(icon(|| Icon::Envelope, 14.0).text_color(move || theme().muted_foreground))
            .child(
                text(move || i18n::text(&list::dragged_label(&carried(w, id()))))
                    .number_of_lines(1)
                    .text_sm()
                    .text_color(move || theme().popover_foreground),
            ),
    )
}
