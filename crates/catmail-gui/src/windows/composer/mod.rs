//! Message composer window state and actions.
//!
//! Each draft opens in its own window (`shell::opened`), launched from `mailbox::compose`.
//! Window state lives in `shell::local`, and [`Lifecycle`] governs save, send, and close
//! transitions. Closing the window delegates to the view so it can finish saving before
//! calling `shell::composer_closed`.
//!
//! - `quote.rs`: Quoted reply or forward section beneath the editor.
//! - `rich.rs`: Rich-text editor wrapper, image handling, and paste sanitization.
//! - `view.rs`: Header fields, attachments, formatting toolbar, and link dialog UI.

mod quote;
mod rich;
mod view;

use std::cell::RefCell;
use std::rc::Rc;

use catmail_core::{
    Address, DraftAttachment, DraftAttachmentId, DraftEditor, DraftId, Event, Identity, IdentityId,
    NewFile, RecvError, named_as_image,
};
use catmail_frontend::composer::recipients::{self, Suggestions};
use catmail_frontend::composer::rich_text::link_href;
use catmail_frontend::composer::{
    AfterAttachment, AfterSave, Closing, Field, FieldError, Fields, Finish, Lifecycle, Opening,
    SAVE_DELAY, SaveStatus, Sender, UNDO_SEND_SECONDS, Written, discard_confirm, error_text,
    senders, unsendable,
};
use catmail_frontend::format;
use catmail_frontend::settings::MailTemplate;
use futures_channel::mpsc;
use nsh_base::rich_editor::view::RichEditorPastedFiles;
use nsh_core::element::desktop::MenuItem;
use nsh_core::element::{ElementRef, FileDropEvent, Spawned, file_dialog};
use nsh_core::prelude::*;

use crate::engine::client;
use crate::form::confirmed;
use crate::shell;
use crate::shell::Window;
use crate::shell::i18n;
use crate::toast::report;

/// Builds the root element for a composer window and handles shell close requests.
pub fn view(
    w: Window,
    opening: Opening,
    close_requests: mpsc::UnboundedReceiver<()>,
) -> AnyElement {
    view::composer(w, opening, close_requests).into_element()
}

/// Non-reactive composer state for the active draft and pending save timer.
struct Composing {
    editor: DraftEditor,
    life: Lifecycle,
    /// Debounced save task scheduled after user edits.
    debounce: Option<Spawned<()>>,
    /// References to the To, Cc, and Bcc inputs for focusing validation errors.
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

/// Current text in the header inputs; [`Composing::rich`] holds the body text separately.
#[derive(Clone, Default)]
struct Typed {
    /// The To, Cc, and Bcc text, by [`field_index`].
    addresses: [String; 3],
    subject: String,
}

/// Initial URL shown when the insert-link dialog is open.
#[derive(Clone, Default)]
struct LinkDialog(Option<String>);

/// Monotonic counter incremented on selection changes to refresh toolbar active states.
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
    /// Error message shown when sending or closing fails.
    error: Option<i18n::Text>,
    /// Invalid address field error shown when sending or closing requires valid recipients.
    field_error: Option<FieldError>,
    cc_bcc: bool,
    /// Field to focus automatically when the Cc and Bcc rows expand.
    cc_bcc_focus: Option<Field>,
}

/// When the pending Send should go out (Unix seconds), or `None` for immediate send with
/// undo delay.
#[derive(Clone, Copy, Default)]
struct Scheduled(Option<i64>);

/// Non-inline attachments shown in the attachment strip (excludes inline body images).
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

/// Copies lifecycle ending and save-status flags into reactive window state.
fn sync(w: Window) {
    let (ending, status) = with_life(w, |l| (l.ending(), l.status()));
    w.local::<Shown>().update(|s| {
        s.ending = ending;
        s.status = status;
    });
}

/// Collects current inputs into a [`Written`] draft, preserving the last valid value on parse errors.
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
    let [to, cc, bcc] = &typed.addresses;
    let fields = Fields {
        to,
        cc,
        bcc,
        subject: &typed.subject,
        body,
        quoted: quote::quoted(w),
    };
    composing.life.written(fields, from)
}

/// Marks the rich-text body as modified and schedules a debounced save.
fn text_changed(w: Window) {
    rich(w).touch();
    changed(w);
}

/// Notifies toolbar buttons to re-read active formatting for the new selection.
fn formatting_moved(w: Window) {
    w.local::<Formatting>().update(|f| f.0 += 1);
}

fn format(w: Window, name: &'static str) {
    rich(w).run(name, serde_json::Value::Null);
}

/// Returns `true` if the current selection has the mark or node `name`.
fn formatted(w: Window, name: &'static str) -> bool {
    w.local::<Formatting>().with(|_| ());
    rich(w).is_active(name)
}

/// Opens the link dialog pre-filled with the link at the current selection.
fn ask_link(w: Window) {
    if untracked(move || ending(w)) {
        return;
    }
    let href = rich(w).link().unwrap_or_default();
    w.local::<LinkDialog>().set(LinkDialog(Some(href)));
}

/// Applies or removes a link from `typed`, returning `false` if the URL is rejected.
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

/// Records a draft edit and resets the debounced save timer.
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
    send_when(w, None);
}

fn send_at(w: Window, at: i64) {
    send_when(w, Some(at));
}

fn send_when(w: Window, at: Option<i64>) {
    if untracked(move || ending(w)) {
        return;
    }
    let (written, problem) = written(w);
    match unsendable(&written, problem) {
        Some(problem) => show_field_error(w, problem),
        None => {
            w.local::<Scheduled>().set(Scheduled(at));
            finish(w, Finish::Send);
        }
    }
}

