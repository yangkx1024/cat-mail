//! The commands on messages: the same icon buttons over the message open, by the list's
//! heading for the messages checked and on a row while hovered; what they do, which ones
//! ask first, and "Move to" and "Labels" (their dialog, and what picking in it does, are
//! `picker.rs`'). What they apply to, what they change and what they say are
//! `catmail_frontend::mailbox::commands`'; here they are run (`listing::run_change`).

use catmail_core::{Flags, FolderId, MessageSummary};
use catmail_frontend::mailbox::commands::{self, Applies, Deletion, MessageCommand};

use nsh_core::prelude::*;

use crate::accounts::{Accounts, with_account, with_accounts};
use crate::buttons::{Size, icon_button, separator};
use crate::engine::client;
use crate::form;
use crate::icons::Icon;
use crate::mailbox::listing;
use crate::mailbox::picker::{Picker, Picking, open_picker};
use crate::shell::Window;
use crate::shell::i18n;
use crate::toast::{Level, notify};

/// What the commands do to the messages, for their buttons. Tracked: the buttons follow
/// the accounts' folders.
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

/// Each to Trash, or for good from Trash or without one, as the engine will: one change.
/// A message deleted for good can't be brought back, so that asks first.
fn delete(w: Window, messages: &[MessageSummary]) {
    let Deletion { change, confirm } = with_accounts(w, |a| commands::deletion(messages, a));
    // Something goes for good: there is something to delete.
    let Some(confirm) = confirm else {
        return listing::run_change(w, change);
    };
    form::confirm_then(w, confirm, move || listing::run_change(w, change));
}

/// Asks where to move the messages, all of one account: to the folders moving any of
/// them to changes.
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

/// The folders' names as shown now: the picker searches them as typed.
fn shown_names(folders: Vec<(FolderId, i18n::Text)>) -> Vec<(FolderId, String)> {
    folders
        .into_iter()
        .map(|(id, name)| (id, i18n::text_now(&name)))
        .collect()
}

/// The message's account, if it has labels to edit: on Gmail.
pub fn can_edit_labels(w: Window, message: &MessageSummary) -> bool {
    w.local::<Accounts>().with(|a| {
        a.0.iter()
            .flatten()
            .any(|e| e.account.id == message.account_id && e.has_labels())
    })
}

/// Opens "Labels" for the selected message, which changes them as they are picked. Its
/// checks are the message's labels as the list has them, and it closes once the message
/// is no longer the one selected.
pub fn edit_labels(w: Window) {
    let Some(message) = listing::selected_message(w) else {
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
            folders: shown_names(labels),
        },
    );
}

/// The server refused changes, which the engine undid: says so, once per change, and
/// forgets them. One check at a time, and one more if asked meanwhile.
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

/// A command's icon, for messages that all have `flags`: a toggle shows what it does.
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

/// The commands' buttons, in their two groups: where the messages are, and their marks.
/// `messages` gives those they act on; the buttons follow what the commands do to them.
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

/// The buttons of one group of `commands`, as [`buttons`] has them: a toolbar puts
/// buttons of its own between the groups. `applies` is what the commands do to `messages`
/// ([`applies`]), one for a toolbar's groups.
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
