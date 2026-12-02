//! Writing a message, each in its own window: From, To, Cc, Bcc, Subject, the text, a
//! reply's or forward's quote (`quote.rs`), the attachments and the bar of commands. When
//! it saves, sends and closes is `catmail_frontend::composer`'s ([`Lifecycle`]); here is
//! what the window does with it, `view.rs` how it looks.
//!
//! The window is the shell's (`shell::opened`, which the mailbox gives [`mod@view`]), and
//! closing it asks the view, which saves first and then closes it
//! (`shell::composer_closed`). State is the window's own (`shell::local`): what starts a
//! message runs in the mailbox's view, and is `mailbox::compose`.

mod quote;
mod rich;
mod view;

use std::cell::RefCell;
use std::rc::Rc;

use catmail_core::{
    DraftAttachment, DraftAttachmentId, DraftEditor, DraftId, Event, Identity, IdentityId, NewFile,
    RecvError, named_as_image,
};
use catmail_frontend::composer::rich_text::link_href;
use catmail_frontend::composer::{
    AfterAttachment, AfterSave, Closing, Field, FieldError, Fields, Finish, Lifecycle, Opening,
    SAVE_DELAY, SaveStatus, Sender, Written, discard_confirm, error_text, senders, unsendable,
};
use futures_channel::mpsc;
use nsh_base::rich_editor::view::RichEditorPastedFiles;
use nsh_core::element::desktop::{MenuItem, popup_menu};
use nsh_core::element::{ElementRef, FileDropEvent, Spawned, pick_paths};
use nsh_core::file_dialog::OpenDialog;
use nsh_core::prelude::*;

use crate::engine::client;
use crate::form::confirmed;
use crate::shell;
use crate::shell::Window;
use crate::shell::i18n;
use crate::toast::report;

/// The view of a composer window: on `opening`'s draft, asked to close through
/// `close_requests` (its close button, Ctrl+W, quitting).
pub fn view(
    w: Window,
    opening: Opening,
    close_requests: mpsc::UnboundedReceiver<()>,
) -> AnyElement {
    view::composer(w, opening, close_requests).into_element()
}

/// The draft and when it saves. Not reactive.
struct Composing {
    editor: DraftEditor,
    life: Lifecycle,
    /// The save after typing pauses.
    debounce: Option<Spawned<()>>,
    /// The address fields, to put the focus in one to fix.
    inputs: [Option<ElementRef>; 3],
    rich: Rc<rich::Rich>,
}

#[derive(Clone, Default)]
struct Shared(Option<Rc<RefCell<Composing>>>);

fn composing(w: Window) -> Rc<RefCell<Composing>> {
    w.local::<Shared>()
        .with_untracked(|s| s.0.clone())
        .expect("the view sets it first")
}

fn with_life<T>(w: Window, f: impl FnOnce(&mut Lifecycle) -> T) -> T {
    f(&mut composing(w).borrow_mut().life)
}

fn editor(w: Window) -> DraftEditor {
    composing(w).borrow().editor.clone()
}

/// The fields as typed: what a save takes. The inputs keep their own text, and the
/// editor its own ([`Composing::rich`]).
#[derive(Clone, Default)]
struct Typed {
    to: String,
    cc: String,
    bcc: String,
    subject: String,
}

/// The link dialog, while it is open: the address it starts with.
#[derive(Clone, Default)]
struct LinkDialog(Option<String>);

/// Counts the changes of the text and of its selection: what the formatting shown reads
/// again on.
#[derive(Clone, Copy, Default)]
struct Formatting(u64);

#[derive(Clone, Default)]
struct From {
    senders: Vec<Sender>,
    chosen: Option<IdentityId>,
}

#[derive(Clone, Default, PartialEq)]
struct Shown {
    ending: Option<Finish>,
    status: Option<SaveStatus>,
    /// Why the send or close the window was ending with didn't happen.
    error: Option<i18n::Text>,
    /// A field that doesn't hold addresses, shown under it once sending (or closing)
    /// needs it to.
    field_error: Option<FieldError>,
    cc_bcc: bool,
    /// The field that showed Cc and Bcc, which takes the focus as they appear.
    cc_bcc_focus: Option<Field>,
}

/// The files attached: the draft's attachments but the images of its text, which are
/// in it.
#[derive(Clone, Default)]
struct Attachments(Vec<DraftAttachment>);