/// Reads the addresses to suggest as recipients.
async fn load_address_book(w: Window) {
    match client().address_book().await {
        Ok(addresses) => w.local::<Suggestions>().update(|s| {
            s.load(addresses, |field| {
                w.local::<Typed>()
                    .with_untracked(|t| t.addresses[field_index(field)].clone())
            })
        }),
        Err(error) => tracing::warn!(%error, "couldn't read the addresses to suggest"),
    }
}

/// Records `text` typed in an address field and suggests recipients for it.
fn address_typed(w: Window, field: Field, text: String) {
    let typed = w.local::<Typed>();
    let before = typed.with_untracked(|t| t.addresses[field_index(field)].clone());
    w.local::<Suggestions>()
        .update(|s| s.edited(field, &before, &text));
    typed.update(|t| t.addresses[field_index(field)] = text);
}

/// Completes the address being typed in `field` with `address`.
fn choose_suggestion(w: Window, field: Field, address: &Address) {
    w.local::<Suggestions>().update(Suggestions::hide);
    if untracked(move || ending(w)) {
        return;
    }
    w.local::<Typed>().update(|t| {
        let text = &mut t.addresses[field_index(field)];
        *text = recipients::complete(text, address);
    });
    changed(w);
}

/// Takes the highlighted suggestion, if any (Enter in an address field).
fn choose_highlighted(w: Window, field: Field) {
    let chosen = w
        .local::<Suggestions>()
        .with_untracked(|s| s.chosen(field).cloned());
    if let Some(address) = chosen {
        choose_suggestion(w, field, &address);
    }
}

/// Opens the menu of saved templates to insert one.
fn choose_template(w: Window) {
    let items = shell::settings()
        .templates
        .into_iter()
        .map(|template| {
            MenuItem::new(template.name.clone()).on_select(move || apply_template(w, &template))
        })
        .collect();
    w.open_menu(items);
}

/// Inserts `template` at the cursor and fills in its subject if the draft has none.
fn apply_template(w: Window, template: &MailTemplate) {
    if untracked(move || ending(w)) {
        return;
    }
    w.local::<Typed>()
        .update(|t| template.fill_subject(&mut t.subject));
    rich(w).insert_text(&template.body);
    changed(w);
}

/// Opens the send-later menu with preset times in the user's time zone.
fn choose_send_later(w: Window) {
    if untracked(move || ending(w)) {
        return;
    }
    let items = format::send_later_options(&crate::clock::clock(w))
        .into_iter()
        .map(|(label, at)| MenuItem::new(i18n::text_now(&label)).on_select(move || send_at(w, at)))
        .collect();
    w.open_menu(items);
}

/// Handles a window close request, saving pending edits or flagging invalid addresses first.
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
    let answer = confirmed(w, discard_confirm());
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

/// Runs the final save, send, or discard sequence and closes the window on success.
fn run_finish(w: Window) {
    let (written, _) = written(w);
    let Some(steps) = with_life(w, |l| l.begin_finish(&written)) else {
        return;
    };
    sync(w);
    let editor = editor(w);
    w.spawn(async move {
        let chosen = w.local::<Scheduled>().with_untracked(|s| s.0);
        let send_at = steps.send.then(|| {
            chosen.unwrap_or_else(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs() as i64)
                    + UNDO_SEND_SECONDS
            })
        });
        let result = steps
            .run(&client(), &editor, written, send_at)
            .await
            .map_err(|e| e.to_string());
        let sent = result.as_ref().ok().and_then(Option::clone);
        match with_life(w, |l| l.finish_ended(result.map(drop))) {
            Ok(()) => {
                if let Some(entry) = sent {
                    shell::notify_sent(editor.draft(), entry.id, chosen.is_some());
                }
                close_window(w);
            }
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

/// Expands the Cc and Bcc rows and focuses the Cc input.
fn show_cc_bcc(w: Window) {
    w.local::<Shown>().update(|s| {
        s.cc_bcc = true;
        s.cc_bcc_focus = Some(Field::Cc);
    });
}

/// Focuses an already-visible header `field` (newly revealed rows use [`Shown::cc_bcc_focus`]).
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

/// Opens a file picker to insert inline images at the cursor.
fn insert_images(w: Window) {
    pick(w, i18n::t_now("composer.insert"), true);
}

/// Opens a multi-file picker labeled `button` and attaches or inserts the chosen files.
fn pick(w: Window, button: String, to_text: bool) {
    let picked = file_dialog().button_label(button).open_files();
    w.spawn(async move {
        match picked.await {
            Ok(paths) if paths.is_empty() => {}
            Ok(paths) => add_files(w, paths.into_iter().map(NewFile::from).collect(), to_text),
            Err(e) => report(w, i18n::key("error.choose_files"), e),
        }
    });
}

fn dropped(w: Window, event: &FileDropEvent) {
    let files = files_at(&event.uris);
    if !files.is_empty() {
        add_files(w, files, false);
    }
}

/// Handles pasted files, inserting images inline and attaching other files.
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

/// Uploads `files` to the draft, inserting image files inline when `to_text` is `true`.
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
                report(w, i18n::key("error.attach_file").arg("name", &name), e);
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
            Err(e) => report(w, i18n::key("error.remove_attachment"), e),
        }
        attached(w, failed);
    });
}

/// Advances a pending close or send after an attachment operation finishes.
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

/// Reloads available sender identities when accounts change or engine events lag.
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

/// Updates sender choices, falling back to `stored` if the selected identity was removed.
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
    w.open_menu(items);
}
