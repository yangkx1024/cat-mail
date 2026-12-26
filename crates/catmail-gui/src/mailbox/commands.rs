//! UI actions and button groups for message commands (archive, delete, move, read, flag, labels).
//!
//! Business rules and labels live in `catmail_frontend::mailbox::commands`. This module builds
//! the shared icon buttons for the reader toolbar, list header, and hovered rows, handles
//! confirmation prompts, opens folder/label pickers (`picker.rs`), and executes changes via
//! `listing::run_change`.

use catmail_core::{Flags, FolderId, MessageSummary};
use catmail_frontend::mailbox::commands::{self, Applies, Deletion, MessageCommand};

use nsh_core::prelude::*;

use crate::accounts::{Accounts, with_account, with_accounts};
use crate::buttons::{Size, icon_button, separator};
use crate::engine::client;
use crate::form;
use crate::icons::Icon;
use crate::mailbox::picker::{Picker, Picking, open_picker};
use crate::mailbox::{listing, opened};
use crate::shell::Window;
use crate::shell::i18n;
use crate::toast::{Level, notify, report};

/// Computes command availability and toggle states for `messages`, tracking account folder changes.
pub fn applies(w: Window, messages: &[MessageSummary]) -> Applies {
    w.local::<Accounts>()
        .with(|a| Applies::of(messages, a.list()))
}

pub fn run(w: Window, command: MessageCommand, messages: Vec<MessageSummary>) {
    if messages.is_empty() {
        return;
    }
    match command {
        MessageCommand::Archive => {
            listing::run_change(w, with_accounts(w, |a| commands::archivable(&messages, a)));
        }
        MessageCommand::Delete => delete(w, &messages),
        MessageCommand::Move => move_to_folder(w, messages),
        MessageCommand::ToggleRead => {
            listing::run_change(w, commands::toggled(&messages, Flags::SEEN))
        }
        MessageCommand::ToggleFlag => {
            listing::run_change(w, commands::toggled(&messages, Flags::FLAGGED))
        }
    }
}

/// Moves messages to Trash, or permanently deletes them (after user confirmation) when already in Trash or when no Trash folder exists.
fn delete(w: Window, messages: &[MessageSummary]) {
    let Deletion { change, confirm } = with_accounts(w, |a| commands::deletion(messages, a));
    // Skip confirmation when all targets only move to Trash.
    let Some(confirm) = confirm else {
        return listing::run_change(w, change);
    };
    form::confirm_then(w, confirm, move || listing::run_change(w, change));
}

/// Opens the folder picker for moving `messages` within their account.
fn move_to_folder(w: Window, messages: Vec<MessageSummary>) {
    let source = listing::source(w);
    let folders = with_accounts(w, |a| commands::move_targets(&messages, a, source.as_ref()));
    let Some(folders) = folders else {
        return;
    };
    open_picker(
        w,
        Picker {
            kind: Picking::Move(messages),
            folders: shown_names(folders),
        },
    );
}

/// Resolves folder display names to current localized strings for substring filtering.
fn shown_names(folders: Vec<(FolderId, i18n::Text)>) -> Vec<(FolderId, String)> {
    folders
        .into_iter()
        .map(|(id, name)| (id, i18n::text_now(&name)))
        .collect()
}

/// Returns `true` if `message` belongs to an account that supports user labels (such as Gmail).
pub fn can_edit_labels(w: Window, message: &MessageSummary) -> bool {
    w.local::<Accounts>().with(|a| {
        a.0.iter()
            .flatten()
            .any(|e| e.account.id == message.account_id && e.has_labels())
    })
}

/// Opens the label picker for the open message; it closes automatically when another opens.
pub fn edit_labels(w: Window) {
    let Some(message) = untracked(|| opened::message(w)) else {
        return;
    };
    let labels = with_account(w, message.account_id, |e| {
        e.has_labels().then(|| e.folders.user_labels())
    })
    .flatten();
    let Some(labels) = labels else {
        return;
    };
    open_picker(
        w,
        Picker {
            kind: Picking::Labels(message.id),
            folders: labels,
        },
    );
}

/// Pins or unpins the selected message locally (shown in the Pin folder).
pub fn toggle_pin(w: Window, message: &MessageSummary) {
    let (id, pinned) = (message.id, !message.pinned);
    let leaving_pin = !pinned
        && matches!(
            listing::source(w),
            Some(catmail_frontend::mailbox::Source::Place(
                catmail_frontend::mailbox::Place::Pinned
            ))
        );
    w.spawn(async move {
        let client = client();
        match client.set_pinned(vec![id], pinned).await {
            Ok(_) => {
                if leaving_pin {
                    w.local::<listing::Selected>().set(listing::Selected(None));
                }
            }
            Err(e) => report(w, i18n::key("error.change_pin"), e),
        }
    });
}

/// Fetches and toasts server-refused changes that the engine rolled back, then clears them. Coalesces concurrent requests.
pub fn report_refused_changes(w: Window) {
    if !w
        .local::<RefusedCheck>()
        .with_untracked(|c| c.0.borrow_mut().start())
    {
        return;
    }
    w.spawn(async move {
        let refused = client().dismiss_settled(None).await.unwrap_or_default();
        for op in &refused {
            notify(w, Level::Warning, commands::refused_change(op));
        }
        if w.local::<RefusedCheck>()
            .with_untracked(|c| c.0.borrow_mut().finish())
        {
            report_refused_changes(w);
        }
    });
}

#[derive(Clone, Default)]
struct RefusedCheck(std::rc::Rc<std::cell::RefCell<catmail_frontend::coalesce::Coalesce>>);

/// Returns the icon for `command`, reflecting toggle state from `flags`.
fn command_icon(command: MessageCommand, flags: Flags) -> Icon {
    match command {
        MessageCommand::Archive => Icon::ArchiveBox,
        MessageCommand::Delete => Icon::Trash,
        MessageCommand::Move => Icon::FolderArrowRight,
        MessageCommand::ToggleRead if flags.contains(Flags::SEEN) => Icon::Envelope,
        MessageCommand::ToggleRead => Icon::EnvelopeOpen,
        MessageCommand::ToggleFlag if flags.contains(Flags::FLAGGED) => Icon::FlagSolid,
        MessageCommand::ToggleFlag => Icon::Flag,
    }
}

/// Builds both command button groups (`PLACE` and `MARKS`) separated by a divider for `messages`.
pub fn buttons(
    w: Window,
    messages: impl Fn() -> Vec<MessageSummary> + Copy + 'static,
    size: Size,
) -> impl IntoElement {
    let applies = computed(move || applies(w, &messages()));
    view()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .gap(px(2.0))
        .child(group(w, &MessageCommand::PLACE, messages, applies, size))
        .child(separator(size))
        .child(group(w, &MessageCommand::MARKS, messages, applies, size))
}

/// Builds a row of icon buttons for `commands` using precomputed `applies` state (used directly by toolbars that insert other controls between groups).
pub fn group(
    w: Window,
    commands: &[MessageCommand],
    messages: impl Fn() -> Vec<MessageSummary> + Copy + 'static,
    applies: Memo<Applies>,
    size: Size,
) -> View {
    let button = move |&command: &MessageCommand| {
        let flags = move || applies.with(|a| a.flags());
        icon_button(
            move || command_icon(command, flags()),
            move || i18n::text(&command.label(flags())),
            move || applies.with(|a| a.enables(command)),
            size,
            move || run(w, command, untracked(messages)),
        )
    };
    view()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .gap(px(2.0))
        .children(commands.iter().map(button).collect::<Vec<_>>())
}