impl Attachments {
    fn of(attachments: &[DraftAttachment]) -> Self {
        Attachments(
            attachments
                .iter()
                .filter(|a| !a.in_text())
                .cloned()
                .collect(),
        )
    }
}

fn ending(w: Window) -> bool {
    w.local::<Shown>().with(|s| s.ending.is_some())
}

/// Shows what the lifecycle says of the saving and the ending.
fn sync(w: Window) {
    let (ending, status) = with_life(w, |l| (l.ending(), l.status()));
    w.local::<Shown>().update(|s| {
        s.ending = ending;
        s.status = status;
    });
}

/// The draft as typed. An address field that doesn't parse keeps its last saved value,
/// and is reported.
fn written(w: Window) -> (Written, Option<FieldError>) {
    let typed = w.local::<Typed>().with_untracked(Clone::clone);
    let chosen = w.local::<From>().with_untracked(|f| f.chosen);
    let composing = composing(w);
    let composing = composing.borrow();
    let saved = composing.life.saved();
    let from = chosen.unwrap_or(saved.from);
    let body = composing
        .rich
        .written()
        .unwrap_or_else(|| saved.content.body.clone());
    let fields = Fields {
        to: &typed.to,
        cc: &typed.cc,
        bcc: &typed.bcc,
        subject: &typed.subject,
        body,
        quoted: quote::quoted(w),
    };
    composing.life.written(fields, from)
}

/// The text changed: it is saved like a field. Its formatting is shown again on the
/// selection's change, which every change of the text comes with.
fn text_changed(w: Window) {
    rich(w).touch();
    changed(w);
}

/// The selection moved: the buttons show what is under it.
fn formatting_moved(w: Window) {
    w.local::<Formatting>().update(|f| f.0 += 1);
}

fn format(w: Window, name: &'static str) {
    rich(w).run(name, serde_json::Value::Null);
}

/// Whether the selection has the mark, or is in the node, `name`; read again as it
/// moves.
fn formatted(w: Window, name: &'static str) -> bool {
    w.local::<Formatting>().with(|_| ());
    rich(w).is_active(name)
}

/// Asks where the selection, or the link the caret is in, goes.
fn ask_link(w: Window) {
    if untracked(move || ending(w)) {
        return;
    }
    let href = rich(w).link().unwrap_or_default();
    w.local::<LinkDialog>().set(LinkDialog(Some(href)));
}

/// The link dialog's address, as typed: links to it, or takes the link off with none.
/// False, and the dialog stays, if it can't be a link.
fn link_to(w: Window, typed: &str) -> bool {
    let linked = rich(w).set_link(link_href(typed).as_deref());
    if linked {
        close_link_dialog(w);
    }
    linked
}

fn close_link_dialog(w: Window) {
    w.local::<LinkDialog>().set(LinkDialog(None));
    rich(w).focus();
}

fn rich(w: Window) -> Rc<rich::Rich> {
    composing(w).borrow().rich.clone()
}

/// A field changed: the draft is saved once typing pauses.
fn changed(w: Window) {
    if !with_life(w, Lifecycle::changed) {
        return;
    }
    w.local::<Shown>().update(|s| s.field_error = None);
    let save_later = w.spawn(async move {
        timer(SAVE_DELAY).await;
        save(w);
    });
    if let Some(earlier) = composing(w).borrow_mut().debounce.replace(save_later) {
        earlier.cancel();
    }
    sync(w);
}

fn save(w: Window) {
    if !with_life(w, |l| l.save_due()) {
        return;
    }
    let (written, _) = written(w);
    let Some(written) = with_life(w, |l| l.begin_save(written)) else {
        return;
    };
    sync(w);
    let editor = editor(w);
    w.spawn(async move {
        let result = editor.update(written.clone().changes()).await;
        let result = result.map(drop).map_err(|e| error_text(&e));
        match with_life(w, |l| l.save_ended(written, result)) {
            AfterSave::Finish => run_finish(w),
            AfterSave::SaveLater => changed(w),
            AfterSave::Nothing => {}
        }
        sync(w);
    });
}

fn send(w: Window) {
    let (written, problem) = written(w);
    match unsendable(&written, problem) {
        Some(problem) => show_field_error(w, problem),
        None => finish(w, Finish::Send),
    }
}

/// The window asks to close: now if everything is saved, after saving what isn't.
fn close_requested(w: Window) {
    let (_, problem) = written(w);
    match with_life(w, |l| l.close(problem.is_some())) {
        Closing::Wait => {}
        Closing::Fix => {
            if let Some(problem) = problem {
                show_field_error(w, problem);
            }
            shell::stop_closing_all();
        }
        Closing::Finish => finish(w, Finish::Close),
    }
}

fn discard(w: Window) {
    let answer = confirmed(discard_confirm());
    w.spawn(async move {
        if answer.await {
            finish(w, Finish::Discard);
        }
    });
}

fn finish(w: Window, how: Finish) {
    if with_life(w, |l| l.ending().is_some()) {
        return;
    }
    w.local::<Shown>().update(|s| s.error = None);
    if let Some(save_later) = composing(w).borrow_mut().debounce.take() {
        save_later.cancel();
    }
    if with_life(w, |l| l.finish(how)) {
        run_finish(w);
    }
    sync(w);
}

/// Saves what is left, then sends, deletes or just closes; the window goes when that
/// worked.
fn run_finish(w: Window) {
    let (written, _) = written(w);
    let Some(steps) = with_life(w, |l| l.begin_finish(&written)) else {
        return;
    };
    sync(w);
    let editor = editor(w);
    w.spawn(async move {
        let result = steps.run(&client(), &editor, written).await;
        match with_life(w, |l| l.finish_ended(result.map_err(|e| e.to_string()))) {
            Ok(()) => close_window(w),
            Err(e) => {
                shell::stop_closing_all();
                w.local::<Shown>().update(|s| s.error = Some(e));
            }
        }
        sync(w);
    });
}

fn close_window(w: Window) {
    let draft = composing(w).borrow().editor.draft();
    shell::composer_closed(draft);
}

fn show_field_error(w: Window, (field, message): FieldError) {
    let mut appearing = false;
    w.local::<Shown>().update(|s| {
        if matches!(field, Field::Cc | Field::Bcc) && !s.cc_bcc {
            s.cc_bcc = true;
            s.cc_bcc_focus = Some(field);
            appearing = true;
        }
        s.field_error = Some((field, message));
    });
    if !appearing {
        focus(w, field);
    }
}

/// Shows Cc and Bcc, the cursor in Cc.
fn show_cc_bcc(w: Window) {
    w.local::<Shown>().update(|s| {
        s.cc_bcc = true;
        s.cc_bcc_focus = Some(Field::Cc);
    });
}

/// Puts the focus in `field`, shown already (one that appears takes it itself:
/// [`Shown::cc_bcc_focus`]).
fn focus(w: Window, field: Field) {
    w.spawn(async move {
        timer(std::time::Duration::ZERO).await;
        let input = composing(w).borrow().inputs[field_index(field)];
        if let Some(input) = input {
            input.focus();
        }
    });
}

fn field_index(field: Field) -> usize {
    match field {
        Field::To => 0,
        Field::Cc => 1,
        Field::Bcc => 2,
    }
}

fn attach(w: Window) {
    pick(w, i18n::t_now("composer.attach"), false);
}

/// Images chosen to show in the text, where the selection is.
fn insert_images(w: Window) {
    pick(w, i18n::t_now("composer.insert"), true);
}

/// Files chosen in a dialog that says `button`, added as [`add_files`] does.
fn pick(w: Window, button: String, to_text: bool) {
    let picked = pick_paths(OpenDialog::files().multiple(true).button_label(button));
    w.spawn(async move {
        match picked.await {
            Ok(Some(paths)) => {
                add_files(w, paths.into_iter().map(NewFile::from).collect(), to_text)
            }
            Ok(None) => {}
            Err(e) => report(w, i18n::Text::key("error.choose_files"), e),
        }
    });
}

fn dropped(w: Window, event: &FileDropEvent) {
    let files = files_at(&event.uris);
    if !files.is_empty() {
        add_files(w, files, false);
    }
}

/// Pasted into the text: images go into it, other files are attached.
fn pasted(w: Window, paste: &RichEditorPastedFiles) {
    let mut files: Vec<NewFile> = paste
        .files
        .iter()
        .map(|f| NewFile::Content {
            name: f.name.clone(),
            content: f.data.clone().into(),
        })
        .collect();
    files.extend(files_at(&paste.uris));
    if !files.is_empty() {
        add_files(w, files, true);
    }
}

fn files_at(uris: &[String]) -> Vec<NewFile> {
    uris.iter()
        .filter_map(|uri| url::Url::parse(uri).ok()?.to_file_path().ok())
        .map(NewFile::from)
        .collect()
}

/// Attaches the files; `to_text`, those named as images go into the text instead.
fn add_files(w: Window, files: Vec<NewFile>, to_text: bool) {
    if !with_life(w, Lifecycle::begin_attachment) {
        return;
    }
    let editor = editor(w);
    w.spawn(async move {
        let mut failed = false;
        for file in files {
            let name = file.name();
            let result = if to_text && named_as_image(&name) {
                editor.attach_image(file).await.map(|(attachment, path)| {
                    if let Some(content_id) = attachment.content_id {
                        rich(w).insert_image(content_id, path, &name);
                    }
                })
            } else {
                editor
                    .attach_file(file)
                    .await
                    .map(|attachment| w.local::<Attachments>().update(|a| a.0.push(attachment)))
            };
            if let Err(e) = result {
                failed = true;
                report(
                    w,
                    i18n::Text::key("error.attach_file").arg("name", &name),
                    e,
                );
            }
        }
        attached(w, failed);
    });
}

fn remove_attachment(w: Window, attachment: DraftAttachmentId) {
    if !with_life(w, Lifecycle::begin_attachment) {
        return;
    }
    let editor = editor(w);
    w.spawn(async move {
        let result = editor.remove_attachment(attachment).await;
        let failed = result.is_err();
        match result {
            Ok(draft) => w
                .local::<Attachments>()
                .set(Attachments::of(&draft.attachments)),
            Err(e) => report(w, i18n::Text::key("error.remove_attachment"), e),
        }
        attached(w, failed);
    });
}

/// An attachment change is done; a window waiting to end goes on, or stays if it failed.
fn attached(w: Window, failed: bool) {
    match with_life(w, |l| l.attachment_ended(failed)) {
        AfterAttachment::Finish => run_finish(w),
        AfterAttachment::Stop(why) => {
            shell::stop_closing_all();
            w.local::<Shown>().update(|s| s.error = Some(why));
        }
        AfterAttachment::Nothing => {}
    }
    sync(w);
}

/// Reads the identities the draft can be sent as again whenever the engine says an
/// account's changed, or came or went (or events were missed).
async fn follow_identities(w: Window, draft: DraftId) {
    let client = client();
    let mut events = client.subscribe();
    loop {
        match events.recv().await {
            Err(RecvError::Closed) => break,
            Ok(
                Event::AccountChanged { .. }
                | Event::AccountAdded { .. }
                | Event::AccountRemoved { .. },
            )
            | Err(RecvError::Lagged(_)) => {}
            Ok(_) => continue,
        }
        let (Ok(identities), Ok(Some(stored))) = (
            client.draft_senders(draft).await,
            client.get_draft(draft).await,
        ) else {
            continue;
        };
        set_identities(w, &identities, stored.identity);
    }
}

/// The identities changed. One removed is replaced by the identity the engine keeps in
/// the stored draft, `stored`; what was typed stays.
fn set_identities(w: Window, identities: &[Identity], stored: IdentityId) {
    let saved = with_life(w, |l| l.saved().from);
    w.local::<From>().update(|f| {
        let current = f.chosen.unwrap_or(saved);
        f.chosen = Some(if identities.iter().any(|i| i.id == current) {
            current
        } else {
            stored
        });
        f.senders = senders(identities);
    });
}

fn choose_sender(w: Window) {
    let (senders, chosen) = w
        .local::<From>()
        .with_untracked(|f| (f.senders.clone(), f.chosen));
    let items = senders
        .into_iter()
        .map(|sender| {
            let identity = sender.identity;
            MenuItem::new(sender.title)
                .checked(Some(identity) == chosen)
                .on_select(move || {
                    w.local::<From>().update(|f| f.chosen = Some(identity));
                    if with_life(w, |l| l.saved().from != identity) {
                        changed(w);
                    }
                })
        })
        .collect();
    drop(popup_menu(items));
}
